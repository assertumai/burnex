//! Экран расписаний: модель Rust совпадает с моделью движка на Node на одном и
//! том же доме, и маршрут `GET /api/schedule` отдаёт её без пересылки.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use burnex_kernel::{Kernel, Paths};
use burnex_server::schedule::{Place, build_schedule};
use serde_json::{Value, json};

const NOW: &str = "2026-03-06T07:00:00.000Z";

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..").canonicalize().unwrap()
}

const PIPELINE: &str = r#"version: 1
kind: pipeline
name: nightly
inputs:
  target: { type: string, required: true }
triggers:
  schedule:
    - { cron: "0 9 * * 1-5", timezone: Europe/Moscow }
    - { cron: "30 2 * * *", timezone: America/New_York }
    - { cron: "0 9 * *" }
    - { cron: "0 9 * * *", timezone: Mars/Olympus }
    - { cron: "0 0 31 2 *", timezone: UTC }
    - { cron: "*/15 * * * *", timezone: UTC }
jobs:
  build:
    steps:
      - id: make
        run: [sh, -c, 'echo "цель ${inputs.target}"']
"#;

const PLAIN: &str = "version: 1\nkind: pipeline\nname: plain\njobs:\n  only:\n    steps:\n      - id: say\n        run: [echo, привет]\n";
const BROKEN: &str = "version: 1\nkind: pipeline\nname: broken\njobs:\n  only:\n    steps:\n      - id: say\n        run: 5\n";

/// Дом с одним проектом и одним прогоном, помеченным как запуск по расписанию.
fn prepare(root: &Path) -> (PathBuf, PathBuf) {
    let (home, project) = (root.join("home"), root.join("project"));
    for dir in [home.join(".burnex"), project.join(".burnex/pipelines")] {
        fs::create_dir_all(dir).unwrap();
    }
    fs::write(home.join(".burnex/config.yml"), "version: 1\n").unwrap();
    fs::write(project.join(".burnex/config.yml"), "version: 1\n").unwrap();
    // Прогон идёт на документе без негодных записей: с ними lint его не начнёт.
    let valid: String = PIPELINE.lines().filter(|line| !["\"0 9 * *\"", "Mars/Olympus", "0 0 31 2"].iter().any(|bad| line.contains(bad))).map(|line| format!("{line}\n")).collect();
    fs::write(project.join("burnex.yml"), valid).unwrap();
    fs::write(project.join(".burnex/pipelines/plain.yml"), PLAIN).unwrap();
    fs::write(project.join(".burnex/pipelines/broken.yml"), BROKEN).unwrap();
    fs::write(project.join(".burnex/pipelines/notes.yml"), "просто заметки\n").unwrap();

    let bin = repo().join("dist/src/bin.js");
    let ran = Command::new("node").arg(&bin).args(["run", "burnex.yml", "--input", "target=x"]).current_dir(&project).env_clear().env("PATH", std::env::var_os("PATH").unwrap()).env("HOME", &home).env("LANG", "C.UTF-8").output().unwrap();
    assert!(ran.status.success(), "{}", String::from_utf8_lossy(&ran.stdout));
    fs::write(project.join("burnex.yml"), PIPELINE).unwrap();
    let runs = home.join(".burnex/runs");
    let key = fs::read_dir(&runs).unwrap().flatten().find(|entry| entry.path().is_dir()).unwrap().path();
    let run = fs::read_dir(&key).unwrap().flatten().map(|entry| entry.path()).find(|path| path.is_dir() && !path.is_symlink()).unwrap();
    let mut manifest: Value = serde_json::from_str(&fs::read_to_string(run.join("run.json")).unwrap()).unwrap();
    manifest["trigger"] = json!({ "kind": "schedule", "entry": 0, "cron": "0 9 * * 1-5", "timezone": "Europe/Moscow", "moment": "2026-03-05T06:00:00.000Z", "catchup": false });
    fs::write(run.join("run.json"), serde_json::to_string_pretty(&manifest).unwrap()).unwrap();
    (home, project)
}

fn node_model(home: &Path) -> Value {
    let dist = repo().join("dist/src/parts");
    let script = format!(
        "import {{ buildSchedule }} from '{dist}/ui/schedule.js';\nimport {{ resolveConfig }} from '{dist}/pipeline/config/resolve.js';\nconst home = process.env.HOME;\nconst {{ config }} = resolveConfig({{ cwd: home, home }});\nconsole.log(JSON.stringify(await buildSchedule(home + '/.burnex/runs', config, {{ home, now: new Date('{NOW}') }})));\n",
        dist = dist.display()
    );
    let output = Command::new("node").args(["--input-type=module", "-e", &script]).env_clear().env("PATH", std::env::var_os("PATH").unwrap()).env("HOME", home).env("LANG", "C.UTF-8").output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    serde_json::from_slice(&output.stdout).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn schedule_model_matches_node_and_is_served_without_forwarding() {
    let work = tempfile::tempdir().unwrap();
    let root = work.path().canonicalize().unwrap();
    let (home, _project) = prepare(&root);
    let place = Place { burnex_home: home.join(".burnex"), user_home: home.clone(), engine_root: repo() };
    let now = burnex_journal::clock::parse_iso(NOW).unwrap();

    let ours = build_schedule(&place, now).expect("проект без плагинов ведёт Rust");
    let theirs = node_model(&home);
    assert_eq!(ours, theirs, "\nRust: {ours:#}\nNode: {theirs:#}");
    // Модель не пуста: есть и записи с ближайшим срабатыванием, и отказы, и последний запуск.
    let entries = ours["projects"][0]["pipelines"][0]["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 6);
    assert_eq!(entries[0]["next"], json!("2026-03-09T06:00:00.000Z"));
    assert_eq!(entries[0]["lastRun"]["moment"], json!("2026-03-05T06:00:00.000Z"));
    assert!(entries[3]["error"].as_str().unwrap().contains("Mars/Olympus"));
    assert_eq!(ours["projects"][0]["pipelineErrors"].as_array().unwrap().len(), 1);

    // Сервер без движка на Node отдаёт экран сам.
    let kernel = Arc::new(Kernel::new(Paths::new(home.join(".burnex"), None), Vec::new()));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(burnex_server::serve(listener, kernel, None, Some(place)));
    let served: Value = reqwest::get(format!("http://127.0.0.1:{port}/api/schedule")).await.unwrap().json().await.unwrap();
    // Маршрут считает от текущего времени: ближайшие срабатывания свои, остальное то же.
    let without_next = |model: &Value| -> Value {
        let mut projects = model["projects"].clone();
        for entry in projects[0]["pipelines"][0]["entries"].as_array_mut().unwrap() {
            entry.as_object_mut().unwrap().remove("next");
        }
        projects
    };
    assert_eq!(without_next(&served), without_next(&ours));
    assert_eq!(served["service"], json!({ "present": false }));
}
