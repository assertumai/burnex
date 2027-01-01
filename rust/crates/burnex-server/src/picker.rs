//! `POST /api/projects/pick`: системный диалог выбора папки на машине демона. Страница в браузере
//! пути выбранной папки не узнаёт, поэтому диалог открывает сервер.

use axum::extract::State;
use axum::http::{HeaderMap, Method, StatusCode, Uri};
use axum::response::Response;
use burnex_journal::clock::{iso, now_ms};
use burnex_project::projects::{add_project, build_projects};
use serde_json::json;

use crate::exec::{Ended, Spawn, run};
use crate::{Shared, forward, node_fail, node_json, own_origin, schedule};

const COMMAND: &[&str] = if cfg!(target_os = "macos") {
    &["osascript", "-e", "tell current application to activate", "-e", "POSIX path of (choose folder with prompt \"Select a project folder\")"]
} else {
    &["zenity", "--file-selection", "--directory", "--title=Select a project folder"]
};

pub(crate) async fn pick(State(app): Shared, method: Method, uri: Uri, headers: HeaderMap) -> Response {
    let Some(place) = app.place.clone() else { return forward(&app, method, uri, headers, Default::default()).await };
    if !own_origin(&headers, app.port) {
        return node_fail(StatusCode::FORBIDDEN, "Request came from a foreign origin");
    }
    let argv: Vec<String> = COMMAND.iter().map(|word| (*word).to_string()).collect();
    // Срока нет: человек выбирает папку столько, сколько ему нужно. Закрытая страница диалог снимает.
    let picked = match run(Spawn { argv: &argv, cwd: &place.user_home, env: None, stdin: "", timeout: None }).await {
        Ended::NotStarted(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return node_fail(StatusCode::BAD_REQUEST, format!("Folder picker needs {}, which is not installed: POST /api/projects with a path instead", COMMAND[0]));
        }
        // Отмена диалога — ненулевой код возврата.
        Ended::Exited { code: Some(0), stdout, .. } => Some(stdout.trim().to_string()).filter(|path| !path.is_empty()),
        _ => None,
    };
    let answer = tokio::task::spawn_blocking(move || {
        let (runs_root, now) = (schedule::runs_root(&place), iso(now_ms()));
        if let Some(path) = &picked {
            add_project(&runs_root, path, &now)?;
        }
        let mut view = build_projects(&runs_root, &now);
        if picked.is_none() {
            view["canceled"] = json!(true);
        }
        Ok::<_, burnex_project::Refusal>(view)
    });
    match answer.await {
        Ok(Ok(view)) => node_json(StatusCode::OK, &view),
        Ok(Err(refusal)) => node_fail(StatusCode::from_u16(refusal.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR), refusal.message),
        Err(error) => node_fail(StatusCode::INTERNAL_SERVER_ERROR, error),
    }
}
