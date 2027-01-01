//! Поток событий `GET /api/events`: формат и порядок событий, правило «только
//! при отличии от отправленного», наблюдатель и правило, по которому поток
//! ведёт Rust либо целиком Node.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::routing::get;
use burnex_kernel::{Kernel, Paths};
use burnex_server::events::{Env, Frame, Hub, Part, Sent, Watcher, build_event, render, run_snapshot};
use burnex_server::schedule::Place;
use burnex_shellviews::Roots;
use serde_json::{Value, json};

const RUN: &str = "2026-03-05T06-00-00Z-abc123";

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..").canonicalize().unwrap()
}

/// Дом с одним проектом, очередью и одним прогоном.
fn prepare(root: &Path) -> (PathBuf, PathBuf) {
    let (home, project) = (root.join("home"), root.join("project"));
    let runs = home.join(".burnex/runs");
    fs::create_dir_all(runs.join("key1").join(RUN)).unwrap();
    fs::create_dir_all(project.join(".burnex")).unwrap();
    fs::write(home.join(".burnex/config.yml"), "version: 1\n").unwrap();
    fs::write(runs.join("projects.json"), json!({ "key1": { "path": project } }).to_string()).unwrap();
    fs::write(runs.join("key1").join(RUN).join("status.json"), json!({ "status": "running" }).to_string()).unwrap();
    fs::write(project.join("backlog.md"), "# Очередь\n\n## Todo\n\n### first-item\n- title: Первый пункт\n- status: todo\n").unwrap();
    (home, project)
}

fn env_of(home: &Path) -> Env {
    Env { roots: Roots { home: home.to_path_buf(), project_root: None, engine_root: repo() }, runs_root: home.join(".burnex/runs") }
}

fn add_widget(project: &Path) {
    fs::create_dir_all(project.join(".burnex/widgets")).unwrap();
    fs::write(project.join(".burnex/widgets/clock.tsx"), "export default function Clock() { return null; }\n").unwrap();
}

/// Плагин с серверной половиной: его исполняет движок на Node.
fn add_engine_plugin(home: &Path) {
    fs::create_dir_all(home.join(".burnex/plugins/mine")).unwrap();
    fs::write(home.join(".burnex/plugins/mine/plugin.json"), r#"{ "server": "main.js" }"#).unwrap();
}

fn names(block: &str) -> Vec<&str> {
    block.lines().filter_map(|line| line.strip_prefix("event: ")).collect()
}

fn data_of(block: &str, name: &str) -> Value {
    let head = format!("event: {name}\ndata: ");
    let rest = &block[block.find(&head).unwrap_or_else(|| panic!("нет события {name}")) + head.len()..];
    serde_json::from_str(&rest[..rest.find('\n').unwrap()]).unwrap()
}

fn frame() -> Frame {
    let part = |build, text: &str| Part { build, text: Arc::from(text) };
    Frame {
        overview: Arc::from(r#"{"projects":[]}"#),
        backlog: part(0, r#"{"b":1}"#),
        widgets: part(1, r#"{"w":1}"#),
        proposals: part(2, r#"{"p":1}"#),
        routes: Arc::from(r#"{"routes":[],"navGroups":[]}"#),
        dashboards: Arc::from(r#"{"dashboards":[],"failures":[]}"#),
        plugins: Arc::from(r#"{"plugins":[]}"#),
        screens: Arc::from(r#"{"screens":[]}"#),
        foreign: false,
    }
}

#[test]
fn first_exchange_and_ticks_are_written_as_node_writes_them() {
    let mut sent = Sent::default();
    let mut first = build_event("0123456789abcdef");
    first.push_str(&render(&frame(), &mut sent, Some(r#"{"runId":"r"}"#)));
    // Первый обмен: отпечаток страницы, затем всё; плагины и экраны — после снимка прогона.
    assert_eq!(
        first,
        concat!(
            "event: build\ndata: {\"build\":\"0123456789abcdef\"}\n\n",
            "event: overview\ndata: {\"projects\":[]}\n\n",
            "event: backlog\ndata: {\"b\":1}\n\n",
            "event: widgets\ndata: {\"w\":1}\n\n",
            "event: proposals\ndata: {\"p\":1}\n\n",
            "event: routes\ndata: {\"routes\":[],\"navGroups\":[]}\n\n",
            "event: dashboards\ndata: {\"dashboards\":[],\"failures\":[]}\n\n",
            "event: run\ndata: {\"runId\":\"r\"}\n\n",
            "event: plugins\ndata: {\"plugins\":[]}\n\n",
            "event: screens\ndata: {\"screens\":[]}\n\n",
        )
    );

    // Такт без перемен: обзор и снимок наблюдаемого прогона уходят всегда, остальное — нет.
    assert_eq!(render(&frame(), &mut sent, Some("{}")), "event: overview\ndata: {\"projects\":[]}\n\nevent: run\ndata: {}\n\n");
    assert_eq!(render(&frame(), &mut sent, None), "event: overview\ndata: {\"projects\":[]}\n\n");

    // Очередь, виджеты и предложения — по пересборке наблюдателем, даже с прежним
    // содержимым; маршруты, дашборды и экраны — по содержимому.
    let mut next = frame();
    next.backlog.build = 7;
    next.routes = Arc::from(r#"{"routes":[],"navGroups":[]}"#);
    next.screens = Arc::from(r#"{"screens":[],"buildError":"x"}"#);
    assert_eq!(names(&render(&next, &mut sent, None)), ["overview", "backlog", "screens"]);
    next.proposals.build = 8;
    next.widgets.build = 9;
    next.dashboards = Arc::from(r#"{"dashboards":[],"failures":[1]}"#);
    assert_eq!(names(&render(&next, &mut sent, None)), ["overview", "widgets", "proposals", "dashboards"]);
    assert_eq!(names(&render(&next, &mut sent, None)), ["overview"]);
}

#[test]
fn watcher_rebuilds_each_part_by_its_own_fingerprint() {
    let work = tempfile::tempdir().unwrap();
    let (home, project) = prepare(&work.path().canonicalize().unwrap());
    let mut watcher = Watcher::start(env_of(&home)).expect("дом без плагинов и виджетов ведёт Rust");
    let start = watcher.frame();
    let first = render(&start, &mut Sent::default(), None);
    assert_eq!(names(&first), ["overview", "backlog", "widgets", "proposals", "routes", "dashboards", "plugins", "screens"]);
    assert_eq!(data_of(&first, "backlog")["projects"][0]["projectKey"], json!("key1"));
    assert_eq!(data_of(&first, "widgets")["projects"], json!([{ "projectKey": "key1", "widgets": [] }]));
    assert_eq!(data_of(&first, "proposals"), json!({ "projects": [{ "projectKey": "key1", "records": [], "invalid": [] }] }));
    assert_eq!(data_of(&first, "screens")["screens"][0], json!({ "id": "screen-home", "title": "Home", "params": [], "builtin": true }));
    assert!(data_of(&first, "routes")["routes"].as_array().is_some_and(|routes| !routes.is_empty()));
    assert_eq!(data_of(&first, "routes").as_object().unwrap().keys().collect::<Vec<_>>(), ["routes", "navGroups"]);

    // Ничего не менялось — такта нет.
    assert!(watcher.poll().is_none());

    // Правка очереди: такт, очередь собрана заново, обзор прежний.
    fs::write(project.join("backlog.md"), "# Очередь\n\n## Todo\n\n### first-item\n- title: Первый пункт\n- status: todo\n\n### second-item\n- title: Второй\n- status: todo\n").unwrap();
    let edited = watcher.poll().expect("правка очереди — такт");
    assert_ne!(edited.backlog.build, start.backlog.build);
    assert_ne!(edited.backlog.text, start.backlog.text);
    assert!(Arc::ptr_eq(&edited.overview, &start.overview));
    assert_eq!((edited.widgets.build, edited.proposals.build), (start.widgets.build, start.proposals.build));

    // Новое состояние прогона и появление прогона: обзор собран заново, очередь прежняя.
    let runs = home.join(".burnex/runs/key1");
    fs::write(runs.join(RUN).join("status.json"), json!({ "status": "succeeded" }).to_string()).unwrap();
    let moved = watcher.poll().expect("запись состояния — такт");
    assert!(!Arc::ptr_eq(&moved.overview, &edited.overview));
    assert_eq!(moved.backlog.build, edited.backlog.build);
    fs::create_dir_all(runs.join("2026-03-06T06-00-00Z-def456")).unwrap();
    assert!(watcher.poll().is_some(), "появление прогона без состояния — такт");
    fs::write(runs.join(RUN).join("run-result.json"), "\"итог\"").unwrap();
    assert!(watcher.poll().is_some(), "поле прогона — такт");

    // Сломанный файл маршрутов дома: действующей остаётся прежняя таблица, причина рядом.
    fs::write(home.join(".burnex/routes.yml"), "routes: [").unwrap();
    let broken = watcher.poll().expect("правка маршрутов — такт");
    let (before, after): (Value, Value) = (serde_json::from_str(&start.routes).unwrap(), serde_json::from_str(&broken.routes).unwrap());
    assert_eq!(after["routes"], before["routes"]);
    assert!(after["buildError"].as_str().is_some_and(|reason| reason.contains("routes.yml")));
    assert_eq!(broken.backlog.build, moved.backlog.build);
    assert!(watcher.poll().is_none());
}

#[test]
fn widgets_and_page_plugins_are_watched_without_node() {
    let work = tempfile::tempdir().unwrap();
    let (home, project) = prepare(&work.path().canonicalize().unwrap());
    let mut watcher = Watcher::start(env_of(&home)).unwrap();
    let start = watcher.frame();

    // Виджет проекта и его правка: раздел собран заново, обзор прежний.
    add_widget(&project);
    let added = watcher.poll().expect("появление виджета — такт");
    let widgets = |frame: &Frame| serde_json::from_str::<Value>(&frame.widgets.text).unwrap()["projects"][0]["widgets"].clone();
    assert_eq!((&widgets(&added)[0]["id"], &widgets(&added)[0]["source"]), (&json!("clock"), &json!({ "layer": "project" })));
    assert!(Arc::ptr_eq(&added.overview, &start.overview));
    fs::write(project.join(".burnex/widgets/clock.tsx"), "import { Gone } from '@burnex/ui';\nexport default Gone;\n").unwrap();
    let edited = watcher.poll().expect("правка виджета — такт");
    assert_ne!(widgets(&edited)[0]["version"], widgets(&added)[0]["version"]);
    assert_eq!(widgets(&edited)[0]["deprecated"], json!({ "kind": "name", "name": "Gone" }));

    // Плагин страницы: появление и правка любого файла его каталога.
    let plugin = home.join(".burnex/plugins/badge");
    fs::create_dir_all(&plugin).unwrap();
    fs::write(plugin.join("main.ts"), "export const a = 1;\n").unwrap();
    fs::write(plugin.join("plugin.json"), r#"{ "browser": "main.ts" }"#).unwrap();
    let plugins = |frame: &Frame| serde_json::from_str::<Value>(&frame.plugins).unwrap()["plugins"].clone();
    let appeared = watcher.poll().expect("появление плагина — такт");
    assert_eq!(plugins(&appeared)[0]["id"], json!("badge"));
    assert!(!appeared.foreign && appeared.widgets.build == edited.widgets.build);
    fs::write(plugin.join("part.ts"), "export const b = 2;\n").unwrap();
    assert_ne!(plugins(&watcher.poll().expect("правка плагина — такт")), plugins(&appeared));
    assert!(watcher.poll().is_none());
}

#[test]
fn stream_with_an_engine_plugin_is_left_to_node() {
    let work = tempfile::tempdir().unwrap();
    let root = work.path().canonicalize().unwrap();
    let (home, _project) = prepare(&root.join("a"));
    let mut watcher = Watcher::start(env_of(&home)).unwrap();
    assert!(watcher.refresh());
    add_engine_plugin(&home);
    // Плагин появился при открытом потоке: кадр велит закрыть соединение.
    assert!(watcher.poll().expect("появление плагина — такт").foreign);
    assert!(Watcher::start(env_of(&home)).is_none());

    // Плагин появился к новому подключению.
    let (home, _project) = prepare(&root.join("b"));
    let mut watcher = Watcher::start(env_of(&home)).unwrap();
    add_engine_plugin(&home);
    assert!(!watcher.refresh());
}

#[test]
fn followed_run_gives_a_snapshot_only_for_a_known_address() {
    let work = tempfile::tempdir().unwrap();
    let (home, _project) = prepare(&work.path().canonicalize().unwrap());
    let runs = home.join(".burnex/runs");
    let ask = |run: &str| run_snapshot(&runs, &[("run".to_string(), run.to_string())]);
    let snapshot: Value = serde_json::from_str(&ask(&format!("key1/{RUN}")).expect("прогон есть")).unwrap();
    assert_eq!(snapshot["runId"], json!(RUN));
    assert_eq!(ask("key1/missing"), None);
    assert_eq!(ask("../x"), None);
    assert_eq!(run_snapshot(&runs, &[]), None);
}

async fn wait_until(what: &str, check: impl Fn() -> bool) {
    for _ in 0..200 {
        if check() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("не дождались: {what}");
}

#[tokio::test(flavor = "multi_thread")]
async fn watcher_lives_only_while_someone_listens() {
    let work = tempfile::tempdir().unwrap();
    let (home, project) = prepare(&work.path().canonicalize().unwrap());
    let hub = Hub::new(Duration::from_millis(40));
    let runtime = tokio::runtime::Handle::current();
    let subscribe = |hub: Arc<Hub>, home: PathBuf, runtime: tokio::runtime::Handle| tokio::task::spawn_blocking(move || hub.subscribe(|| Some(env_of(&home)), &runtime));
    assert!(!hub.watching());

    let mut first = subscribe(hub.clone(), home.clone(), runtime.clone()).await.unwrap().expect("поток ведёт Rust");
    let mut second = subscribe(hub.clone(), home.clone(), runtime.clone()).await.unwrap().unwrap();
    assert!(hub.watching());
    // Один такт наблюдателя доходит до обоих слушателей.
    fs::write(project.join("archived.md"), "# Архив\n").unwrap();
    let (left, right) = (first.frames.recv().await.unwrap(), second.frames.recv().await.unwrap());
    assert_eq!(left.backlog.build, right.backlog.build);
    assert_ne!(left.backlog.build, first.frame.backlog.build);

    // Ушёл один — опрос идёт; ушли оба — задача опроса завершается.
    drop(first);
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert!(hub.watching());
    drop(second);
    wait_until("наблюдатель остановлен", || !hub.watching()).await;

    // Новый слушатель поднимает наблюдателя заново; плагин движка закрывает поток и снимает наблюдателя.
    let mut third = subscribe(hub.clone(), home.clone(), runtime.clone()).await.unwrap().unwrap();
    add_engine_plugin(&home);
    assert!(third.frames.recv().await.unwrap().foreign);
    wait_until("наблюдатель снят", || !hub.watching()).await;
    assert!(subscribe(hub.clone(), home, runtime).await.unwrap().is_none());
}

/// Заглушка сервера на Node: её поток отличим от потока Rust.
async fn node_stub() -> String {
    let app = Router::new().route("/api/events", get(|| async { ([("content-type", "text/event-stream")], Body::from("event: node\ndata: {}\n\n")) }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    address
}

async fn serve(home: &Path) -> u16 {
    let place = Place { burnex_home: home.join(".burnex"), user_home: home.to_path_buf(), engine_root: repo() };
    let kernel = Arc::new(Kernel::new(Paths::new(home.join(".burnex"), None), Vec::new()));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(burnex_server::serve(listener, kernel, Some(node_stub().await), Some(place)));
    port
}

/// Читать поток, пока не наберётся `count` событий целиком: кусок чтения рвёт событие где угодно.
async fn read_events(answer: &mut reqwest::Response, count: usize) -> String {
    let mut text = String::new();
    while text.matches("event: ").count() < count || !text.ends_with("\n\n") {
        let chunk = tokio::time::timeout(Duration::from_secs(10), answer.chunk()).await.expect("событие не пришло").unwrap().expect("поток закрыт");
        text.push_str(&String::from_utf8_lossy(&chunk));
    }
    text
}

#[tokio::test(flavor = "multi_thread")]
async fn route_streams_with_node_headers_and_follows_changes() {
    let work = tempfile::tempdir().unwrap();
    let (home, project) = prepare(&work.path().canonicalize().unwrap());
    let port = serve(&home).await;
    let client = reqwest::Client::new();

    let mut answer = client.get(format!("http://127.0.0.1:{port}/api/events?run=key1/{RUN}")).send().await.unwrap();
    assert_eq!(answer.status(), 200);
    let header = |name: &str| answer.headers().get(name).map(|value| value.to_str().unwrap().to_string());
    assert_eq!(header("content-type").as_deref(), Some("text/event-stream; charset=utf-8"));
    assert_eq!(header("cache-control").as_deref(), Some("no-store"));
    assert_eq!(header("connection").as_deref(), Some("keep-alive"));
    // Страница в этом дереве не собрана — события `build` нет, как у Node без `dist/ui-web`.
    let built = repo().join("dist/ui-web/index.html").exists();
    let first = read_events(&mut answer, 9 + usize::from(built)).await;
    let expected = ["overview", "backlog", "widgets", "proposals", "routes", "dashboards", "run", "plugins", "screens"];
    assert_eq!(names(&first)[usize::from(built)..], expected);
    assert_eq!(data_of(&first, "run")["runId"], json!(RUN));

    // Правка очереди доходит тактом: обзор, очередь и снимок наблюдаемого прогона.
    fs::write(project.join("archived.md"), "# Архив\n").unwrap();
    let tick = read_events(&mut answer, 3).await;
    assert_eq!(names(&tick), ["overview", "backlog", "run"]);

    // Плагин движка закрывает поток; новое соединение целиком уходит Node.
    add_engine_plugin(&home);
    let closed = tokio::time::timeout(Duration::from_secs(10), answer.chunk()).await.expect("поток не закрылся").unwrap();
    assert_eq!(closed, None);
    let forwarded = client.get(format!("http://127.0.0.1:{port}/api/events")).send().await.unwrap().text().await.unwrap();
    assert_eq!(forwarded, "event: node\ndata: {}\n\n");

    // Не GET — тоже Node: у заглушки такого маршрута нет.
    let posted = client.post(format!("http://127.0.0.1:{port}/api/events")).send().await.unwrap();
    assert_eq!(posted.status(), 405);
}
