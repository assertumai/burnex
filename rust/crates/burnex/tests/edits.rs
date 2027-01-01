//! Правки с экранов и экраны, которые раньше строил только движок на Node: ответы `burnex serve`
//! и файлы после правки те же, что у сервера на Node.

mod twin;

use std::process::Command;

use serde_json::{Value, json};
use twin::{Home, agree, wait};

fn no_time(view: &mut Value) {
    if view.get("generatedAt").is_some() {
        view["generatedAt"] = json!("…");
    }
}

const CONFIG: &str = "# мои настройки\nversion: 1\nplugins:\n  - burnex/backends/codex # второй агент\ndefaults:\n  # любимая модель\n  model: opus\n";
const PIPELINE: &str = "version: 1\nkind: pipeline\nname: nightly\ntriggers:\n  schedule:\n    - { cron: \"0 9 * * 1-5\", timezone: Europe/Moscow }\njobs:\n  only:\n    steps:\n      - id: say\n        run: [echo, привет]\n";

#[test]
fn settings_and_choices_are_written_the_same() {
    let home = Home::new();
    home.write(".burnex/config.yml", CONFIG).write("project/burnex.yml", PIPELINE);
    let (ours, theirs) = (home.rust(), home.node());
    let big = format!("{{\"model\":\"{}\"}}", "x".repeat(70 * 1024));
    let long = json!({ "pipeline": "nightly", "job": "only", "step": "say", "selection": { "model": "sonnet" } }).to_string();
    for (path, body) in [
        ("/api/settings", "{\"model\":\"sonnet\",\"effort\":\"high\"}"),
        ("/api/settings", "{\"agent\":\"codex\"}"),
        ("/api/settings", "{\"agent\":\"ghost\"}"),
        ("/api/settings", "{\"model\":1}"),
        ("/api/settings", "{\"nope\":1}"),
        ("/api/settings", "{"),
        ("/api/settings", "{\"profiles\":{\"doc\":{\"backend\":\"claude\",\"context\":[\"a.md\"]}}}"),
        ("/api/pipelines/agents", "{\"pipeline\":\"nightly\",\"selection\":{\"agent\":\"codex\",\"effort\":\"low\"}}"),
        ("/api/pipelines/agents", long.as_str()),
        ("/api/pipelines/agents", "{\"pipeline\":\"nightly\",\"job\":\"only\",\"selection\":null}"),
        ("/api/pipelines/agents", "{\"pipeline\":\"nightly\"}"),
        ("/api/pipelines/agents", "{"),
    ] {
        home.write(".burnex/config.yml", CONFIG);
        let their = theirs.own("PUT", path, body);
        let written = home.read(".burnex/config.yml");
        home.write(".burnex/config.yml", CONFIG);
        let our = ours.own("PUT", path, body);
        let what = &body[..body.len().min(90)];
        agree(what, &our, &their, no_time);
        assert_eq!(home.read(".burnex/config.yml"), written, "{what}");
    }
    // Node рвёт соединение, не дочитав: сверять его ответ нечем.
    assert_eq!(ours.own("PUT", "/api/settings", &big).status, 413);
    assert_eq!(ours.send("PUT", "/api/settings", "Origin: http://evil.example\r\n", "{}").status, 403);
}

#[test]
fn packaged_pipelines_and_shipped_plugins_do_not_need_node() {
    let home = Home::new();
    home.write(".burnex/config.yml", CONFIG).write("project/burnex.yml", PIPELINE).write("project/.burnex/pipelines/broken.yml", "kind: pipeline\nversion: 1\njobs: 5\n");
    home.write(".burnex/packages/demo/package.yml", "version: 1\nkind: package\nname: demo\ndescription: пакет\npackage_version: 0.1.0\n").write(".burnex/packages/demo/pipelines/weekly.yml", &PIPELINE.replace("nightly", "weekly"));
    // Плагины страницы двух пакетов: одно имя на двоих и имя строки поставки.
    for (package, plugin) in [("demo", "badge"), ("other", "badge"), ("demo", "screen-runs"), ("other", "screen-runs")] {
        home.write(&format!("project/.burnex/packages/{package}/package.yml"), &format!("version: 1\nkind: package\nname: {package}\ndescription: пакет\npackage_version: 0.1.0\n"));
        home.write(&format!("project/.burnex/packages/{package}/plugins/{plugin}/plugin.json"), "{ \"browser\": \"main.ts\" }").write(&format!("project/.burnex/packages/{package}/plugins/{plugin}/main.ts"), "export const apply = 1;\n");
    }
    home.write("project/.burnex/packages/other/pipelines/monthly.yml", &PIPELINE.replace("nightly", "monthly"));
    let (ours, theirs) = (home.rust(), home.node());
    for path in ["/api/schedule", "/api/pipelines", "/api/packages", "/api/proposals", "/api/review-strategies", "/api/settings"] {
        let view = agree(path, &ours.get(path), &theirs.get(path), no_time);
        match path {
            "/api/schedule" => assert_eq!(view["projects"][0]["pipelines"].as_array().unwrap().len(), 2, "{view}"),
            "/api/packages" => assert_eq!(view["problems"].as_array().unwrap().len(), 1, "{view}"),
            _ => {}
        }
    }
}

/// Конфигурация проекта с ошибкой названа словами самой ошибки.
#[test]
fn broken_project_configuration_is_named() {
    let home = Home::new();
    let (ours, theirs) = (home.rust(), home.node());
    home.write("project/.burnex/config.yml", "version: 1\nnope: 1\n");
    for path in ["/api/schedule", "/api/pipelines", "/api/review-strategies"] {
        agree(path, &ours.get(path), &theirs.get(path), no_time);
    }
    home.write("project/burnex.yml", PIPELINE);
    let view = agree("карточка", &ours.get("/api/pipelines"), &theirs.get("/api/pipelines"), no_time);
    assert!(view["pipelines"][0]["error"].as_str().unwrap().contains("nope"), "{view}");
}

/// Прогон, который вёл движок на Node, возобновляется командой: её отказ — ответ экрана.
#[test]
fn run_of_the_node_engine_is_checked_by_the_command() {
    let home = Home::new();
    home.write("project/burnex.yml", &PIPELINE.replace("[echo, привет]", "[\"false\"]"));
    let node = String::from_utf8(Command::new("node").args(["-p", "process.execPath"]).output().unwrap().stdout).unwrap();
    let ran = Command::new(node.trim()).arg(twin::repo().join("dist/src/bin.js")).args(["run", "burnex.yml"]).current_dir(home.path("project")).env_clear().env("PATH", "/usr/bin:/bin").env("HOME", home.path("")).env("LANG", "C.UTF-8").output().unwrap();
    assert!(!ran.status.success());
    let runs = std::fs::read_dir(home.path(".burnex/runs")).unwrap().flatten().find(|entry| entry.path().is_dir()).unwrap();
    let key = runs.file_name().into_string().unwrap();
    home.write(".burnex/runs/added-projects.json", &json!({ key.clone(): { "path": home.path("project") } }).to_string());
    let run = std::fs::read_dir(runs.path()).unwrap().flatten().find(|entry| entry.file_name() != "latest" && entry.path().join("run.json").exists()).unwrap().file_name().into_string().unwrap();
    let (ours, theirs) = (home.rust(), home.node());
    let ask = |from: &str| json!({ "run": format!("{key}/{run}"), "from": from }).to_string();
    // Команде нужен движок на Node, а `node` в PATH сервера нет: отказ — на кнопке.
    let refused = ours.own("POST", "/api/run/resume", &ask("only"));
    assert!(refused.status == 400 && refused.body.contains("node"), "{}", refused.body);
    home.stub("node", &format!("exec '{}' \"$@\"", node.trim()));
    agree("нет такой работы", &ours.own("POST", "/api/run/resume", &ask("nope")), &theirs.own("POST", "/api/run/resume", &ask("nope")), |_| {});
    let accepted = ours.own("POST", "/api/run/resume", &ask("only"));
    assert_eq!(accepted.status, 202, "{}", accepted.body);
    wait("нового прогона", || std::fs::read_dir(runs.path()).unwrap().flatten().find(|entry| home_json(&entry.path().join("run.json"))["resumed_from"] == run.as_str() && home_json(&entry.path().join("status.json"))["status"] == "failed"));
}

fn home_json(file: &std::path::Path) -> Value {
    std::fs::read_to_string(file).ok().and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default()
}

/// Пайплайн домашнего пакета, упавший и возобновлённый с экрана, по-прежнему находит шаги проекта.
#[test]
fn a_packaged_pipeline_is_resumed_from_the_screen() {
    let home = Home::new();
    home.write("project/.burnex/steps/say/step.yml", "version: 1\nkind: step\nname: say\ndescription: шаг проекта\nfile: ./say.sh\n").write("project/.burnex/steps/say/say.sh", "exit 1\n");
    home.write(".burnex/packages/demo/package.yml", "version: 1\nkind: package\nname: demo\ndescription: пакет\npackage_version: 0.1.0\n");
    home.write(".burnex/packages/demo/pipelines/weekly.yml", &PIPELINE.replace("run: [echo, привет]", "uses: say"));
    let ran = Command::new(env!("CARGO_BIN_EXE_burnex")).args(["run", "demo:weekly"]).current_dir(home.path("project")).env_clear().env("PATH", "/usr/bin:/bin").env("HOME", home.path("")).env("LANG", "C.UTF-8").output().unwrap();
    assert!(String::from_utf8_lossy(&ran.stdout).contains("прогон "), "{}{}", String::from_utf8_lossy(&ran.stdout), String::from_utf8_lossy(&ran.stderr));
    let runs = std::fs::read_dir(home.path(".burnex/runs")).unwrap().flatten().find(|entry| entry.path().is_dir()).unwrap();
    let key = runs.file_name().into_string().unwrap();
    home.write(".burnex/runs/added-projects.json", &json!({ key.clone(): { "path": home.path("project") } }).to_string());
    let run = std::fs::read_dir(runs.path()).unwrap().flatten().find(|entry| entry.file_name() != "latest" && entry.path().join("run.json").exists()).unwrap().file_name().into_string().unwrap();
    let accepted = home.rust().own("POST", "/api/run/resume", &json!({ "run": format!("{key}/{run}"), "from": "only" }).to_string());
    assert_eq!(accepted.status, 202, "{}", accepted.body);
    wait("нового прогона", || std::fs::read_dir(runs.path()).unwrap().flatten().find(|entry| home_json(&entry.path().join("run.json"))["resumed_from"] == run.as_str() && home_json(&entry.path().join("status.json"))["status"] == "failed"));
}
