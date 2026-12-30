//! Парные случаи моделей экранов очереди: эталон — те же функции собранного
//! движка Node (`tests/driver.mjs` зовёт `buildBacklog`, `viewBacklog`,
//! `viewBoard` и обработчики маршрутов доски), сверяются ответ и файлы проекта.

mod common;

use std::collections::BTreeMap;
use std::fs;

use burnex_backlog::board::{self, ColumnSpec};
use burnex_backlog::lock::LockWait;
use burnex_backlog::ui::{self, ProjectRef, Reply};
use common::{Sandbox, driver, reference_available};
use serde_json::{Value, json};

fn item(slug: &str, status: &str, extra: &str) -> String {
    format!("## {slug}\n\nstatus: {status}\ntitle: T {slug}\nwhy: W\ndone_when: D\n{extra}\n")
}

fn queue() -> String {
    format!(
        "# Очередь\n\n{}{}{}{}{}{}",
        item("one", "todo", ""),
        item("two", "todo", "group: shared\ntrack: express\nrepos: ., web"),
        item("working", "in_progress", "started_at: 2026-12-30T10:20:30.000Z\nclaimed_by: run:2026-12-30T10-20-30Z-ab12cd"),
        item("finished", "done", ""),
        item("broken", "failed", "reason: причина\nclaimed_by: человек"),
        item("parked", "postponed", "needs: one, old")
    )
}

fn archive() -> String {
    format!("{}{}", item("old", "done", ""), item("older", "failed", "reason: r\nneeds: gone"))
}

/// Проект `p1` с очередью и архивом, `p2` без файлов; оба в указателе корня прогонов.
fn project(sandbox: &Sandbox) {
    sandbox.write("p1/backlog.md", &queue());
    sandbox.write("p1/archived.md", &archive());
    fs::create_dir_all(sandbox.path("p2")).unwrap();
    fs::create_dir_all(sandbox.path("runs/key1")).unwrap();
    fs::create_dir_all(sandbox.path("runs/key2")).unwrap();
    fs::create_dir_all(sandbox.path("runs/unnamed")).unwrap();
    let index = json!({ "key1": { "path": sandbox.path("p1") }, "key2": { "path": sandbox.path("p2") }, "stale": { "path": "/nowhere" } });
    sandbox.write("runs/projects.json", &index.to_string());
}

struct Pair {
    reference: Sandbox,
    ours: Sandbox,
}

impl Pair {
    fn new(setup: impl Fn(&Sandbox)) -> Option<Self> {
        if !reference_available() {
            eprintln!("эталон недоступен: нет dist/src/bin.js или node");
            return None;
        }
        let pair = Self { reference: Sandbox::new(), ours: Sandbox::new() };
        setup(&pair.reference);
        setup(&pair.ours);
        Some(pair)
    }

    /// Запрос к маршруту доски: ответ и файлы должны совпасть.
    fn route_waiting(&self, path: &str, body: &str, wait: Option<u64>) -> (Reply, BTreeMap<String, String>) {
        let mut request = json!({ "runsRoot": self.reference.path("runs"), "body": body });
        if let Some(wait) = wait {
            request["lockTimeoutMs"] = json!(wait);
        }
        let expected = driver(&self.reference.home(), &["route", path], &request);
        let expected_text = self.reference.normalize(&expected.to_string());
        let expected_files = self.reference.snapshot();

        let lock_wait = wait.map_or_else(LockWait::default, |timeout_ms| LockWait { timeout_ms, ..LockWait::default() });
        let runs = self.ours.path("runs");
        let reply = match path {
            "/api/backlog/move" => ui::move_item(&runs, body, lock_wait),
            "/api/backlog/item" => ui::edit_item(&runs, body, lock_wait),
            "/api/board/columns" => ui::add_column(&runs, body),
            other => panic!("нет маршрута {other}"),
        };
        let actual_text = self.ours.normalize(&json!({ "status": reply.status, "body": reply.body }).to_string());
        assert_eq!(actual_text, expected_text, "{path} {body}");
        let files = self.ours.snapshot();
        assert_eq!(files, expected_files, "{path} {body}");
        (reply, files)
    }

    fn route(&self, path: &str, body: Value) -> (Reply, BTreeMap<String, String>) {
        self.route_waiting(path, &body.to_string(), None)
    }

    fn overview(&self, keys: &[(&str, Option<&str>)]) -> Value {
        let refs = |sandbox: &Sandbox| -> Vec<ProjectRef> { keys.iter().map(|(key, dir)| ProjectRef { key: key.to_string(), path: dir.map(|dir| sandbox.path(dir).to_string_lossy().into_owned()) }).collect() };
        let listed: Vec<Value> = refs(&self.reference).iter().map(|project| match &project.path {
            Some(path) => json!({ "key": project.key, "path": path }),
            None => json!({ "key": project.key }),
        }).collect();
        let expected = driver(&self.reference.home(), &["overview"], &json!({ "projects": listed, "generatedAt": "2026-12-30T10:20:30.000Z" }));
        let actual = ui::backlog_overview(&refs(&self.ours), "2026-12-30T10:20:30.000Z");
        assert_eq!(self.ours.normalize(&actual.to_string()), self.reference.normalize(&expected.to_string()));
        actual
    }
}

#[test]
fn request_bodies_are_checked_like_zod() {
    let Some(pair) = Pair::new(project) else { return };
    for body in [
        "",
        "{",
        "[]",
        "null",
        "\"x\"",
        "5",
        "{}",
        r#"{"project":1}"#,
        r#"{"project":"","slug":"a","column":"todo"}"#,
        r#"{"project":"p","slug":"","column":"todo"}"#,
        r#"{"project":"p","slug":"a","column":"To do"}"#,
        r#"{"project":"p","slug":"a","column":""}"#,
        r#"{"project":"p","slug":"a","column":"todo","extra":1,"more":2}"#,
        r#"{"project":"p","slug":"a","column":"todo","extra":1}"#,
        r#"{"project":"p","slug":"a","column":"todo","before":""}"#,
        r#"{"project":"p","slug":"a","column":"todo","before":null}"#,
        r#"{"project":"p","slug":"a","column":5}"#,
        r#"{"project":"p","slug":"a","column":"in_progress"}"#,
        r#"{"project":"p","slug":"a","column":"todo"}"#,
        r#"{"project":"unnamed","slug":"a","column":"todo"}"#,
        r#"{"project":"stale","slug":"a","column":"todo"}"#,
        r#"{"project":true,"slug":[],"column":{}}"#,
        r#"{"slug":"a","column":"todo","x":1}"#,
        r#" {"project":"key1","slug":"nope","column":"todo"} "#,
        r#"{"project":"key1","slug":"one","column":"review"}"#,
        r#"{"project":"key1","slug":"one","column":"archive","before":"nope"}"#,
        r#"{"project":"key2","slug":"one","column":"done"}"#,
    ] {
        pair.route_waiting("/api/backlog/move", body, None);
    }
    for body in [
        "{}",
        r#"{"project":"p","slug":"a"}"#,
        r#"{"project":"p","slug":"a","fields":{}}"#,
        r#"{"project":"key1","slug":"one","fields":{}}"#,
        r#"{"project":"p","slug":"a","fields":{"title":1}}"#,
        r#"{"project":"p","slug":"a","fields":{"status":"x"}}"#,
        r#"{"project":"p","slug":"a","fields":[]}"#,
        r#"{"project":"p","slug":"a","fields":{"title":"x","bogus":1,"more":2},"z":1}"#,
        r#"{"project":"p","slug":"a","fields":{"title":"x"},"z":1}"#,
        r#"{"project":"p","slug":"a","fields":null}"#,
        r#"{"project":"key1","slug":"one","fields":{"group":" ","why":"  ","title":""}}"#,
        r#"{"project":"key1","slug":"nope","fields":{"title":"x"}}"#,
    ] {
        pair.route_waiting("/api/backlog/item", body, None);
    }
    for body in [
        "{}",
        "нет",
        r#"{"project":"p","id":"x"}"#,
        r#"{"project":"p","id":"X","index":0}"#,
        r#"{"project":"p","id":"x","index":-1}"#,
        r#"{"project":"p","id":"x","index":1.5}"#,
        r#"{"project":"p","id":"x","index":-1.5}"#,
        r#"{"project":"p","id":"x","index":"1"}"#,
        r#"{"project":"p","id":"x","index":0,"title":5}"#,
        r#"{"project":"p","id":"x","index":0,"title":"  "}"#,
        r#"{"project":"p","id":"x","index":9007199254740993}"#,
        r#"{"project":"p","id":"x","index":-1e20}"#,
        r#"{"project":"p","id":"x","index":null}"#,
        r#"{"project":"p","id":"x","index":2.0,"nope":1}"#,
        r#"{"project":"key1","id":"archive","index":0}"#,
        r#"{"project":"key1","id":"done","index":0}"#,
        r#"{"project":"key1","id":"review","index":5}"#,
    ] {
        pair.route_waiting("/api/board/columns", body, None);
    }
}

#[test]
fn board_moves_items() {
    let Some(pair) = Pair::new(project) else { return };
    let mv = |slug: &str, column: &str, before: Option<&str>| {
        let mut body = json!({ "project": "key1", "slug": slug, "column": column });
        if let Some(before) = before {
            body["before"] = json!(before);
        }
        pair.route("/api/backlog/move", body)
    };
    // Внутри колонки: перед соседом, перед собой и в конец.
    assert_eq!(mv("two", "todo", Some("one")).0.status, 200);
    assert_eq!(mv("two", "todo", Some("two")).0.status, 200);
    assert_eq!(mv("two", "todo", None).0.status, 200);
    // В другую колонку — меняется статус; пункт в работе доска тоже двигает.
    assert_eq!(mv("one", "done", Some("finished")).0.status, 200);
    assert_eq!(mv("working", "todo", Some("nope")).0.status, 400);
    assert_eq!(mv("working", "todo", None).0.status, 200);
    // Колонки под свой статус на встроенной доске нет.
    assert_eq!(mv("one", "postponed", None).0.status, 400);
    // В архив: статус не трогается, файл архива дописывается.
    assert_eq!(mv("broken", "archive", None).0.status, 200);
    assert_eq!(mv("finished", "archive", Some("old")).0.status, 200);
    // Архивная зависимость `old` держит `parked`; пункт с неизвестной зависимостью из архива не вернуть.
    assert_eq!(mv("older", "todo", None).0.status, 400);
    assert_eq!(mv("old", "archive", None).0.status, 200);
    assert_eq!(mv("old", "done", Some("one")).0.status, 200);
    assert_eq!(mv("parked", "archive", None).0.status, 200);
    let (_, files) = mv("one", "archive", Some("parked"));
    assert!(files["p1/archived.md"].contains("## one\n\nstatus: done"));
}

#[test]
fn board_moves_into_fresh_archive_and_custom_column() {
    let Some(pair) = Pair::new(|sandbox| {
        project(sandbox);
        fs::remove_file(sandbox.path("p1/archived.md")).unwrap();
        sandbox.write("p1/backlog.md", format!("{}{}", item("one", "todo", ""), item("two", "review", "")).trim_end());
        sandbox.write("p1/.burnex/board.yml", "columns:\n  - id: todo\n  - id: review\n    title: На ревью\n  - id: in_progress\n  - id: done\n  - id: archive\n");
    }) else {
        return;
    };
    let mv = |slug: &str, column: &str| pair.route("/api/backlog/move", json!({ "project": "key1", "slug": slug, "column": column }));
    assert_eq!(mv("one", "review").0.status, 200);
    assert_eq!(mv("two", "archive").0.status, 200);
    assert_eq!(mv("one", "archive").0.status, 200);
    assert_eq!(mv("two", "review").0.status, 200);
    assert_eq!(mv("two", "postponed").0.status, 400);
    pair.overview(&[("key1", Some("p1"))]);
}

#[test]
fn board_edits_item_fields() {
    let Some(pair) = Pair::new(project) else { return };
    let edit = |slug: &str, fields: Value| pair.route("/api/backlog/item", json!({ "project": "key1", "slug": slug, "fields": fields }));
    assert_eq!(edit("two", json!({ "title": "  Новое название ", "group": "", "track": " ", "needs": "one, old", "why": "Причина" })).0.status, 200);
    assert_eq!(edit("one", json!({ "repos": "web, docs", "group": "shared", "done_when": "Готово" })).0.status, 200);
    // Правка архивного пункта: его зависимости не проверяются.
    assert_eq!(edit("older", json!({ "needs": "nowhere", "title": "Архивный" })).0.status, 200);
    for (slug, fields) in [
        ("one", json!({ "track": "Not A Slug" })),
        ("one", json!({ "group": "Bad Group" })),
        ("one", json!({ "repos": "/abs" })),
        ("one", json!({ "needs": "nope" })),
        ("one", json!({ "needs": "one" })),
        ("one", json!({ "needs": "two" })),
        ("one", json!({ "title": "две\nстроки" })),
        ("one", json!({ "why": "" })),
        ("nope", json!({ "why": "x" })),
    ] {
        let status = edit(slug, fields.clone()).0.status;
        assert!(status == 400 || status == 404, "{slug} {fields}");
    }
}

#[test]
fn board_reports_broken_files_and_busy_queue() {
    let Some(pair) = Pair::new(|sandbox| {
        project(sandbox);
        sandbox.write("p1/archived.md", "## x\nмусор\n");
        let owner = json!({ "pid": std::process::id(), "host": burnex_backlog::lock::hostname(), "command": "backlog pick", "acquired_at": burnex_journal::clock::iso(burnex_journal::clock::now_ms()) });
        sandbox.write("p2/backlog.md", &queue());
        sandbox.write("p2/.backlog.lock", &format!("{owner}\n"));
        sandbox.write("p2/.burnex/board.yml", "columns: {}\n");
    }) else {
        return;
    };
    // Неразбираемый архив: перенос и правка отказывают с местом.
    assert_eq!(pair.route("/api/backlog/move", json!({ "project": "key1", "slug": "one", "column": "done" })).0.status, 400);
    assert_eq!(pair.route("/api/backlog/item", json!({ "project": "key1", "slug": "old", "fields": { "why": "x" } })).0.status, 400);
    // Сломанная раскладка колонок.
    assert_eq!(pair.route("/api/backlog/move", json!({ "project": "key2", "slug": "one", "column": "done" })).0.status, 400);
    assert_eq!(pair.route("/api/board/columns", json!({ "project": "key2", "id": "review", "index": 0 })).0.status, 400);
    // Очередь занята живым писателем: 409 по истечении ожидания.
    let body = json!({ "project": "key2", "slug": "one", "fields": { "why": "x" } }).to_string();
    assert_eq!(pair.route_waiting("/api/backlog/item", &body, Some(300)).0.status, 409);
    let overview = pair.overview(&[("key1", Some("p1")), ("key2", Some("p2"))]);
    assert_eq!(overview["projects"][1]["lock"]["state"], "held");
    assert_eq!(overview["projects"][1]["lock"]["abandoned"], false);
}

#[test]
fn board_columns_are_written_as_yaml() {
    let Some(pair) = Pair::new(project) else { return };
    let add = |id: &str, title: Option<&str>, index: u64| {
        let mut body = json!({ "project": "key1", "id": id, "index": index });
        if let Some(title) = title {
            body["title"] = json!(title);
        }
        pair.route("/api/board/columns", body)
    };
    let (reply, files) = add("postponed", Some(" Отложено "), 1);
    assert_eq!(reply.status, 200);
    assert_eq!(files["p1/.burnex/board.yml"], "644 columns:\n  - id: todo\n  - id: postponed\n    title: Отложено\n  - id: in_progress\n  - id: done\n  - id: archive\n");
    // Названия, которым в YAML нужны кавычки.
    for (index, (id, title)) in [("review", "На ревью: срочно"), ("blocked", "# ждёт"), ("yes", "true"), ("n1", "123"), ("quoted", "\"в кавычках\" и 'так'"), ("dash", "- список"), ("null", "null"), ("wide", "очень длинное название колонки, которое длиннее восьмидесяти знаков и всё равно остаётся одной строкой"),
        ("wide_quoted", "длинное название: с двоеточием, из-за которого оно в кавычках, и которое длиннее восьмидесяти знаков, а потом ещё раз длиннее восьмидесяти знаков"),
        ("solid", "сплошноеназваниебезединогопробеладлиннеевосьмидесятизнаковкотороенеразорватьнигдесовсемникак"),
        ("solid_quoted", "#сплошноеназваниебезединогопробеладлиннеевосьмидесятизнаковкотороенеразорватьнигдесовсемникакивообще"),
        ("single", "длинное \"название\" в одинарных кавычках: оно тоже длиннее восьмидесяти знаков и переносится по словам")].into_iter().enumerate() {
        assert_eq!(add(id, Some(title), index as u64).0.status, 200, "{id}");
    }
    assert_eq!(add("last", None, 17).0.status, 200);
    assert_eq!(add("postponed", None, 0).0.status, 400);
    assert_eq!(add("far", None, 99).0.status, 400);
    // Пункт со своим статусом теперь переносится в свою колонку.
    assert_eq!(pair.route("/api/backlog/move", json!({ "project": "key1", "slug": "one", "column": "postponed", "before": "parked" })).0.status, 200);
    let overview = pair.overview(&[("key1", Some("p1"))]);
    assert_eq!(overview["projects"][0]["columns"].as_array().unwrap().len(), 18);
}

#[test]
fn overview_lists_items_failures_columns_and_lock() {
    let Some(pair) = Pair::new(|sandbox| {
        project(sandbox);
        sandbox.write("only-archive/archived.md", &archive());
        sandbox.write("unparsed/backlog.md", "## Bad Heading\n");
        sandbox.write("unparsed/archived.md", &format!("{}## old\n", item("old", "done", "")));
        sandbox.write("unparsed/.burnex/board.yml", "columns:\n  - id: todo\n");
        fs::create_dir_all(sandbox.path("unreadable/backlog.md")).unwrap();
        sandbox.write("unreadable/.backlog.lock", "не JSON");
        sandbox.write("empty/backlog.md", "");
        // Брошенный lock: владелец на этой машине, процесса нет.
        let owner = json!({ "pid": 2_000_000_000, "host": burnex_backlog::lock::hostname(), "command": "ui scrum move", "acquired_at": "2026-12-30T10:20:30.000Z" });
        sandbox.write("empty/.backlog.lock", &owner.to_string());
        let foreign = json!({ "pid": 1.5, "host": "другая-машина", "command": "backlog add", "acquired_at": "давно" });
        sandbox.write("only-archive/.backlog.lock", &foreign.to_string());
    }) else {
        return;
    };
    let overview = pair.overview(&[("key1", Some("p1")), ("key2", Some("p2")), ("pathless", None), ("a", Some("only-archive")), ("b", Some("unparsed")), ("c", Some("unreadable")), ("d", Some("empty")), ("e", Some("absent"))]);
    let projects = overview["projects"].as_array().unwrap();
    assert_eq!(projects.iter().map(|project| project["projectKey"].as_str().unwrap()).collect::<Vec<_>>(), ["key1", "a", "b", "c", "d"]);
    assert_eq!(projects[0]["items"][2]["ownerRunId"], "2026-12-30T10-20-30Z-ab12cd");
    assert_eq!(projects[2]["failures"].as_array().unwrap().len(), 3);
    assert_eq!(projects[4]["lock"]["abandoned"], true);
    assert_eq!(projects[1]["lock"]["foreignHost"], true);
}

#[test]
fn shown_projects_follow_registry() {
    let Some(pair) = Pair::new(project) else { return };
    let check = |pair: &Pair| {
        let expected = driver(&pair.reference.home(), &["shownProjects"], &json!({ "runsRoot": pair.reference.path("runs") }));
        let actual: Vec<Value> = ui::shown_projects(&pair.ours.path("runs")).into_iter().map(|project| match project.path {
            Some(path) => json!({ "key": project.key, "path": path }),
            None => json!({ "key": project.key }),
        }).collect();
        assert_eq!(pair.ours.normalize(&json!(actual).to_string()), pair.reference.normalize(&expected.to_string()));
        actual.len()
    };
    assert_eq!(check(&pair), 3);
    for (registry, shown) in [(json!({ "zz": { "path": "/b", "added_at": "x" }, "aa": { "path": "/a" }, "bad": { "path": 5 }, "worse": null }).to_string(), 2), ("[]".to_string(), 3), ("не JSON".to_string(), 3), ("{}".to_string(), 0)] {
        for sandbox in [&pair.reference, &pair.ours] {
            sandbox.write("runs/added-projects.json", &registry);
        }
        assert_eq!(check(&pair), shown, "{registry}");
    }
    for sandbox in [&pair.reference, &pair.ours] {
        fs::remove_file(sandbox.path("runs/added-projects.json")).unwrap();
        sandbox.write("runs/projects.json", "[1, 2]");
    }
    assert_eq!(check(&pair), 3);
    assert!(ui::shown_projects(&pair.ours.path("no-runs")).is_empty());
}

#[test]
fn board_file_failures_match() {
    let Some(pair) = Pair::new(|sandbox| fs::create_dir_all(sandbox.path("p/.burnex")).unwrap()) else { return };
    for document in [
        "",
        "columns: []\n",
        "- id: todo\n",
        "columns: 5\n",
        "kolumns: []\n",
        "columns: []\nextra: 1\nmore: 2\n",
        "columns:\n  - todo\n",
        "columns:\n  - id: todo\n  - id: 5\n",
        "columns:\n  - id: ''\n",
        "columns:\n  - id: todo\n    title: ''\n",
        "columns:\n  - id: todo\n    name: x\n  - id: 7\n",
        "columns:\n  - title: x\n",
        "columns:\n  - id: todo\n    title: [a]\nextra: 1\n",
        "columns:\n  - id: To Do\n",
        "columns:\n  - id: todo\n  - id: todo\n",
        "columns:\n  - id: todo\n  - id: done\n",
        "columns:\n  - id: todo\n  - id: in_progress\n  - id: review\n    title: Ревью\n  - id: done\n  - id: archive\n",
        "columns:\n  - id: yes\n  - id: todo\n  - id: in_progress\n  - id: done\n  - id: archive\n",
    ] {
        for sandbox in [&pair.reference, &pair.ours] {
            sandbox.write("p/.burnex/board.yml", document);
        }
        let expected = driver(&pair.reference.home(), &["readBoard"], &json!({ "project": pair.reference.path("p") }));
        let actual = match board::read_board_columns(&pair.ours.path("p").to_string_lossy()) {
            Ok(columns) => json!({ "columns": columns.iter().map(ColumnSpec::to_value).collect::<Vec<_>>() }),
            Err(error) => json!({ "error": error.message, "at": error.at }),
        };
        assert_eq!(pair.ours.normalize(&actual.to_string()), pair.reference.normalize(&expected.to_string()), "{document}");
    }
    // Текст отказа разбора YAML у библиотек разный: сверяется только начало.
    pair.ours.write("p/.burnex/board.yml", "columns: [\n");
    let error = board::read_board_columns(&pair.ours.path("p").to_string_lossy()).unwrap_err();
    assert!(error.message.starts_with("Board columns file is not valid YAML: "));
}

fn sections() -> Value {
    let item = |slug: &str, status: &str, file: &str| json!({ "slug": slug, "status": status, "sourceFile": file, "title": slug });
    json!([
        { "projectKey": "k1", "projectPath": "/p1", "items": [item("a", "todo", "backlog.md"), item("b", "done", "backlog.md"), item("c", "postponed", "backlog.md"), item("d", "failed", "backlog.md"), item("e", "todo", "archived.md"), item("f", "archive", "backlog.md"), item("g", "postponed", "backlog.md")], "failures": [] },
        { "projectKey": "k2", "projectPath": "/p2", "items": [], "failures": [{ "sourceFile": "backlog.md", "error": "сломано" }] },
        { "projectKey": "k3", "projectPath": "/p3", "items": [] },
        { "projectKey": "k4", "projectPath": "/p4", "items": [item("x", "in_progress", "backlog.md"), item("y", "review", "backlog.md")], "failures": [{ "sourceFile": "archived.md", "error": "сломано" }], "columns": [{ "id": "todo" }, { "id": "review", "title": "Ревью" }, { "id": "in_progress", "title": "" }, { "id": "archive" }] },
    ])
}

#[test]
fn backlog_and_board_views_match() {
    if !reference_available() {
        return;
    }
    let home = Sandbox::new();
    let sections = sections();
    let list = sections.as_array().unwrap();
    for (status, project) in [(None, None), (Some("todo"), None), (Some("review"), None), (Some("nothing"), None), (None, Some("k1")), (Some("done"), Some("k4")), (None, Some("gone")), (Some("todo"), Some("k3")), (None, Some("k3"))] {
        for order in ["asc", "desc"] {
            let mut filters = json!({});
            if let Some(status) = status {
                filters["status"] = json!(status);
            }
            if let Some(project) = project {
                filters["project"] = json!(project);
            }
            let expected = driver(&home.home(), &["viewBacklog"], &json!({ "sections": sections, "filters": filters, "order": order }));
            assert_eq!(board::view_backlog(list, status, project, order == "desc"), expected, "{filters} {order}");
        }
    }
    for selected in [None, Some("k1"), Some("k4"), Some("k2"), Some("gone")] {
        for projects in [list.as_slice(), &[]] {
            let mut request = json!({ "projects": projects });
            if let Some(selected) = selected {
                request["selected"] = json!(selected);
            }
            assert_eq!(board::view_board(projects, selected), driver(&home.home(), &["viewBoard"], &request), "{selected:?}");
        }
    }

    let order: Vec<String> = ["a", "b", "c", "d"].iter().map(|slug| slug.to_string()).collect();
    for (column, index) in [(vec!["a", "c"], 0), (vec!["a", "c"], 1), (vec!["a", "c"], 2), (vec!["a", "d"], 5), (vec![], 0), (vec!["zz"], 3), (vec!["b"], 1)] {
        let column: Vec<String> = column.iter().map(|slug| slug.to_string()).collect();
        let expected = driver(&home.home(), &["insertionBefore"], &json!({ "fileOrder": order, "columnSlugs": column, "index": index }));
        assert_eq!(json!({ "before": board::insertion_before(&order, &column, index) }), expected, "{column:?} {index}");
    }

    let columns = board::default_columns();
    let listed: Vec<Value> = columns.iter().map(ColumnSpec::to_value).collect();
    for (id, title, index) in [("review", Some("Ревью"), 0), ("review", None, 4), ("review", None, 5), ("archive", None, 0), ("todo", None, 1), ("Bad", None, 1)] {
        let column = ColumnSpec { id: id.to_string(), title: title.map(str::to_string) };
        let expected = driver(&home.home(), &["withColumn"], &json!({ "columns": listed, "column": column.to_value(), "index": index }));
        let actual = match board::with_column(&columns, column, index) {
            Ok(next) => json!({ "next": next.iter().map(ColumnSpec::to_value).collect::<Vec<_>>() }),
            Err(problem) => json!({ "next": problem }),
        };
        assert_eq!(actual, expected, "{id} {index}");
    }
}
