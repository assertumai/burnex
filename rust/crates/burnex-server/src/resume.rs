//! Возобновление с экрана (`POST /api/run/resume`): запрос проверяется до
//! порождения, новый прогон создаёт отсоединённая команда `burnex resume` в
//! каталоге проекта. Правила и ответы те же, что в `src/parts/ui/screens/run/server.ts`.
//!
//! План прогона, который вёл исполнитель на Rust, строится здесь. Прогон движка на Node проверяет сама
//! команда: `burnex resume --dry-run` отвечает раньше, чем прогон создан.

use std::path::Path;
use std::sync::Mutex;

use axum::http::StatusCode;
use burnex_document::config::resolve::has_foreign_plugins;
use burnex_document::expand::{ExpandOptions, expand_pipeline};
use burnex_engine::resume::{Refusal, Source, plan};
use burnex_engine::unsupported;
use burnex_views::reader::{Paths, is_run_alive, parse_run_address};
use serde_json::{Map, Value};

use crate::decide::Launch;
use crate::schedule::{Place, shown_projects};

/// Потолок тела запроса у сервера Node (`MAX_BODY_BYTES`).
pub(crate) const MAX_BODY_BYTES: usize = 64 * 1024;

/// План читает дерево проекта через общий временный каталог процесса: по одному за раз.
static PLANNING: Mutex<()> = Mutex::new(());

/// Чем кончилась проверка запроса.
#[derive(Debug, PartialEq)]
pub enum Accepted {
    /// Запрос годен: команда, которая возобновит прогон.
    Launch(Launch),
    /// Прогон вёл движок на Node: годность проверяет пробный запуск этой же команды.
    Check(Launch),
    /// В проекте чужие плагины: запрос ведёт Node.
    Node,
}

/// Тело запроса как JSON: пустое тело — `{}`.
pub(crate) fn read_body(body: &[u8]) -> Result<Value, (StatusCode, String)> {
    if body.len() > MAX_BODY_BYTES {
        return Err((StatusCode::PAYLOAD_TOO_LARGE, "Request body is too large".to_string()));
    }
    serde_json::from_slice(if body.is_empty() { b"{}" } else { body }).map_err(|_| (StatusCode::BAD_REQUEST, "Request body is not valid JSON".to_string()))
}

/// Проверить запрос возобновления. Отказ — код ответа и текст ошибки.
pub fn accept(place: &Place, runs_root: &Path, body: &[u8]) -> Result<Accepted, (StatusCode, String)> {
    let refuse = |status, message: &str| Err((status, message.to_string()));
    let raw = read_body(body)?;
    // Ровно два поля, оба — непустые строки.
    let field = |name: &str| raw.get(name).and_then(Value::as_str).filter(|text| !text.is_empty());
    let (Some(run), Some(from), Some(2)) = (field("run"), field("from"), raw.as_object().map(Map::len)) else {
        return refuse(StatusCode::BAD_REQUEST, "Request body does not match the format: run and from");
    };
    let Some((key, run_id)) = parse_run_address(Some(run)) else { return refuse(StatusCode::BAD_REQUEST, "run must look like <project>/<run>") };
    let paths = Paths::new(runs_root, &key, &run_id);
    if !paths.dir.exists() {
        return Err((StatusCode::NOT_FOUND, format!("Run {run_id} not found")));
    }
    if is_run_alive(&paths) {
        return refuse(StatusCode::CONFLICT, "The run is in progress: wait for it to finish before resuming");
    }
    let Some(cwd) = shown_projects(runs_root).into_iter().find(|(shown, _)| *shown == key).and_then(|(_, path)| path) else {
        return Err((StatusCode::BAD_REQUEST, format!("Project {key} is unknown to the projects.json index")));
    };

    let project = Path::new(&cwd);
    let resolved = place.resolve(project).map_err(|fault| (StatusCode::BAD_REQUEST, fault.message))?;
    if has_foreign_plugins(&resolved, project) {
        return Ok(Accepted::Node);
    }
    let launch = Launch { cwd: cwd.clone(), args: ["resume", &run_id, "--from", from].map(str::to_string).to_vec() };
    let Some(source) = Source::read(&paths.dir).ok().filter(Source::led_by_rust) else { return Ok(Accepted::Check(launch)) };
    // Входы — те, с которыми шёл прошлый прогон.
    let inputs: Map<String, Value> = source.manifest["inputs"].as_object().into_iter().flatten().map(|(name, value)| (name.clone(), Value::String(value.as_str().map_or_else(|| value.to_string(), str::to_string)))).collect();
    let engine_root = place.engine_root.to_string_lossy();
    let expanded = expand_pipeline(&ExpandOptions {
        pipeline_path: &burnex_document::paths::resolve(&cwd, source.manifest["pipeline_file"].as_str().unwrap_or_default()),
        config: &resolved.config,
        inputs: &inputs,
        engine_root: &engine_root,
        home: &place.user_home.to_string_lossy(),
        // Пайплайн пакета лежит вне проекта: его слои ищутся от корня проекта прогона, как у команды `resume`.
        project_root: source.manifest["pipeline_address"].as_str().and(source.manifest["project_root"].as_str()),
    })
    .map_err(|fault| (StatusCode::BAD_REQUEST, fault.message))?;
    if let Some(what) = unsupported(&expanded) {
        return Err((StatusCode::BAD_REQUEST, format!("Исполнитель на Rust пока не умеет: {what}")));
    }
    let planned = {
        let _one = PLANNING.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        plan(&expanded, &resolved.config, &source, project, Some(from), &engine_root)
    };
    if let Err(error) = planned {
        let message = error.downcast::<Refusal>().map_or_else(|_| "The run cannot be resumed from this job".to_string(), |refusal| refusal.message);
        return Err((StatusCode::BAD_REQUEST, message));
    }
    Ok(Accepted::Launch(launch))
}
