//! Холст целиком: команды агента, правки с экрана, их встреча на одной доске и
//! выключение пакета. Исполняется настоящий `burnex`, пайплайны отключены: Node не нужен.

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use serde_json::{Value, json};

const DEADLINE: Duration = Duration::from_secs(40);
const BOARD: &str = ".burnex/canvas/scheme/board.yml";

/// Страницу и таблицу адресов сервер берёт из собранного движка.
fn engine() -> PathBuf {
    let bin = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../dist/src/bin.js");
    bin.canonicalize().unwrap_or_else(|_| panic!("нет {}: соберите движок командой `npm run build`", bin.display()))
}

struct Home(tempfile::TempDir);

impl Home {
    fn new() -> Self {
        let home = tempfile::tempdir().unwrap();
        fs::create_dir_all(home.path().join("project/.burnex")).unwrap();
        fs::write(home.path().join("project/.burnex/config.yml"), "version: 1\n").unwrap();
        Self(home)
    }

    fn project(&self) -> PathBuf {
        self.0.path().join("project")
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_burnex"));
        command.args(args).current_dir(self.project()).env_clear().env("PATH", std::env::var_os("PATH").unwrap_or_default()).env("HOME", self.0.path()).env("BURNEX_NODE_BIN", engine()).stdout(Stdio::piped()).stderr(Stdio::piped());
        command
    }

    fn run(&self, args: &[&str], input: &str) -> (i32, String) {
        let mut child = self.command(args).stdin(Stdio::piped()).spawn().unwrap();
        // Команда, которой вход не нужен, может закрыть его раньше записи.
        child.stdin.take().unwrap().write_all(input.as_bytes()).ok();
        let output = child.wait_with_output().unwrap();
        (output.status.code().unwrap(), format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr)))
    }

    /// Ответ команды холста.
    fn canvas(&self, args: &[&str], input: &Value) -> (i32, Value) {
        let (code, printed) = self.run(&[&["canvas"], args].concat(), &input.to_string());
        (code, serde_json::from_str(&printed).unwrap_or_else(|_| panic!("не JSON: {printed}")))
    }

    fn apply(&self, ops: Value) -> (i32, Value) {
        self.canvas(&["apply", "scheme", "-", "--by", "claude"], &json!({ "ops": ops }))
    }

    fn object(&self, id: &str) -> Value {
        let (code, view) = self.canvas(&["read", "scheme", "--ids", id], &Value::Null);
        assert_eq!(code, 0, "{view}");
        view["objects"][0].clone()
    }
}

fn sticky(id: &str, x: i32) -> Value {
    json!({ "op": "add", "object": { "id": id, "type": "sticky", "x": x, "y": 0, "text": id } })
}

#[test]
fn an_agent_draws_reads_and_exports_a_scheme() {
    let home = Home::new();
    let (code, made) = home.canvas(&["create", "Схема", "--id", "scheme"], &Value::Null);
    assert!(code == 0 && made["board"] == "scheme", "{made}");

    let (code, done) = home.apply(json!([
        { "op": "add", "object": { "id": "app", "type": "shape", "shape": "rounded", "text": "App" } },
        { "op": "add", "object": { "id": "api", "type": "shape", "shape": "hexagon", "text": "API" } },
        { "op": "add", "object": { "id": "link", "type": "connector", "from": "app", "to": "api" } },
    ]));
    assert_eq!(code, 0, "{done}");
    let (code, done) = home.canvas(&["layout", "scheme", "--by", "claude"], &Value::Null);
    assert_eq!(code, 0, "{done}");
    let (app, api) = (home.object("app"), home.object("api"));
    assert!(app["x"].as_f64().unwrap() + app["w"].as_f64().unwrap() < api["x"].as_f64().unwrap(), "{app} {api}");

    // Область: всё, что её задевает, и ничего сверх.
    let area = format!("{},{},10,10", api["x"], api["y"]);
    let (_, part) = home.canvas(&["read", "scheme", "--area", &area], &Value::Null);
    let ids: Vec<&str> = part["objects"].as_array().unwrap().iter().filter_map(|object| object["id"].as_str()).collect();
    assert!(ids.contains(&"api") && !ids.contains(&"app"), "{part}");

    for (file, start) in [("out.png", &b"\x89PNG"[..]), ("out.svg", b"<svg")] {
        let (code, done) = home.canvas(&["export", "scheme", "--out", file], &Value::Null);
        assert_eq!(code, 0, "{done}");
        assert!(fs::read(home.project().join(file)).unwrap().starts_with(start), "{file}");
    }

    // Устаревший rev — отказ с нынешним состоянием; пачка не применяется и частично.
    let before = fs::read(home.project().join(BOARD)).unwrap();
    let (code, refused) = home.apply(json!([sticky("note", 0), { "op": "update", "id": "app", "rev": "00000000", "set": { "text": "X" } }]));
    assert!(code == 1 && refused["conflicts"][0]["id"] == "app" && refused["conflicts"][0]["current"]["text"] == "App", "{refused}");
    assert_eq!(fs::read(home.project().join(BOARD)).unwrap(), before);

    assert_eq!(home.canvas(&["delete", "scheme"], &Value::Null).0, 1);
    assert_eq!(home.canvas(&["delete", "scheme", "--yes"], &Value::Null).0, 0);
    assert_eq!(home.canvas(&["list"], &Value::Null).1["boards"], json!([]));

    let (code, skill) = home.run(&["canvas", "skill"], "");
    assert!(code == 0 && skill.contains("burnex canvas apply"), "{skill}");
}

/// `burnex serve` с отключёнными пайплайнами и ключ единственного проекта.
struct Screen {
    server: Child,
    port: u16,
    project: String,
    token: String,
}

impl Drop for Screen {
    fn drop(&mut self) {
        self.server.kill().ok();
        self.server.wait().ok();
    }
}

impl Screen {
    fn open(home: &Home) -> Self {
        assert_eq!(home.run(&["package", "disable", "pipelines"], "").0, 0);
        let mut server = home.command(&["serve", "--port", "0"]).stdin(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
        let mut line = String::new();
        BufReader::new(server.stdout.take().unwrap()).read_line(&mut line).unwrap();
        let port = line.trim().rsplit_once(':').and_then(|(_, port)| port.parse().ok()).unwrap_or_else(|| panic!("сервер не назвал порт: {line}"));
        let mut screen = Self { server, port, project: String::new(), token: String::new() };
        screen.token = screen.get("/api/kernel/session").1["token"].as_str().unwrap().to_string();
        screen.project = screen.get("/api/canvas/boards").1["projects"][0]["key"].as_str().unwrap_or_default().to_string();
        screen
    }

    fn connect(&self, method: &str, target: &str, head: &str, body: &str) -> TcpStream {
        let mut stream = TcpStream::connect(("127.0.0.1", self.port)).unwrap();
        stream.set_read_timeout(Some(DEADLINE)).unwrap();
        write!(stream, "{method} {target} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n{head}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", self.port, body.len()).unwrap();
        stream
    }

    fn http(&self, method: &str, target: &str, head: &str, body: &Value) -> (u16, Value) {
        let mut answer = String::new();
        self.connect(method, target, head, &body.to_string()).read_to_string(&mut answer).unwrap();
        let code = answer.split(' ').nth(1).and_then(|code| code.parse().ok()).unwrap_or_else(|| panic!("не ответ HTTP: {answer}"));
        (code, answer.split_once("\r\n\r\n").and_then(|(_, body)| serde_json::from_str(body).ok()).unwrap_or_default())
    }

    fn get(&self, target: &str) -> (u16, Value) {
        self.http("GET", target, "", &Value::Null)
    }

    fn address(&self, route: &str) -> String {
        format!("/api/canvas/{route}?project={}&board=scheme", self.project)
    }

    fn apply(&self, ops: Value) -> (u16, Value) {
        let head = format!("Origin: http://127.0.0.1:{}\r\nx-burnex-session: {}\r\n", self.port, self.token);
        self.http("POST", &self.address("apply"), &head, &json!({ "ops": ops }))
    }

    fn events(&self) -> Events {
        Events(BufReader::new(self.connect("GET", &self.address("events"), "", "")))
    }
}

struct Events(BufReader<TcpStream>);

impl Events {
    /// Данные следующего события с этим именем; `None` — поток закрылся.
    fn next(&mut self, name: &str) -> Option<Value> {
        let mut event = String::new();
        loop {
            let mut line = String::new();
            if self.0.read_line(&mut line).expect("поток молчит") == 0 {
                return None;
            }
            if let Some(found) = line.strip_prefix("event: ") {
                event = found.trim().to_string();
            } else if let Some(data) = line.strip_prefix("data: ").filter(|_| event == name) {
                return Some(serde_json::from_str(data).unwrap());
            }
        }
    }
}

#[test]
fn a_human_and_an_agent_edit_one_board() {
    let home = Home::new();
    home.canvas(&["create", "Схема", "--id", "scheme"], &Value::Null);
    let screen = Screen::open(&home);
    let mut events = screen.events();
    assert_eq!(events.next("state").unwrap()["objects"], json!({}));

    // Без токена сеанса страница чужого сайта доску не правит.
    assert_eq!(screen.http("POST", &screen.address("apply"), "", &json!({ "ops": [sticky("x", 0)] })).0, 403);

    // Правка агента приходит на открытую доску с его именем, правка человека — с подписью human.
    assert_eq!(home.apply(json!([sticky("note", 0)])).0, 0);
    assert_eq!(events.next("change").unwrap()["set"]["note"]["by"], "claude");
    let rev = home.object("note")["rev"].clone();
    let (code, answer) = screen.apply(json!([{ "op": "update", "id": "note", "was": { "text": "note" }, "set": { "text": "человек" } }]));
    assert_eq!(code, 200, "{answer}");
    let change = events.next("change").unwrap();
    assert!(change["set"]["note"]["by"] == "human" && change["seq"] == answer["seq"], "{change} {answer}");

    // Каждый узнаёт о чужой правке вместо того, чтобы её стереть.
    let (code, refused) = home.apply(json!([{ "op": "update", "id": "note", "rev": rev, "set": { "text": "агент" } }]));
    assert!(code == 1 && refused["conflicts"][0]["current"]["text"] == "человек", "{refused}");
    let (code, refused) = screen.apply(json!([{ "op": "update", "id": "note", "was": { "text": "note" }, "set": { "text": "ещё" } }]));
    assert!(code == 409 && refused["conflicts"][0]["current"]["text"] == "человек", "{refused}");
    // Разные поля одного объекта друг другу не мешают.
    assert_eq!(screen.apply(json!([{ "op": "update", "id": "note", "was": { "x": 0 }, "set": { "x": 40 } }])).0, 200);

    // Одновременные правки с двух сторон доходят все.
    std::thread::scope(|scope| {
        for index in 0..8 {
            let (home, screen) = (&home, &screen);
            scope.spawn(move || assert_eq!(home.apply(json!([sticky(&format!("agent-{index}"), index)])).0, 0));
            scope.spawn(move || assert_eq!(screen.apply(json!([sticky(&format!("human-{index}"), index)])).0, 200));
        }
    });
    assert_eq!(screen.events().next("state").unwrap()["objects"].as_object().unwrap().len(), 17);

    // Доску, испорченную рукой или слиянием веток, сервер не перезаписывает.
    let file = home.project().join(BOARD);
    let text = fs::read_to_string(&file).unwrap();
    fs::write(&file, format!("<<<<<<< HEAD\n{text}")).unwrap();
    assert!(events.next("broken").unwrap()["error"].is_string());
    assert!(screen.apply(json!([sticky("late", 0)])).0 >= 400);
    assert!(fs::read_to_string(&file).unwrap().starts_with("<<<<<<<"));
    fs::write(&file, text).unwrap();
    assert_eq!(events.next("state").unwrap()["objects"].as_object().unwrap().len(), 17);
}

#[test]
fn a_switched_off_canvas_leaves_only_its_files() {
    let home = Home::new();
    home.canvas(&["create", "Схема", "--id", "scheme"], &Value::Null);
    home.apply(json!([sticky("note", 0)]));
    let screen = Screen::open(&home);
    let shown = |path: &str| screen.get(path).1.to_string().contains("screen-canvas");
    assert!(shown("/api/routes") && shown("/api/screens"));
    let mut events = screen.events();
    events.next("state").unwrap();
    let file = home.project().join(BOARD);
    let text = fs::read(&file).unwrap();

    assert_eq!(home.run(&["package", "disable", "canvas"], "").0, 0);
    assert!(events.next("никакое").is_none(), "поток доски закрылся");
    assert!(!shown("/api/routes") && !shown("/api/screens"));
    for path in ["/api/canvas/boards".to_string(), screen.address("events"), screen.address("export")] {
        assert_eq!(screen.get(&path).0, 409, "{path}");
    }
    assert_eq!(screen.apply(json!([sticky("late", 0)])).0, 409);
    let (code, printed) = home.run(&["canvas", "list"], "");
    assert!(code == 1 && printed.contains("пакет «canvas» отключён"), "{code} {printed}");
    assert_eq!(fs::read(&file).unwrap(), text);

    assert_eq!(home.run(&["package", "enable", "canvas"], "").0, 0);
    assert!(shown("/api/routes") && shown("/api/screens"));
    assert_eq!(screen.events().next("state").unwrap()["objects"]["note"]["text"], "note");
    assert_eq!(home.object("note")["text"], "note");
}

#[test]
fn a_board_address_cannot_leave_the_project() {
    let home = Home::new();
    fs::create_dir_all(home.project().join(".burnex/canvas")).unwrap();
    fs::write(home.project().join("board.yml"), "secret").unwrap();
    let screen = Screen::open(&home);
    for board in ["..%2F..", "%2Fetc", ".", ""] {
        let code = screen.get(&format!("/api/canvas/events?project={}&board={board}", screen.project)).0;
        assert!((400..500).contains(&code), "{board}: {code}");
    }
    assert_eq!(screen.get("/api/canvas/events?project=..&board=scheme").0, 404);
    let (code, refused) = home.canvas(&["read", "../.."], &Value::Null);
    assert!(code == 1 && refused["error"].is_string(), "{refused}");
}
