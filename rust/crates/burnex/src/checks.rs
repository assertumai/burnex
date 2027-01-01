//! Команды `lint`, `run`, `resume`, `config` и `schema`. Движку на Node остаются проект с
//! чужими плагинами на JS, прогон, который Node и начал, и явный `BURNEX_EXECUTOR=node`.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use anyhow::{Context, Result};
use burnex_base::Fault;
use burnex_base::cli::CONFIG_ERROR;
use burnex_base::units::{format_columns, format_duration, format_money, format_tokens, js_number};
use burnex_document::config::merge::{DenyContribution, Source, describe_source};
use burnex_document::config::resolve::{ResolveOptions, Resolved, cabinet_dir, has_foreign_plugins, resolve_config};
use burnex_document::cron::{ScheduleEntry, check_schedule_entry};
use burnex_document::expand::{ExpandOptions, expand_pipeline};
use burnex_document::model::{ExpandedPipeline, Pipeline};
use burnex_document::target::{PipelineTarget, TargetPlace, resolve_pipeline_target};
use burnex_journal::find_project_root;
use burnex_document::lint::{Diagnostic, LintOptions, Severity, adapters, has_errors, lint_pipeline, published_schemas};
use indexmap::IndexMap;
use serde_json::{Map, Value};

/// Разобранный вызов.
enum Call {
    Lint { target: Option<String>, inputs: Map<String, Value> },
    /// Прогон исполнителем на Rust. `strict` — исполнитель назван явно (`BURNEX_EXECUTOR=rust`):
    /// пайплайн, который он не умеет, получает отказ. Без него такой пайплайн исполняет движок.
    Run(RunCall),
    /// Возобновление прогона, который вёл исполнитель на Rust: прогон Node возобновляет Node.
    Resume { run: Option<String>, inputs: Map<String, Value>, from: Option<String>, dry_run: bool },
    /// `pipeline` — раскрыть пайплайн и показать агента, модель и effort каждого шага.
    Config { flags: Vec<(String, Value)>, pipeline: Option<String> },
    Context(crate::context::Wanted),
    Schema { out: Option<String> },
}

struct RunCall {
    target: Option<String>,
    inputs: Map<String, Value>,
    env: IndexMap<String, String>,
    agent: Option<String>,
    strict: bool,
    /// Только проверка.
    dry_run: bool,
    /// Без строк хода прогона.
    quiet: bool,
    /// Действия шагов с `external: true` записать, не совершая.
    shadow: bool,
    schedule: ScheduleFlags,
}

/// Флаги запуска по расписанию.
struct ScheduleFlags {
    moment: Option<String>,
    entry: Option<String>,
    catchup: bool,
}

fn parse(command: &str, args: &[String]) -> std::result::Result<Call, Fault> {
    let args = burnex_base::cli::parse(command, args)?;
    let text = |flag: &str| args.text(flag).map(str::to_string);
    let inputs = |flag: &str| args.pairs(flag).iter().map(|(key, value)| (key.clone(), Value::String(value.clone()))).collect();
    let first = args.positional(0).map(str::to_string);
    Ok(match command {
        "lint" => Call::Lint { target: first, inputs: inputs("input") },
        "run" => Call::Run(RunCall {
            target: first,
            inputs: inputs("input"),
            env: args.pairs("env").iter().cloned().collect(),
            agent: text("agent"),
            strict: std::env::var("BURNEX_EXECUTOR").as_deref() == Ok("rust"),
            dry_run: args.on("dry-run"),
            quiet: args.on("quiet"),
            shadow: args.on("shadow"),
            schedule: ScheduleFlags { moment: text("scheduled"), entry: text("schedule-entry"), catchup: args.on("catchup") },
        }),
        "resume" => Call::Resume { run: first, inputs: inputs("set"), from: text("from"), dry_run: args.on("dry-run") },
        "config" => Call::Config { flags: ["model", "agent"].into_iter().filter_map(|flag| Some((format!("defaults.{flag}"), Value::String(text(flag)?)))).collect(), pipeline: text("pipeline") },
        "context" => Call::Context(crate::context::Wanted { target: first, job: text("job"), step: text("step"), inputs: inputs("input") }),
        _ => Call::Schema { out: text("out") },
    })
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

/// Имя пайплайна, когда команда его не назвала.
pub(crate) fn default_target(cwd: &Path) -> String {
    if !cwd.join("burnex.yml").exists() && cwd.join("stepcast.yml").exists() { "stepcast.yml" } else { "burnex.yml" }.to_string()
}

fn print(diagnostic: &Diagnostic) {
    format_diagnostic(diagnostic).iter().for_each(|line| println!("{line}"));
}

/// Где исполняется команда: конфигурация, каталог вызова, дом пользователя, корень поставки.
pub(crate) struct Place<'a> {
    pub resolved: &'a Resolved,
    pub cwd: &'a Path,
    pub user_home: &'a Path,
    pub engine: &'a Path,
}

/// Найти пайплайн, названный целью.
fn locate(place: &Place, target: &str) -> std::result::Result<PipelineTarget, Fault> {
    resolve_pipeline_target(
        target,
        &TargetPlace {
            cwd: &place.cwd.to_string_lossy(),
            project_root: &find_project_root(place.cwd).to_string_lossy(),
            global_config_dir: &place.resolved.config.global_config_dir,
            engine_root: &place.engine.to_string_lossy(),
        },
    )
}

/// Раскрыть пайплайн. `project_root` — от чего искать слои шагов и скриптов, когда файл лежит вне проекта.
pub(crate) fn expand(place: &Place, path: &str, inputs: &Map<String, Value>, project_root: Option<&str>) -> std::result::Result<ExpandedPipeline, Fault> {
    expand_pipeline(&ExpandOptions { pipeline_path: path, config: &place.resolved.config, inputs, engine_root: &place.engine.to_string_lossy(), home: &place.user_home.to_string_lossy(), project_root })
}

/// Раскрыть пайплайн, названный целью.
fn expand_target(place: &Place, target: &PipelineTarget, inputs: &Map<String, Value>) -> std::result::Result<ExpandedPipeline, Fault> {
    let cwd = place.cwd.to_string_lossy();
    expand(place, &target.path, inputs, target.outside_project.then_some(&*cwd))
}

fn check(place: &Place, expanded: &ExpandedPipeline) -> Vec<Diagnostic> {
    lint_pipeline(expanded, &LintOptions { config: &place.resolved.config, cwd: Some(&place.cwd.to_string_lossy()), adapters: &adapters(place.resolved) })
}

/// Прогон исполнителем на Rust: проверки те же, что перед прогоном у движка.
fn run_pipeline(place: &Place, burnex_home: &Path, node_bin: &Path, call: RunCall, chain: &mut Chain) -> Result<Option<i32>> {
    let RunCall { target, inputs, env, agent, strict, dry_run, quiet, shadow, schedule } = call;
    let target = target.unwrap_or_else(|| default_target(place.cwd));
    let found = locate(place, &target)?;
    let expanded = expand_target(place, &found, &inputs)?;
    // Неумение решается до первой напечатанной строки: такой прогон целиком ведёт движок.
    // Пробный запуск — только проверка, её исполнитель заканчивает при любом пайплайне.
    if !strict && !dry_run && burnex_engine::unsupported(&expanded).is_some() {
        return Ok(None);
    }
    // Строгий режим отвечает за исполнителя и в пробном запуске: неумение — отказ.
    if strict && let Some(what) = burnex_engine::unsupported(&expanded) {
        return Ok(Some(refuse(format!("Исполнитель на Rust пока не умеет: {what}"), Some("Запустите прогон без BURNEX_EXECUTOR=rust".to_string()))));
    }
    // До записи прогона и при пробном запуске: отказ не оставляет после себя каталога журнала.
    if let Err((message, hint)) = check_env_overrides(&env, &expanded.pipeline.env) {
        return Ok(Some(refuse(message, hint)));
    }
    if shadow && let Err(fault) = burnex_engine::shadow::check_declarations(&expanded.pipeline) {
        return Ok(Some(refuse_at(fault)));
    }
    let trigger = match schedule.trigger(&expanded.pipeline) {
        Ok(trigger) => trigger,
        Err(fault) => return Ok(Some(refuse_at(fault))),
    };
    let diagnostics = check(place, &expanded);
    diagnostics.iter().for_each(print);
    if has_errors(&diagnostics) {
        return Ok(Some(CONFIG_ERROR));
    }
    if dry_run {
        println!("ok: {target} — проверка пройдена, прогон не запускался");
        return Ok(Some(0));
    }
    let origin = Origin { env, agent, address: found.address, shadow, trigger };
    launch(place, burnex_home, node_bin, &expanded, None, origin, quiet, chain).map(Some)
}

impl ScheduleFlags {
    /// Происхождение прогона для манифеста. Что момент — действительно момент выражения,
    /// не проверяется: это знает запускающий.
    fn trigger(&self, pipeline: &Pipeline) -> std::result::Result<Option<Value>, Fault> {
        let (moment, entry) = match (&self.moment, &self.entry) {
            (None, None) if self.catchup => return Err(Fault::new("Флаг --catchup допустим только вместе с --scheduled и --schedule-entry")),
            (None, None) => return Ok(None),
            (None, Some(_)) => return Err(Fault::new("Флаг --schedule-entry требует пары --scheduled <момент>")),
            (Some(_), None) => return Err(Fault::new("Флаг --scheduled требует пары --schedule-entry <номер>")),
            (Some(moment), Some(entry)) => (moment, entry),
        };
        if !is_calendar_moment(moment) {
            return Err(Fault::new(format!("Флаг --scheduled требует момент ISO 8601 с поясом (например 2026-11-01T03:00:00Z), получено {moment}")));
        }
        let declared = pipeline.triggers.as_ref().map_or(&[][..], |triggers| &triggers.schedule);
        let digits = !entry.is_empty() && entry.bytes().all(|byte| byte.is_ascii_digit());
        let Some((index, record)) = entry.parse::<usize>().ok().filter(|_| digits).and_then(|index| Some((index, declared.get(index)?))) else {
            return Err(Fault::new(format!("Запись расписания {entry} не существует: в triggers.schedule пайплайна записей {}", declared.len())));
        };
        check_schedule_entry(&ScheduleEntry { cron: record.cron.as_deref(), timezone: record.timezone.as_deref() }, index).map_err(|fault| Fault::new(fault.reason))?;
        let mut trigger = serde_json::json!({ "kind": "schedule", "entry": index, "cron": record.cron, "moment": moment, "catchup": self.catchup });
        if let Some(timezone) = &record.timezone {
            trigger["timezone"] = serde_json::json!(timezone);
        }
        Ok(Some(trigger))
    }
}

/// Числа момента ISO 8601 с явным поясом: год, месяц, день, час, минута, секунда, сдвиг пояса.
fn moment_fields(text: &str) -> Option<[u32; 8]> {
    // Число ровно из `width` цифр и остаток строки.
    fn number(text: &str, width: usize) -> Option<(u32, &str)> {
        let digits = text.get(..width).filter(|digits| digits.bytes().all(|byte| byte.is_ascii_digit()))?;
        Some((digits.parse().ok()?, &text[width..]))
    }
    let (year, rest) = number(text, 4)?;
    let (month, rest) = number(rest.strip_prefix('-')?, 2)?;
    let (day, rest) = number(rest.strip_prefix('-')?, 2)?;
    let (hour, rest) = number(rest.strip_prefix('T')?, 2)?;
    let (minute, mut rest) = number(rest.strip_prefix(':')?, 2)?;
    let mut second = 0;
    if let Some(tail) = rest.strip_prefix(':') {
        (second, rest) = number(tail, 2)?;
        if let Some(tail) = rest.strip_prefix('.') {
            rest = tail.trim_start_matches(|symbol: char| symbol.is_ascii_digit());
            if rest.len() == tail.len() {
                return None;
            }
        }
    }
    if rest == "Z" {
        return Some([year, month, day, hour, minute, second, 0, 0]);
    }
    let (offset_hour, rest) = number(rest.strip_prefix(['+', '-'])?, 2)?;
    let (offset_minute, rest) = number(rest.strip_prefix(':')?, 2)?;
    rest.is_empty().then_some([year, month, day, hour, minute, second, offset_hour, offset_minute])
}

/// Момент с поясом, который есть в календаре: момент без пояса значил бы пояс машины
/// запускающего, а 30 февраля в манифест попасть не должно.
fn is_calendar_moment(text: &str) -> bool {
    let Some([year, month, day, hour, minute, second, offset_hour, offset_minute]) = moment_fields(text) else { return false };
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days = match month {
        2 => 28 + u32::from(leap),
        4 | 6 | 9 | 11 => 30,
        1..=12 => 31,
        _ => return false,
    };
    (1..=days).contains(&day) && hour <= 23 && minute <= 59 && second <= 59 && offset_hour <= 23 && offset_minute <= 59
}

/// С чем запущен прогон помимо самого пайплайна: записи манифеста и режим.
struct Origin {
    env: IndexMap<String, String>,
    agent: Option<String>,
    /// Адрес `<пакет>:<имя>`.
    address: Option<String>,
    shadow: bool,
    trigger: Option<Value>,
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

pub(crate) fn runs_root(resolved: &Resolved, burnex_home: &Path) -> Result<PathBuf> {
    if resolved.merged.provenance.get("runs.root") == Some(&Source::Builtin) { Ok(burnex_home.join("runs")) } else { Ok(resolved.runs_root()?) }
}

/// Отказ строками вывода: так команда печатает диагностику проверки.
fn refuse_at(fault: Fault) -> i32 {
    fault.lines().iter().for_each(|line| println!("{line}"));
    CONFIG_ERROR
}

fn refuse(message: String, hint: Option<String>) -> i32 {
    refuse_at(Fault { message, at: None, hint, file: None })
}

/// Прогон, который возобновляют, и пайплайн, раскрытый сегодня с его входами.
struct Resumed {
    source: burnex_engine::resume::Source,
    expanded: ExpandedPipeline,
}

/// Прочитать прогон строго: чего в нём недостаёт, называет отказ.
fn read_source(resolved: &Resolved, cwd: &Path, burnex_home: &Path, run: Option<&str>) -> Result<burnex_engine::resume::Source> {
    let paths = burnex_journal::resolve_run(&runs_root(resolved, burnex_home)?, &find_project_root(cwd), run)?;
    burnex_journal::read_manifest(&paths)?;
    burnex_journal::read_status(&paths)?;
    burnex_engine::resume::Source::read(&paths.dir)
}

/// Раскрыть пайплайн прогона. Входы — те, с которыми он шёл; `overrides` их переопределяет.
fn expand_source(place: &Place, source: burnex_engine::resume::Source, overrides: &Map<String, Value>) -> std::result::Result<Resumed, Fault> {
    let manifest = &source.manifest;
    // Плагин, загруженный при первом прогоне, обязан быть и сейчас.
    let missing: Vec<String> = manifest["plugins"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|plugin| !place.resolved.shipped_plugins.iter().any(|module| module.rsplit('/').next() == plugin["name"].as_str()))
        .map(describe_plugin)
        .collect();
    match missing.as_slice() {
        [] => {}
        [plugin] => return Err(Fault::new(format!("Плагин {plugin}, названный манифестом исходного прогона, не загружен"))),
        plugins => return Err(Fault::new(format!("Плагины, названные манифестом исходного прогона, не загружены: {}", plugins.join(", ")))),
    }
    let mut inputs: Map<String, Value> = manifest["inputs"].as_object().into_iter().flatten().map(|(name, value)| (name.clone(), Value::String(js_text(value)))).collect();
    inputs.extend(overrides.clone());
    // Пайплайн пакета лежит вне проекта: его слои ищутся от корня проекта прогона.
    let project_root = manifest["pipeline_address"].as_str().and(manifest["project_root"].as_str());
    let expanded = expand(place, manifest["pipeline_file"].as_str().unwrap_or_default(), &inputs, project_root)?;
    Ok(Resumed { expanded, source })
}

/// Запись манифеста о плагине словами.
fn describe_plugin(plugin: &Value) -> String {
    let word = |key: &str| plugin[key].as_str();
    format!("{}{} ({})", word("name").unwrap_or_default(), word("version").map(|version| format!("@{version}")).unwrap_or_default(), word("source").unwrap_or_default())
}

/// Возобновление прогона, который вёл исполнитель на Rust.
fn resume_pipeline(place: &Place, burnex_home: &Path, node_bin: &Path, source: burnex_engine::resume::Source, call: (&Map<String, Value>, Option<&str>, bool), chain: &mut Chain) -> Result<Option<i32>> {
    use burnex_engine::{resume::plan, unsupported};
    let Place { resolved, cwd, engine, .. } = *place;
    let (overrides, from, dry_run) = call;
    let Resumed { source, expanded } = expand_source(place, source, overrides)?;
    let diagnostics = check(place, &expanded);
    if let Some(what) = unsupported(&expanded) {
        return Ok(Some(refuse(format!("Исполнитель на Rust пока не умеет: {what}"), Some("Прогон этого исполнителя другой не возобновляет: запустите пайплайн заново".to_string()))));
    }
    let plan = plan(&expanded, &resolved.config, &source, cwd, from, &engine.to_string_lossy()).map_err(plan_refusal)?;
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
    let named = |key: &str| source.manifest[key].as_str().map(str::to_string);
    // Продолжение пробного прогона — тоже пробное: иначе записанное действие совершилось бы без слова человека.
    let shadow = source.manifest["mode"] == "shadow";
    if shadow {
        burnex_engine::shadow::check_declarations(&expanded.pipeline)?;
    }
    let origin = Origin { env, agent: named("agent_override"), address: named("pipeline_address"), shadow, trigger: None };
    launch(place, burnex_home, node_bin, &expanded, Some(&plan), origin, false, chain).map(Some)
}

/// Записи манифеста о встроенных плагинах бэкендов: имя, версия и модуль в поставке движка.
fn plugin_records(resolved: &Resolved, node_bin: &Path) -> Vec<Value> {
    let modules = node_bin.canonicalize().ok().and_then(|bin| bin.parent().map(|dir| dir.join("parts/backends"))).unwrap_or_default();
    resolved.shipped_plugins.iter().filter_map(|module| module.rsplit('/').next()).map(|name| serde_json::json!({ "name": name, "version": "0.1.0", "source": modules.join(name).join("index.js").to_string_lossy() })).collect()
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
fn launch(place: &Place, burnex_home: &Path, node_bin: &Path, expanded: &ExpandedPipeline, resume: Option<&burnex_engine::resume::Plan>, origin: Origin, quiet: bool, chain: &mut Chain) -> Result<i32> {
    let Place { resolved, cwd, .. } = *place;
    let runs_root = runs_root(resolved, burnex_home)?;
    let cancel = chain.cancel()?;
    let plugins = plugin_records(resolved, node_bin);
    let outcome = burnex_engine::run_pipeline(burnex_engine::RunOptions {
        expanded,
        resume,
        config: &resolved.config,
        project_root: &find_project_root(cwd),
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
        env_overrides: origin.env,
        agent_override: origin.agent,
        pipeline_address: origin.address,
        shadow: origin.shadow,
        trigger: origin.trigger,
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

fn lint(place: &Place, target: Option<String>, inputs: &Map<String, Value>) -> std::result::Result<i32, Fault> {
    let cwd = place.cwd;
    let legacy = !cwd.join(".burnex").exists() && cwd.join(".stepcast").exists();
    let target = target.unwrap_or_else(|| default_target(cwd));
    let found = locate(place, &target)?;
    // Без раскрытия проверять нечего: такая ошибка одна, и печатается она диагностикой.
    let expanded = match expand_target(place, &found, inputs) {
        Ok(expanded) => expanded,
        Err(fault) => return Ok(refuse_at(fault)),
    };
    let mut diagnostics = check(place, &expanded);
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
        return Ok(CONFIG_ERROR);
    }
    println!("{}", if warnings == 0 { format!("ok: {target}") } else { format!("ok: {target} (предупреждений {warnings})") });
    Ok(0)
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
    let breakdown = |contributions: &[DenyContribution]| contributions.iter().map(|item| format!("{} ({})", describe_source(&item.source), item.patterns.len())).collect::<Vec<_>>().join(" + ");
    let rows: Vec<Vec<String>> = paths
        .into_iter()
        .map(|path| match merged.deny_contributions.get(path) {
            // Плагины называются поимённо: счётчик скрыл бы сам состав.
            Some(contributions) if path == "plugins" => vec![path.clone(), if resolved.shipped_plugins.is_empty() { "нет".to_string() } else { resolved.shipped_plugins.join(", ") }, breakdown(contributions)],
            Some(contributions) => vec![path.clone(), format!("{} шаблонов", contributions.iter().map(|item| item.patterns.len()).sum::<usize>()), breakdown(contributions)],
            None => vec![path.clone(), render_value(path, merged.values.get(path)), merged.provenance.get(path).map(describe_source).unwrap_or_default()],
        })
        .collect();
    format_columns(&rows)
}

/// Подключённые бэкенды поставки: имя, модуль и вклад каждого.
fn plugins_report(resolved: &Resolved, node_bin: &Path) -> Vec<String> {
    let plugins = plugin_records(resolved, node_bin);
    if plugins.is_empty() {
        return Vec::new();
    }
    let mut lines = vec![String::new(), "Плагины (полное дерево со слоями и порядком — burnex plugins):".to_string()];
    for plugin in &plugins {
        let word = |key: &str| plugin[key].as_str().unwrap_or_default();
        lines.extend([format!("  {} {}", word("name"), word("version")), format!("    модуль: {}", word("source")), format!("    вклады: бэкенды: {}", word("name"))]);
    }
    lines
}

/// Отчёт команды `config`. Отказ раскрытия пайплайна звучит после уже напечатанных слоёв.
fn config(place: &Place, node_bin: &Path, pipeline: Option<String>) -> std::result::Result<i32, Fault> {
    let print = |lines: Vec<String>| lines.iter().for_each(|line| println!("{line}"));
    print(config_report(place.resolved));
    if let Some(target) = pipeline {
        let found = locate(place, &target)?;
        let expanded = expand_target(place, &found, &burnex_project::pipelines::display_inputs(Path::new(&found.path)))?;
        print(burnex_project::config_agents::render_agents_report(place.resolved, &expanded, place.engine));
    }
    print(plugins_report(place.resolved, node_bin));
    Ok(0)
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

/// Конфигурация каталога вызова со слоем флагов.
pub(crate) fn resolve_at(cwd: &Path, burnex_home: &Path, flags: Vec<(String, Value)>) -> std::result::Result<Resolved, Fault> {
    resolve_config(&ResolveOptions { cwd: cwd.to_path_buf(), home: user_home(), global_path: Some(burnex_home.join("config.yml")), flags, ..ResolveOptions::default() })
}

pub(crate) fn user_home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default()
}

/// Конфигурация с агентом прогона — слоем флага над `defaults.agent`, тем же, что у `burnex config --agent`.
/// `default` — сам встроенный профиль, слою флага нечего добавить. Неизвестное имя — отказ до каталога
/// прогона, а не на первом шаге агента.
fn resolve_with_agent(cwd: &Path, burnex_home: &Path, agent: &str) -> std::result::Result<Resolved, Fault> {
    let named = agent != "default";
    let resolved = resolve_at(cwd, burnex_home, if named { vec![("defaults.agent".to_string(), Value::String(agent.to_string()))] } else { Vec::new() })?;
    let (agents, backends) = (&resolved.config.agents, &resolved.config.backends);
    if named && !backends.contains_key(agent) && !agents.contains_key(agent) {
        let mut profiles: Vec<&str> = agents.keys().map(String::as_str).collect();
        profiles.sort_unstable();
        let mut backends: Vec<&str> = backends.keys().map(String::as_str).collect();
        backends.sort_unstable();
        let names = std::iter::once("default").chain(profiles).collect::<Vec<_>>().join(", ");
        return Err(Fault::new(format!("Неизвестный агент {agent}: --agent принимает имя профиля или бэкенда")).hint(format!("Профили: {names}. Бэкенды: {}", backends.join(", "))));
    }
    Ok(resolved)
}

/// Что переиспользует возобновление прогона: тот же план, по которому пойдёт `resume`.
/// `None` — прогон вёл Node, его план знает он.
pub fn explain(resolved: &Resolved, cwd: &Path, node_bin: Option<&Path>, paths: &burnex_journal::RunPaths) -> Result<Option<Vec<String>>> {
    burnex_journal::read_manifest(paths)?;
    let source = burnex_engine::resume::Source::read(&paths.dir)?;
    if !source.led_by_rust() {
        return Ok(None);
    }
    let (engine, _) = supply(node_bin)?;
    let place = Place { resolved, cwd, user_home: &user_home(), engine: &engine };
    let Resumed { source, expanded } = expand_source(&place, source, &Map::new())?;
    let plan = burnex_engine::resume::plan(&expanded, &resolved.config, &source, cwd, None, &engine.to_string_lossy()).map_err(plan_refusal)?;
    Ok(Some(plan.describe()))
}

/// Отказ плана возобновления — отказ команды.
fn plan_refusal(error: anyhow::Error) -> anyhow::Error {
    match error.downcast::<burnex_engine::resume::Refusal>() {
        Ok(refusal) => Fault { message: refusal.message, at: None, hint: refusal.hint, file: None }.into(),
        Err(error) => error,
    }
}

/// Корень поставки и `bin.js` в нём.
pub(crate) fn supply(node_bin: Option<&Path>) -> Result<(PathBuf, &Path)> {
    engine_root(node_bin).zip(node_bin).context("корень поставки Burnex не найден: задайте путь к её bin.js в переменной BURNEX_NODE_BIN")
}

/// Исполнить команду. `None` — вызов ведёт движок.
pub fn run(burnex_home: &Path, node_bin: Option<&Path>, command: &str, args: &[String]) -> Result<Option<i32>> {
    // Исполнитель по умолчанию — Rust; `BURNEX_EXECUTOR=node` оставляет прогон движку.
    if command == "run" && std::env::var("BURNEX_EXECUTOR").as_deref() == Ok("node") {
        return Ok(None);
    }
    let cwd = std::env::current_dir()?;
    // Отказ конфигурации звучит раньше отказа разбора.
    let resolved = resolve_at(&cwd, burnex_home, Vec::new())?;
    if has_foreign_plugins(&resolved, &cwd) {
        return Ok(None);
    }
    let call = parse(command, args)?;
    if let Call::Schema { out } = call {
        return schema(&cwd, out).map(Some);
    }
    let (engine, node_bin) = supply(node_bin)?;
    let user_home = user_home();
    let place = Place { resolved: &resolved, cwd: &cwd, user_home: &user_home, engine: &engine };
    let mut chain = Chain::default();
    let done = match call {
        Call::Lint { target, inputs } => Ok(Some(lint(&place, target, &inputs)?)),
        Call::Run(call) => {
            let own = match call.agent.as_deref().map(|agent| resolve_with_agent(&cwd, burnex_home, agent)).transpose() {
                Ok(own) => own,
                Err(fault) => return Ok(Some(refuse(fault.message, fault.hint))),
            };
            run_pipeline(&Place { resolved: own.as_ref().unwrap_or(&resolved), ..place }, burnex_home, node_bin, call, &mut chain)
        }
        Call::Resume { run, inputs, from, dry_run } => resume(&place, burnex_home, node_bin, run.as_deref(), (&inputs, from.as_deref(), dry_run), &mut chain),
        Call::Config { flags, pipeline } => Ok(Some(config(&Place { resolved: &resolve_at(&cwd, burnex_home, flags)?, ..place }, node_bin, pipeline)?)),
        Call::Context(wanted) => crate::context::run(&place, burnex_home, wanted).map(Some),
        Call::Schema { .. } => unreachable!("схема записана выше"),
    };
    let Ok(Some(mut code)) = done else { return done };
    // Решение человека перезапустило прогон: возобновляется он тут же, с агентом своего манифеста и без ленты хода.
    while let Some((run_dir, from)) = chain.next() {
        let run = run_dir.file_name().unwrap_or_default().to_string_lossy();
        code = resume(&place, burnex_home, node_bin, Some(&run), (&Map::new(), Some(&from), false), &mut chain)?.unwrap_or(CONFIG_ERROR);
    }
    Ok(Some(code))
}

/// Возобновить прогон. `None` — его вёл Node, он его и возобновляет.
fn resume(place: &Place, burnex_home: &Path, node_bin: &Path, run: Option<&str>, call: (&Map<String, Value>, Option<&str>, bool), chain: &mut Chain) -> Result<Option<i32>> {
    let mut lead = || {
        let source = read_source(place.resolved, place.cwd, burnex_home, run)?;
        if !source.led_by_rust() {
            return Ok(None);
        }
        // Возобновление идёт с агентом исходного прогона: собственного флага у `resume` нет.
        let own = source.manifest["agent_override"].as_str().map(|agent| resolve_with_agent(place.cwd, burnex_home, agent)).transpose()?;
        resume_pipeline(&Place { resolved: own.as_ref().unwrap_or(place.resolved), ..*place }, burnex_home, node_bin, source, call, chain)
    };
    lead().or_else(|error: anyhow::Error| Ok(Some(refuse_at(error.downcast::<Fault>()?))))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_scheduled_moment_exists_in_the_calendar_and_names_its_zone() {
        for moment in ["2026-11-01T03:00:00Z", "2026-11-01T03:00Z", "2028-02-29T23:59:59.125+05:45", "2000-02-29T00:00-00:00"] {
            assert!(is_calendar_moment(moment), "{moment}");
        }
        for moment in ["", "2026-11-01", "2026-11-01T03:00:00", "2026-02-30T00:00Z", "1900-02-29T00:00Z", "2026-13-01T00:00Z", "2026-11-00T00:00Z", "2026-11-01T24:00Z", "2026-11-01T03:60Z", "2026-11-01T03:00:60Z", "2026-11-01T03:00:00.Z", "2026-11-01T03:00+24:00", "2026-11-01T03:00+0300", "2026-11-01 03:00Z", "2026-11-01T03:00Zx", "завтра"] {
            assert!(!is_calendar_moment(moment), "{moment}");
        }
    }
}
