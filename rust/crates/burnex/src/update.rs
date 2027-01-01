//! Команда `update`: обновить Burnex тем способом, каким он поставлен (`src/parts/install/*`), и
//! перезапустить демон интерфейса. Демон трогается только после успешного обновления: упавшая
//! посреди сборка не должна оставить человека ещё и без интерфейса.

use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use burnex_base::Fault;
use burnex_base::cli::{parse, report};
use burnex_document::config::resolve::{CABINET_DIR_NAME, LEGACY_CABINET_DIR_NAME, home_root};
use burnex_journal::alive::is_process_alive;
use burnex_journal::clock::parse_iso;
use burnex_shellviews::system::AGENT_LABEL;
use serde::Deserialize;
use serde_json::Value;

/// Обновление не удалось; отказ конфигурации и вызова — код 2, как у всех команд.
const FAILED: i32 = 1;
const METHODS: &str = "managed|checkout|npm";
/// Сколько ждать выхода остановленного демона: порт нужен новому сразу.
const EXIT_WAIT: Duration = Duration::from_secs(5);

/// Паспорт установки: чем и откуда поставлен Burnex.
#[derive(Debug, Deserialize)]
#[serde(tag = "method", rename_all = "lowercase")]
enum Install {
    /// Релизы, которые ставит `install.sh`.
    Managed { repo: String, r#ref: String, version: String, releases_dir: String, bin_dir: Option<String> },
    /// Клон репозитория.
    Checkout { dir: String },
    Npm { package: String },
}

impl Install {
    fn name(&self) -> &'static str {
        match self {
            Self::Managed { .. } => "managed",
            Self::Checkout { .. } => "checkout",
            Self::Npm { .. } => "npm",
        }
    }

    fn read(text: &str, file: &Path) -> Result<Self, Fault> {
        let refused = |message: String| Fault::new(message).file(Some(&file.to_string_lossy()));
        let raw: Value = serde_json::from_str(text).map_err(|_| refused("Паспорт установки не разбирается как JSON".to_string()))?;
        let fields: &[(&str, bool)] = match raw.get("method") {
            None => return Err(refused(format!("В паспорте установки нет поля method ({METHODS})"))),
            Some(method) => match method.as_str() {
                Some("managed") => &[("repo", true), ("ref", true), ("version", true), ("releases_dir", true), ("bin_dir", false), ("installed_at", false)],
                Some("checkout") => &[("dir", true)],
                Some("npm") => &[("package", true)],
                _ => return Err(refused(format!("Неизвестный способ установки в паспорте: {method} (допустимы {METHODS})"))),
            },
        };
        if let Some((field, _)) = fields.iter().find(|(field, required)| raw.get(*field).map_or(*required, |value| !value.is_string())) {
            return Err(refused(format!("В паспорте установки (method: {}) не задано или неверно поле {field}", raw["method"].as_str().unwrap_or_default())).at(Some(field)));
        }
        serde_json::from_value(raw).map_err(|error| refused(format!("Паспорт установки не разбирается: {error}")))
    }

    /// Способ по месту поставки, когда паспорта нет.
    fn infer(root: &Path, releases_dir: &Path) -> Result<Self, Fault> {
        if root.iter().any(|part| part == "node_modules") {
            let name = fs::read_to_string(root.join("package.json")).ok().and_then(|text| serde_json::from_str::<Value>(&text).ok()).and_then(|package| package["name"].as_str().map(str::to_string));
            return Ok(Self::Npm { package: name.unwrap_or_else(|| "burnex".to_string()) });
        }
        if !root.starts_with(releases_dir) && Step::new("git", &["rev-parse", "--is-inside-work-tree"]).at(root).capture().is_some_and(|said| said.trim() == "true") {
            return Ok(Self::Checkout { dir: root.to_string_lossy().into_owned() });
        }
        Err(Fault::new(format!("Не удалось определить, как поставлен stepcast ({}): паспорта установки нет", root.display())).hint("Поставьте движок через install.sh (curl -fsSL …/scripts/install.sh | bash) или заведите install.json вручную"))
    }
}

/// Одна команда обновления; её вывод идёт в терминал как есть.
struct Step {
    words: Vec<String>,
    cwd: Option<PathBuf>,
    env: Vec<(&'static str, String)>,
}

impl Step {
    fn new(program: &str, args: &[&str]) -> Self {
        Self { words: [program].iter().chain(args).map(|word| (*word).to_string()).collect(), cwd: None, env: Vec::new() }
    }

    fn at(mut self, dir: impl Into<PathBuf>) -> Self {
        self.cwd = Some(dir.into());
        self
    }

    fn command(&self) -> Command {
        let mut command = Command::new(&self.words[0]);
        command.args(&self.words[1..]).envs(self.env.iter().map(|(name, value)| (name, value)));
        if let Some(cwd) = &self.cwd {
            command.current_dir(cwd);
        }
        command
    }

    /// Вывод команды; `None` — она не удалась.
    fn capture(&self) -> Option<String> {
        let output = self.command().stdin(Stdio::null()).output().ok()?;
        output.status.success().then(|| String::from_utf8_lossy(&output.stdout).into_owned())
    }

    fn line(&self) -> String {
        let place = self.cwd.as_ref().map(|dir| format!("   (в {})", dir.display())).unwrap_or_default();
        self.words.join(" ") + &place
    }
}

/// Номера строгого тега `vX.Y.Z`; пререлизы не в счёт.
fn strict_tag(tag: &str) -> Option<[u64; 3]> {
    let parts: Vec<u64> = tag.strip_prefix('v')?.split('.').map(|part| part.parse().ok().filter(|_| part.bytes().all(|byte| byte.is_ascii_digit()))).collect::<Option<_>>()?;
    parts.try_into().ok()
}

/// Последний строгий тег из вывода `git ls-remote --tags --refs`.
fn latest_tag(listed: &str) -> Option<String> {
    let tags = listed.lines().filter_map(|line| line.split_whitespace().nth(1)).map(|name| name.strip_prefix("refs/tags/").unwrap_or(name));
    tags.filter_map(|tag| Some((strict_tag(tag)?, tag))).max_by_key(|(parts, _)| *parts).map(|(_, tag)| tag.to_string())
}

enum Plan {
    UpToDate(String),
    Steps(Vec<Step>),
}

/// Что сделать для обновления. Спрашивается только то, без чего план не составить: есть ли что
/// тянуть, `git pull` и `npm install` решат сами.
fn plan(install: &Install, wanted: Option<&str>) -> Result<Plan, Fault> {
    let refused = |message: String, hint: &str| Err(Fault::new(message).hint(hint));
    match install {
        Install::Managed { repo, r#ref, version, releases_dir, bin_dir } => {
            let target = match wanted {
                Some(wanted) => wanted.to_string(),
                None => {
                    let Some(listed) = Step::new("git", &["ls-remote", "--tags", "--refs", repo, "v*"]).capture() else {
                        return refused(format!("Не удалось получить список тегов {repo}"), "Проверьте сеть и доступ к репозиторию либо назовите ссылку явно: burnex update --ref <ссылка>");
                    };
                    match latest_tag(&listed) {
                        Some(tag) => tag,
                        None => return refused(format!("В {repo} нет тегов vX.Y.Z, обновляться не до чего"), "Назовите ссылку явно: burnex update --ref main"),
                    }
                }
            };
            // «Уже стоит» — только ровно этот тег: версия сборки ветки совпала бы с ним при другом коде.
            if strict_tag(r#ref).is_some() && *r#ref == target {
                return Ok(Plan::UpToDate(version.clone()));
            }
            // `install.sh` берётся из `current` по паспорту: `update` можно позвать и из клона, где он лежит в `scripts/`.
            let release = Path::new(releases_dir).join("current");
            let mut step = Step::new("bash", &[&release.join("install.sh").to_string_lossy(), "--repo", repo, "--ref", &target]).at(release);
            // Установка могла идти не в умолчаниях: без каталогов обновление поставило бы второй лаунчер.
            // Под прежними именами тоже: `install.sh` текущего релиза может знать только их.
            let home = Path::new(releases_dir).parent().unwrap_or(Path::new("/")).to_string_lossy().into_owned();
            step.env = vec![("BURNEX_HOME", home.clone()), ("STEPCAST_HOME", home)];
            if let Some(bin_dir) = bin_dir {
                step.env.extend([("BURNEX_BIN_DIR", bin_dir.clone()), ("STEPCAST_BIN_DIR", bin_dir.clone())]);
            }
            Ok(Plan::Steps(vec![step]))
        }
        Install::Checkout { dir } => {
            let step = |program: &str, args: &[&str]| Step::new(program, args).at(dir);
            let Some(status) = step("git", &["status", "--porcelain"]).capture() else {
                return refused(format!("git status в {dir} не удался"), "Каталог из паспорта должен быть git-деревом");
            };
            if !status.trim().is_empty() {
                return refused(format!("В {dir} есть незакоммиченные правки"), "Закоммитьте или отложите их: git pull поверх них упадёт посреди обновления");
            }
            let mut steps = match wanted {
                None => {
                    if step("git", &["symbolic-ref", "-q", "HEAD"]).capture().is_none() {
                        return refused(format!("HEAD в {dir} отцеплен (прежний --ref тегом или sha): git pull тянуть некуда"), "Назовите ссылку явно: burnex update --ref <ветка или тег>");
                    }
                    vec![step("git", &["pull", "--ff-only"])]
                }
                // Существующая ветка после checkout стоит на старом коммите: её догоняет pull. Тег и sha отцепляют HEAD.
                Some(wanted) => vec![step("git", &["fetch", "--tags"]), step("git", &["checkout", wanted]), step("sh", &["-c", "if git symbolic-ref -q HEAD >/dev/null; then git pull --ff-only; fi"])],
            };
            steps.extend([step("npm", &["ci"]), step("npm", &["run", "build"])]);
            let rust = Path::new(dir).join("rust");
            if rust.join("Cargo.toml").exists() {
                steps.push(Step::new("cargo", &["build", "--release", "-p", "burnex"]).at(rust));
            }
            Ok(Plan::Steps(steps))
        }
        Install::Npm { package } => Ok(Plan::Steps(vec![Step::new("npm", &["install", "-g", &format!("{package}@{}", wanted.unwrap_or("latest"))])])),
    }
}

/// Перенос `~/.stepcast` → `~/.burnex`; на прежнем месте — ссылка, через неё работает установленный релиз.
fn migrate_home(user_home: &Path) -> Result<()> {
    let (from, to) = (user_home.join(LEGACY_CABINET_DIR_NAME), user_home.join(CABINET_DIR_NAME));
    if to.exists() || !fs::symlink_metadata(&from).is_ok_and(|meta| meta.is_dir()) {
        return Ok(());
    }
    fs::rename(&from, &to)?;
    symlink(CABINET_DIR_NAME, &from)?;
    eprintln!("burnex: домашний каталог {} переименован в {}; на прежнем месте оставлена ссылка для установленного релиза", from.display(), to.display());
    Ok(())
}

/// Программа, которой поднимается обновлённый демон.
fn new_entry(install: &Install) -> std::io::Result<PathBuf> {
    match install {
        Install::Managed { releases_dir, .. } => Ok(Path::new(releases_dir).join("current/bin/burnex")),
        Install::Checkout { dir } => Some(Path::new(dir).join("rust/target/release/burnex")).filter(|entry| entry.exists()).map_or_else(std::env::current_exe, Ok),
        Install::Npm { .. } => std::env::current_exe(),
    }
}

/// Живой отсоединённый демон из `ui.pid`.
pub(crate) struct Daemon {
    file: PathBuf,
    pid: i32,
    started_at: Option<i64>,
    pub port: u16,
    /// Каталог проекта, в котором он поднят.
    cwd: Option<String>,
}

impl Daemon {
    /// Осиротевшая запись стирается и не считается.
    pub fn running(burnex_home: &Path) -> Option<Self> {
        let file = burnex_home.join("ui.pid");
        let record: Value = serde_json::from_str(&fs::read_to_string(&file).ok()?).ok()?;
        // Ноль и отрицательные номера обозначают группы процессов: сигнал по ним ушёл бы не демону.
        let pid = record["pid"].as_i64().and_then(|pid| i32::try_from(pid).ok()).filter(|pid| *pid > 0)?;
        let port = record["port"].as_u64().and_then(|port| u16::try_from(port).ok())?;
        let started_at = record["started_at"].as_str().and_then(parse_iso);
        // Номер, доставшийся после перезагрузки чужому процессу, демоном не считается.
        if !is_process_alive(pid, started_at) {
            fs::remove_file(&file).ok();
            return None;
        }
        Some(Self { file, pid, started_at, port, cwd: record["cwd"].as_str().map(str::to_string) })
    }
}

/// Перезапустить демон на новом коде: агент launchd, иначе отсоединённый из `ui.pid`, если он жив.
fn restart(install: &Install, user_home: &Path) -> Result<()> {
    // SAFETY: вызов без аргументов и без отказа.
    let target = format!("gui/{}/{AGENT_LABEL}", unsafe { libc::getuid() });
    if cfg!(target_os = "macos") && Step::new("launchctl", &["print", &target]).capture().is_some() {
        let output = Command::new("launchctl").args(["kickstart", "-k", &target]).stdin(Stdio::null()).output().context("не запущен launchctl")?;
        if !output.status.success() {
            let reason = String::from_utf8_lossy(&output.stderr).trim().to_string();
            let reason = if reason.is_empty() { format!("код возврата {}", output.status.code().unwrap_or(1)) } else { reason };
            return Err(Fault::new("Обновление прошло, но launchctl не перезапустил агент витрины").hint(reason).into());
        }
        println!("демон витрины перезапущен через launchd");
        let plist = fs::read_to_string(user_home.join("Library/LaunchAgents").join(format!("{AGENT_LABEL}.plist"))).unwrap_or_default();
        if matches!(install, Install::Managed { .. }) && !["/current/bin/burnex", "/current/dist/src/bin.js"].iter().any(|entry| plist.contains(entry)) {
            println!("агент смотрит в конкретный релиз, а не в current: burnex up --install закрепит путь");
        }
        return Ok(());
    }

    let Some(Daemon { file, pid, started_at, cwd, .. }) = Daemon::running(&home_root(user_home)) else { return Ok(()) };
    let Some(cwd) = cwd else {
        // Остановленный демон некуда было бы вернуть: каталога проекта в записи прежней версии нет.
        println!("демон витрины поднят прежней версией и работает на старом коде");
        println!("перезапустите витрину: burnex down && burnex up в каталоге проекта");
        return Ok(());
    };
    // SAFETY: номер процесса положителен; исчезнувший процесс — тот же исход.
    unsafe { libc::kill(pid, libc::SIGTERM) };
    fs::remove_file(&file).ok();
    let asked = Instant::now();
    while is_process_alive(pid, started_at) && asked.elapsed() < EXIT_WAIT {
        sleep(Duration::from_millis(100));
    }
    let mut up = Command::new(new_entry(install)?);
    up.arg("up").current_dir(&cwd);
    if !matches!(install, Install::Npm { .. }) {
        // Корень поставки новая программа находит сама: унаследованный указывал бы на прежний релиз.
        up.env_remove("BURNEX_NODE_BIN");
    }
    if !up.status().is_ok_and(|status| status.success()) {
        return Err(Fault::new("Обновление прошло, но витрина не поднялась заново").hint(format!("Поднимите её сами: burnex up в {cwd}")).into());
    }
    println!("демон витрины перезапущен в {cwd}");
    Ok(())
}

/// Отказ обновления: словами команды, но с кодом 1.
fn failed(error: anyhow::Error) -> Result<i32> {
    report(&error.downcast::<Fault>()?);
    Ok(FAILED)
}

/// Конфигурацию команда не читает: обновление — частый способ починить сломанную.
pub fn run(node_bin: Option<&Path>, args: &[String]) -> Result<i32> {
    let args = parse("update", args)?;
    let user_home = crate::checks::user_home();
    migrate_home(&user_home)?;
    // Дом перечитывается: перенос мог его сменить.
    let burnex_home = home_root(&user_home);
    let passport = burnex_home.join("install.json");
    let install = if passport.exists() {
        let install = Install::read(&fs::read_to_string(&passport)?, &passport)?;
        println!("способ установки: {} (паспорт {})", install.name(), passport.display());
        install
    } else {
        let (root, _) = crate::checks::supply(node_bin)?;
        let install = Install::infer(&root, &burnex_home.join("releases"))?;
        println!("способ установки: {} (выведен из пути {}, паспорта нет)", install.name(), root.display());
        install
    };

    let steps = match plan(&install, args.text("ref")) {
        Ok(Plan::Steps(steps)) => steps,
        Ok(Plan::UpToDate(version)) => {
            println!("уже установлена версия {version}, обновлять нечего");
            return Ok(0);
        }
        Err(fault) => return failed(fault.into()),
    };
    for step in steps {
        println!("$ {}", step.line());
        let code = step.command().status().ok().and_then(|status| status.code()).unwrap_or(1);
        if code != 0 {
            println!("команда завершилась с кодом {code}, обновление прервано, витрина не тронута");
            return Ok(FAILED);
        }
    }
    println!("движок обновлён");
    if args.on("no-restart") {
        return Ok(0);
    }
    restart(&install, &user_home).map_or_else(failed, |()| Ok(0))
}
