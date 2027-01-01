//! Команды `lint`, `config` и `schema`: их исполняет Rust. Вызов, которого эта
//! часть не умеет, уходит движку на Node: незнакомый флаг, пайплайн по адресу
//! пакета, `config --pipeline`, проект с плагинами (их вклады знает только
//! загрузчик плагинов движка), конфигурация, которая не разрешилась.

use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::Result;
use burnex_base::units::{format_columns, format_duration, format_money, format_tokens, js_number};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use burnex_document::config::merge::{Source, describe_source};
use burnex_document::config::resolve::{ResolveOptions, Resolved, cabinet_dir, has_foreign_plugins, has_plugins, resolve_config};
use burnex_document::expand::{ExpandOptions, expand_pipeline};
use burnex_document::model::ExpandedPipeline;
use burnex_document::lint::{Diagnostic, LintOptions, Severity, adapters, has_errors, lint_pipeline, published_schemas};
use indexmap::IndexMap;
use serde_json::{Map, Value};

const CONFIG_ERROR: i32 = 2;

/// Разобранный вызов.
pub enum Call {
    Lint { target: Option<String>, inputs: Map<String, Value> },
    /// Прогон исполнителем на Rust. `strict` — исполнитель назван явно (`BURNEX_EXECUTOR=rust`):
    /// пайплайн, который он не умеет, получает отказ. Без него такой пайплайн исполняет движок.
    /// `dry_run` — только проверка, `quiet` — без строк хода прогона.
    Run { target: Option<String>, inputs: Map<String, Value>, env: IndexMap<String, String>, agent: Option<String>, strict: bool, dry_run: bool, quiet: bool },
    /// Возобновление прогона, который вёл исполнитель на Rust: прогон Node возобновляет Node.
    Resume { run: Option<String>, inputs: Map<String, Value>, from: Option<String>, dry_run: bool },
    /// `pipeline` — раскрыть пайплайн и показать агента, модель и effort каждого шага.
    Config { flags: Vec<(String, Value)>, pipeline: Option<String> },
    Schema { out: Option<String> },
}

/// Вызов, если Rust умеет исполнить его целиком; иначе `None`.
pub fn parse(command: &str, args: &[String]) -> Option<Call> {
    let mut positional = Vec::new();
    let mut inputs = Map::new();
    let mut env = IndexMap::new();
    let mut agent = None;
    let mut flags = Vec::new();
    let mut out = None;
    let mut pipeline = None;
    let (mut from, mut dry_run, mut quiet) = (None, false, false);
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        let (name, inline) = match arg.strip_prefix("--").map(|flag| flag.split_once('=')) {
            Some(Some((name, value))) => (name, Some(value.to_string())),
            Some(None) => (&arg[2..], None),
            None if arg.starts_with('-') => return None,
            None => {
                positional.push(arg.clone());
                continue;
            }
        };
        let mut value = || inline.clone().or_else(|| rest.next().cloned());
        match (command, name) {
            ("resume", "from") => from = Some(value()?),
            ("resume" | "run", "dry-run") if inline.is_none() => dry_run = true,
            ("run", "quiet") if inline.is_none() => quiet = true,
            ("lint" | "run", "input") | ("resume", "set") => {
                let pair = value()?;
                let (key, text) = pair.split_once('=')?;
                inputs.insert(key.to_string(), Value::String(text.to_string()));
            }
            ("run", "agent") => agent = Some(value()?),
            ("run", "env") => {
                let pair = value()?;
                let (key, text) = pair.split_once('=')?;
                env.insert(key.to_string(), text.to_string());
            }
            ("config", "model" | "agent") => flags.push((format!("defaults.{name}"), Value::String(value()?))),
            // Адрес `burnex:имя` и `пакет:имя` разрешает движок.
            ("config", "pipeline") => {
                let target = value()?;
                if target.contains(':') && !target.contains('/') {
                    return None;
                }
                pipeline = Some(target);
            }
            ("schema", "out") => out = Some(value()?),
            _ => return None,
        }
    }
    let mut positional = positional.into_iter();
    let call = match command {
        // Адрес `пакет:имя` и `burnex:имя` разрешает движок.
        "lint" | "run" => {
            // Исполнитель по умолчанию — Rust; `BURNEX_EXECUTOR=node` оставляет прогон движку.
            if command == "run" && std::env::var("BURNEX_EXECUTOR").as_deref() == Ok("node") {
                return None;
            }
            let target = positional.next();
            if target.as_ref().is_some_and(|target| target.contains(':') && !target.contains('/')) {
                return None;
            }
            if command == "run" { Call::Run { target, inputs, env, agent, strict: std::env::var("BURNEX_EXECUTOR").as_deref() == Ok("rust"), dry_run, quiet } } else { Call::Lint { target, inputs } }
        }
        "resume" => Call::Resume { run: positional.next(), inputs, from, dry_run },
        "config" => Call::Config { flags, pipeline },
        "schema" => Call::Schema { out },
        _ => return None,
    };
    positional.next().is_none().then_some(call)
}

fn format_diagnostic(diagnostic: &Diagnostic) -> Vec<String> {
    let label = if diagnostic.severity == Severity::Error { "ошибка" } else { "предупреждение" };
    let mut lines = vec![format!("{label}: {}", diagnostic.message)];
    let location: Vec<&str> = [&diagnostic.file, &diagnostic.at].into_iter().flatten().map(String::as_str).collect();
    if !location.is_empty() {
        lines.push(format!("  где: {}", location.join(": ")));
    }
    if let Some(hint) = &diagnostic.hint {
        lines.push(format!("  {hint}"));
    }
    lines
}

/// Корень поставки движка: каталог с `package.json` над его `bin.js`.
pub(crate) fn engine_root(node_bin: Option<&Path>) -> Option<PathBuf> {
    node_bin?.canonicalize().ok()?.ancestors().find(|dir| dir.join("package.json").is_file()).map(Path::to_path_buf)
}

fn default_target(cwd: &Path) -> String {
    if !cwd.join("burnex.yml").exists() && cwd.join("stepcast.yml").exists() { "stepcast.yml" } else { "burnex.yml" }.to_string()
}

fn print(diagnostic: &Diagnostic) {
    format_diagnostic(diagnostic).iter().for_each(|line| println!("{line}"));
}

/// Где исполняется команда: конфигурация, каталог вызова, дом пользователя, корень поставки.
struct Place<'a> {
    resolved: &'a Resolved,
    cwd: &'a Path,
    user_home: &'a Path,
    engine: &'a Path,
}

/// Раскрыть пайплайн и проверить его; отказ раскрытия уже напечатан.
fn expand_and_lint(place: &Place, target: &str, inputs: &Map<String, Value>) -> Option<(ExpandedPipeline, Vec<Diagnostic>)> {
    let Place { resolved, cwd, user_home, engine } = *place;
    let base = cwd.to_string_lossy();
    let expanded = match expand_pipeline(&ExpandOptions {
        pipeline_path: &burnex_document::paths::resolve(&base, target),
        config: &resolved.config,
        inputs,
        engine_root: &engine.to_string_lossy(),
        home: &user_home.to_string_lossy(),
        project_root: None,
    }) {
        Ok(expanded) => expanded,
        Err(fault) => {
            print(&Diagnostic { severity: Severity::Error, message: fault.message, file: fault.file, at: fault.at, hint: fault.hint });
            return None;
        }
    };
    let diagnostics = lint_pipeline(&expanded, &LintOptions { config: &resolved.config, cwd: Some(&base), adapters: &adapters(resolved) });
    Some((expanded, diagnostics))
}

/// Прогон исполнителем на Rust: проверки те же, что перед прогоном у движка.
fn run_pipeline(place: &Place, burnex_home: &Path, node_bin: &Path, target: Option<String>, (inputs, env, agent): (&Map<String, Value>, IndexMap<String, String>, Option<String>), (strict, dry_run, quiet): (bool, bool, bool), chain: &mut Chain) -> Result<Option<i32>> {
    let target = target.unwrap_or_else(|| default_target(place.cwd));
    let Some((expanded, diagnostics)) = expand_and_lint(place, &target, inputs) else { return Ok(Some(CONFIG_ERROR)) };
    // Схему, которую проверяет только движок, он проверяет и в пробном запуске.
    if !strict && burnex_document::uses::foreign_schema(&expanded.pipeline).is_some() {
        return Ok(None);
    }
    // Неумение решается до первой напечатанной строки: такой прогон целиком ведёт движок.
    // Пробный запуск — только проверка, её исполнитель заканчивает при любом пайплайне.
    // Прогон Rust возобновляет только Rust: по умолчанию он берёт лишь то, что сумеет и возобновить.
    if !strict && !dry_run && burnex_engine::resume::unsupported(&expanded, &place.resolved.config).is_some() {
        return Ok(None);
    }
    // Строгий режим отвечает за исполнителя и в пробном запуске: неумение — отказ.
    if strict && let Some(what) = burnex_engine::unsupported(&expanded, &place.resolved.config) {
        return Ok(Some(refuse(format!("Исполнитель на Rust пока не умеет: {what}"), Some("Запустите прогон без BURNEX_EXECUTOR=rust".to_string()))));
    }
    // До записи прогона и при пробном запуске: отказ не оставляет после себя каталога журнала.
    if let Err((message, hint)) = check_env_overrides(&env, &expanded.pipeline.env) {
        return Ok(Some(refuse(message, hint)));
    }
    diagnostics.iter().for_each(print);
    if has_errors(&diagnostics) {
        return Ok(Some(CONFIG_ERROR));
    }
    if dry_run {
        if strict && let Some(what) = burnex_engine::resume::unsupported(&expanded, &place.resolved.config) {
            println!("предупреждение: возобновить такой прогон исполнитель на Rust не сможет: {what}");
        }
        println!("ok: {target} — проверка пройдена, прогон не запускался");
        return Ok(Some(0));
    }
    launch(place, burnex_home, node_bin, &expanded, None, (env, agent), quiet, chain).map(Some)
}

/// Переопределить на прогон можно только переменную, объявленную в верхнеуровневом `env` пайплайна.
fn check_env_overrides(overrides: &IndexMap<String, String>, declared: &IndexMap<String, String>) -> std::result::Result<(), (String, Option<String>)> {
    for (key, value) in overrides {
        if !declared.contains_key(key) {
            let names = declared.keys().map(String::as_str).collect::<Vec<_>>().join(", ");
            return Err((format!("Переменная {key} не объявлена в верхнеуровневом env: пайплайна"), Some(format!("Переопределить можно только объявленные: {}", if names.is_empty() { "их нет" } else { &names }))));
        }
        if value.contains(['\n', '\r']) {
            return Err((format!("Значение переменной {key} должно умещаться в одну строку"), None));
        }
    }
    Ok(())
}

fn runs_root(resolved: &Resolved, burnex_home: &Path) -> Result<PathBuf> {
    if resolved.merged.provenance.get("runs.root") == Some(&Source::Builtin) { Ok(burnex_home.join("runs")) } else { Ok(resolved.runs_root()?) }
}

fn refuse_at(fault: burnex_base::Fault) -> i32 {
    print(&Diagnostic { severity: Severity::Error, message: fault.message, file: fault.file, at: fault.at, hint: fault.hint });
    CONFIG_ERROR
}

fn refuse(message: String, hint: Option<String>) -> i32 {
    print(&Diagnostic { severity: Severity::Error, message, file: None, at: None, hint });
    CONFIG_ERROR
}

/// Возобновление прогона исполнителем на Rust. `None` — прогон вёл Node, он его и возобновляет.
fn resume_pipeline(place: &Place, burnex_home: &Path, node_bin: &Path, run: Option<&str>, call: (&Map<String, Value>, Option<&str>, bool), chain: &mut Chain) -> Result<Option<i32>> {
    use burnex_engine::resume::{Refusal, Source as Run, plan, unsupported};
    let Place { resolved, cwd, engine, .. } = *place;
    let (overrides, from, dry_run) = call;
    let Ok(paths) = burnex_journal::resolve_run(&runs_root(resolved, burnex_home)?, &burnex_journal::find_project_root(cwd), run) else { return Ok(None) };
    let Ok(source) = Run::read(&paths.dir) else { return Ok(None) };
    if !source.led_by_rust() {
        return Ok(None);
    }
    // Входы — те, с которыми шёл прошлый прогон; `--set` их переопределяет.
    let mut inputs: Map<String, Value> = source.manifest["inputs"].as_object().into_iter().flatten().map(|(name, value)| (name.clone(), Value::String(value.as_str().map_or_else(|| value.to_string(), str::to_string)))).collect();
    inputs.extend(overrides.clone());
    let Some((expanded, diagnostics)) = expand_and_lint(place, source.manifest["pipeline_file"].as_str().unwrap_or_default(), &inputs) else { return Ok(Some(CONFIG_ERROR)) };
    if let Some(what) = unsupported(&expanded, &resolved.config) {
        return Ok(Some(refuse(format!("Исполнитель на Rust пока не умеет: {what}"), Some("Прогон этого исполнителя другой не возобновляет: запустите пайплайн заново".to_string()))));
    }
    let plan = match plan(&expanded, &resolved.config, &source, cwd, from, &engine.to_string_lossy()) {
        Ok(plan) => plan,
        Err(error) => {
            let refusal = error.downcast::<Refusal>()?;
            return Ok(Some(refuse(refusal.message, refusal.hint)));
        }
    };
    // Возобновление идёт по нынешним файлам: на ошибках проверки оно отказывает, как `run`.
    // Предупреждения человек видел при запуске.
    diagnostics.iter().filter(|diagnostic| diagnostic.severity == Severity::Error).for_each(print);
    if has_errors(&diagnostics) {
        return Ok(Some(CONFIG_ERROR));
    }
    plan.describe().iter().for_each(|line| println!("{line}"));
    if dry_run {
        println!("пробный запуск: ничего не исполнено, прогон не создан");
        return Ok(Some(0));
    }
    // Переопределения `env` — те, с которыми шёл исходный прогон.
    let env: IndexMap<String, String> = source.manifest["env_overrides"].as_object().into_iter().flatten().filter_map(|(name, value)| Some((name.clone(), value.as_str()?.to_string()))).collect();
    if let Err((message, hint)) = check_env_overrides(&env, &expanded.pipeline.env) {
        return Ok(Some(refuse(message, hint)));
    }
    let agent = source.manifest["agent_override"].as_str().map(str::to_string);
    launch(place, burnex_home, node_bin, &expanded, Some(&plan), (env, agent), false, chain).map(Some)
}

/// Цепочка прогонов одной команды: решение `restart` просит следующий.
#[derive(Default)]
struct Chain {
    /// Просьба остановиться — одна на всю цепочку. Первый SIGINT или SIGTERM просит, второй обрывает процесс, как обычно.
    cancel: Option<Arc<AtomicBool>>,
    /// Каталог прогона, который решено перезапустить, и шаг, с которого.
    restart: Option<(PathBuf, String)>,
}

impl Chain {
    fn cancel(&mut self) -> Result<Arc<AtomicBool>> {
        if let Some(cancel) = &self.cancel {
            return Ok(Arc::clone(cancel));
        }
        let cancel = Arc::new(AtomicBool::new(false));
        for signal in [signal_hook::consts::SIGINT, signal_hook::consts::SIGTERM] {
            signal_hook::flag::register_conditional_default(signal, Arc::clone(&cancel))?;
            signal_hook::flag::register(signal, Arc::clone(&cancel))?;
        }
        self.cancel = Some(Arc::clone(&cancel));
        Ok(cancel)
    }

    /// Следующий прогон цепочки. Просьбу остановиться поднял сам перезапуск: она исполнена и снимается.
    fn next(&mut self) -> Option<(PathBuf, String)> {
        let next = self.restart.take()?;
        if let Some(cancel) = &self.cancel {
            cancel.store(false, std::sync::atomic::Ordering::SeqCst);
        }
        Some(next)
    }
}

/// Запустить прогон раскрытого пайплайна.
#[allow(clippy::too_many_arguments)]
fn launch(place: &Place, burnex_home: &Path, node_bin: &Path, expanded: &ExpandedPipeline, resume: Option<&burnex_engine::resume::Plan>, (env_overrides, agent_override): (IndexMap<String, String>, Option<String>), quiet: bool, chain: &mut Chain) -> Result<i32> {
    let Place { resolved, cwd, .. } = *place;
    let runs_root = runs_root(resolved, burnex_home)?;
    let cancel = chain.cancel()?;
    // Запись манифеста о встроенном плагине бэкенда: имя, версия и модуль в поставке движка.
    let modules = node_bin.canonicalize().ok().and_then(|bin| bin.parent().map(|dir| dir.join("parts/backends"))).unwrap_or_default();
    let plugins = resolved.shipped_plugins.iter().filter_map(|module| module.rsplit('/').next()).map(|name| serde_json::json!({ "name": name, "version": "0.1.0", "source": modules.join(name).join("index.js").to_string_lossy() })).collect();
    let outcome = burnex_engine::run_pipeline(burnex_engine::RunOptions {
        expanded,
        resume,
        config: &resolved.config,
        project_root: &burnex_journal::find_project_root(cwd),
        cwd,
        engine_root: &place.engine.to_string_lossy(),
        plugins,
        adapters: &adapters(resolved),
        runs_root: &runs_root,
        bin_path: &node_bin.to_string_lossy(),
        base_env: std::env::vars_os().filter_map(|(name, value)| Some((name.into_string().ok()?, value.into_string().ok()?))).filter(|(name, _)| name != "BURNEX_EXECUTOR").collect(),
        feed: !quiet && resume.is_none(),
        // Закрытый вывод прогону не помеха: его результат — журнал.
        progress: Box::new(|line| drop(writeln!(std::io::stdout(), "{line}"))),
        cancel: &cancel,
        env_overrides,
        agent_override,
        finished: Box::new(|outcome| crate::parts::run_finished(cwd, outcome)),
    });
    // Секрет или учётные данные не разрешены: прогон не начался, отказ — диагностика конфигурации.
    match outcome {
        Err(error) if error.is::<burnex_engine::SecretRefusal>() => {
            let refusal = error.downcast::<burnex_engine::SecretRefusal>()?;
            print(&Diagnostic { severity: Severity::Error, message: refusal.message, file: None, at: Some(refusal.at), hint: refusal.hint });
            Ok(CONFIG_ERROR)
        }
        // Предстартовый отказ — диагностика с местом и кодом ошибки конфигурации, как у проверки пайплайна.
        Err(error) => error.downcast::<burnex_base::Fault>().map(refuse_at),
        Ok(finished) => {
            chain.restart = finished.restart;
            Ok(finished.exit_code)
        }
    }
}

/// `None` — схему пайплайна проверит только движок.
fn lint(place: &Place, target: Option<String>, inputs: &Map<String, Value>) -> Option<i32> {
    let cwd = place.cwd;
    let legacy = !cwd.join(".burnex").exists() && cwd.join(".stepcast").exists();
    let target = target.unwrap_or_else(|| default_target(cwd));
    let Some((expanded, mut diagnostics)) = expand_and_lint(place, &target, inputs) else { return Some(CONFIG_ERROR) };
    if burnex_document::uses::foreign_schema(&expanded.pipeline).is_some() {
        return None;
    }
    if legacy {
        diagnostics.push(Diagnostic {
            severity: Severity::Warning,
            message: "кабинет проекта называется .stepcast/ — прежним именем; читается последний выпуск".to_string(),
            file: Some(cwd.join(".stepcast").to_string_lossy().into_owned()),
            at: None,
            hint: Some("Переименуйте каталог: git mv .stepcast .burnex".to_string()),
        });
    }
    diagnostics.iter().for_each(print);
    let errors = diagnostics.iter().filter(|diagnostic| diagnostic.severity == Severity::Error).count();
    let warnings = diagnostics.len() - errors;
    if has_errors(&diagnostics) {
        println!("{target}: ошибок {errors}, предупреждений {warnings}");
        return Some(CONFIG_ERROR);
    }
    println!("{}", if warnings == 0 { format!("ok: {target}") } else { format!("ok: {target} (предупреждений {warnings})") });
    Some(0)
}

/// Значение так, как его печатает `String(value)` в JavaScript.
fn js_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Number(number) => js_number(number.as_f64().unwrap_or(f64::NAN)),
        Value::Array(items) => items.iter().map(js_text).collect::<Vec<_>>().join(","),
        Value::Object(_) => "[object Object]".to_string(),
        Value::Null => "null".to_string(),
        Value::Bool(flag) => flag.to_string(),
    }
}

fn describe_nested_repo(item: &Value) -> String {
    let Some(raw) = item.as_object() else { return js_text(item) };
    let word = |value: Option<&Value>| value.and_then(Value::as_str).map(str::to_string);
    let spec = raw.get("spec");
    let parts: Vec<String> = [("check", word(raw.get("check"))), ("spec.dir", word(spec.and_then(|spec| spec.get("dir")))), ("spec.rules", word(spec.and_then(|spec| spec.get("rules")))), ("spec.tool", word(spec.and_then(|spec| spec.get("tool")))), ("spec.check", word(spec.and_then(|spec| spec.get("check"))))]
        .into_iter()
        .filter_map(|(name, value)| Some(format!("{name}: {}", value?)))
        .collect();
    let dir = word(raw.get("dir")).unwrap_or_else(|| "?".to_string());
    if parts.is_empty() { dir } else { format!("{dir} ({})", parts.join(", ")) }
}

fn render_value(path: &str, value: Option<&Value>) -> String {
    let Some(value) = value else { return "undefined".to_string() };
    if let Some(number) = value.as_f64() {
        // Перечни ключей — те же, что у отчёта прежнего движка.
        match path {
            "limits.tokens" | "context.inline_threshold" | "context.max_tokens" | "context.note_max_tokens" => return format_tokens(number),
            "runs.keep" | "defaults.step_timeout" | "defaults.stall_timeout" | "defaults.max_wait" | "limits.wallclock" => return format_duration(number),
            "limits.cost" => return format_money(number),
            _ => {}
        }
    }
    if let Some(items) = value.as_array() {
        let joined = |separator: &str| items.iter().map(js_text).collect::<Vec<_>>().join(separator);
        return match path {
            "project.tools" | "project.edit_paths" => joined(", "),
            "project.nested_repos" => items.iter().map(describe_nested_repo).collect::<Vec<_>>().join(", "),
            _ if path.starts_with("runners.") => joined(if path.ends_with(".command") { " " } else { ", " }),
            _ => format!("{} шаблонов", items.len()),
        };
    }
    js_text(value)
}

/// Действующая конфигурация: ключ, значение, источник.
pub fn config_report(resolved: &Resolved) -> Vec<String> {
    let merged = &resolved.merged;
    let mut paths: Vec<&String> = merged.provenance.keys().collect();
    paths.sort();
    let rows: Vec<Vec<String>> = paths
        .into_iter()
        .map(|path| match merged.deny_contributions.get(path) {
            Some(contributions) => {
                let breakdown: Vec<String> = contributions.iter().map(|item| format!("{} ({})", describe_source(&item.source), item.patterns.len())).collect();
                let total: usize = contributions.iter().map(|item| item.patterns.len()).sum();
                vec![path.clone(), format!("{total} шаблонов"), breakdown.join(" + ")]
            }
            None => vec![path.clone(), render_value(path, merged.values.get(path)), merged.provenance.get(path).map(describe_source).unwrap_or_default()],
        })
        .collect();
    format_columns(&rows)
}

fn schema(cwd: &Path, out: Option<String>) -> Result<i32> {
    let dir = match out {
        Some(out) => PathBuf::from(burnex_document::paths::resolve(&cwd.to_string_lossy(), &out)),
        None => cabinet_dir(cwd).join("schema"),
    };
    std::fs::create_dir_all(&dir)?;
    for name in ["pipeline", "job"] {
        let path = dir.join(format!("{name}.schema.json"));
        std::fs::write(&path, format!("{}\n", serde_json::to_string_pretty(&published_schemas()[name])?))?;
        println!("записано: {}", path.display());
    }
    println!("плагинных предикатов и видов шага нет: схема совпадает с поставляемой пакетом");
    Ok(0)
}

/// Исполнить вызов. `None` — команду ведёт движок.
pub fn run(burnex_home: &Path, node_bin: Option<&Path>, call: Call) -> Result<Option<i32>> {
    let cwd = std::env::current_dir()?;
    let user_home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
    // `--agent` — слой флага над `defaults.agent`, тот же, что у `burnex config --agent`;
    // `--agent default` — сам встроенный профиль, слою флага нечего добавить.
    let agent_layer = |agent: Option<&str>| -> Vec<(String, Value)> { agent.filter(|agent| *agent != "default").map(|agent| ("defaults.agent".to_string(), Value::String(agent.to_string()))).into_iter().collect() };
    let resolve = |flags: Vec<(String, Value)>| resolve_config(&ResolveOptions { cwd: cwd.clone(), home: user_home.clone(), global_path: Some(burnex_home.join("config.yml")), flags, ..ResolveOptions::default() });
    let flags = match &call {
        Call::Config { flags, .. } => flags.clone(),
        Call::Run { agent, .. } => agent_layer(agent.as_deref()),
        _ => Vec::new(),
    };
    let Ok(mut resolved) = resolve(flags) else { return Ok(None) };
    // Возобновление идёт с агентом исходного прогона: собственного флага у `resume` нет.
    if let Call::Resume { run, .. } = &call {
        let source = runs_root(&resolved, burnex_home).ok().and_then(|root| burnex_journal::resolve_run(&root, &burnex_journal::find_project_root(&cwd), run.as_deref()).ok()).and_then(|paths| burnex_engine::resume::Source::read(&paths.dir).ok());
        if let Some(agent) = source.as_ref().and_then(|source| source.manifest["agent_override"].as_str()) {
            let Ok(again) = resolve(agent_layer(Some(agent))) else { return Ok(None) };
            resolved = again;
        }
    }
    // Неизвестное имя — отказ до каталога прогона, а не на первом шаге агента.
    if let Call::Run { agent: Some(agent), .. } = &call
        && agent != "default"
        && !resolved.config.backends.contains_key(agent)
        && !resolved.config.agents.contains_key(agent)
        && !has_foreign_plugins(&resolved, &cwd)
    {
        let mut profiles: Vec<&str> = resolved.config.agents.keys().map(String::as_str).collect();
        profiles.sort_unstable();
        let mut backends: Vec<&str> = resolved.config.backends.keys().map(String::as_str).collect();
        backends.sort_unstable();
        let names = std::iter::once("default").chain(profiles).collect::<Vec<_>>().join(", ");
        return Ok(Some(refuse(format!("Неизвестный агент {agent}: --agent принимает имя профиля или бэкенда"), Some(format!("Профили: {names}. Бэкенды: {}", backends.join(", "))))));
    }
    // Встроенные бэкенды исполнитель ведёт сам; остальные команды с любыми плагинами остаются у движка.
    let executes = matches!(call, Call::Run { .. } | Call::Resume { .. });
    if if executes { has_foreign_plugins(&resolved, &cwd) } else { has_plugins(&resolved, &cwd) } {
        return Ok(None);
    }
    let mut chain = Chain::default();
    let done = match call {
        Call::Lint { target, inputs } => {
            let Some(engine) = engine_root(node_bin) else { return Ok(None) };
            Ok(lint(&Place { resolved: &resolved, cwd: &cwd, user_home: &user_home, engine: &engine }, target, &inputs))
        }
        Call::Run { target, inputs, env, agent, strict, dry_run, quiet } => {
            let (Some(engine), Some(node_bin)) = (engine_root(node_bin), node_bin) else {
                anyhow::ensure!(!strict, "исполнителю на Rust нужен корень поставки: задайте BURNEX_NODE_BIN");
                return Ok(None);
            };
            run_pipeline(&Place { resolved: &resolved, cwd: &cwd, user_home: &user_home, engine: &engine }, burnex_home, node_bin, target, (&inputs, env.clone(), agent.clone()), (strict, dry_run, quiet), &mut chain)
        }
        Call::Resume { run, inputs, from, dry_run } => {
            let (Some(engine), Some(node_bin)) = (engine_root(node_bin), node_bin) else { return Ok(None) };
            resume_pipeline(&Place { resolved: &resolved, cwd: &cwd, user_home: &user_home, engine: &engine }, burnex_home, node_bin, run.as_deref(), (&inputs, from.as_deref(), dry_run), &mut chain)
        }
        Call::Config { pipeline, .. } => {
            let Some(target) = pipeline else {
                config_report(&resolved).iter().for_each(|line| println!("{line}"));
                return Ok(Some(0));
            };
            let Some(engine_root) = engine_root(node_bin) else { return Ok(None) };
            config_report(&resolved).iter().for_each(|line| println!("{line}"));
            let place = burnex_project::Place { burnex_home: burnex_home.to_path_buf(), user_home: user_home.clone(), engine_root };
            match burnex_project::config_agents::agents_report(&place, &resolved, &cwd, &target) {
                Ok(lines) => lines.iter().for_each(|line| println!("{line}")),
                Err(fault) => return Ok(Some(refuse_at(fault))),
            }
            Ok(Some(0))
        }
        Call::Schema { out } => schema(&cwd, out).map(Some),
    };
    let Ok(Some(mut code)) = done else { return done };
    // Решение человека перезапустило прогон: возобновляется он тут же, с агентом своего манифеста и без ленты хода.
    while let Some((run_dir, from)) = chain.next() {
        let (Some(engine), Some(node_bin)) = (engine_root(node_bin), node_bin) else { break };
        if let Some(agent) = burnex_engine::resume::Source::read(&run_dir)?.manifest["agent_override"].as_str() {
            resolved = resolve(agent_layer(Some(agent))).map_err(|fault| anyhow::anyhow!(fault.message))?;
        }
        let place = Place { resolved: &resolved, cwd: &cwd, user_home: &user_home, engine: &engine };
        let run = run_dir.file_name().unwrap_or_default().to_string_lossy();
        code = resume_pipeline(&place, burnex_home, node_bin, Some(&run), (&Map::new(), Some(&from), false), &mut chain)?.unwrap_or(CONFIG_ERROR);
    }
    Ok(Some(code))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(args: &[&str]) -> Vec<String> {
        args.iter().map(|arg| arg.to_string()).collect()
    }

    #[test]
    fn rust_takes_only_the_calls_it_can_finish() {
        assert!(matches!(parse("lint", &words(&[])), Some(Call::Lint { target: None, .. })));
        assert!(matches!(parse("lint", &words(&["a.yml", "--input", "who=все", "--input=n=1"])), Some(Call::Lint { target: Some(_), inputs }) if inputs.len() == 2));
        assert!(matches!(parse("lint", &words(&["./dir:x/a.yml"])), Some(Call::Lint { .. })));
        assert!(matches!(parse("config", &words(&["--model", "opus"])), Some(Call::Config { flags, pipeline: None }) if flags[0].0 == "defaults.model"));
        assert!(matches!(parse("config", &words(&["--pipeline", "a.yml"])), Some(Call::Config { pipeline: Some(_), .. })));
        assert!(matches!(parse("schema", &words(&["--out=dir"])), Some(Call::Schema { out: Some(_) })));
        // Прогон по умолчанию берёт исполнитель на Rust.
        assert!(matches!(parse("run", &words(&["a.yml"])), Some(Call::Run { target: Some(_), .. })));
        // Адрес пакета, раскрытие пайплайна в отчёте, справка и лишние слова — движку.
        for (command, args) in [("lint", vec!["burnex:feature"]), ("lint", vec!["a.yml", "b.yml"]), ("lint", vec!["--help"]), ("lint", vec!["--input", "без-знака"]), ("config", vec!["--pipeline", "burnex:feature"]), ("schema", vec!["лишнее"]), ("run", vec!["burnex:feature"]), ("run", vec!["--help"]), ("status", vec![])] {
            assert!(parse(command, &words(&args)).is_none(), "{command} {args:?}");
        }
    }
}
