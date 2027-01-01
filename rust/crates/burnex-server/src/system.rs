//! Экран «System»: здоровье установки (`GET /api/system`), проверка обновления, журнал действий и сами
//! действия — обновление и автозапуск. Правила те же, что в `src/parts/ui/system.ts`.
//!
//! Действие демон не исполняет сам, а порождает отсоединённой командой `burnex`: оба перезапускают
//! самого демона, и обработчик запроса этого не пережил бы.

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, Method, StatusCode, Uri};
use axum::response::Response;
use burnex_document::config::typed::Config;
use burnex_engine::prices::Prices;
use burnex_journal::RunPaths;
use burnex_journal::clock::{iso, now_ms};
use burnex_journal::schema::{EvBackendRefused, Event};
use burnex_project::settings::{home_config, home_fault, read_settings};
use burnex_shellviews::system::{DaemonSelf, Launchd, SystemHost, agent_state, daemon_entry, describe_install, is_git_tree, probe_launchd, system_log_get, system_view};
use burnex_views::reader::{Paths, date_ms, list_runs, plain, read_usage_soft, shown_projects};
use serde_json::{Map, Value, json};

use crate::launch::detached;
use crate::models::backend_env;
use crate::{App, Shared, ask_node, forward, node_fail, node_json, own_origin, project_place, schedule, update as check};

/// Предел новейших прогонов проекта, в которых ищется отказ бэкенда.
const REFUSAL_RUNS: usize = 20;
/// Сколько демон помнит исход проверки обновления, пока `?refresh=1` не потребует новой.
const UPDATE_HOLD: Duration = Duration::from_secs(10 * 60);

/// Память демона о действиях над установкой.
pub(crate) struct Memory {
    started_at_ms: i64,
    runs: Arc<Mutex<Runs>>,
    /// Последняя проверка обновления: её момент и ответ. Замок держит идущая проверка, второй запрос ждёт её.
    checked: tokio::sync::Mutex<Option<(std::time::Instant, Value)>>,
}

#[derive(Default)]
struct Runs {
    busy: Option<&'static str>,
    /// Последнее действие каждого вида: начало, исход.
    last: BTreeMap<&'static str, Value>,
}

impl Memory {
    pub(crate) fn new() -> Self {
        Self { started_at_ms: now_ms(), runs: Arc::default(), checked: tokio::sync::Mutex::default() }
    }
}

fn locked(runs: &Mutex<Runs>) -> MutexGuard<'_, Runs> {
    runs.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Запустить действие отсоединённой командой с выводом в `<дом>/<вид>.log`. `Err` — занято: вид идущего действия.
fn launch(runs: &Arc<Mutex<Runs>>, kind: &'static str, argv: &[String], cwd: &Path, log: &Path) -> Result<(), String> {
    let busy = |kind: &str| format!("Another maintenance action is still running: {kind}");
    let mut guard = locked(runs);
    if let Some(running) = guard.busy {
        return Err(busy(running));
    }
    let started = iso(now_ms());
    let open = || {
        fs::create_dir_all(log.parent().unwrap_or(Path::new("/")))?;
        let mut file = OpenOptions::new().create(true).append(true).open(log)?;
        write!(file, "\n--- {started} {}\n", argv.join(" "))?;
        Ok::<_, std::io::Error>(file)
    };
    let mut file = open().map_err(|error| error.to_string())?;
    let (out, err) = (file.try_clone().map_err(|error| error.to_string())?, file.try_clone().map_err(|error| error.to_string())?);
    guard.busy = Some(kind);
    guard.last.insert(kind, json!({ "startedAt": started, "running": true }));
    drop(guard);
    let spawned = detached(Command::new(&argv[0]).args(&argv[1..]).current_dir(cwd).stdout(out).stderr(err)).spawn();
    let runs = runs.clone();
    std::thread::spawn(move || {
        let code = match spawned {
            Ok(mut child) => child.wait().ok().and_then(|status| status.code()),
            Err(error) => {
                let _ = writeln!(file, "не запустилось: {error}");
                None
            }
        };
        let mut guard = locked(&runs);
        guard.busy = None;
        guard.last.insert(kind, json!({ "startedAt": started, "running": false, "exitCode": code, "finishedAt": iso(now_ms()) }));
    });
    Ok(())
}

/// Сведения об этой машине и этом процессе. Зовёт `git` и `launchctl`, поэтому только вне потока соединений.
struct Here {
    place: schedule::Place,
    entry: PathBuf,
    project: Option<PathBuf>,
    started_at_ms: i64,
    port: u16,
}

impl Here {
    fn of(app: &App, place: schedule::Place) -> Self {
        let entry = daemon_entry(&place.burnex_home, Some(&place.engine_root)).unwrap_or_else(|_| PathBuf::from("burnex"));
        Self { entry, place, project: app.kernel.paths.project.clone(), started_at_ms: app.system.started_at_ms, port: app.port }
    }

    /// Каталог, в котором идут действия: проект демона, иначе каталог, где он поднят.
    fn cwd(&self) -> PathBuf {
        self.project.clone().or_else(|| std::env::current_dir().ok()).unwrap_or_else(|| self.place.user_home.clone())
    }

    fn host(&self, launchd: Launchd) -> SystemHost<'static> {
        SystemHost { now_ms: now_ms(), engine_root: self.place.engine_root.to_string_lossy().into_owned(), burnex_home: self.place.burnex_home.to_string_lossy().into_owned(), is_git_tree: &is_git_tree, launchd }
    }

    /// Способ установки; об агенте launchd он не спрашивает.
    fn install(&self) -> Result<Value, String> {
        describe_install(&self.host(Launchd { platform: String::new(), home: String::new(), printed: None })).map(|(manifest, _)| manifest)
    }

    fn version(&self) -> Option<String> {
        let package: Value = serde_json::from_str(&fs::read_to_string(self.place.engine_root.join("package.json")).ok()?).ok()?;
        package["version"].as_str().map(str::to_string)
    }

    fn view(&self) -> Value {
        let daemon = DaemonSelf {
            pid: std::process::id(),
            started_at_ms: self.started_at_ms,
            port: self.port,
            project_root: self.project.as_ref().map(|root| root.to_string_lossy().into_owned()),
            entry: self.entry.to_string_lossy().into_owned(),
        };
        system_view(&daemon, &self.host(probe_launchd(&self.place.user_home)))
    }

    fn log(&self, kind: &str) -> PathBuf {
        self.place.burnex_home.join(format!("{kind}.log"))
    }
}

/// Полный путь программы, как её найдёт запуск; `None` — не найдена.
fn find_executable(command: &str, path: Option<&String>) -> Option<PathBuf> {
    let executable = |file: &Path| {
        // SAFETY: строка с нулём на конце живёт до конца вызова.
        file.is_file() && std::ffi::CString::new(file.as_os_str().as_bytes()).is_ok_and(|name| unsafe { libc::access(name.as_ptr(), libc::X_OK) } == 0)
    };
    // Путь со `/` берётся как есть, без обхода PATH.
    if command.contains('/') {
        return std::path::absolute(command).ok().filter(|file| executable(file));
    }
    path?.split(':').map(Path::new).filter(|dir| dir.is_absolute()).map(|dir| dir.join(command)).find(|file| executable(file))
}

/// Отказы бэкендов в новейших прогонах показанных проектов: имя бэкенда, если его назвала сводка, и запись.
fn refusals(runs_root: &Path) -> Vec<(Option<String>, Value)> {
    let mut found = Vec::new();
    for (key, path) in shown_projects(runs_root) {
        for run in list_runs(runs_root, &key).into_iter().take(REFUSAL_RUNS) {
            let Ok(journal) = fs::read(RunPaths::new(runs_root, &key, &run).events()) else { continue };
            let journal = String::from_utf8_lossy(&journal);
            // Подстрока отсекает дорогой разбор: отказ — редкая строка среди тысяч событий.
            let mut events = journal.lines().filter(|line| line.contains("backend.refused")).filter_map(|line| match serde_json::from_str(line) {
                Ok(Event::BackendRefused(event)) => Some(event),
                _ => None,
            }).peekable();
            if events.peek().is_none() {
                continue;
            }
            // Событие бэкенда не называет: он берётся у той же попытки в сводке расхода.
            let usage = read_usage_soft(&Paths::new(runs_root, &key, &run)).data;
            let backend_of = |event: &EvBackendRefused| usage.as_ref()?.jobs.get(&event.job)?.steps.get(&event.step)?.attempts.iter().find(|attempt| attempt.attempt == event.attempt).map(|attempt| attempt.backend.clone());
            for event in events {
                let backend = backend_of(&event);
                let mut view = json!({ "class": plain(&event.class), "at": event.ts, "project": path.as_ref().unwrap_or(&key), "run": run, "job": event.job, "step": event.step });
                if let Some(code) = &event.status_code {
                    view["statusCode"] = plain(code);
                }
                view["message"] = json!(event.message);
                if let Some(backend) = &backend {
                    view["backend"] = json!(backend);
                }
                found.push((backend, view));
            }
        }
    }
    found
}

/// Последний отказ каждого класса, в порядке появления классов.
fn latest_per_class<'a>(refusals: impl Iterator<Item = &'a Value>) -> Vec<&'a Value> {
    let at = |view: &Value| view["at"].as_str().and_then(date_ms).unwrap_or_default();
    let mut latest: Vec<&Value> = Vec::new();
    for refusal in refusals {
        match latest.iter_mut().find(|known| known["class"] == refusal["class"]) {
            Some(known) if at(refusal) > at(known) => *known = refusal,
            Some(_) => {}
            None => latest.push(refusal),
        }
    }
    latest
}

fn probe_view(held: Option<Value>) -> Value {
    let Some(held) = held else { return json!({ "status": "not-probed" }) };
    let status = &held["status"];
    match status.as_str() {
        Some("ok") => json!({ "status": status, "modelCount": held["models"].as_array().map_or(0, Vec::len) }),
        Some("failed") => json!({ "status": status, "message": held["message"] }),
        Some("not_installed") => json!({ "status": status, "message": held["command"] }),
        _ => json!({ "status": status }),
    }
}

/// Модели, которые настройки называют для бэкенда, но которых нет в каталоге цен.
fn unpriced(settings: &[Value], config: &Config, engine_root: &Path) -> Value {
    let prices = Prices::load(&engine_root.to_string_lossy()).ok();
    let mut models = Vec::new();
    for backend in settings.iter().filter(|backend| backend["available"] == true && backend["enabled"] == true) {
        let name = backend["name"].as_str().unwrap_or_default();
        // Claude цену вызова сообщает сам.
        let Some(declared) = config.backends.get(name).filter(|_| name != "claude") else { continue };
        let mut named: Vec<(&str, String)> = declared.default_model.iter().map(|model| (model.as_str(), format!("backends.{name}.default_model"))).collect();
        named.extend(declared.model_tiers.iter().map(|(tier, selection)| (selection.model.as_str(), format!("backends.{name}.model_tiers.{tier}"))));
        if name == config.defaults.agent {
            named.extend(config.defaults.model.iter().map(|model| (model.as_str(), "defaults.model".to_string())));
        }
        if named.is_empty() {
            models.push(json!({ "backend": name, "model": null, "path": null }));
        }
        for (model, path) in named {
            if prices.as_ref().is_none_or(|prices| prices.find(name, model).is_none()) {
                models.push(json!({ "backend": name, "model": model, "path": path }));
            }
        }
    }
    let mut view = Map::new();
    if let Some(prices) = prices {
        view.insert("asOf".into(), json!(prices.as_of));
    }
    view.insert("models".into(), json!(models));
    Value::Object(view)
}

/// Бэкенды настроек: команда, последняя проба, отказы и модели без цены.
fn backends_view(app: &App, place: &schedule::Place, settings: &Value, config: &Config) -> Value {
    let backends = settings["backends"].as_array().map(Vec::as_slice).unwrap_or_default();
    let refusals = refusals(&schedule::runs_root(place));
    let known = |name: &str| backends.iter().any(|backend| backend["name"] == name);
    let views: Vec<Value> = backends
        .iter()
        .map(|backend| {
            let (name, command) = (backend["name"].as_str().unwrap_or_default(), backend["command"].as_str().unwrap_or_default());
            // PATH, который получит шаг: `backends.<имя>.env` ложится поверх окружения демона.
            let state = match find_executable(command, backend_env(config, name).get("PATH")) {
                Some(path) => json!({ "status": "found", "path": path }),
                None => json!({ "status": "missing" }),
            };
            json!({
                "id": name,
                "command": command,
                "enabled": backend["enabled"],
                "adapter": backend["available"],
                "commandState": state,
                "probe": probe_view(app.models.held(name, command)),
                "refusals": latest_per_class(refusals.iter().filter(|(owner, _)| owner.as_deref() == Some(name)).map(|(_, view)| view)),
            })
        })
        .collect();
    json!({
        "backends": views,
        "unattributedRefusals": latest_per_class(refusals.iter().filter(|(owner, _)| !owner.as_deref().is_some_and(known)).map(|(_, view)| view)),
        "unpriced": unpriced(backends, config, &place.engine_root),
    })
}

fn failed(error: impl std::fmt::Display) -> Response {
    node_fail(StatusCode::INTERNAL_SERVER_ERROR, error)
}

fn without_backends(reason: &str) -> Value {
    json!({ "backends": [], "backendsError": reason, "unattributedRefusals": [], "unpriced": { "models": [] } })
}

pub(crate) async fn health(State(app): Shared, uri: Uri, headers: HeaderMap) -> Response {
    let Some(place) = app.place.clone() else { return forward(&app, Method::GET, uri, headers, Bytes::new()).await };
    let asked = app.clone();
    let built = tokio::task::spawn_blocking(move || {
        let home = project_place(&place);
        let rest = match (read_settings(&home), home_config(&home)) {
            (Some(settings), Some(resolved)) => Some(backends_view(&asked, &place, &settings, &resolved.config)),
            _ => home_fault(&home).map(|fault| without_backends(&fault.message)),
        };
        (Here::of(&asked, place).view(), rest)
    });
    let (mut view, rest) = match built.await {
        Ok(built) => built,
        Err(error) => return failed(error),
    };
    let rest = match rest {
        Some(rest) => rest,
        // Состав бэкендов с чужим плагином знает движок на Node; сведения о демоне и установке — этот процесс.
        None => match ask_node(&app, "/api/system").await {
            Some(answer) => answer,
            None => without_backends("Бэкенды объявляет чужой плагин, а движок на Node, который его загружает, не запущен"),
        },
    };
    for key in ["backends", "backendsError", "unattributedRefusals", "unpriced"] {
        if let Some(value) = rest.get(key) {
            view[key] = value.clone();
        }
    }
    node_json(StatusCode::OK, &view)
}

pub(crate) async fn update_check(State(app): Shared, uri: Uri, headers: HeaderMap) -> Response {
    let Some(place) = app.place.clone() else { return forward(&app, Method::GET, uri, headers, Bytes::new()).await };
    let refresh = uri.query().is_some_and(|query| query.split('&').any(|pair| pair == "refresh=1"));
    let asked = std::time::Instant::now();
    let mut checked = app.system.checked.lock().await;
    if let Some((at, view)) = checked.as_ref() {
        // Проверка, которой этот запрос дождался, — ответ и ему.
        if *at > asked {
            return node_json(StatusCode::OK, view);
        }
        if !refresh && at.elapsed() < UPDATE_HOLD {
            let mut view = view.clone();
            view["held"] = json!(true);
            return node_json(StatusCode::OK, &view);
        }
    }
    let here = Here::of(&app, place);
    let now = iso(now_ms());
    let known = tokio::task::spawn_blocking(move || (here.install(), here.version(), here.cwd())).await;
    let (manifest, version, cwd) = match known {
        Ok((Ok(manifest), version, cwd)) => (manifest, version, cwd),
        Ok((Err(reason), ..)) => return node_json(StatusCode::OK, &json!({ "checkedAt": now, "held": false, "error": reason })),
        Err(error) => return failed(error),
    };
    let view = json!({ "checkedAt": now, "held": false, "check": check::check(&manifest, version.as_deref(), &cwd).await });
    *checked = Some((std::time::Instant::now(), view.clone()));
    node_json(StatusCode::OK, &view)
}

/// Изменяющий запрос экрана: со своей страницы и при известной поставке.
fn admitted(app: &App, headers: &HeaderMap) -> Result<Here, Response> {
    if !own_origin(headers, app.port) {
        return Err(node_fail(StatusCode::FORBIDDEN, "Request came from a foreign origin"));
    }
    app.place.clone().map(|place| Here::of(app, place)).ok_or_else(|| failed("поставка движка не найдена"))
}

/// Породить действие и назвать журнал, в котором идёт его вывод.
fn started(app: &App, here: &Here, kind: &'static str, argv: &[String]) -> Response {
    let log = here.log(kind);
    match launch(&app.system.runs, kind, argv, &here.cwd(), &log) {
        Ok(()) => node_json(StatusCode::ACCEPTED, &json!({ "log": log })),
        Err(reason) => node_fail(StatusCode::CONFLICT, reason),
    }
}

pub(crate) async fn update(State(app): Shared, headers: HeaderMap) -> Response {
    let here = match admitted(&app, &headers) {
        Ok(here) => here,
        Err(refusal) => return refusal,
    };
    let answer = tokio::task::spawn_blocking(move || {
        // Без способа установки `burnex update` откажет сам, но в журнале, которого экран не ждёт.
        if locked(&app.system.runs).busy.is_none()
            && let Err(reason) = here.install()
        {
            return node_fail(StatusCode::CONFLICT, reason);
        }
        let entry = here.entry.to_string_lossy().into_owned();
        started(&app, &here, "update", &[entry, "update".to_string()])
    });
    answer.await.unwrap_or_else(failed)
}

pub(crate) async fn autostart(State(app): Shared, headers: HeaderMap, body: Bytes) -> Response {
    let here = match admitted(&app, &headers) {
        Ok(here) => here,
        Err(refusal) => return refusal,
    };
    let Some(enabled) = serde_json::from_slice::<Value>(&body).ok().and_then(|body| body.get("enabled")?.as_bool()) else {
        return node_fail(StatusCode::BAD_REQUEST, "Body must be {\"enabled\": true|false}");
    };
    let answer = tokio::task::spawn_blocking(move || {
        let state = agent_state(&probe_launchd(&here.place.user_home));
        if state["supported"] != true {
            return node_fail(StatusCode::CONFLICT, state["reason"].as_str().unwrap_or_default());
        }
        let entry = here.entry.to_string_lossy().into_owned();
        // Выгрузка агента гасит демон, поэтому `up` идёт следом в том же процессе: иначе
        // интерфейс после выключения автозапуска не вернулся бы.
        let argv = if enabled { vec![entry, "up".to_string(), "--install".to_string()] } else { vec!["sh".to_string(), "-c".to_string(), "\"$0\" down --uninstall && \"$0\" up".to_string(), entry] };
        started(&app, &here, "autostart", &argv)
    });
    answer.await.unwrap_or_else(failed)
}

pub(crate) async fn log(State(app): Shared, uri: Uri, headers: HeaderMap) -> Response {
    let (Some(place), Ok(Query(query))) = (app.place.clone(), Query::<Vec<(String, String)>>::try_from_uri(&uri)) else { return forward(&app, Method::GET, uri, headers, Bytes::new()).await };
    let kind = query.iter().find(|(key, _)| key == "kind").map(|(_, value)| value.as_str());
    let run = kind.and_then(|kind| locked(&app.system.runs).last.get(kind).cloned());
    match system_log_get(&place.burnex_home.to_string_lossy(), kind, run.as_ref()) {
        Ok(view) => node_json(StatusCode::OK, &view),
        Err((status, message)) => node_fail(StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR), message),
    }
}
