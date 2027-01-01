//! Запуск и возобновление прогона с экрана, восстановление журнала оборванного
//! прогона и остальные адреса, которые сервер Rust ведёт сам: коды и тексты те же,
//! что у сервера на Node.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use axum::http::StatusCode;
use burnex_kernel::{Kernel, Paths};
use burnex_server::decide::Launch;
use burnex_server::recover::{RunnerExit, finalize_interrupted_run, signal_name};
use burnex_server::schedule::Place;
use burnex_server::{launch, resume};
use serde_json::{Value, json};

const RUN: &str = "2026-03-05T06-00-00Z-abc123";

fn place(home: &Path, engine: &Path) -> Place {
    Place { burnex_home: home.join(".burnex"), user_home: home.to_path_buf(), engine_root: engine.to_path_buf() }
}

fn manifest(project: &Path, pid: u32) -> Value {
    json!({
        "run_id": RUN, "pipeline": "linear", "pipeline_file": "pipeline.yml", "lock_hash": "h", "project_root": project,
        "workspace": { "mode": "cwd" }, "inputs": {}, "git": {}, "backends": {},
        "started_at": burnex_journal::clock::iso(burnex_journal::clock::now_ms()), "pid": pid,
    })
}

fn status(value: &str) -> Value {
    json!({
        "run_id": RUN, "pipeline": "linear", "lock_hash": "h", "status": value, "workspace": { "mode": "cwd" }, "inputs": {},
        "jobs": [{ "id": "build", "status": "success", "steps": [] }, { "id": "check", "status": value, "started_at": "2026-03-05T06:00:01.000Z", "steps": [] }],
        "budget": { "tokens_used": 0, "wallclock_ms": 5 }, "wake_at": "2026-03-05T07:00:00.000Z", "updated_at": "2026-03-05T06:00:05.000Z",
    })
}

/// Дом с проектом, в котором два пайплайна, и прогоном `key1/RUN`, который ведёт процесс `pid`.
fn prepare(root: &Path, run_status: &str, pid: u32) -> (PathBuf, PathBuf, PathBuf) {
    let (home, project, engine) = (root.join("home"), root.join("project"), root.join("engine"));
    let runs = home.join(".burnex/runs");
    let run = runs.join("key1").join(RUN);
    fs::create_dir_all(&run).unwrap();
    fs::create_dir_all(project.join(".burnex/pipelines")).unwrap();
    fs::create_dir_all(engine.join("src/builtin/pipelines")).unwrap();
    fs::write(engine.join("src/builtin/pipelines/migrate-widgets.yml"), "version: 1\nkind: pipeline\nname: migrate-widgets\n").unwrap();
    fs::write(home.join(".burnex/config.yml"), "version: 1\n").unwrap();
    fs::write(project.join("burnex.yml"), "version: 1\nkind: pipeline\nname: main\njobs:\n  build:\n    steps:\n      - id: go\n        run: echo go\n").unwrap();
    fs::write(project.join(".burnex/pipelines/extra.yml"), "version: 1\nkind: pipeline\nname: extra\njobs:\n  build:\n    steps:\n      - id: go\n        run: echo go\n").unwrap();
    fs::write(runs.join("projects.json"), json!({ "key1": { "path": project } }).to_string()).unwrap();
    fs::write(run.join("run.json"), manifest(&project, pid).to_string()).unwrap();
    fs::write(run.join("status.json"), status(run_status).to_string()).unwrap();
    (home, project, engine)
}

#[test]
fn launch_request_is_checked_like_node_does() {
    let work = tempfile::tempdir().unwrap();
    let (home, project, engine) = prepare(work.path(), "failed", 1);
    let (place, runs) = (place(&home, &engine), home.join(".burnex/runs"));
    let ask = |body: Value| launch::accept(&place, &runs, body.to_string().as_bytes());
    let refused = |body: Value| ask(body).unwrap_err().1;
    let shape = |body: Value| refused(body).strip_prefix("Request body does not match the format: ").map(str::to_string).expect("отказ формы");

    assert_eq!(launch::accept(&place, &runs, b"{").unwrap_err(), (StatusCode::BAD_REQUEST, "Request body is not valid JSON".to_string()));
    assert_eq!(launch::accept(&place, &runs, &vec![b' '; 64 * 1024 + 1]).unwrap_err(), (StatusCode::PAYLOAD_TOO_LARGE, "Request body is too large".to_string()));
    assert_eq!(shape(json!([1])), "Invalid input: expected object, received array");
    assert_eq!(shape(json!({})), "Invalid input: expected string, received undefined");
    assert_eq!(shape(json!({ "project": "", "pipeline": "burnex.yml" })), "Too small: expected string to have >=1 characters");
    assert_eq!(shape(json!({ "project": "key1", "pipeline": 5 })), "Invalid input: expected string, received number");
    let with = |extra: Value| {
        let mut body = json!({ "project": "key1", "pipeline": "burnex.yml" });
        body.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        body
    };
    assert_eq!(shape(with(json!({ "inputs": [] }))), "Invalid input: expected record, received array");
    assert_eq!(shape(with(json!({ "inputs": { "1a": "x" } }))), "Invalid key in record");
    assert_eq!(shape(with(json!({ "env": { "B-C": "x" } }))), "Invalid key in record");
    assert_eq!(shape(with(json!({ "inputs": { "a": 5 } }))), "Invalid input: expected string, received number");
    assert_eq!(shape(with(json!({ "inputs": { "a": "x\ny" } }))), "input value must fit on a single line");
    assert_eq!(shape(with(json!({ "inputs": { "a": "x".repeat(501) } }))), "Too big: expected string to have <=500 characters");
    assert_eq!(shape(with(json!({ "env": { "A": "x\r" } }))), "env value must fit on a single line");
    assert_eq!(shape(with(json!({ "shadow": "yes" }))), "Invalid input: expected boolean, received string");
    assert_eq!(shape(with(json!({ "agent": 5 }))), "agent must be a string");
    assert_eq!(shape(with(json!({ "agent": "-x" }))), "agent: letters, digits, hyphen and underscore, no leading hyphen");
    assert_eq!(shape(with(json!({ "zzz": 1 }))), "Unrecognized key: \"zzz\"");
    assert_eq!(shape(with(json!({ "scheduled": {}, "zzz": 1 }))), "Unrecognized keys: \"scheduled\", \"zzz\"");

    assert_eq!(refused(json!({ "project": "nope", "pipeline": "burnex.yml" })), "Project nope is unknown to the projects.json index");
    assert_eq!(refused(json!({ "project": "key1", "pipeline": "other.yml" })), "Pipeline other.yml not found among the files of project key1");
    assert_eq!(refused(json!({ "project": "key1", "pipeline": "../project/burnex.yml" })), "Pipeline ../project/burnex.yml not found among the files of project key1");
    assert_eq!(refused(json!({ "project": "key1", "pipeline": "burnex:nope" })), "Pipeline burnex:nope is not shipped by the burnex package. The package ships: migrate-widgets");

    let cwd = project.to_string_lossy().to_string();
    let args = |words: &[&str]| words.iter().map(|word| word.to_string()).collect::<Vec<String>>();
    assert_eq!(ask(json!({ "project": "key1", "pipeline": "burnex.yml" })).unwrap(), launch::RunLaunch { launch: Launch { cwd: cwd.clone(), args: args(&["run", "burnex.yml"]) }, project_key: "key1".to_string() });
    assert_eq!(ask(json!({ "project": "key1", "pipeline": "burnex:migrate-widgets", "shadow": false })).unwrap().launch.args, args(&["run", "burnex:migrate-widgets"]));
    let full = ask(json!({ "project": "key1", "pipeline": ".burnex/pipelines/extra.yml", "agent": "claude", "shadow": true, "env": { "A": "1" }, "inputs": { "item": "one", "b-c": "мир" } })).unwrap();
    assert_eq!(full.launch.args, args(&["run", ".burnex/pipelines/extra.yml", "--input", "item=one", "--input", "b-c=мир", "--env", "A=1", "--shadow", "--agent", "claude"]));
}

#[test]
fn resume_request_is_checked_before_the_plan() {
    let work = tempfile::tempdir().unwrap();
    let (home, _project, engine) = prepare(work.path(), "failed", 1);
    let (place, runs) = (place(&home, &engine), home.join(".burnex/runs"));
    let ask = |body: Value| resume::accept(&place, &runs, body.to_string().as_bytes());
    let refused = |body: Value| ask(body).unwrap_err();
    let run = format!("key1/{RUN}");
    let format = (StatusCode::BAD_REQUEST, "Request body does not match the format: run and from".to_string());

    assert_eq!(resume::accept(&place, &runs, b"{").unwrap_err(), (StatusCode::BAD_REQUEST, "Request body is not valid JSON".to_string()));
    assert_eq!(resume::accept(&place, &runs, b"").unwrap_err(), format);
    assert_eq!(refused(json!({ "run": run })), format);
    assert_eq!(refused(json!({ "run": run, "from": "" })), format);
    assert_eq!(refused(json!({ "run": run, "from": "build", "extra": 1 })), format);
    assert_eq!(refused(json!({ "run": "nope", "from": "build" })).1, "run must look like <project>/<run>");
    assert_eq!(refused(json!({ "run": "key1/missing", "from": "build" })), (StatusCode::NOT_FOUND, "Run missing not found".to_string()));
    fs::create_dir_all(runs.join("ghost/run1")).unwrap();
    assert_eq!(refused(json!({ "run": "ghost/run1", "from": "build" })).1, "Project ghost is unknown to the projects.json index");
    // Прогон вёл Node: годность проверяет пробный запуск команды.
    assert!(matches!(ask(json!({ "run": run, "from": "build" })).unwrap(), resume::Accepted::Check(launch) if launch.args == ["resume", RUN, "--from", "build"]));

    // Прогон исполнителя Rust, чей пайплайн сегодня не раскрывается: отказ остаётся на кнопке.
    let manifest_file = runs.join("key1").join(RUN).join("run.json");
    let mut manifest: Value = serde_json::from_str(&fs::read_to_string(&manifest_file).unwrap()).unwrap();
    manifest["executor"] = json!("rust");
    fs::write(&manifest_file, manifest.to_string()).unwrap();
    assert_eq!(refused(json!({ "run": run, "from": "build" })).0, StatusCode::BAD_REQUEST);
}

#[test]
fn live_run_is_not_resumed() {
    let work = tempfile::tempdir().unwrap();
    let (home, _project, engine) = prepare(work.path(), "running", std::process::id());
    let refusal = resume::accept(&place(&home, &engine), &home.join(".burnex/runs"), json!({ "run": format!("key1/{RUN}"), "from": "build" }).to_string().as_bytes()).unwrap_err();
    assert_eq!(refusal, (StatusCode::CONFLICT, "The run is in progress: wait for it to finish before resuming".to_string()));
}

#[test]
fn journal_of_a_killed_runner_is_brought_to_failure() {
    let work = tempfile::tempdir().unwrap();
    let (home, _project, _engine) = prepare(work.path(), "running", 4242);
    let runs = home.join(".burnex/runs");
    let run = runs.join("key1").join(RUN);
    fs::write(run.join("events.ndjson"), "{\"ts\":\"2026-03-05T06:00:00.000Z\",\"seq\":0,\"kind\":\"run.started\"}\n{\"ts\":\"2026-03-05T06:00:01.000Z\",\"seq\":1,\"kind\":\"job.started\",\"job\":\"check\"}\n{\"обор").unwrap();
    fs::write(run.join("usage.json"), json!({ "run_id": RUN, "partial": true, "total": { "tokens_in": 0, "tokens_out": 0, "cache_read": 0, "cache_write": 0, "billable_tokens": 0, "wallclock_ms": 5 }, "unreported": [], "jobs": {} }).to_string()).unwrap();
    let read = |name: &str| serde_json::from_str::<Value>(&fs::read_to_string(run.join(name)).unwrap()).unwrap();

    // Чужой процесс журнала не трогает.
    assert!(!finalize_interrupted_run(&runs, "key1", &RunnerExit { pid: 1, exit_code: Some(1), signal: None }).unwrap());
    assert_eq!(read("status.json")["status"], "running");

    assert_eq!(signal_name(9), "SIGKILL");
    let exit = RunnerExit { pid: 4242, exit_code: None, signal: Some(signal_name(9)) };
    assert!(finalize_interrupted_run(&runs, "key1", &exit).unwrap());
    let status = read("status.json");
    assert_eq!(status["status"], "failed");
    assert_eq!(status.get("wake_at"), None);
    assert_eq!(status["jobs"][0]["status"], "success");
    assert_eq!(status["jobs"][1]["status"], "failed");
    assert_eq!(status["jobs"][1]["reason"], "runner завершился без терминальной записи журнала (pid 4242, сигнал SIGKILL)");
    assert_eq!(status["resume"], json!({ "command": "burnex resume abc123 --from check", "blocked_by": "check" }));
    // Новые поля встают в конец записи, как у Node.
    assert_eq!(status["jobs"][1].as_object().unwrap().keys().collect::<Vec<_>>(), ["id", "status", "started_at", "steps", "reason", "finished_at"]);
    let manifest = read("run.json");
    assert_eq!((&manifest["status"], &manifest["exit_code"], manifest["finished_at"].is_string()), (&json!("failed"), &json!(2), true));
    assert_eq!(read("usage.json").get("partial"), None);
    let events: Vec<Value> = fs::read_to_string(run.join("events.ndjson")).unwrap().lines().filter_map(|line| serde_json::from_str(line).ok()).collect();
    let tail: Vec<Value> = events[2..].iter().cloned().map(|mut event| event.as_object_mut().unwrap().shift_remove("ts").map(|_| event).unwrap()).collect();
    assert_eq!(tail, [json!({ "seq": 2, "kind": "run.interrupted", "pid": 4242, "exit_code": null, "signal": "SIGKILL", "detail": "runner завершился без терминальной записи журнала" }), json!({ "seq": 3, "kind": "run.finished", "status": "failed", "exit_code": 2 })]);

    // Повторный вызов ничего не меняет.
    assert!(!finalize_interrupted_run(&runs, "key1", &exit).unwrap());
    assert_eq!(fs::read_to_string(run.join("events.ndjson")).unwrap().lines().count(), 5);
}

/// Прогон кончился успехом: журнал событий при его завершении не читается вовсе.
#[test]
fn journal_of_a_finished_run_is_not_read() {
    let work = tempfile::tempdir().unwrap();
    let (home, _project, _engine) = prepare(work.path(), "success", 4242);
    let runs = home.join(".burnex/runs");
    // Чтение именованного канала без писателя не вернулось бы никогда.
    assert!(std::process::Command::new("mkfifo").arg(runs.join("key1").join(RUN).join("events.ndjson")).status().unwrap().success());
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || sender.send(finalize_interrupted_run(&runs, "key1", &RunnerExit { pid: 4242, exit_code: Some(0), signal: None }).unwrap()));
    assert!(!receiver.recv_timeout(Duration::from_secs(20)).expect("журнал законченного прогона читается"));
}

/// Последняя строка оборвана посреди буквы: события до неё не теряются, нумерация продолжается.
#[test]
fn journal_torn_inside_a_letter_keeps_its_numbering() {
    let work = tempfile::tempdir().unwrap();
    let (home, _project, _engine) = prepare(work.path(), "running", 4242);
    let runs = home.join(".burnex/runs");
    let file = runs.join("key1").join(RUN).join("events.ndjson");
    fs::write(&file, b"{\"ts\":\"2026-03-05T06:00:00.000Z\",\"seq\":7,\"kind\":\"run.started\"}\n{\"detail\":\"\xd0").unwrap();
    assert!(finalize_interrupted_run(&runs, "key1", &RunnerExit { pid: 4242, exit_code: None, signal: None }).unwrap());
    let numbers: Vec<Option<i64>> = String::from_utf8_lossy(&fs::read(&file).unwrap()).lines().map(|line| serde_json::from_str::<Value>(line).ok()?["seq"].as_i64()).collect();
    assert_eq!(numbers, [Some(7), None, Some(8), Some(9)]);
}

async fn serve(home: &Path, engine: &Path) -> u16 {
    let kernel = Arc::new(Kernel::new(Paths::new(home.join(".burnex"), None), Vec::new()));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(burnex_server::serve(listener, kernel, None, Some(place(home, engine))));
    port
}

#[tokio::test(flavor = "multi_thread")]
async fn routes_refuse_foreign_pages_and_bad_requests_without_node() {
    let work = tempfile::tempdir().unwrap();
    let root = work.path().canonicalize().unwrap();
    let (home, _project, engine) = prepare(&root, "running", std::process::id());
    fs::create_dir_all(engine.join("dist/vendor")).unwrap();
    fs::write(engine.join("dist/vendor/mermaid.min.js"), "\"use strict\";").unwrap();
    let port = serve(&home, &engine).await;
    let client = reqwest::Client::new();
    let url = |path: &str| format!("http://127.0.0.1:{port}{path}");
    let run = format!("key1/{RUN}");
    let node_headers = |answer: &reqwest::Response| (answer.headers()["content-type"].to_str().unwrap().to_string(), answer.headers()["cache-control"].to_str().unwrap().to_string());
    let json_headers = ("application/json; charset=utf-8".to_string(), "no-store".to_string());

    // Изменяющий запрос чужой страницы не доходит до проверки тела.
    for (method, path) in [("POST", "/api/run"), ("POST", "/api/run/resume"), ("DELETE", "/api/run?run=key1/x"), ("DELETE", "/api/runs"), ("DELETE", "/api/usage-records"), ("PUT", "/api/review-strategies"), ("DELETE", "/api/discussion-strategies"), ("PUT", "/api/pipelines/agents")] {
        let answer = client.request(method.parse().unwrap(), url(path)).header("origin", "http://evil.example").body("{}").send().await.unwrap();
        assert_eq!(answer.status(), StatusCode::FORBIDDEN, "{method} {path}");
        assert_eq!(node_headers(&answer), json_headers);
        assert_eq!(answer.json::<Value>().await.unwrap(), json!({ "error": "Request came from a foreign origin" }), "{method} {path}");
    }

    let launch = client.post(url("/api/run")).json(&json!({ "project": "nope", "pipeline": "burnex.yml" })).send().await.unwrap();
    assert_eq!((launch.status(), node_headers(&launch)), (StatusCode::BAD_REQUEST, json_headers.clone()));
    assert_eq!(launch.json::<Value>().await.unwrap(), json!({ "error": "Project nope is unknown to the projects.json index" }));

    let resumed = client.post(url("/api/run/resume")).header("origin", format!("http://127.0.0.1:{port}")).json(&json!({ "run": run, "from": "build" })).send().await.unwrap();
    assert_eq!(resumed.status(), StatusCode::CONFLICT);
    let deleted = client.delete(url(&format!("/api/run?run={run}"))).send().await.unwrap();
    assert_eq!(deleted.status(), StatusCode::CONFLICT);
    assert_eq!(deleted.json::<Value>().await.unwrap(), json!({ "error": "The run is in progress: stop it before deleting" }));
    let group = client.delete(url("/api/runs")).json(&json!({ "runs": [run, "key1/missing"] })).send().await.unwrap();
    assert_eq!(group.json::<Value>().await.unwrap(), json!({ "outcomes": [{ "address": run, "outcome": "skipped_alive" }, { "address": "key1/missing", "outcome": "skipped_missing" }], "freedBytes": 0 }));
    let records = client.delete(url("/api/usage-records")).json(&json!({ "records": ["bad"] })).send().await.unwrap();
    assert_eq!(records.json::<Value>().await.unwrap(), json!({ "error": "Record address must look like <project>/<run>: bad" }));
    let unnamed = client.delete(url("/api/review-strategies")).send().await.unwrap();
    assert_eq!((unnamed.status(), unnamed.json::<Value>().await.unwrap()), (StatusCode::BAD_REQUEST, json!({ "error": "Name the layer and the strategy to delete" })));

    let render = client.get(url(&format!("/api/design-render?run={run}&job=build&step=go&format=pdf"))).send().await.unwrap();
    assert_eq!((render.status(), render.json::<Value>().await.unwrap()), (StatusCode::BAD_REQUEST, json!({ "error": "format must be one of: html, openspec" })));
    let missing = client.get(url(&format!("/api/design-render?run={run}&job=build&step=go&format=html"))).send().await.unwrap();
    assert_eq!((missing.status(), missing.json::<Value>().await.unwrap()), (StatusCode::NOT_FOUND, json!({ "error": "Step build/go has no output" })));
    let bundle = client.get(url("/api/vendor/mermaid.js")).send().await.unwrap();
    assert_eq!(node_headers(&bundle), ("text/javascript; charset=utf-8".to_string(), "private, max-age=3600".to_string()));
    assert_eq!(bundle.text().await.unwrap(), "\"use strict\";");
}

#[tokio::test(flavor = "multi_thread")]
async fn step_output_is_rendered_as_an_attachment() {
    let work = tempfile::tempdir().unwrap();
    let root = work.path().canonicalize().unwrap();
    let (home, _project, engine) = prepare(&root, "failed", 1);
    // Схема документа — из поставки движка.
    let schema = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../schema/design-doc.schema.json");
    fs::create_dir_all(engine.join("schema")).unwrap();
    fs::copy(schema, engine.join("schema/design-doc.schema.json")).unwrap();
    let step = home.join(".burnex/runs/key1").join(RUN).join("jobs/build/steps/01-go");
    fs::create_dir_all(&step).unwrap();
    let document = json!({ "title": "Заголовок", "summary": "Суть", "decisions": [], "diagrams": [], "risks": [], "open_questions": [], "agreed": "да" });
    fs::write(step.join("output.json"), document.to_string()).unwrap();
    let port = serve(&home, &engine).await;
    let ask = |format: &'static str| reqwest::get(format!("http://127.0.0.1:{port}/api/design-render?run=key1/{RUN}&job=build&step=go&format={format}"));

    let refused = ask("openspec").await.unwrap();
    assert_eq!((refused.status(), refused.json::<Value>().await.unwrap()), (StatusCode::UNPROCESSABLE_ENTITY, json!({ "error": "Поле agreed — не boolean (agreed)" })));

    let mut agreed = document.clone();
    agreed["agreed"] = json!(true);
    fs::write(step.join("output.json"), agreed.to_string()).unwrap();
    let markdown = ask("openspec").await.unwrap();
    assert_eq!(markdown.headers()["content-type"], "text/markdown; charset=utf-8");
    assert_eq!(markdown.headers()["content-disposition"], "attachment; filename=\"build-go.design.md\"");
    assert_eq!(markdown.headers()["cache-control"], "no-store");
    assert!(markdown.text().await.unwrap().starts_with("# Заголовок\n"));
    let page = ask("html").await.unwrap();
    assert_eq!(page.headers()["content-disposition"], "attachment; filename=\"build-go.html\"");
    assert!(page.text().await.unwrap().starts_with("<!doctype html>"));
}
