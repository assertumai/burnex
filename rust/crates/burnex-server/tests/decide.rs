//! Решение с экрана: `POST /api/run/decision` проверяет запрос по ожиданию прогона
//! и отвечает теми же кодами и текстами, что сервер на Node.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::http::StatusCode;
use burnex_kernel::{Kernel, Paths};
use burnex_server::decide::{Launch, accept};
use burnex_server::schedule::Place;
use serde_json::{Value, json};

const RUN: &str = "2026-03-05T06-00-00Z-abc123";

/// Дом с одним проектом и прогоном, который ждёт решения на шаге `ship/approve`.
fn prepare(root: &Path) -> (PathBuf, PathBuf) {
    let (home, project) = (root.join("home"), root.join("project"));
    let runs = home.join(".burnex/runs");
    let run = runs.join("key1").join(RUN);
    fs::create_dir_all(&run).unwrap();
    fs::create_dir_all(&project).unwrap();
    fs::write(home.join(".burnex/config.yml"), "version: 1\n").unwrap();
    fs::write(runs.join("projects.json"), json!({ "key1": { "path": project } }).to_string()).unwrap();
    let awaiting = json!([{ "wait_id": "0123456789abcdef", "job": "ship", "step": "approve", "since": "2026-03-05T06:00:00.000Z", "outcomes": { "ok": { "effect": "continue" }, "no": { "effect": "reject" } } }]);
    fs::write(run.join("status.json"), json!({ "status": "running", "awaiting": awaiting }).to_string()).unwrap();
    (home, project)
}

#[test]
fn request_is_checked_against_the_awaiting_decision() {
    let work = tempfile::tempdir().unwrap();
    let (home, project) = prepare(work.path());
    let runs = home.join(".burnex/runs");
    let ask = |body: Value| accept(&runs, body.to_string().as_bytes());
    let refused = |body: Value| ask(body).unwrap_err();
    let run = format!("key1/{RUN}");

    let launch = ask(json!({ "run": run, "outcome": "no", "step": "ship/approve", "reason": "рано" })).unwrap();
    assert_eq!(launch, Launch { cwd: project.to_string_lossy().to_string(), args: ["decide", RUN, "no", "--step", "ship/approve", "--reason", "рано"].map(str::to_string).to_vec() });
    assert_eq!(ask(json!({ "run": run, "outcome": "ok" })).unwrap().args, ["decide", RUN, "ok"]);

    assert_eq!(accept(&runs, b"{").unwrap_err(), (StatusCode::BAD_REQUEST, "Request body is not valid JSON".to_string()));
    assert!(refused(json!({ "run": run })).1.starts_with("Request body does not match the format"));
    assert!(refused(json!({ "run": run, "outcome": "ok", "extra": "x" })).1.starts_with("Request body does not match the format"));
    assert_eq!(refused(json!({ "run": RUN, "outcome": "ok" })).1, "run must look like <project>/<run>");
    assert_eq!(refused(json!({ "run": format!("../{RUN}"), "outcome": "ok" })).1, "run must look like <project>/<run>");
    assert_eq!(refused(json!({ "run": format!("other/{RUN}"), "outcome": "ok" })).1, "Project other is unknown to the projects.json index");
    assert_eq!(refused(json!({ "run": "key1/missing", "outcome": "ok" })), (StatusCode::NOT_FOUND, "Run missing not found".to_string()));
    assert_eq!(refused(json!({ "run": run, "outcome": "maybe" })).1, "Исход maybe не входит в перечень ожидания");
    assert_eq!(refused(json!({ "run": run, "outcome": "no" })).1, "Отклонение требует причины");
    assert_eq!(refused(json!({ "run": run, "outcome": "ok", "step": "sign" })).1, "Прогон не ждёт решения на шаге sign");
}

#[tokio::test]
async fn route_refuses_foreign_pages_and_bad_requests_without_node() {
    let work = tempfile::tempdir().unwrap();
    let (home, _project) = prepare(&work.path().canonicalize().unwrap());
    let place = Place { burnex_home: home.join(".burnex"), user_home: home.clone(), engine_root: PathBuf::from(env!("CARGO_MANIFEST_DIR")) };
    let kernel = Arc::new(Kernel::new(Paths::new(home.join(".burnex"), None), Vec::new()));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(burnex_server::serve(listener, kernel, None, Some(place)));

    let client = reqwest::Client::new();
    let post = |body: Value| client.post(format!("http://127.0.0.1:{port}/api/run/decision")).json(&body);
    let answer = post(json!({ "run": format!("key1/{RUN}"), "outcome": "maybe" })).send().await.unwrap();
    assert_eq!(answer.status(), StatusCode::BAD_REQUEST);
    assert_eq!(answer.json::<Value>().await.unwrap(), json!({ "error": "Исход maybe не входит в перечень ожидания" }));

    let foreign = post(json!({ "run": format!("key1/{RUN}"), "outcome": "ok" })).header("origin", "http://evil.example").send().await.unwrap();
    assert_eq!(foreign.status(), StatusCode::FORBIDDEN);
    assert_eq!(foreign.json::<Value>().await.unwrap(), json!({ "error": "Request came from a foreign origin" }));
}
