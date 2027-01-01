//! Настоящий `burnex serve`: запуск, решение и возобновление с экрана доходят до процесса
//! прогона, а маршруты, которые ведёт Rust, не уходят серверу на Node.

use std::collections::BTreeSet;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

/// Ответ подставного сервера Node: по нему видно, что запрос ушёл ему.
const FORWARDED: u16 = 299;
const DEADLINE: Duration = Duration::from_secs(40);

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..").canonicalize().unwrap()
}

/// Команда `burnex` в проекте своего дома.
fn command(home: &Path) -> Command {
    let bin = repo().join("dist/src/bin.js");
    assert!(bin.exists(), "нет {}: соберите движок командой `npm run build`", bin.display());
    let mut command = Command::new(env!("CARGO_BIN_EXE_burnex"));
    command.current_dir(home.join("project")).env_clear().env("PATH", std::env::var_os("PATH").unwrap_or_default()).env("HOME", home).env("BURNEX_NODE_BIN", &bin).env("BURNEX_EXECUTOR", "rust").stdin(Stdio::null());
    command
}

/// Сервер в своём доме с одним проектом. Позади него — заглушка вместо Node.
struct Stage {
    home: tempfile::TempDir,
    server: Child,
    port: u16,
    /// Ключ проекта в журнале прогонов: его заводит первый прогон.
    key: String,
    forwarded: Arc<Mutex<Vec<String>>>,
}

impl Drop for Stage {
    fn drop(&mut self) {
        self.server.kill().ok();
        self.server.wait().ok();
    }
}

/// Одно соединение — один запрос: `(код, тело)`.
fn http(port: u16, method: &str, target: &str, origin: Option<&str>, body: &str) -> (u16, String) {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    let origin = origin.map(|origin| format!("Origin: {origin}\r\n")).unwrap_or_default();
    write!(stream, "{method} {target} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n{origin}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
    let mut answer = String::new();
    stream.read_to_string(&mut answer).unwrap();
    let code = answer.split(' ').nth(1).and_then(|code| code.parse().ok()).unwrap_or_else(|| panic!("{method} {target}: не ответ HTTP: {answer}"));
    (code, answer.split_once("\r\n\r\n").map(|(_, body)| body.to_string()).unwrap_or_default())
}

fn wait<T>(what: &str, mut found: impl FnMut() -> Option<T>) -> T {
    let started = Instant::now();
    loop {
        if let Some(value) = found() {
            return value;
        }
        assert!(started.elapsed() < DEADLINE, "не дождались: {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

impl Stage {
    fn new(pipelines: &[(&str, Value)]) -> Self {
        let home = tempfile::tempdir().unwrap();
        let project = home.path().join("project");
        fs::create_dir_all(project.join(".burnex/pipelines")).unwrap();
        fs::create_dir_all(home.path().join(".burnex/runs")).unwrap();
        fs::write(home.path().join(".burnex/config.yml"), "version: 1\n").unwrap();
        fs::write(project.join(".burnex/config.yml"), "version: 1\n").unwrap();
        for (name, jobs) in pipelines {
            fs::write(project.join(format!(".burnex/pipelines/{name}.yml")), format!("version: 1\nkind: pipeline\nname: {name}\njobs: {jobs}\n")).unwrap();
        }

        let node = TcpListener::bind("127.0.0.1:0").unwrap();
        let upstream = format!("http://{}", node.local_addr().unwrap());
        let forwarded = Arc::new(Mutex::new(Vec::new()));
        let seen = forwarded.clone();
        std::thread::spawn(move || {
            for mut stream in node.incoming().flatten() {
                let mut line = String::new();
                BufReader::new(&stream).read_line(&mut line).ok();
                seen.lock().unwrap().push(line.trim().to_string());
                write!(stream, "HTTP/1.1 {FORWARDED} Node\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}").ok();
            }
        });

        let burnex = || command(home.path());
        let first = burnex().args(["run", ".burnex/pipelines/first.yml"]).output().unwrap();
        assert!(first.status.success(), "{}", String::from_utf8_lossy(&first.stderr));
        let projects: Value = serde_json::from_str(&fs::read_to_string(home.path().join(".burnex/runs/projects.json")).unwrap()).unwrap();
        let key = projects.as_object().unwrap().keys().next().unwrap().clone();

        let mut server = burnex();
        let mut server = server.args(["serve", "--port", "0", "--upstream", &upstream]).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
        let mut line = String::new();
        BufReader::new(server.stdout.take().unwrap()).read_line(&mut line).unwrap();
        let port = line.trim().rsplit_once(':').and_then(|(_, port)| port.parse().ok()).unwrap_or_else(|| panic!("сервер не назвал порт: {line}"));
        Self { home, server, port, key, forwarded }
    }

    /// Код завершения и вся печать команды в проекте.
    fn burnex(&self, args: &[&str]) -> (i32, String) {
        let output = command(self.home.path()).args(args).output().unwrap();
        (output.status.code().unwrap(), format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr)))
    }

    fn post(&self, path: &str, body: Value) -> (u16, String) {
        http(self.port, "POST", path, Some(&format!("http://127.0.0.1:{}", self.port)), &body.to_string())
    }

    /// Каталоги прогонов проекта, старшие первыми.
    fn runs(&self) -> BTreeSet<PathBuf> {
        fs::read_dir(self.home.path().join(".burnex/runs").join(&self.key)).into_iter().flatten().flatten().map(|entry| entry.path()).filter(|path| path.is_dir() && !path.is_symlink()).collect()
    }

    fn launch(&self, pipeline: &str) -> PathBuf {
        let before = self.runs();
        let (code, body) = self.post("/api/run", json!({ "project": self.key, "pipeline": format!(".burnex/pipelines/{pipeline}.yml") }));
        assert_eq!(code, 202, "{body}");
        self.appeared(&before)
    }

    fn appeared(&self, before: &BTreeSet<PathBuf>) -> PathBuf {
        wait("каталога прогона", || self.runs().difference(before).next().cloned())
    }
}

fn document(run: &Path, name: &str) -> Option<Value> {
    serde_json::from_str(&fs::read_to_string(run.join(name)).ok()?).ok()
}

fn finished(run: &Path) -> String {
    wait("конца прогона", || document(run, "status.json").and_then(|status| status["status"].as_str().filter(|status| *status != "running").map(str::to_string)))
}

fn id(run: &Path) -> String {
    let name = |path: &Path| path.file_name().unwrap().to_string_lossy().into_owned();
    format!("{}/{}", name(run.parent().unwrap()), name(run))
}

#[test]
fn screen_starts_decides_resumes_and_notices_a_killed_run() {
    let once = "test -e \"$HOME/second\" || { touch \"$HOME/second\"; exit 1; }";
    let stage = Stage::new(&[
        ("first", json!({ "only": { "steps": [{ "id": "go", "run": "true" }] } })),
        ("ask", json!({ "ship": { "steps": [{ "id": "approve", "decision": { "prompt": "Выпускать?", "outcomes": { "ok": "continue", "no": "reject" }, "deadline": "1h", "on_expire": "no" } }, { "id": "go", "run": "echo поехали" }] } })),
        ("flaky", json!({ "only": { "steps": [{ "id": "go", "run": once }] } })),
        ("long", json!({ "only": { "steps": [{ "id": "go", "run": "sleep 60" }] } })),
    ]);

    // Запуск и решение: ответ с экрана доводит настоящий прогон до успеха.
    let run = stage.launch("ask");
    wait("ожидания решения", || document(&run, "status.json").filter(|status| status["awaiting"][0]["step"] == "approve"));
    let (code, body) = stage.post("/api/run/decision", json!({ "run": id(&run), "outcome": "ok" }));
    assert_eq!(code, 202, "{body}");
    assert_eq!(finished(&run), "success");
    assert_eq!(document(&run, "run.json").unwrap()["executor"], "rust");

    // Возобновление: новый прогон с того места, где прошлый отказал.
    let run = stage.launch("flaky");
    assert_eq!(finished(&run), "failed");
    let before = stage.runs();
    let (code, body) = stage.post("/api/run/resume", json!({ "run": id(&run), "from": "only" }));
    assert_eq!(code, 202, "{body}");
    assert_eq!(finished(&stage.appeared(&before)), "success");

    // Прогон убит сигналом, который не ловится: журнал доводит до отказа сервер.
    let run = stage.launch("long");
    let status = wait("начала шага", || document(&run, "status.json").filter(|status| status["jobs"][0]["status"] == "running"));
    assert_eq!(status["status"], "running");
    let pid = document(&run, "run.json").unwrap()["pid"].as_i64().unwrap();
    assert!(Command::new("kill").args(["-KILL", &pid.to_string()]).status().unwrap().success());
    assert_eq!(finished(&run), "failed");

    assert_eq!(*stage.forwarded.lock().unwrap(), Vec::<String>::new());
}

/// Строки таблицы `model_of`: метод и адрес. Новый маршрут попадает в проверку сам.
fn table() -> Vec<(String, String)> {
    let source = include_str!("../../burnex-server/src/shell.rs");
    source.lines().filter_map(|line| line.trim().strip_prefix("(\"")?.split_once("\") => ")).filter_map(|(key, _)| key.split_once("\", \"")).map(|(method, path)| (method.to_string(), path.to_string())).collect()
}

#[test]
fn every_screen_route_is_answered_by_rust_and_refuses_foreign_pages() {
    let stage = Stage::new(&[("first", json!({ "only": { "steps": [{ "id": "go", "run": "echo готово" }] } }))]);
    let run = id(stage.runs().last().unwrap());
    let own = format!("http://127.0.0.1:{}", stage.port);
    let query = |path: &str| match path {
        "/api/run" => format!("?run={run}"),
        "/api/file" => format!("?run={run}&path=run.json"),
        "/api/step-output" | "/api/review-feed" | "/api/discuss-feed" => format!("?run={run}&job=only&step=go"),
        "/api/settings" | "/api/pipelines" | "/api/pipelines/agents" | "/api/review-strategies" | "/api/discussion-strategies" => format!("?project={}", stage.key),
        _ => String::new(),
    };
    let table = table();
    assert!(table.len() >= 40, "таблица маршрутов не разобрана: {}", table.len());
    let mut problems = Vec::new();
    for (method, path) in &table {
        let target = format!("{path}{}", query(path));
        let body = match path.as_str() {
            _ if method == "GET" => "",
            // Запись негодной формы экран агентов отдаёт Node: у неё текст его проверки схемы.
            "/api/pipelines/agents" => r#"{"pipeline":"first","selection":{"model":"opus"}}"#,
            _ => "{}",
        };
        // Своя страница: ответ даёт Rust. Пустой документ — отказ в форме запроса, данные он не меняет.
        let (code, body) = http(stage.port, method, &target, Some(&own), body);
        if code == FORWARDED || code >= 500 || (method == "GET" && code != 200 && !path.ends_with("-feed")) {
            problems.push(format!("{method} {target}: {code} {}", body.chars().take(200).collect::<String>()));
        }
        if method != "GET" {
            let (code, _) = http(stage.port, method, &target, Some("http://evil.example"), "{}");
            if code != 403 {
                problems.push(format!("{method} {target}: чужой странице ответ {code}"));
            }
        }
    }
    problems.extend(stage.forwarded.lock().unwrap().iter().map(|line| format!("ушло Node: {line}")));
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

/// Прочитать из потока событий всё до его закрытия либо до `needle`; `true` — нашлось.
fn read_until(stream: &mut TcpStream, needle: Option<&str>) -> (bool, String) {
    stream.set_read_timeout(Some(DEADLINE)).unwrap();
    let (mut text, mut chunk) = (Vec::new(), [0; 4096]);
    loop {
        let size = stream.read(&mut chunk).expect("поток не закрылся вовремя");
        text.extend_from_slice(&chunk[..size]);
        let read = String::from_utf8_lossy(&text).into_owned();
        if needle.is_some_and(|needle| read.contains(needle)) {
            return (true, read);
        }
        if size == 0 {
            return (false, read);
        }
    }
}

fn subscribe(port: u16) -> TcpStream {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    write!(stream, "GET /api/events HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n").unwrap();
    stream
}

#[test]
fn switched_off_pipelines_finish_begun_runs_and_leave_the_interface() {
    let nested = format!("{} status", env!("CARGO_BIN_EXE_burnex"));
    let mut stage = Stage::new(&[
        ("first", json!({ "only": { "steps": [{ "id": "go", "run": "true" }] } })),
        ("ask", json!({ "ship": { "steps": [{ "id": "approve", "decision": { "prompt": "Выпускать?", "outcomes": { "ok": "continue", "no": "reject" }, "deadline": "1h", "on_expire": "no" } }, { "id": "go", "run": nested }] } })),
    ]);
    let get = |stage: &Stage, path: &str| http(stage.port, "GET", path, None, "");
    let run = stage.launch("ask");
    wait("ожидания решения", || document(&run, "status.json").filter(|status| status["awaiting"][0]["step"] == "approve"));
    let mut events = subscribe(stage.port);
    assert!(read_until(&mut events, Some("event: overview")).0);

    let (code, printed) = stage.burnex(&["package", "disable", "pipelines"]);
    assert!(code == 0 && printed.contains("Начатые прогоны завершатся"), "{printed}");

    // Новые прогоны не начинаются ни с экрана, ни из терминала; экраны движка отказывают.
    let before = stage.runs();
    for (path, body) in [("/api/run", json!({ "project": stage.key, "pipeline": ".burnex/pipelines/first.yml" })), ("/api/run/resume", json!({ "run": id(&run), "from": "ship" }))] {
        let (code, body) = stage.post(path, body);
        assert!(code == 409 && body.contains("отключён"), "{path}: {code} {body}");
    }
    let (code, printed) = stage.burnex(&["run", ".burnex/pipelines/first.yml"]);
    assert!(code == 1 && printed.contains("пакет «pipelines» отключён"), "{code} {printed}");
    assert_eq!(get(&stage, "/api/overview").0, 409);
    assert_eq!(get(&stage, "/widgets/a/b.js").0, 409);

    // Интерфейс остаётся: страница, адреса и экраны ядра. Прежний поток закрылся, новый несёт урезанный состав.
    let (code, page) = get(&stage, "/packages");
    assert!(code == 200 && page.contains("<div id=\"root\">"), "{code}");
    let ids = |path: &str, list: &str| -> Vec<String> {
        let view: Value = serde_json::from_str(&get(&stage, path).1).unwrap();
        view[list].as_array().unwrap().iter().map(|entry| entry["id"].as_str().unwrap().to_string()).collect()
    };
    assert_eq!(ids("/api/routes", "routes"), ["screen-home", "screen-packages", "screen-canvas", "screen-canvas-board", "screen-connections", "screen-projects"]);
    assert_eq!(ids("/api/screens", "screens"), ["screen-packages", "screen-canvas", "screen-connections", "screen-projects"]);
    assert_eq!(get(&stage, "/api/kernel/packages").0, 200);
    read_until(&mut events, None);
    let mut reduced = subscribe(stage.port);
    let (found, text) = read_until(&mut reduced, Some("event: screens"));
    assert!(found && !text.contains("event: overview") && !text.contains("screen-runs"), "{text}");

    // Начатый прогон доводится до конца: решение принимается, шаг зовёт команду движка.
    let (code, body) = stage.post("/api/run/decision", json!({ "run": id(&run), "outcome": "ok" }));
    assert_eq!(code, 202, "{body}");
    assert_eq!(finished(&run), "success");
    assert_eq!(stage.runs(), before);

    // Пакет вернули: тот же сервер снова ведёт экраны и запускает прогоны — даже без командной строки.
    assert_eq!(stage.burnex(&["package", "enable", "pipelines"]).0, 0);
    read_until(&mut reduced, None);
    assert_eq!(get(&stage, "/api/overview").0, 200);
    assert_eq!(stage.burnex(&["package", "disable", "cli"]).0, 0);
    let (code, printed) = stage.burnex(&["status"]);
    assert!(code == 1 && printed.contains("пакет «cli» отключён"), "{code} {printed}");
    assert_eq!(finished(&stage.launch("first")), "success");

    // Отключённый интерфейс останавливает сервер; вернуть пакет может команда ядра.
    assert_eq!(stage.burnex(&["package", "disable", "interface"]).0, 0);
    assert!(wait("остановки сервера", || stage.server.try_wait().unwrap()).success());
    assert_eq!(stage.burnex(&["package", "enable", "cli"]).0, 0);
    let (code, printed) = stage.burnex(&["serve", "--port", "0"]);
    assert!(code == 1 && printed.contains("пакет «interface» отключён"), "{code} {printed}");
    assert_eq!(stage.burnex(&["package", "enable", "interface"]).0, 0);
}

/// Движок на Node живёт ровно столько, сколько работает пакет пайплайнов.
#[test]
fn node_engine_follows_the_pipelines_package() {
    let home = tempfile::tempdir().unwrap();
    fs::create_dir_all(home.path().join("project/.burnex")).unwrap();
    fs::write(home.path().join("project/.burnex/config.yml"), "version: 1\n").unwrap();
    let mut server = command(home.path()).args(["serve", "--port", "0"]).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
    let mut line = String::new();
    BufReader::new(server.stdout.take().unwrap()).read_line(&mut line).unwrap();
    let port = line.trim().rsplit_once(':').and_then(|(_, port)| port.parse().ok()).unwrap_or_else(|| panic!("сервер не назвал порт: {line}"));
    // Экран «System» строит только Node.
    let system = || http(port, "GET", "/api/system", None, "").0;
    let engines = || String::from_utf8(Command::new("pgrep").args(["-P", &server.id().to_string()]).output().unwrap().stdout).unwrap().lines().count();
    assert_eq!((system(), engines()), (200, 1));
    assert!(command(home.path()).args(["package", "disable", "pipelines"]).status().unwrap().success());
    assert_eq!(system(), 409);
    wait("остановки движка", || (engines() == 0).then_some(()));
    assert!(command(home.path()).args(["package", "enable", "pipelines"]).status().unwrap().success());
    wait("возвращения движка", || (system() == 200).then_some(()));

    // Остановленный сервер движок за собой не оставляет.
    let engine = String::from_utf8(Command::new("pgrep").args(["-P", &server.id().to_string()]).output().unwrap().stdout).unwrap().trim().to_string();
    assert!(Command::new("kill").arg(server.id().to_string()).status().unwrap().success());
    assert!(server.wait().unwrap().success());
    assert!(!Command::new("kill").args(["-0", &engine]).stderr(Stdio::null()).status().unwrap().success(), "движок {engine} пережил сервер");
}
