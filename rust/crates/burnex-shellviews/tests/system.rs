//! Состояние системы, каталог виджетов, статика и журнал демона: модель Rust
//! совпадает с модулями нынешнего движка.

mod common;

use std::fs;
use std::os::unix::fs::symlink;

use burnex_shellviews::assets::{Place, dashboard_page, gate, page_reply, place_of};
use burnex_shellviews::exit_log::{Note, iso_from_ms, note_line, note_orphan_daemon};
use burnex_shellviews::system::{DaemonSelf, Launchd, SystemHost, system_action_post, system_log_get, system_view};
use burnex_shellviews::widgets::{widgets_catalog_get, widgets_install_post};
use burnex_shellviews::{NOT_PORTED, Reply, Roots};
use common::{World, repo};
use serde_json::{Value, json};

const NOW: i64 = 1_772_780_400_123;
const PRINTED: &str = "gui/501/ai.burnex.daemon = {\n\tactive count = 1\n\tpath = /Users/x/Library/LaunchAgents/ai.burnex.daemon.plist\n\tstate = running\n\n\tprogram = /usr/local/bin/node\n\tpid = 4242\n\tlast exit code = (never exited)\n}\n";

struct Case<'a> {
    engine_root: String,
    git_tree: bool,
    platform: &'a str,
    printed: Option<&'a str>,
    pid: u32,
    project_root: Option<&'a str>,
}

fn check(world: &World, case: &Case) -> Value {
    let burnex_home = world.home.join(".burnex").to_string_lossy().into_owned();
    let home = world.home.to_string_lossy().into_owned();
    let mut own = json!({ "pid": case.pid, "startedAt": NOW - 90_061_001, "port": 4173, "entry": "/opt/burnex/current/dist/src/bin.js" });
    if let Some(project_root) = case.project_root {
        own["projectRoot"] = json!(project_root);
    }
    let mut extra = json!({ "now": NOW, "engineRoot": case.engine_root, "burnexHome": burnex_home, "gitTree": case.git_tree, "platform": case.platform, "runsRoot": world.root.join("runs"), "self": own });
    if let Some(printed) = case.printed {
        extra["printed"] = json!(printed);
    }
    let expected = world.reference("system_view", false, extra);

    let daemon = DaemonSelf { pid: case.pid, started_at_ms: NOW - 90_061_001, port: 4173, project_root: case.project_root.map(str::to_string), entry: "/opt/burnex/current/dist/src/bin.js".to_string() };
    let git_tree = case.git_tree;
    let host = SystemHost { now_ms: NOW, engine_root: case.engine_root.clone(), burnex_home, is_git_tree: &move |_| git_tree, launchd: Launchd { platform: case.platform.to_string(), home, printed: case.printed.map(str::to_string) } };
    let actual = system_view(&daemon, &host);
    assert_eq!(serde_json::to_string_pretty(&actual).unwrap(), serde_json::to_string_pretty(&expected["body"]).unwrap());
    actual
}

#[test]
fn system_view_matches_node() {
    let world = World::new();
    let engine = repo().to_string_lossy().into_owned();
    let base = Case { engine_root: engine.clone(), git_tree: true, platform: "darwin", printed: None, pid: 4242, project_root: None };

    // Рабочая копия без паспорта; агент не загружен, файла агента нет.
    let view = check(&world, &base);
    assert_eq!(view["engine"]["method"], json!("checkout"));
    // Не git и нет паспорта — способ не определён.
    check(&world, &Case { git_tree: false, ..Case { engine_root: engine.clone(), ..base } });
    // Не macOS.
    check(&world, &Case { platform: "linux", project_root: Some("/work/project"), engine_root: engine.clone(), ..base });

    // Агент загружен этим демоном; файл агента называет точку входа.
    world.write(
        "home/Library/LaunchAgents/ai.burnex.daemon.plist",
        "<plist><dict>\n  <key>Label</key>\n  <string>ai.burnex.daemon</string>\n  <key>ProgramArguments</key>\n  <array>\n    <string>/usr/local/bin/node</string>\n    <string>/Users/x/.burnex/releases/current/dist/src/bin.js &amp; &lt;co&gt;</string>\n    <string>up</string>\n  </array>\n</dict></plist>\n",
    );
    let view = check(&world, &Case { printed: Some(PRINTED), engine_root: engine.clone(), ..base });
    assert_eq!(view["autostart"]["thisDaemon"], json!(true));
    check(&world, &Case { printed: Some(PRINTED), pid: 1, engine_root: engine.clone(), ..base });
    check(&world, &Case { printed: Some("state = waiting\n"), engine_root: engine.clone(), ..base });
    world.write("home/Library/LaunchAgents/ai.burnex.daemon.plist", "<plist><dict><key>ProgramArguments</key><array><string>node</string><string>/src/bin.js</string></array></dict></plist>");
    check(&world, &Case { engine_root: engine.clone(), ..base });
    world.write("home/Library/LaunchAgents/ai.burnex.daemon.plist", "<plist/>");
    check(&world, &Case { engine_root: engine.clone(), ..base });

    // Паспорт установки: все способы и отказы его разбора.
    let releases = world.home.join(".burnex/releases");
    fs::create_dir_all(releases.join("v1.2.3")).unwrap();
    symlink(releases.join("v1.2.3"), releases.join("current")).unwrap();
    let passports = [
        json!({ "method": "managed", "repo": "o/r", "ref": "main", "version": "1.2.3", "releases_dir": releases, "installed_at": "2026-01-02T03:04:05.000Z", "extra": 1 }).to_string(),
        json!({ "method": "managed", "repo": "o/r", "ref": "main", "version": "1.2.3", "releases_dir": "/nowhere" }).to_string(),
        json!({ "method": "checkout", "dir": "/src/burnex" }).to_string(),
        json!({ "method": "npm", "package": "burnex" }).to_string(),
        json!({ "method": "managed", "repo": "o/r", "version": "1" }).to_string(),
        json!({ "method": "managed", "repo": "o/r", "ref": "main", "version": "1", "releases_dir": "/r", "bin_dir": 5 }).to_string(),
        json!({ "method": "checkout" }).to_string(),
        json!({ "method": "npm", "package": 1 }).to_string(),
        json!({ "method": "brew" }).to_string(),
        json!({ "method": 5 }).to_string(),
        json!({ "dir": "/x" }).to_string(),
        "[]".to_string(),
        "{".to_string(),
    ];
    for passport in &passports {
        world.write("home/.burnex/install.json", passport);
        check(&world, &Case { engine_root: engine.clone(), ..base });
    }
    fs::remove_file(world.home.join(".burnex/install.json")).unwrap();

    // Вывод по пути: каталог под node_modules — npm; релиз без паспорта — отказ.
    world.write("node_modules/fork/package.json", "{\"name\":\"@me/fork\",\"version\":\"9.9.9\"}");
    check(&world, &Case { engine_root: world.root.join("node_modules/fork").to_string_lossy().into_owned(), git_tree: false, ..base });
    world.write("node_modules/bare/readme.md", "x");
    check(&world, &Case { engine_root: world.root.join("node_modules/bare").to_string_lossy().into_owned(), git_tree: false, ..base });
    check(&world, &Case { engine_root: releases.join("v1.2.3").to_string_lossy().into_owned(), ..base });
}

#[test]
fn system_log_tail() {
    let world = World::new();
    let dir = world.home.join(".burnex").to_string_lossy().into_owned();
    let run = json!({ "startedAt": "2026-03-06T07:00:00.000Z", "running": false, "exitCode": 0, "finishedAt": "2026-03-06T07:00:09.000Z" });
    let many: String = (0..450).map(|index| format!("строка {index}\n")).collect();
    for (text, kind, run) in [(None, Some("update"), None), (Some("один\nдва\n"), Some("update"), Some(&run)), (Some("без перевода"), Some("autostart"), None), (Some(many.as_str()), Some("update"), None), (Some("\n\n"), Some("update"), None), (None, Some("other"), None), (None, None, None)] {
        if let (Some(text), Some(kind)) = (text, kind) {
            world.write(&format!("home/.burnex/{kind}.log"), text);
        }
        let mut extra = json!({ "logDir": dir });
        if let Some(kind) = kind {
            extra["kind"] = json!(kind);
        }
        if let Some(run) = run {
            extra["run"] = run.clone();
        }
        let expected = world.reference("system_log", false, extra);
        let actual = match system_log_get(&dir, kind, run) {
            Ok(body) => json!({ "status": 200, "body": body }),
            Err((status, message)) => json!({ "status": status, "body": { "error": message } }),
        };
        assert_eq!(actual.to_string(), expected.to_string());
    }
    assert_eq!(system_action_post().unwrap_err().0, NOT_PORTED);
}

#[test]
fn widgets_catalog_matches_node() {
    let world = World::new();
    let reply = world.agree("widgets_catalog", false, None, &|roots: &Roots, _: &str| -> Reply { widgets_catalog_get(&roots.engine_root) });
    assert!(reply["body"]["widgets"].as_array().unwrap().len() >= 4);
}

#[test]
fn widgets_install_copies_into_the_project() {
    let world = World::new();
    let runs = world.root.join("runs");
    let runs_text = runs.to_string_lossy().into_owned();
    let project = world.project.to_string_lossy().into_owned();
    let install = |world: &World, body: &str| {
        let before = world.tree();
        let expected = world.reference("widgets_install", false, json!({ "runsRoot": runs_text, "body": body }));
        let expected_tree = world.tree();
        for path in expected_tree.keys().filter(|path| !before.contains_key(*path)) {
            fs::remove_file(path).unwrap();
        }
        let actual = match widgets_install_post(&runs_text, &repo(), body) {
            Ok(body) => json!({ "status": 200, "body": body }),
            Err((status, body)) => json!({ "status": status, "body": body }),
        };
        assert_eq!(actual.to_string(), expected.to_string(), "{body}");
        assert_eq!(world.tree(), expected_tree);
        expected
    };
    let body = json!({ "projectKey": "abc", "id": "clock" }).to_string();

    // Корня прогонов нет; затем проект назван указателем `projects.json`.
    install(&world, &body);
    world.write("runs/abc/keep", "").write("runs/projects.json", &json!({ "abc": { "path": project }, "gone": { "path": "/nowhere/at/all" } }).to_string());
    world.write("runs/gone/keep", "").write("runs/nopath/keep", "");
    assert_eq!(install(&world, &body)["status"], json!(200));
    assert_eq!(install(&world, &body)["status"], json!(409));
    for body in [json!({ "projectKey": "abc", "id": "no-such" }), json!({ "projectKey": "abc", "id": "../clock" }), json!({ "projectKey": "gone", "id": "clock" }), json!({ "projectKey": "nopath", "id": "clock" }), json!({ "projectKey": "zzz", "id": "clock" }), json!({ "projectKey": "", "id": "clock" }), json!({ "projectKey": "abc" }), json!({ "projectKey": "abc", "id": "clock", "x": 1 })] {
        install(&world, &body.to_string());
    }
    install(&world, "{");
    install(&world, "");

    // Реестр добавленных проектов перекрывает указатель.
    world.write("runs/added-projects.json", &json!({ "reg": { "path": project, "added_at": "" }, "bad": {} }).to_string());
    install(&world, &json!({ "projectKey": "reg", "id": "projects" }).to_string());
    install(&world, &json!({ "projectKey": "abc", "id": "projects" }).to_string());
    install(&world, &json!({ "projectKey": "bad", "id": "projects" }).to_string());
    world.write("runs/added-projects.json", "[]");
    install(&world, &json!({ "projectKey": "abc", "id": "usage-today" }).to_string());
}

#[test]
fn dashboard_page_carries_the_build_mark() {
    let world = World::new();
    let sources = ["<!doctype html>\n<html><head lang=\"ru\"><title>x</title></head><body>привет</body></html>\n", "<!DOCTYPE html><HTML><HEAD><body></body>", "<!doctype html>\n<p>без head</p>", "просто текст", ""];
    for source in sources {
        world.write("page/index.html", source);
        let file = world.root.join("page/index.html").to_string_lossy().into_owned();
        let expected = world.reference("page", false, json!({ "file": file }));
        let page = dashboard_page(&file).unwrap();
        assert_eq!(json!({ "html": page.html, "build": page.build }), expected["body"]);
        let reply = page_reply(&file);
        assert_eq!((reply.status, reply.headers), (200, vec![("content-type", "text/html; charset=utf-8"), ("cache-control", "no-store"), ("content-security-policy", "frame-src 'self'")]));
    }
    let missing = world.root.join("page/none.html").to_string_lossy().into_owned();
    assert_eq!(world.reference("page", false, json!({ "file": missing }))["body"], Value::Null);
    assert!(dashboard_page(&missing).is_none());
    let reply = page_reply(&missing);
    assert_eq!((reply.status, reply.body.as_str()), (503, "The dashboard is not built. Run npm run build:ui.\n"));

    // Развилка адресов и отказы до обработчика — как в `createUiServer`.
    assert_eq!([place_of("/api"), place_of("/api/x"), place_of("/apix"), place_of("/widgets"), place_of("/widgets/k/a.js"), place_of("/shared/x.js"), place_of("/plugins/p.js"), place_of("/")], [Place::Api, Place::Api, Place::Page, Place::Page, Place::Widget, Place::Shared, Place::Plugin, Place::Page]);
    assert_eq!(gate("POST", "/api/run", Some(Some("evil.example"))), Some((403, "Request came from a foreign origin")));
    assert_eq!(gate("POST", "/api/run", Some(None)), Some((403, "Request came from a foreign origin")));
    assert_eq!(gate("GET", "/api/run", Some(Some("evil.example"))), None);
    assert_eq!(gate("POST", "/api/run", Some(Some("localhost"))), None);
    assert_eq!(gate("POST", "/runs", None), Some((405, "The dashboard has no such action")));
    assert_eq!(gate("DELETE", "/widgets/k/a.js", Some(Some("127.0.0.1"))), Some((405, "The dashboard has no such action")));
}

#[test]
fn exit_log_lines_match_node() {
    let world = World::new();
    for started_at in ["2026-03-01T00:00:00.000Z", ""] {
        let log = world.root.join(format!("ui-{}.log", started_at.len())).to_string_lossy().into_owned();
        world.write(&format!("ui-{}.log", started_at.len()), "прежняя строка\n");
        let expected = world.reference("exit_log", false, json!({ "now": NOW, "logFile": log, "startedAt": started_at }));
        fs::write(&log, "прежняя строка\n").unwrap();
        let lines = [
            note_line(NOW, &Note::Started { pid: 4242 }),
            note_line(NOW, &Note::Stopped { signal: "SIGTERM" }),
            note_line(NOW, &Note::Crashed { origin: "unhandledRejection", description: "boom" }),
            note_line(NOW, &Note::Exited { code: 3 }),
        ];
        note_orphan_daemon(&log, NOW, 77, started_at);
        assert_eq!(json!({ "lines": lines, "log": fs::read_to_string(&log).unwrap() }), expected["body"]);
    }
    assert_eq!(iso_from_ms(0), "1970-01-01T00:00:00.000Z");
    assert_eq!(iso_from_ms(951_782_399_999), "2000-02-28T23:59:59.999Z");
    assert_eq!(iso_from_ms(1_709_164_800_000), "2024-02-29T00:00:00.000Z");
    assert_eq!(iso_from_ms(-1), "1969-12-31T23:59:59.999Z");
}
