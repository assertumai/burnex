//! Исполняемый файл Burnex: собирает ядро и встроенные пакеты, разбирает команды ядра.

#[macro_use]
extern crate burnex_base;

mod canvas;
mod checks;
mod connection;
mod context;
mod daemon;
mod develop;
mod interface;
mod marketplace;
mod migrate;
mod parts;
mod pipelines;
mod plugins;
mod runs;
mod serve;
mod skill;
mod update;
mod widgets;

use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use burnex_kernel::{Ask, DisableOutcome, EnableOutcome, Grant, Kernel, PartKind, Paths, RemoveOutcome, Scope, Status};
use burnex_manifest::{CLI, FileMode, INTERFACE, Limits, PIPELINES, Permissions};
use burnex_sandbox::Sandbox;

const HELP: &str = "\
burnex — движок пайплайнов для ИИ-агентов

Пакеты (команды ядра):
  burnex package list [--json]            Пакеты и их состояние
  burnex package add <папка>              Зарегистрировать папку как пакет
  burnex package enable <пакет> [--yes] [--allow-native]
                                          Включить пакет; --yes даёт согласие на его права,
                                          --allow-native — на его код вне песочницы
  burnex package disable <пакет> [--yes]  Отключить пакет; --yes — вместе с зависимыми
  burnex install <источник> […]           Поставить или обновить пакет: папка, git, архив, каталог
  burnex package remove <имя> [--yes]     Удалить пакет и его данные
  burnex package new <имя> [--dir <куда>] Новый пакет из шаблона
  burnex package build <пакет>            Собрать код пакета
  burnex package mock <пакет> <команда> <вход> <файл ответов>
                                          Запустить команду на заготовленных ответах вместо сети
  burnex package <пакет> --help           Команды пакета
  burnex package <пакет> <команда> [вход]  Исполнить команду пакета. Параметры — одной строкой
                                          либо парами --ключ значение: команда получит их JSON
  burnex alias set <слово> <пакет>        Своё сокращение: burnex <слово> <команда>
  burnex alias list                       Сокращения
  burnex alias remove <слово>             Убрать сокращение

Подключения (команды ядра):
  burnex connection list                  Подключения и кому они даны
  burnex connection add <пакет> […]       Создать подключение по интеграции пакета
  burnex connection check <имя>           Проверить связь
  burnex connection grant <имя> <пакет>   Дать подключение пакету
  burnex connection revoke <имя> <пакет>  Забрать подключение у пакета
  burnex connection remove <имя>          Удалить подключение и его токен

Короткие команды встроенных пакетов: burnex run, burnex serve, burnex status…
Встроенные пакеты canvas, cli, interface, marketplace и pipelines отключаются как любые другие.
";

/// Поставка лежит рядом с программой: `bin/burnex` релиза либо `rust/target/…` чекаута. Её корень — каталог
/// выше с `package.json` и `src/builtin`; все остальные узнают его из `BURNEX_NODE_BIN`.
fn shipped_engine() -> Option<PathBuf> {
    let program = std::env::current_exe().ok()?.canonicalize().ok()?;
    let root = program.ancestors().find(|dir| dir.join("package.json").is_file() && dir.join("src/builtin").is_dir())?;
    Some(root.join("dist/src/bin.js")).filter(|bin| bin.is_file())
}

fn main() -> ExitCode {
    if std::env::var_os("BURNEX_NODE_BIN").is_none_or(|value| value.is_empty())
        && let Some(bin) = shipped_engine()
    {
        // SAFETY: первая строка программы — других нитей, читающих окружение, ещё нет.
        unsafe { std::env::set_var("BURNEX_NODE_BIN", bin) };
    }
    // Аргументы разбираются как текст: иной их вид — отказ, а не паника.
    let args: Result<Vec<String>> = std::env::args_os().skip(1).map(|arg| arg.into_string().map_err(|arg| anyhow::anyhow!("аргумент не в UTF-8: {}", arg.to_string_lossy()))).collect();
    match args.and_then(|args| run(&args)) {
        Ok(code) => ExitCode::from(code.clamp(0, 255) as u8),
        Err(error) => {
            eprintln!("burnex: {error:#}");
            ExitCode::from(1)
        }
    }
}

fn kernel() -> Result<Arc<Kernel>> {
    plain_kernel().map(Arc::new)
}

fn plain_kernel() -> Result<Kernel> {
    kernel_of(&std::env::current_dir()?)
}

/// Ядро проекта, в котором лежит `dir`.
fn kernel_of(dir: &Path) -> Result<Kernel> {
    let named = |variable: &str| std::env::var_os(variable).filter(|value| !value.is_empty()).map(PathBuf::from);
    // Правило одно с движком и экранами: иначе ядро и они читали бы разные каталоги.
    let home = match (named("HOME"), named("BURNEX_HOME")) {
        (Some(user), _) => burnex_document::config::resolve::home_root(&user),
        (None, Some(home)) => home,
        (None, None) => bail!("не задан ни BURNEX_HOME, ни HOME"),
    };
    let project = Paths::find_project(dir, &home);
    let node_bin = std::env::var_os("BURNEX_NODE_BIN").map(PathBuf::from);
    Ok(Kernel::new(Paths::new(home, project), vec![Box::new(canvas::Canvas), Box::new(interface::Cli), Box::new(interface::Interface { node_bin: node_bin.clone() }), Box::new(marketplace::Marketplace), Box::new(pipelines::Pipelines { node_bin })]))
}

fn run(args: &[String]) -> Result<i32> {
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    match words.as_slice() {
        [] | ["--help" | "-h" | "help"] => {
            print!("{HELP}");
            Ok(0)
        }
        ["--version" | "-V"] => {
            println!("burnex {}", env!("CARGO_PKG_VERSION"));
            Ok(0)
        }
        ["package"] | ["package", "--help" | "-h"] => {
            print!("{HELP}");
            Ok(0)
        }
        ["package", "list", rest @ ..] => list(&kernel()?, rest.contains(&"--json")),
        ["package", "add", dir] => {
            let kernel = kernel()?;
            let name = kernel.add(Path::new(dir))?;
            let status = kernel.snapshot()?.entries[&name].status.clone();
            println!("Пакет «{name}» добавлен: {}", describe(&status));
            if status == Status::Disabled {
                println!("Включить: burnex package enable {name}");
            }
            Ok(0)
        }
        ["package", "enable", name, rest @ ..] => {
            if let Some(extra) = rest.iter().find(|word| !["--yes", "--allow-native"].contains(word)) {
                bail!("лишний аргумент {extra}. Вызов: burnex package enable <пакет> [--yes] [--allow-native]");
            }
            enable(&kernel()?, name, Grant { permissions: rest.contains(&"--yes"), native: rest.contains(&"--allow-native"), seen: None })
        }
        ["package", "disable", name, rest @ ..] => disable(&kernel()?, name, rest.contains(&"--yes")),
        ["package", "new", name] => develop::new(&*kernel()?, name, &std::env::current_dir()?),
        ["package", "new", name, "--dir", parent] => develop::new(&*kernel()?, name, Path::new(parent)),
        ["package", "build", target] => develop::build(&*kernel()?, target),
        ["package", "mock", package, command, input, answers] => develop::mock(plain_kernel()?, package, command, input, Path::new(answers)),
        ["package", word @ ("new" | "build" | "mock"), ..] => bail!("команда «package {word}» вызвана не так. Справка: burnex --help"),
        ["package", "remove", name, rest @ ..] => remove(&kernel()?, name, rest.contains(&"--yes")),
        ["package", "info", ..] => bail!("команда «package info» ещё не реализована"),
        ["package", name, "--help" | "-h"] => help(&kernel()?, name),
        ["package", name, command, ..] => command_of(&kernel()?, name, command, &args[3..]),
        ["package", name] => help(&kernel()?, name),
        ["alias", rest @ ..] => alias(&*kernel()?, rest),
        ["connection", rest @ ..] => connection::run(&kernel()?, rest),
        [command, ..] => {
            if let Some(code) = parts::run(&words)? {
                return Ok(code);
            }
            let kernel = kernel()?;
            match kernel.short_command_owner(command)? {
                Some(owner) => command_of(&kernel, &owner, command, &args[1..]),
                None => match kernel.aliases()?.get(*command) {
                    Some(package) => match &words[1..] {
                        [] | ["--help" | "-h"] => help(&kernel, package),
                        [part, ..] => command_of(&kernel, package, part, &args[2..]),
                    },
                    // Команду мог внести чужой плагин: её имя знает только движок.
                    None if pipelines::has_foreign_commands(&kernel) => {
                        require_cli(&kernel)?;
                        pipelines::exec_node(std::env::var_os("BURNEX_NODE_BIN").map(PathBuf::from).as_deref(), command, &args[1..])
                    }
                    None => bail!("нет команды «{command}». Справка: burnex --help"),
                },
            }
        }
    }
}

/// Переменная непустая: так вызов узнаёт, что его породил прогон или сервер.
fn marked(variable: &str) -> bool {
    std::env::var_os(variable).is_some_and(|value| !value.is_empty())
}

/// Вызов из шага начатого прогона: прогон доводится до конца, что бы ни отключили после его начала.
fn inside_run() -> bool {
    marked("BURNEX_RUN_ID") || marked("STEPCAST_RUN_ID")
}

/// Команды пакетов даёт пакет «командная строка». Прогону и серверу он не нужен:
/// они порождают процессы `burnex` сами.
fn require_cli(kernel: &Kernel) -> Result<()> {
    if inside_run() || marked(burnex_server::launch::LAUNCHED) { Ok(()) } else { kernel.require_builtin(CLI) }
}

fn describe(status: &Status) -> String {
    match status {
        Status::Active => "работает".into(),
        Status::Disabled => "отключён".into(),
        Status::NeedsConsent => "ждёт согласия на права".into(),
        Status::Blocked(reason) => format!("не работает: {reason}"),
    }
}

fn list(kernel: &Arc<Kernel>, json: bool) -> Result<i32> {
    let snapshot = kernel.snapshot()?;
    if json {
        let packages: Vec<_> = snapshot
            .entries
            .values()
            .map(|entry| {
                let (status, reason) = match &entry.status {
                    Status::Active => ("active", None),
                    Status::Disabled => ("disabled", None),
                    Status::NeedsConsent => ("needs-consent", None),
                    Status::Blocked(reason) => ("blocked", Some(reason)),
                };
                serde_json::json!({
                    "name": entry.package.name(),
                    "version": entry.package.version(),
                    "scope": match entry.package.scope { Scope::Builtin => "builtin", Scope::Home => "home", Scope::Added => "added", Scope::Project => "project" },
                    "dir": entry.package.dir,
                    "status": status,
                    "reason": reason,
                    "description": entry.package.manifest.description,
                })
            })
            .collect();
        let broken: Vec<_> = snapshot.broken.iter().map(|broken| serde_json::json!({ "name": broken.name, "dir": broken.dir, "error": broken.error })).collect();
        println!("{}", serde_json::to_string_pretty(&serde_json::json!({ "packages": packages, "broken": broken }))?);
        return Ok(0);
    }
    let width = snapshot.entries.keys().map(|name| name.chars().count()).max().unwrap_or(0);
    for entry in snapshot.entries.values() {
        let package = &entry.package;
        println!("{:width$}  {:8}  {:11}  {}", package.name(), package.version(), package.scope.label(), describe(&entry.status));
    }
    for broken in &snapshot.broken {
        println!("{:width$}  не читается: {} ({})", broken.name, broken.error, broken.dir.display());
    }
    Ok(0)
}

fn print_permissions(permissions: &Permissions) {
    if permissions.is_empty() {
        println!("  ничего: ни сети, ни файлов, ни других пакетов");
    }
    if !permissions.connections.is_empty() {
        println!("  сеть через подключения: {}", permissions.connections.join(", "));
    }
    if !permissions.packages.is_empty() {
        println!("  вызов пакетов: {}", permissions.packages.join(", "));
    }
    if !permissions.events.is_empty() {
        println!("  события: {}", permissions.events.join(", "));
    }
    for access in &permissions.files {
        println!("  файлы, {}: {}", if access.mode == FileMode::Write { "чтение и запись" } else { "чтение" }, access.path);
    }
    if !permissions.secrets.is_empty() {
        println!("  значения секретов: {}", permissions.secrets.join(", "));
    }
    if !permissions.programs.is_empty() {
        println!("  программы вне песочницы, с вашими правами: {}", permissions.programs.join(", "));
    }
}

fn print_limits(limits: &Limits) {
    println!("  пределы вызова: {} с, {} МБ памяти", limits.call_ms.div_ceil(1000), limits.memory_mb);
}

/// Включить пакет. `grant` — согласия, данные флагами; недостающие спрашиваются в терминале.
pub(crate) fn enable(kernel: &Arc<Kernel>, name: &str, mut grant: Grant) -> Result<i32> {
    // Права показываются всегда, и с флагами тоже: пользователь видит, на что согласился.
    if let EnableOutcome::NeedsConsent(Ask { code, permissions, limits, native, digest }) = kernel.enable(name, Grant::default())? {
        let asks = std::io::stdin().is_terminal();
        if code {
            println!("Пакет «{name}» содержит код и просит:");
            print_permissions(&permissions);
            print_limits(&limits);
            println!("Всё остальное коду пакета запрещено.");
            grant.permissions = grant.permissions || (asks && confirm("Дать эти права?")?);
        }
        if !native.is_empty() {
            println!("Пакет «{name}» поставлен из внешнего источника и исполняет вне песочницы: {}.", native.join(", "));
            println!("Этот код работает с вашими правами: читает файлы, запускает программы, ходит в сеть.");
            grant.native = grant.native || (asks && confirm("Доверять этому коду?")?);
        }
        let missing: Vec<&str> = [(code && !grant.permissions, "--yes"), (!native.is_empty() && !grant.native, "--allow-native")].into_iter().filter_map(|(missing, flag)| missing.then_some(flag)).collect();
        if !missing.is_empty() {
            println!("Пакет не включён. Дать согласие: burnex package enable {name} {}", missing.join(" "));
            return Ok(1);
        }
        grant.seen = Some(digest);
    }
    let EnableOutcome::Enabled(status) = Sandbox::new(kernel.clone())?.enable(name, grant)? else { bail!("пакет «{name}» изменился, пока вы отвечали: он просит другие права. Повторите команду") };
    println!("Пакет «{name}» включён: {}", describe(&status));
    Ok(i32::from(status != Status::Active))
}

fn remove(kernel: &Arc<Kernel>, name: &str, yes: bool) -> Result<i32> {
    let mut outcome = kernel.remove(name, yes)?;
    if let RemoveOutcome::Dependents(dependents) = &outcome {
        println!("Вместе с «{name}» перестанут работать: {}", dependents.join(", "));
        if !std::io::stdin().is_terminal() {
            println!("Удалить всё равно: burnex package remove {name} --yes");
            return Ok(1);
        }
        if !confirm("Удалить?")? {
            return Ok(1);
        }
        outcome = kernel.remove(name, true)?;
    }
    if outcome == RemoveOutcome::Removed {
        println!("Пакет «{name}» удалён вместе с его данными. Подключения остались: burnex connection list");
    }
    Ok(0)
}

fn disable(kernel: &Arc<Kernel>, name: &str, yes: bool) -> Result<i32> {
    let mut outcome = kernel.disable(name, yes)?;
    if let DisableOutcome::Dependents(dependents) = &outcome {
        println!("Вместе с «{name}» перестанут работать: {}", dependents.join(", "));
        if !std::io::stdin().is_terminal() {
            println!("Отключить всё равно: burnex package disable {name} --yes");
            return Ok(1);
        }
        if !confirm("Отключить?")? {
            return Ok(1);
        }
        outcome = kernel.disable(name, true)?;
    }
    match outcome {
        DisableOutcome::Disabled(stopped) if stopped.is_empty() => println!("Пакет «{name}» отключён. Данные и настройки сохранены."),
        DisableOutcome::Disabled(stopped) => println!("Пакет «{name}» отключён, остановлены: {}. Данные и настройки сохранены.", stopped.join(", ")),
        DisableOutcome::Dependents(_) => bail!("пакет не отключён"),
    }
    match name {
        PIPELINES => println!("Начатые прогоны завершатся, новые не начнутся."),
        INTERFACE => println!("Работающий сервер интерфейса остановится."),
        CLI => println!("Остались команды ядра: burnex package, burnex connection."),
        _ => {}
    }
    Ok(0)
}

pub(crate) fn confirm(question: &str) -> Result<bool> {
    print!("{question} [y/N] ");
    std::io::stdout().flush()?;
    let mut answer = String::new();
    std::io::stdin().read_line(&mut answer)?;
    Ok(matches!(answer.trim(), "y" | "Y" | "д" | "Д"))
}

/// Справка печатается из манифеста: код пакета не запускается.
fn help(kernel: &Arc<Kernel>, name: &str) -> Result<i32> {
    let snapshot = kernel.snapshot()?;
    let Some(entry) = snapshot.entries.get(name) else { bail!("нет пакета «{name}». Список: burnex package list") };
    let manifest = &entry.package.manifest;
    println!("{} {} — {}", manifest.name, manifest.package_version, manifest.description);
    println!("Состояние: {}", describe(&entry.status));
    if manifest.commands.is_empty() {
        println!("Команд нет.");
    } else {
        println!("\nКоманды:");
        let width = manifest.commands.keys().map(|name| name.chars().count()).max().unwrap_or(0);
        for (command, description) in &manifest.commands {
            println!("  {command:width$}  {description}");
        }
    }
    if manifest.has_code() {
        println!("\nПрава:");
        print_permissions(&manifest.permissions);
        print_limits(&manifest.limits);
    }
    if !entry.package.native_parts().is_empty() {
        println!("\nКод вне песочницы: {}", entry.package.native_parts().join(", "));
    }
    Ok(0)
}

/// Сокращения пользователя.
fn alias(kernel: &Kernel, words: &[&str]) -> Result<i32> {
    match words {
        ["list"] => {
            let aliases = kernel.aliases()?;
            if aliases.is_empty() {
                println!("Сокращений нет. Задать: burnex alias set <слово> <пакет>");
            }
            for (word, package) in aliases {
                println!("{word} → {package}");
            }
        }
        ["set", word, package] => {
            kernel.set_alias(word, package)?;
            println!("Сокращение задано: burnex {word} <команда> — то же, что burnex package {package} <команда>.");
        }
        ["remove", word] => {
            kernel.remove_alias(word)?;
            println!("Сокращение «{word}» убрано.");
        }
        _ => bail!("команда не разобрана. Вызов: burnex alias set <слово> <пакет>, burnex alias list, burnex alias remove <слово>"),
    }
    Ok(0)
}

/// Вход команды пакета: одна строка как есть либо пары `--ключ значение` документом JSON.
/// Лишнее не отбрасывается молча: команда получила бы не то, что набрал пользователь.
fn command_input(args: &[String]) -> Result<String> {
    match args {
        [] => return Ok(String::new()),
        [only] if !only.starts_with("--") => return Ok(only.clone()),
        _ => {}
    }
    let mut fields = serde_json::Map::new();
    let mut rest = args.iter();
    while let Some(word) = rest.next() {
        let Some(name) = word.strip_prefix("--").filter(|name| !name.is_empty()) else {
            bail!("параметры команды задаются либо одной строкой, либо парами --ключ значение: лишнее «{word}»");
        };
        let (name, value) = match name.split_once('=') {
            Some((name, value)) => (name, value.to_string()),
            None => (name, rest.next().with_context(|| format!("после {word} нужно значение"))?.clone()),
        };
        if fields.insert(name.to_string(), value.into()).is_some() {
            bail!("параметр --{name} задан дважды");
        }
    }
    Ok(serde_json::Value::Object(fields).to_string())
}

fn command_of(kernel: &Arc<Kernel>, name: &str, command: &str, args: &[String]) -> Result<i32> {
    require_cli(kernel)?;
    // Начатый прогон завершается и при отключённых пайплайнах: его шаги зовут команды движка,
    // а решение, которого он ждёт, приходит снаружи.
    if name == PIPELINES && (inside_run() || command == "decide") {
        return kernel.run_builtin(name, command, args);
    }
    let entry = kernel.target(name, PartKind::Command, command)?;
    if entry.package.scope == Scope::Builtin {
        return kernel.run_builtin(name, command, args);
    }
    if let [flag] = args
        && (flag == "--help" || flag == "-h")
    {
        return help(kernel, name);
    }
    let input = command_input(args)?;
    let sandbox = Sandbox::new(kernel.clone())?;
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
    let output = runtime.block_on(sandbox.run(name, PartKind::Command, command, &input))?;
    println!("{output}");
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::command_input;

    fn input(args: &[&str]) -> Result<String, String> {
        command_input(&args.iter().map(|arg| arg.to_string()).collect::<Vec<_>>()).map_err(|error| error.to_string())
    }

    #[test]
    fn command_gets_every_parameter_or_a_refusal() {
        assert_eq!(input(&[]).unwrap(), "");
        assert_eq!(input(&["{\"a\":1}"]).unwrap(), "{\"a\":1}");
        assert_eq!(input(&["--title", "Новый PR", "--base=main"]).unwrap(), r#"{"title":"Новый PR","base":"main"}"#);
        assert!(input(&["один", "два"]).unwrap_err().contains("лишнее «один»"));
        assert!(input(&["--title", "a", "два"]).unwrap_err().contains("лишнее «два»"));
        assert!(input(&["--title"]).unwrap_err().contains("нужно значение"));
        assert!(input(&["--a", "1", "--a", "2"]).unwrap_err().contains("дважды"));
    }
}
