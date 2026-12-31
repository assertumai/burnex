//! Передний сервер по HTTP: пересылка в Node с потоком событий, защита
//! изменяющих маршрутов, подключения и endpoint пакета.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::body::{Body, Bytes};
use axum::http::{HeaderMap, Method, Uri};
use axum::routing::get;
use burnex_kernel::{Builtin, Grant, HttpResponse, Kernel, MockTransport, Paths, TokenStore};
use burnex_server::SESSION_HEADER;
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::sync::Notify;

#[derive(Default)]
struct Memory(Mutex<BTreeMap<(String, String), String>>);

impl TokenStore for Memory {
    fn read(&self, service: &str, account: &str) -> anyhow::Result<Option<String>> {
        Ok(self.0.lock().unwrap().get(&(service.to_string(), account.to_string())).cloned())
    }
    fn write(&self, service: &str, account: &str, token: &str) -> anyhow::Result<()> {
        self.0.lock().unwrap().insert((service.to_string(), account.to_string()), token.to_string());
        Ok(())
    }
    fn delete(&self, service: &str, account: &str) -> anyhow::Result<()> {
        self.0.lock().unwrap().remove(&(service.to_string(), account.to_string()));
        Ok(())
    }
}

/// Заглушка встроенного пакета установки: серверу важно только, что он включён.
struct Marketplace;

impl Builtin for Marketplace {
    fn manifest(&self) -> burnex_manifest::PackageManifest {
        serde_json::from_value(json!({ "version": 2, "kind": "package", "name": "marketplace", "description": "Установка", "package_version": "0.1.0", "commands": { "install": "Поставить" } })).unwrap()
    }
    fn run(&self, _: &Arc<Kernel>, _: &str, _: &[String]) -> anyhow::Result<i32> {
        Ok(0)
    }
}

fn rust_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap()
}

struct Bench {
    home: tempfile::TempDir,
    base: String,
    port: u16,
    client: reqwest::Client,
    store: Arc<Memory>,
    mock: Arc<MockTransport>,
    /// Отпускает второе событие потока сервера-заглушки.
    release: Arc<Notify>,
}

/// Заглушка сервера на Node: эхо запроса и поток из двух событий.
async fn upstream(release: Arc<Notify>) -> String {
    async fn echo(method: Method, uri: Uri, headers: HeaderMap, body: Bytes) -> axum::Json<Value> {
        axum::Json(json!({
            "method": method.as_str(),
            "target": uri.path_and_query().unwrap().as_str(),
            "body": String::from_utf8_lossy(&body),
            "session": headers.contains_key(SESSION_HEADER),
            "origin": headers.get("origin").and_then(|origin| origin.to_str().ok()),
        }))
    }
    let events = move || {
        let release = release.clone();
        async move {
            let stream = async_stream(release);
            ([("content-type", "text/event-stream")], Body::from_stream(stream))
        }
    };
    let app = Router::new().route("/api/events", get(events)).fallback(echo);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    address
}

fn async_stream(release: Arc<Notify>) -> impl futures_core::Stream<Item = Result<Bytes, std::io::Error>> {
    let (sender, receiver) = tokio::sync::mpsc::channel(2);
    tokio::spawn(async move {
        sender.send(Ok(Bytes::from_static(b"data: first\n\n"))).await.ok();
        release.notified().await;
        sender.send(Ok(Bytes::from_static(b"data: second\n\n"))).await.ok();
    });
    tokio_stream::wrappers::ReceiverStream::new(receiver)
}

impl Bench {
    async fn new(answers: Vec<HttpResponse>) -> Self {
        let home = tempfile::tempdir().unwrap();
        let store = Arc::new(Memory::default());
        let mock = Arc::new(MockTransport::new(answers));
        let kernel = Arc::new(Kernel::new(Paths::new(home.path(), None), vec![Box::new(Marketplace)]).with_transport(mock.clone()).with_token_store(store.clone()));

        // Пакет github нужен без кода: подключению хватает манифеста и описания интеграции.
        let github = home.path().join("packages/github");
        std::fs::create_dir_all(&github).unwrap();
        for file in ["package.yml", "integration.yml"] {
            std::fs::copy(rust_dir().join("packages/github").join(file), github.join(file)).unwrap();
        }
        kernel.enable("github", Grant { permissions: true, native: false, seen: None }).unwrap();

        let probe = home.path().join("packages/probe");
        std::fs::create_dir_all(&probe).unwrap();
        let source = rust_dir().join("fixtures/probe");
        let built = Command::new("cargo").args(["build", "--quiet", "--release", "--target", "wasm32-wasip2"]).current_dir(&source).output().unwrap();
        assert!(built.status.success(), "{}", String::from_utf8_lossy(&built.stderr));
        std::fs::copy(source.join("package.yml"), probe.join("package.yml")).unwrap();
        std::fs::copy(source.join("target/wasm32-wasip2/release/probe.wasm"), probe.join("probe.wasm")).unwrap();
        kernel.enable("probe", Grant { permissions: true, native: false, seen: None }).unwrap();

        let release = Arc::new(Notify::new());
        let upstream = upstream(release.clone()).await;
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(burnex_server::serve(listener, kernel, Some(upstream), None));
        Self { home, base: format!("http://127.0.0.1:{port}"), port, client: reqwest::Client::new(), store, mock, release }
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.base)
    }

    async fn token(&self) -> String {
        let session: Value = self.client.get(self.url("/api/kernel/session")).send().await.unwrap().json().await.unwrap();
        session["token"].as_str().unwrap().to_string()
    }

    async fn connections(&self) -> Value {
        self.client.get(self.url("/api/kernel/connections")).send().await.unwrap().json().await.unwrap()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn unknown_routes_go_to_node_and_events_are_not_buffered() {
    let bench = Bench::new(vec![]).await;
    let echoed: Value = bench.client.post(bench.url("/api/run?x=1")).header(SESSION_HEADER, "secret").body("payload").send().await.unwrap().json().await.unwrap();
    // Токен сеанса дальше переднего сервера не идёт.
    assert_eq!(echoed, json!({ "method": "POST", "target": "/api/run?x=1", "body": "payload", "session": false, "origin": null }));
    // Список пакетов Node остаётся у Node: endpoint пакета начинается с двух сегментов.
    let listed: Value = bench.client.get(bench.url("/api/packages")).send().await.unwrap().json().await.unwrap();
    assert_eq!(listed["target"], "/api/packages");

    let mut events = bench.client.get(bench.url("/api/events")).send().await.unwrap();
    assert_eq!(events.headers()["content-type"], "text/event-stream");
    // Первое событие приходит, пока второе ещё не отправлено: поток не копится.
    let first = tokio::time::timeout(Duration::from_secs(5), events.chunk()).await.expect("событие пришло сразу").unwrap().unwrap();
    assert_eq!(&first[..], b"data: first\n\n");
    bench.release.notify_one();
    assert_eq!(&events.chunk().await.unwrap().unwrap()[..], b"data: second\n\n");
}

#[tokio::test(flavor = "multi_thread")]
async fn foreign_pages_cannot_reach_the_kernel() {
    let bench = Bench::new(vec![]).await;
    let new = json!({ "package": "github", "hosts": ["api.github.com"], "env": "HOME", "check": false });
    let create = || bench.client.post(bench.url("/api/kernel/connections")).json(&new);

    // Подмена DNS: браузер пришёл на петлевой порт под чужим именем.
    let rebound = bench.client.get(bench.url("/api/kernel/session")).header("host", format!("evil.example:{}", bench.port)).send().await.unwrap();
    assert_eq!(rebound.status(), 403);
    let foreign = bench.client.get(bench.url("/api/kernel/session")).header("origin", "https://evil.example").send().await.unwrap();
    assert_eq!(foreign.status(), 403);
    let cross = bench.client.get(bench.url("/api/kernel/session")).header("sec-fetch-site", "cross-site").send().await.unwrap();
    assert_eq!(cross.status(), 403);

    assert_eq!(create().send().await.unwrap().status(), 403, "без токена сеанса");
    assert_eq!(create().header(SESSION_HEADER, "0".repeat(64)).send().await.unwrap().status(), 403, "с чужим токеном");
    let token = bench.token().await;
    let stolen = create().header(SESSION_HEADER, &token).header("origin", "https://evil.example").send().await.unwrap();
    assert_eq!(stolen.status(), 403, "с токеном, но с чужой страницы");
    assert_eq!(bench.connections().await["connections"], json!([]));

    let own = create().header(SESSION_HEADER, &token).header("origin", bench.base.clone()).send().await.unwrap();
    assert_eq!(own.status(), 201);
    // Запись в endpoint пакета закрыта тем же токеном.
    let write = bench.client.post(bench.url("/api/packages/probe/echo")).send().await.unwrap();
    assert_eq!(write.status(), 403);
}

#[tokio::test(flavor = "multi_thread")]
async fn connection_is_created_checked_and_removed_from_the_screen() {
    let answer = |status| HttpResponse { status, headers: vec![], body: b"{}".to_vec() };
    let bench = Bench::new(vec![answer(401), answer(200), answer(200)]).await;
    let token = bench.token().await;
    let listed = bench.connections().await;
    assert_eq!(listed["available"], json!([{ "package": "github", "service": "github", "hosts": ["api.github.com"], "check": true }]));

    let create = |body: Value| bench.client.post(bench.url("/api/kernel/connections")).header(SESSION_HEADER, &token).json(&body);
    // Согласие дано на другие адреса, чем просит пакет.
    let stale = create(json!({ "package": "github", "hosts": ["api.github.com", "uploads.github.com"], "token": "t" })).send().await.unwrap();
    assert_eq!(stale.status(), 409);
    // Сервис не принял токен: подключения нет, токен в хранилище не остался.
    let rejected = create(json!({ "package": "github", "hosts": ["api.github.com"], "token": "плохой" })).send().await.unwrap();
    assert_eq!(rejected.status(), 422);
    assert!(bench.store.0.lock().unwrap().is_empty());
    assert_eq!(bench.connections().await["connections"], json!([]));

    let created = create(json!({ "package": "github", "hosts": ["api.github.com"], "token": " настоящий \n" })).send().await.unwrap();
    assert_eq!(created.status(), 201);
    assert_eq!(bench.store.0.lock().unwrap().values().collect::<Vec<_>>(), ["настоящий"]);
    // Токен ушёл сервису в заголовке авторизации, а в ответах сервера его нет.
    let sent = bench.mock.requests();
    assert!(sent[1].headers.iter().any(|(name, value)| name.eq_ignore_ascii_case("authorization") && value == "Bearer настоящий"));
    let listed = bench.connections().await;
    assert!(!listed.to_string().contains("настоящий"));
    assert_eq!(listed["connections"], json!([{ "name": "github", "hosts": ["api.github.com"], "token": { "kind": "keychain", "service": "burnex-github" }, "packages": ["github"], "check": true }]));

    let checked: Value = bench.client.post(bench.url("/api/kernel/connections/github/check")).header(SESSION_HEADER, &token).send().await.unwrap().json().await.unwrap();
    assert_eq!(checked, json!({ "ok": true }));
    let removed = bench.client.delete(bench.url("/api/kernel/connections/github")).header(SESSION_HEADER, &token).send().await.unwrap();
    assert_eq!(removed.status(), 204);
    assert!(bench.store.0.lock().unwrap().is_empty());
    assert_eq!(bench.connections().await["connections"], json!([]));
}

#[tokio::test(flavor = "multi_thread")]
async fn package_endpoint_answers_without_page_rights() {
    let bench = Bench::new(vec![]).await;
    let token = bench.token().await;
    let answer = bench
        .client
        .post(bench.url("/api/packages/probe/echo/a/b?x=1"))
        .header(SESSION_HEADER, &token)
        .header("cookie", "id=1")
        .body("body")
        .send()
        .await
        .unwrap();
    assert_eq!(answer.status(), 201);
    assert_eq!(answer.headers()["x-probe"], "1");
    // Ответ пакета не исполняется как страница интерфейса.
    assert_eq!(answer.headers()["content-security-policy"], "sandbox");
    assert_eq!(answer.headers()["x-content-type-options"], "nosniff");
    assert_eq!(answer.text().await.unwrap(), "POST echo/a/b?x=1 body");

    let headers: Value = bench.client.get(bench.url("/api/packages/probe/headers")).header("cookie", "id=1").header("authorization", "Bearer page").send().await.unwrap().json().await.unwrap();
    let names: Vec<&str> = headers.as_array().unwrap().iter().map(|name| name.as_str().unwrap()).collect();
    assert!(names.contains(&"accept") && !names.contains(&"cookie") && !names.contains(&"authorization") && !names.contains(&SESSION_HEADER), "{names:?}");

    // Пакет разрешает чтение всем, но заголовок до браузера не доходит; чужая страница кода пакета не запускает.
    let open = bench.client.get(bench.url("/api/packages/probe/open")).send().await.unwrap();
    assert_eq!((open.status().as_u16(), open.headers().get("access-control-allow-origin")), (200, None));
    for (header, value) in [("sec-fetch-site", "cross-site"), ("sec-fetch-site", "same-site"), ("origin", "https://evil.example")] {
        let foreign = bench.client.get(bench.url("/api/packages/probe/open")).header(header, value).send().await.unwrap();
        assert_eq!(foreign.status(), 403, "{header}: {value}");
    }
    let page = bench.client.get(bench.url("/api/packages/probe/open")).header("sec-fetch-site", "same-origin").send().await.unwrap();
    assert_eq!(page.status(), 200);

    assert_eq!(bench.client.get(bench.url("/api/packages/probe/secret")).send().await.unwrap().status(), 404);
    assert_eq!(bench.client.get(bench.url("/api/packages/nobody/echo")).send().await.unwrap().status(), 404);
}

#[tokio::test(flavor = "multi_thread")]
async fn package_is_installed_enabled_and_removed_from_the_screen() {
    let bench = Bench::new(vec![]).await;
    let token = bench.token().await;
    let post = |path: &str, body: Value| bench.client.post(bench.url(path)).header(SESSION_HEADER, &token).json(&body);

    // Источник: собранный пакет-образец в своей папке.
    let source = bench.home.path().join("source/versioned");
    std::fs::create_dir_all(&source).unwrap();
    std::fs::copy(bench.home.path().join("packages/probe/probe.wasm"), source.join("tool.wasm")).unwrap();
    std::fs::create_dir_all(source.join("scripts")).unwrap();
    std::fs::write(source.join("scripts/go.sh"), "#!/bin/bash\n").unwrap();
    std::fs::write(source.join("package.yml"), "version: 2\nkind: package\nname: tool\ndescription: Пример\npackage_version: 0.1.0\nwasm: tool.wasm\npermissions:\n  connections: [github]\ncommands:\n  ok: Ответ\n").unwrap();

    assert_eq!(bench.client.post(bench.url("/api/kernel/packages/install")).json(&json!({ "source": source })).send().await.unwrap().status(), 403, "без токена сеанса");
    let installed = post("/api/kernel/packages/install", json!({ "source": source })).send().await.unwrap();
    assert_eq!(installed.status(), 201);
    let view: Value = installed.json().await.unwrap();
    // Установка код не запускает и прав не даёт.
    assert_eq!((&view["name"], &view["status"]["state"], &view["permissions"]["connections"], &view["previous"]), (&json!("tool"), &json!("disabled"), &json!(["github"]), &Value::Null));

    let asked = post("/api/kernel/packages/tool/enable", json!({})).send().await.unwrap();
    assert_eq!(asked.status(), 409);
    let asked: Value = asked.json().await.unwrap();
    assert_eq!((&asked["permissions"]["connections"], &asked["digest"]), (&json!(["github"]), &view["digest"]));
    // Согласие на права не разрешает чужой код вне песочницы.
    let partial = post("/api/kernel/packages/tool/enable", json!({ "grant": true, "digest": view["digest"] })).send().await.unwrap();
    assert_eq!(partial.status(), 409);
    assert_eq!(partial.json::<Value>().await.unwrap()["native"], json!(["scripts"]));
    // Согласие без отпечатка показанного запроса не принимается.
    assert_eq!(post("/api/kernel/packages/tool/enable", json!({ "grant": true, "native": true })).send().await.unwrap().status(), 409);
    // Пакет обновился при открытой странице: согласие на прежние права на новые не ложится.
    let manifest = std::fs::read_to_string(source.join("package.yml")).unwrap();
    std::fs::write(source.join("package.yml"), manifest.replace("  connections: [github]\n", "  connections: [github]\n  programs: [git]\n")).unwrap();
    assert_eq!(post("/api/kernel/packages/install", json!({ "source": source })).send().await.unwrap().status(), 201);
    let stale = post("/api/kernel/packages/tool/enable", json!({ "grant": true, "native": true, "digest": view["digest"] })).send().await.unwrap();
    assert_eq!(stale.status(), 409);
    let stale: Value = stale.json().await.unwrap();
    assert_eq!(stale["permissions"]["programs"], json!(["git"]));
    let enabled: Value = post("/api/kernel/packages/tool/enable", json!({ "grant": true, "native": true, "digest": stale["digest"] })).send().await.unwrap().json().await.unwrap();
    assert_eq!(enabled["status"]["state"], "active");

    let listed: Value = bench.client.get(bench.url("/api/kernel/packages")).send().await.unwrap().json().await.unwrap();
    let names: Vec<&str> = listed["packages"].as_array().unwrap().iter().map(|package| package["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["github", "marketplace", "probe", "tool"]);

    let bad = post("/api/kernel/packages/install", json!({ "source": "https://example.com/tool.tar.gz" })).send().await.unwrap();
    assert_eq!(bad.status(), 422, "архив из сети без хеша не ставится");
    let builtin = bench.client.delete(bench.url("/api/kernel/packages/marketplace")).header(SESSION_HEADER, &token).send().await.unwrap();
    assert_eq!(builtin.status(), 422, "встроенный пакет не удаляется");
    let removed = bench.client.delete(bench.url("/api/kernel/packages/tool")).header(SESSION_HEADER, &token).send().await.unwrap();
    assert_eq!(removed.status(), 204);
    assert!(!bench.home.path().join("packages/tool").exists());
}
