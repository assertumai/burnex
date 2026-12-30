//! Экраны пайплайнов, которые строит Rust: оболочка интерфейса (таблица адресов, меню, дашборды, перечни экранов
//! и пакетов, каталог виджетов), очередь, предложения, проекты, настройки, пайплайны и экраны прогонов.
//! Модели строят `burnex-shellviews`, `burnex-backlog`, `burnex-knowledge`, `burnex-project` и `burnex-views`;
//! вызов, который модель не берёт (ответ 501), ведёт Node.

use std::path::PathBuf;

use axum::body::Bytes;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use burnex_backlog::lock::LockWait;
use burnex_shellviews::{NOT_PORTED, Roots};
use serde_json::{Value, json};

use crate::{Shared, fail, forward, own_origin, schedule};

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
        burnex_project::Place { burnex_home: self.place.burnex_home.clone(), user_home: self.place.user_home.clone(), engine_root: self.place.engine_root.clone() }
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

/// Экран прогонов: отказ несёт тело, которое знает маршрут.
fn view(call: &Call, reply: burnex_views::Reply) -> Answer {
    reply.map_err(|(status, message)| (status, burnex_views::error_body(&call.path, &message)))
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
        ("GET", "/api/proposals") => |call| burnex_knowledge::ui::proposals_get(&call.runs_root, &call.place.user_home, &call.place.burnex_home).map_err(|_| NODE),
        ("POST", "/api/proposals") => |call| {
            let (status, reply) = burnex_knowledge::ui::proposals_post(&call.runs_root, &call.body);
            coded(status, reply)
        },
        ("GET", "/api/projects") => |call| Ok(burnex_project::projects::build_projects(&call.runs_root, &call.now())),
        ("POST", "/api/projects") => |call| burnex_project::projects::change_projects(&call.runs_root, "POST", &call.body, &call.now()).map_err(refused),
        ("DELETE", "/api/projects") => |call| burnex_project::projects::change_projects(&call.runs_root, "DELETE", &call.body, &call.now()).map_err(refused),
        ("GET", "/api/settings") => |call| burnex_project::settings::read_settings(&call.project()).ok_or(NODE),
        ("PUT", "/api/settings") => |call| {
            let input: Value = serde_json::from_str(&call.body).map_err(|_| NODE)?;
            burnex_project::settings::write_settings(&call.project(), &input).ok_or(NODE)?.map_err(refused)
        },
        ("GET", "/api/pipelines") => |call| {
            let daemon = call.place.resolve(&call.cwd).map_err(|_| NODE)?;
            burnex_project::pipelines::build_pipelines(&call.project(), &call.runs_root, Some(&daemon.config), &call.now()).ok_or(NODE)
        },
        ("GET", "/api/overview") => |call| view(call, burnex_views::overview(&call.runs_root, call.now_ms)),
        ("GET", "/api/run") => |call| view(call, burnex_views::run(&call.runs_root, &call.query)),
        ("GET", "/api/file") => |call| view(call, burnex_views::file(&call.runs_root, &call.query)),
        ("GET", "/api/step-output") => |call| view(call, burnex_views::step_output(&call.runs_root, &call.query)),
        ("GET", "/api/review-feed") => |call| view(call, burnex_views::review_feed(&call.runs_root, &call.query)),
        ("GET", "/api/discuss-feed") => |call| view(call, burnex_views::discuss_feed(&call.runs_root, &call.query)),
        ("GET", "/api/runs") => |call| view(call, burnex_views::runs(&call.runs_root, &call.query, call.now_ms)),
        ("GET", "/api/usage") => |call| view(call, burnex_views::usage(&call.runs_root, &call.query, call.now_ms)),
        ("GET", "/api/usage-records") => |call| view(call, burnex_views::usage_records(&call.runs_root, &call.query, call.now_ms)),
        _ => return None,
    })
}

/// Адреса, которые ведёт этот модуль; метод, которого модель не знает, уходит Node.
pub(crate) const PATHS: &[&str] = &[
    "/api/routes", "/api/nav", "/api/nav/reset", "/api/dashboards", "/api/screens", "/api/packages", "/api/widgets/catalog", "/api/widgets/install",
    "/api/backlog", "/api/backlog/move", "/api/backlog/item", "/api/board/columns", "/api/proposals", "/api/projects", "/api/settings", "/api/pipelines",
    "/api/overview", "/api/run", "/api/file", "/api/step-output", "/api/review-feed", "/api/discuss-feed", "/api/runs", "/api/usage", "/api/usage-records",
];

pub(crate) async fn screen(State(app): Shared, method: Method, uri: Uri, headers: HeaderMap, body: Bytes) -> Response {
    let (Some(place), Some(model)) = (app.pipelines.clone(), model_of(&method, uri.path())) else { return forward(&app, method, uri, headers, body).await };
    if method != Method::GET && !own_origin(&headers, app.port) {
        return fail(StatusCode::FORBIDDEN, "Request came from a foreign origin");
    }
    let (Some(runs_root), Ok(cwd), Ok(Query(query))) = (schedule::runs_root(&place), std::env::current_dir(), Query::<Vec<(String, String)>>::try_from_uri(&uri)) else {
        return forward(&app, method, uri, headers, body).await;
    };
    let call = Call {
        roots: Roots { home: place.user_home.clone(), project_root: app.kernel.paths.project.clone(), engine_root: place.engine_root.clone() },
        place,
        runs_root,
        cwd,
        path: uri.path().to_string(),
        query,
        body: String::from_utf8_lossy(&body).into_owned(),
        now_ms: std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |elapsed| elapsed.as_millis() as i64),
    };
    // Модели читают и пишут файлы: вне потока, который обслуживает соединения.
    match tokio::task::spawn_blocking(move || model(&call)).await {
        Ok(Ok(view)) => axum::Json(view).into_response(),
        Ok(Err((status, refusal))) if status != NOT_PORTED => (StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR), axum::Json(refusal)).into_response(),
        _ => forward(&app, method, uri, headers, body).await,
    }
}
