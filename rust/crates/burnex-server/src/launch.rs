//! Запуск прогона с экрана (`POST /api/run`): проект и пайплайн проверяются по
//! тем же перечням, что видит экран, после чего прогон ведёт отсоединённая
//! команда `burnex run` в каталоге проекта. Правила и ответы те же, что в
//! `src/parts/ui/runLaunch/row.ts` и `src/parts/ui/runLaunch.ts`.

use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use axum::http::StatusCode;
use burnex_document::config::typed::packaged_address_name;
use burnex_project::pipelines::list_pipeline_entries;
use serde_json::{Map, Value};

use crate::decide::Launch;
use crate::exec::{self, Ended, Spawn};
use crate::recover::{RunnerExit, finalize_interrupted_run, signal_name};
use crate::resume::read_body;
use crate::schedule::{Place, shown_projects};

/// Паузы перед попытками довести журнал оборванного прогона.
const RECOVERY_RETRY_DELAYS_MS: [u64; 3] = [0, 100, 1_000];

/// Отметка процесса, который породил сервер: экран работает и без пакета «командная строка».
pub const LAUNCHED: &str = "BURNEX_LAUNCHED";

/// Отвязать процесс от терминала и от службы, которая держит этот: своя сессия, без ввода.
pub fn detached(command: &mut Command) -> &mut Command {
    // SAFETY: между `fork` и `exec` зовётся только `setsid`, он безопасен для обработчика сигналов.
    unsafe {
        command.stdin(Stdio::null()).pre_exec(|| if libc::setsid() < 0 { Err(std::io::Error::last_os_error()) } else { Ok(()) })
    }
}

/// Породить команду `burnex` отсоединённой, без вывода.
pub(crate) fn spawn_detached(launch: &Launch) -> std::io::Result<Child> {
    let burnex = std::env::current_exe()?;
    detached(Command::new(burnex).args(&launch.args).env(LAUNCHED, "1").current_dir(&launch.cwd).stdout(Stdio::null()).stderr(Stdio::null())).spawn()
}

/// Запустить команду и забыть о ней: её завершение забирает отдельный поток.
pub(crate) fn launch_detached(launch: &Launch) {
    match spawn_detached(launch) {
        Ok(mut child) => drop(std::thread::spawn(move || child.wait())),
        Err(error) => eprintln!("burnex {} не запустился: {error}", launch.args.first().map_or("", String::as_str)),
    }
}

/// Сколько команде на проверку: пробный запуск ничего не исполняет.
const CHECK_TIMEOUT: Duration = Duration::from_secs(60);

/// Пробный запуск команды: отказ — её словами, первая непустая строка без приставки.
pub(crate) async fn check(launch: &Launch) -> Result<(), String> {
    let burnex = std::env::current_exe().map_err(|error| error.to_string())?;
    let argv: Vec<String> = [burnex.to_string_lossy().into_owned()].into_iter().chain(launch.args.iter().cloned()).chain(["--dry-run".to_string()]).collect();
    let env = std::env::vars_os().filter_map(|(name, value)| Some((name.into_string().ok()?, value.into_string().ok()?))).chain([(LAUNCHED.to_string(), "1".to_string())]).collect();
    match exec::run(Spawn { argv: &argv, cwd: Path::new(&launch.cwd), env: Some(env), stdin: "", timeout: Some(CHECK_TIMEOUT) }).await {
        Ended::Exited { code: Some(0), .. } => Ok(()),
        Ended::Exited { stdout, stderr, .. } => {
            let line = stderr.lines().chain(stdout.lines()).map(str::trim).find(|line| !line.is_empty()).unwrap_or("The run cannot be resumed from this job");
            Err(["burnex: ", "error: ", "ошибка: "].iter().find_map(|prefix| line.strip_prefix(prefix)).unwrap_or(line).to_string())
        }
        Ended::Timeout => Err("burnex resume --dry-run did not finish in time".to_string()),
        Ended::NotStarted(error) => Err(error.to_string()),
    }
}

/// Запустить прогон. Демон переживает исполнителя и один может заметить его внезапный
/// выход: журнал прогона, оставшийся в состоянии `running`, он доводит до отказа.
pub(crate) fn launch_run(launch: &Launch, runs_root: PathBuf, project_key: String) {
    let mut child = match spawn_detached(launch) {
        Ok(child) => child,
        Err(error) => return eprintln!("burnex run не запустился: {error}"),
    };
    let pid = child.id();
    std::thread::spawn(move || {
        let Ok(status) = child.wait() else { return };
        let exit = RunnerExit { pid, exit_code: status.code(), signal: status.signal().map(signal_name) };
        let mut last = None;
        for delay in RECOVERY_RETRY_DELAYS_MS {
            std::thread::sleep(Duration::from_millis(delay));
            match finalize_interrupted_run(&runs_root, &project_key, &exit) {
                Ok(_) => return,
                Err(error) => last = Some(error),
            }
        }
        if let Some(error) = last {
            eprintln!("журнал прогона не завершён после выхода runner: {error:#}");
        }
    });
}

fn received(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

fn word(text: &str, hyphen: bool) -> bool {
    let mut letters = text.chars();
    letters.next().is_some_and(|first| first.is_ascii_alphabetic() || first == '_') && letters.all(|letter| letter.is_ascii_alphanumeric() || letter == '_' || (hyphen && letter == '-'))
}

/// Обязательная непустая строка.
fn text_issue(value: Option<&Value>) -> Option<String> {
    match value {
        None => Some("Invalid input: expected string, received undefined".to_string()),
        Some(Value::String(text)) if text.is_empty() => Some("Too small: expected string to have >=1 characters".to_string()),
        Some(Value::String(_)) => None,
        Some(other) => Some(format!("Invalid input: expected string, received {}", received(other))),
    }
}

/// Запись «имя — одна строка значения»: входы пайплайна и переопределения `env`.
fn record_issue(value: Option<&Value>, hyphen: bool, single_line: &str) -> Option<String> {
    let entries = match value {
        None => return None,
        Some(Value::Object(entries)) => entries,
        Some(other) => return Some(format!("Invalid input: expected record, received {}", received(other))),
    };
    entries.iter().find_map(|(name, value)| {
        if !word(name, hyphen) {
            return Some("Invalid key in record".to_string());
        }
        match value {
            Value::String(text) if text.encode_utf16().count() > 500 => Some("Too big: expected string to have <=500 characters".to_string()),
            Value::String(text) if text.contains(['\n', '\r']) => Some(single_line.to_string()),
            Value::String(_) => None,
            other => Some(format!("Invalid input: expected string, received {}", received(other))),
        }
    })
}

/// Первое замечание к телу запроса — теми же словами, что у zod в сервере Node.
fn body_issue(raw: &Value) -> Option<String> {
    let Value::Object(fields) = raw else { return Some(format!("Invalid input: expected object, received {}", received(raw))) };
    let agent = || match fields.get("agent") {
        None => None,
        Some(Value::String(agent)) => {
            let fits = agent.chars().next().is_some_and(|first| first.is_ascii_alphanumeric() || first == '_') && agent.chars().all(|letter| letter.is_ascii_alphanumeric() || letter == '_' || letter == '-');
            (!fits).then(|| "agent: letters, digits, hyphen and underscore, no leading hyphen".to_string())
        }
        Some(_) => Some("agent must be a string".to_string()),
    };
    let unknown = || {
        let keys: Vec<String> = fields.keys().filter(|key| !matches!(key.as_str(), "project" | "pipeline" | "inputs" | "env" | "shadow" | "agent")).map(|key| format!("\"{key}\"")).collect();
        (!keys.is_empty()).then(|| format!("Unrecognized key{}: {}", if keys.len() == 1 { "" } else { "s" }, keys.join(", ")))
    };
    text_issue(fields.get("project"))
        .or_else(|| text_issue(fields.get("pipeline")))
        .or_else(|| record_issue(fields.get("inputs"), true, "input value must fit on a single line"))
        .or_else(|| record_issue(fields.get("env"), false, "env value must fit on a single line"))
        .or_else(|| fields.get("shadow").filter(|shadow| !shadow.is_boolean()).map(|shadow| format!("Invalid input: expected boolean, received {}", received(shadow))))
        .or_else(agent)
        .or_else(unknown)
}

/// Имена пайплайнов поставки (`src/builtin/pipelines/*.yml`), по возрастанию.
fn packaged_pipeline_names(engine_root: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(engine_root.join("src/builtin/pipelines")).into_iter().flatten().flatten().filter_map(|entry| entry.file_name().into_string().ok()).filter_map(|name| name.strip_suffix(".yml").map(str::to_string)).collect();
    names.sort();
    names
}

/// Проверенный запуск: команда и то, по чему демон свяжет её процесс с прогоном.
#[derive(Debug, PartialEq)]
pub struct RunLaunch {
    pub launch: Launch,
    pub project_key: String,
}

/// Проверить запрос запуска. Отказ — код ответа и текст ошибки.
pub fn accept(place: &Place, runs_root: &Path, body: &[u8]) -> Result<RunLaunch, (StatusCode, String)> {
    let bad = |message: String| Err((StatusCode::BAD_REQUEST, message));
    let raw = read_body(body)?;
    if let Some(issue) = body_issue(&raw) {
        return bad(format!("Request body does not match the format: {issue}"));
    }
    let text = |name: &str| raw[name].as_str().unwrap_or_default().to_string();
    let (key, pipeline) = (text("project"), text("pipeline"));
    let Some(cwd) = shown_projects(runs_root).into_iter().find(|(shown, _)| *shown == key).and_then(|(_, path)| path) else {
        return bad(format!("Project {key} is unknown to the projects.json index"));
    };
    match packaged_address_name(&pipeline) {
        Some(name) => {
            let known = packaged_pipeline_names(&place.engine_root);
            if !known.iter().any(|known| known == name) {
                return bad(format!("Pipeline burnex:{name} is not shipped by the burnex package. The package ships: {}", known.join(", ")));
            }
        }
        None => {
            // Файл проекта называется путём от его корня, пайплайн пакета — адресом `<пакет>:<имя>`.
            let listed = list_pipeline_entries(Path::new(&cwd), &place.burnex_home).into_iter().any(|entry| entry.address.unwrap_or_else(|| burnex_document::paths::relative(&cwd, &entry.path)) == pipeline);
            if !listed {
                return bad(format!("Pipeline {pipeline} not found among the files of project {key}"));
            }
        }
    }

    let mut args = vec!["run".to_string(), pipeline];
    let pairs = |name: &str| raw[name].as_object().cloned().unwrap_or_else(Map::new);
    for (flag, entries) in [("--input", pairs("inputs")), ("--env", pairs("env"))] {
        for (name, value) in entries {
            args.extend([flag.to_string(), format!("{name}={}", value.as_str().unwrap_or_default())]);
        }
    }
    if raw["shadow"] == Value::Bool(true) {
        args.push("--shadow".to_string());
    }
    if let Some(agent) = raw["agent"].as_str() {
        args.extend(["--agent".to_string(), agent.to_string()]);
    }
    Ok(RunLaunch { launch: Launch { cwd, args }, project_key: key })
}
