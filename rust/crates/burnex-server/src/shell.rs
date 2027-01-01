//! Экраны пайплайнов, которые строит Rust: оболочка интерфейса (таблица адресов, меню, дашборды, перечни экранов
//! и пакетов, каталог виджетов), очередь, предложения, проекты, настройки, пайплайны и экраны прогонов.
//! Модели строят `burnex-shellviews`, `burnex-backlog`, `burnex-knowledge`, `burnex-project` и `burnex-views`;
//! вызов, который модель не берёт (ответ 501), ведёт Node.

use std::path::PathBuf;

use axum::body::Bytes;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, Method, StatusCode, Uri};
use axum::response::Response;
use burnex_backlog::lock::LockWait;
use burnex_document::config::resolve::Resolved;
use burnex_document::strategy::StrategyKind;
use burnex_shellviews::{NOT_PORTED, Roots};
use serde_json::{Value, json};

use crate::{Shared, forward, node_fail, node_json, own_origin, project_place, schedule};

type Answer = Result<Value, (u16, Value)>;

/// Всё, что модель знает о вызове.
struct Call {
    roots: Roots,
    place: schedule::Place,
    runs_root: PathBuf,
    /// Каталог, из которого поднят демон.
    cwd: PathBuf,
    path: String,
    query: Vec<(String, String)>,
    body: String,
    now_ms: i64,
}

impl Call {
    fn now(&self) -> String {
        burnex_shellviews::exit_log::iso_from_ms(self.now_ms)
    }

    fn project(&self) -> burnex_project::Place {
        project_place(&self.place)
    }
}

type Model = fn(&Call) -> Answer;

const NODE: (u16, Value) = (NOT_PORTED, Value::Null);

fn worded(reply: Result<Value, (u16, String)>) -> Answer {
    reply.map_err(|(status, message)| (status, json!({ "error": message })))
}

/// Ответ с кодом вне 2xx — отказ с тем же телом.
fn coded(status: u16, body: Value) -> Answer {
    if (200..300).contains(&status) { Ok(body) } else { Err((status, body)) }
}

fn refused(refusal: burnex_project::Refusal) -> (u16, Value) {
    (refusal.status, json!({ "error": refusal.message }))
}

/// Настройки не читаются: конфигурация с ошибкой — отказ с её словами, чужой плагин — дело Node.
fn home_refusal(call: &Call) -> (u16, Value) {
    burnex_project::settings::home_fault(&call.project()).map_or(NODE, refused)
}

/// Конфигурация каталога сервера. Ошибку в проекте называет его карточка: остальным хватает настроек дома.
fn daemon_config(call: &Call) -> Result<Resolved, (u16, Value)> {
    call.place.resolve(&call.cwd).or_else(|_| call.place.resolve(&call.place.user_home)).map_err(|fault| (500, json!({ "error": fault.message })))
}

/// Экран пайплайнов. Проект с чужими плагинами знает только Node.
fn pipelines(call: &Call) -> Answer {
    let daemon = daemon_config(call)?;
    burnex_project::pipelines::build_pipelines(&call.project(), &call.runs_root, Some(&daemon.config), &call.now()).ok_or(NODE)
}

/// Экран прогонов: отказ несёт тело, которое знает маршрут.
fn view(call: &Call, reply: burnex_views::Reply) -> Answer {
    reply.map_err(|(status, message)| (status, burnex_views::error_body(&call.path, &message)))
}

/// Тело изменяющего запроса: пустое — `{}`.
fn json_body(body: &str) -> Result<Value, (u16, Value)> {
    if body.len() > burnex_shellviews::MAX_BODY_BYTES {
        return Err((413, json!({ "error": "Request body is too large" })));
    }
    serde_json::from_str(if body.is_empty() { "{}" } else { body }).map_err(|_| (400, json!({ "error": "Request body is not valid JSON" })))
}

/// Экран стратегий: файлы обоих слоёв и шаги пайплайнов проекта демона, которые их используют.
fn strategies_get(call: &Call, kind: StrategyKind) -> Answer {
    let project = call.roots.project_root.as_deref();
    let mut views = Vec::new();
    if let Some(root) = project.map(|root| root.to_string_lossy().into_owned()) {
        let daemon = daemon_config(call)?;
        let key = burnex_project::projects::shown_projects(&call.runs_root).into_iter().find(|(_, path)| path.as_deref() == Some(root.as_str())).map(|(key, _)| key).unwrap_or_default();
        let (pipelines, _) = burnex_project::pipelines::project_pipelines(&call.project(), &key, &root, &daemon.config).ok_or(NODE)?;
        views = pipelines.into_iter().map(|pipeline| pipeline.view).collect();
    }
    burnex_project::strategies::read_strategies(kind, &call.project(), project, &views, &call.now()).ok_or_else(|| home_refusal(call))
}

fn strategies_put(call: &Call, kind: StrategyKind) -> Answer {
    let body = json_body(&call.body)?;
    burnex_project::strategies::save_strategy(kind, &call.project(), call.roots.project_root.as_deref(), &body).ok_or_else(|| home_refusal(call))?
}

fn strategies_delete(call: &Call, kind: StrategyKind) -> Answer {
    let param = |name: &str| call.query.iter().find(|(key, _)| key == name).map(|(_, value)| value.as_str());
    burnex_project::strategies::delete_strategy(kind, &call.project(), call.roots.project_root.as_deref(), param("layer"), param("name"))
}

fn model_of(method: &Method, path: &str) -> Option<Model> {
    Some(match (method.as_str(), path) {
        ("GET", "/api/routes") => |call| worded(burnex_shellviews::routes::routes_get(&call.roots)),
        ("POST", "/api/routes") => |call| worded(burnex_shellviews::routes::routes_post(&call.roots, &call.body)),
        ("POST", "/api/nav") => |call| worded(burnex_shellviews::routes::nav_post(&call.roots, &call.body)),
        ("POST", "/api/nav/reset") => |call| worded(burnex_shellviews::routes::nav_reset_post(&call.roots, &call.body)),
        ("GET", "/api/dashboards") => |call| worded(burnex_shellviews::dashboards::dashboards_get(&call.roots)),
        ("POST", "/api/dashboards") => |call| worded(burnex_shellviews::dashboards::dashboards_post(&call.roots, &call.body)),
        ("GET", "/api/screens") => |call| worded(burnex_shellviews::screens::screens_get(&call.roots)),
        ("GET", "/api/packages") => |call| worded(burnex_shellviews::packages::packages_get(&call.roots)),
        ("GET", "/api/widgets/catalog") => |call| worded(burnex_shellviews::widgets::widgets_catalog_get(&call.roots.engine_root)),
        ("POST", "/api/widgets/install") => |call| burnex_shellviews::widgets::widgets_install_post(&call.runs_root.to_string_lossy(), &call.roots.engine_root, &call.body),
        ("GET", "/api/backlog") => |call| Ok(burnex_backlog::ui::backlog_overview(&burnex_backlog::ui::shown_projects(&call.runs_root), &call.now())),
        ("POST", "/api/backlog/move") => |call| {
            let reply = burnex_backlog::ui::move_item(&call.runs_root, &call.body, LockWait::default());
            coded(reply.status, reply.body)
        },
        ("POST", "/api/backlog/item") => |call| {
            let reply = burnex_backlog::ui::edit_item(&call.runs_root, &call.body, LockWait::default());
            coded(reply.status, reply.body)
        },
        ("POST", "/api/board/columns") => |call| {
            let reply = burnex_backlog::ui::add_column(&call.runs_root, &call.body);
            coded(reply.status, reply.body)
        },
        ("GET", "/api/proposals") => |call| burnex_knowledge::ui::proposals_get(&call.runs_root, &call.place.user_home, &call.place.burnex_home).map_err(|error| (500, json!({ "error": error.to_string() }))),
        ("POST", "/api/proposals") => |call| {
            let (status, reply) = burnex_knowledge::ui::proposals_post(&call.runs_root, &call.body);
            coded(status, reply)
        },
        ("GET", "/api/projects") => |call| Ok(burnex_project::projects::build_projects(&call.runs_root, &call.now())),
        ("POST", "/api/projects") => |call| burnex_project::projects::change_projects(&call.runs_root, "POST", &call.body, &call.now()).map_err(refused),
        ("DELETE", "/api/projects") => |call| burnex_project::projects::change_projects(&call.runs_root, "DELETE", &call.body, &call.now()).map_err(refused),
        ("GET", "/api/settings") => |call| burnex_project::settings::read_settings(&call.project()).ok_or_else(|| home_refusal(call)),
        ("PUT", "/api/settings") => |call| {
            let input = json_body(&call.body)?;
            burnex_project::settings::write_settings(&call.project(), &input).ok_or_else(|| home_refusal(call))?.map_err(refused)
        },
        ("GET", "/api/pipelines") => pipelines,
        ("PUT", "/api/pipelines/agents") => |call| {
            let input = json_body(&call.body)?;
            // Ответ — экран пайплайнов: если его строит только Node, он же ведёт и запись.
            pipelines(call)?;
            burnex_project::pipeline_agents::write_pipeline_agent(&call.project(), &input).ok_or_else(|| home_refusal(call))?.map_err(refused)?;
            pipelines(call)
        },
        ("GET", "/api/review-strategies") => |call| strategies_get(call, StrategyKind::Review),
        ("GET", "/api/discussion-strategies") => |call| strategies_get(call, StrategyKind::Discussion),
        ("PUT", "/api/review-strategies") => |call| strategies_put(call, StrategyKind::Review),
        ("PUT", "/api/discussion-strategies") => |call| strategies_put(call, StrategyKind::Discussion),
        ("DELETE", "/api/review-strategies") => |call| strategies_delete(call, StrategyKind::Review),
        ("DELETE", "/api/discussion-strategies") => |call| strategies_delete(call, StrategyKind::Discussion),
        ("GET", "/api/overview") => |call| view(call, burnex_views::overview(&call.runs_root, call.now_ms)),
        ("GET", "/api/run") => |call| view(call, burnex_views::run(&call.runs_root, &call.query)),
        ("GET", "/api/file") => |call| view(call, burnex_views::file(&call.runs_root, &call.query)),
        ("GET", "/api/step-output") => |call| view(call, burnex_views::step_output(&call.runs_root, &call.query)),
        ("GET", "/api/review-feed") => |call| view(call, burnex_views::review_feed(&call.runs_root, &call.query)),
        ("GET", "/api/discuss-feed") => |call| view(call, burnex_views::discuss_feed(&call.runs_root, &call.query)),
        ("GET", "/api/runs") => |call| view(call, burnex_views::runs(&call.runs_root, &call.query, call.now_ms)),
        ("GET", "/api/usage") => |call| view(call, burnex_views::usage(&call.runs_root, &call.query, call.now_ms)),
        ("DELETE", "/api/run") => |call| view(call, burnex_views::delete_run(&call.runs_root, &call.query)),
        ("DELETE", "/api/runs") => |call| view(call, burnex_views::delete_runs(&call.runs_root, &call.body)),
        ("DELETE", "/api/usage-records") => |call| view(call, burnex_views::delete_usage_records(&call.runs_root, &call.body)),
        ("GET", "/api/usage-records") => |call| view(call, burnex_views::usage_records(&call.runs_root, &call.query, call.now_ms)),
        _ => return None,
    })
}

/// Адреса, которые ведёт этот модуль; метод, которого модель не знает, получает отказ.
pub(crate) const PATHS: &[&str] = &[
    "/api/routes", "/api/nav", "/api/nav/reset", "/api/dashboards", "/api/screens", "/api/packages", "/api/widgets/catalog", "/api/widgets/install",
    "/api/backlog", "/api/backlog/move", "/api/backlog/item", "/api/board/columns", "/api/proposals", "/api/projects", "/api/settings", "/api/pipelines",
    "/api/overview", "/api/run", "/api/file", "/api/step-output", "/api/review-feed", "/api/discuss-feed", "/api/runs", "/api/usage", "/api/usage-records",
    "/api/pipelines/agents", "/api/review-strategies", "/api/discussion-strategies",
];

/// Таблица адресов и состав экранов при отключённых пайплайнах; остальные модели прежние.
fn model_without_pipelines(method: &Method, path: &str) -> Option<Model> {
    match (method.as_str(), path) {
        ("GET", "/api/routes") => Some(|call| worded(burnex_shellviews::routes::without_pipelines(&call.roots))),
        ("GET", "/api/screens") => Some(|call| Ok(burnex_shellviews::screens::without_pipelines(&call.roots))),
        _ => model_of(method, path),
    }
}

pub(crate) async fn screen(State(app): Shared, method: Method, uri: Uri, headers: HeaderMap, body: Bytes) -> Response {
    if let (Some(place), true) = (app.place.clone(), method == Method::POST && uri.path() == "/api/run") {
        return crate::run_launch(app, place, headers, body).await;
    }
    let Some(place) = app.place.clone() else { return forward(&app, method, uri, headers, body).await };
    let found = if app.pipelines().is_ok() { model_of(&method, uri.path()) } else { model_without_pipelines(&method, uri.path()) };
    let Some(model) = found else { return crate::no_action(State(app), method, uri, headers, body).await };
    if method != Method::GET && !own_origin(&headers, app.port) {
        return node_fail(StatusCode::FORBIDDEN, "Request came from a foreign origin");
    }
    let Ok(Query(query)) = Query::<Vec<(String, String)>>::try_from_uri(&uri) else { return node_fail(StatusCode::BAD_REQUEST, "Malformed query string") };
    let cwd = match std::env::current_dir() {
        Ok(cwd) => cwd,
        Err(error) => return node_fail(StatusCode::INTERNAL_SERVER_ERROR, error),
    };
    let call = Call {
        roots: Roots { home: place.user_home.clone(), project_root: app.kernel.paths.project.clone(), engine_root: place.engine_root.clone() },
        runs_root: schedule::runs_root(&place),
        place,
        cwd,
        path: uri.path().to_string(),
        query,
        body: String::from_utf8_lossy(&body).into_owned(),
        now_ms: std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |elapsed| elapsed.as_millis() as i64),
    };
    // Модели читают и пишут файлы: вне потока, который обслуживает соединения.
    match tokio::task::spawn_blocking(move || model(&call)).await {
        Ok(Ok(view)) => node_json(StatusCode::OK, &view),
        Ok(Err((status, refusal))) if status != NOT_PORTED => node_json(StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR), &refusal),
        Ok(Err(_)) => forward(&app, method, uri, headers, body).await,
        Err(error) => node_fail(StatusCode::INTERNAL_SERVER_ERROR, error),
    }
}
