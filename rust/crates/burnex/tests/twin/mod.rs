//! Два сервера интерфейса над одним временным домом: `burnex serve` и эталон — сервер движка на Node.
//! Программы машины (`launchctl`, `security`, `osascript`, CLI агентов) — заглушки впереди PATH.
#![allow(dead_code)]

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::Value;

pub fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..").canonicalize().unwrap()
}

/// Временный дом с проектом `project` и каталогом заглушек `stubs`.
pub struct Home(tempfile::TempDir);

/// Программы, которые тест не должен звать по-настоящему: без своей заглушки они отказывают.
const GUARDED: &[&str] = &["launchctl", "security", "osascript", "npm", "claude", "codex", "cursor-agent", "copilot", "agy"];

impl Home {
    pub fn new() -> Self {
        let home = Self(tempfile::tempdir().unwrap());
        home.write("project/.burnex/config.yml", "version: 1\n");
        home.write(".burnex/config.yml", "version: 1\n");
        home.write(".burnex/runs/added-projects.json", &serde_json::json!({ "key1": { "path": home.path("project") } }).to_string());
        for name in GUARDED {
            home.stub(name, "exit 1");
        }
        home
    }

    pub fn path(&self, name: &str) -> PathBuf {
        self.0.path().canonicalize().unwrap().join(name)
    }

    pub fn write(&self, name: &str, text: &str) -> &Self {
        let file = self.path(name);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, text).unwrap();
        self
    }

    pub fn read(&self, name: &str) -> String {
        fs::read_to_string(self.path(name)).unwrap_or_default()
    }

    pub fn stub(&self, name: &str, body: &str) -> &Self {
        self.program(&format!("stubs/{name}"), body)
    }

    pub fn program(&self, name: &str, body: &str) -> &Self {
        self.write(name, &format!("#!/bin/sh\n{body}\n"));
        fs::set_permissions(self.path(name), fs::Permissions::from_mode(0o755)).unwrap();
        self
    }

    fn command(&self, program: &Path) -> Command {
        let mut command = Command::new(program);
        // `node` в этом PATH нет: сервер на Rust обязан обходиться без него.
        command.current_dir(self.path("project")).env_clear().env("PATH", format!("{}:/usr/bin:/bin", self.path("stubs").display())).env("HOME", self.path("")).env("LANG", "C.UTF-8").env("BURNEX_NODE_BIN", repo().join("dist/src/bin.js")).stdin(Stdio::null()).stdout(Stdio::piped());
        command
    }

    /// Сервер на Rust.
    pub fn rust(&self) -> Server {
        self.rust_from(&repo().join("dist/src/bin.js"))
    }

    /// Сервер на Rust из поставки, в которой лежит этот вход движка.
    pub fn rust_from(&self, bin: &Path) -> Server {
        Server::start(self.command(Path::new(env!("CARGO_BIN_EXE_burnex"))).env("BURNEX_NODE_BIN", bin).args(["serve", "--port", "0"]))
    }

    /// Эталон: сервер движка на Node.
    pub fn node(&self) -> Server {
        let found = Command::new("node").args(["-p", "process.execPath"]).output().unwrap();
        let node = PathBuf::from(String::from_utf8(found.stdout).unwrap().trim());
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        Server::start(self.command(&node).arg(repo().join("dist/src/bin.js")).args(["up", "--foreground", "--port", &port.to_string()]))
    }
}

pub struct Server {
    process: Child,
    pub port: u16,
}

impl Drop for Server {
    fn drop(&mut self) {
        self.process.kill().ok();
        self.process.wait().ok();
    }
}

pub struct Answer {
    pub status: u16,
    pub headers: String,
    pub body: String,
}

impl Answer {
    pub fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap_or_else(|error| panic!("не JSON ({error}): {} {}", self.status, self.body))
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.lines().find_map(|line| line.split_once(": ").filter(|(known, _)| known.eq_ignore_ascii_case(name)).map(|(_, value)| value))
    }
}

impl Server {
    fn start(command: &mut Command) -> Self {
        let mut process = command.spawn().unwrap();
        let mut output = BufReader::new(process.stdout.take().unwrap());
        let port = loop {
            let mut line = String::new();
            assert_ne!(output.read_line(&mut line).unwrap(), 0, "сервер завершился, не назвав порт");
            if let Some(port) = line.trim().split_once("http://127.0.0.1:").and_then(|(_, port)| port.parse().ok()) {
                break port;
            }
        };
        std::thread::spawn(move || std::io::copy(&mut output, &mut std::io::sink()));
        let started = Instant::now();
        while TcpStream::connect(("127.0.0.1", port)).is_err() {
            assert!(started.elapsed() < Duration::from_secs(30), "сервер не слушает порт {port}");
            std::thread::sleep(Duration::from_millis(20));
        }
        Self { process, port }
    }

    pub fn pid(&self) -> u32 {
        self.process.id()
    }

    pub fn send(&self, method: &str, target: &str, extra: &str, body: &str) -> Answer {
        let mut stream = TcpStream::connect(("127.0.0.1", self.port)).unwrap();
        write!(stream, "{method} {target} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n{body}", self.port, body.len()).unwrap();
        let mut raw = Vec::new();
        stream.read_to_end(&mut raw).unwrap();
        let raw = String::from_utf8_lossy(&raw).into_owned();
        let (headers, body) = raw.split_once("\r\n\r\n").unwrap_or_else(|| panic!("{method} {target}: не ответ HTTP: {raw}"));
        let status = headers.split(' ').nth(1).and_then(|code| code.parse().ok()).unwrap();
        // Node отвечает и частями: ответ без длины собирается из них.
        let body = if headers.to_ascii_lowercase().contains("transfer-encoding: chunked") { unchunk(body) } else { body.to_string() };
        Answer { status, headers: headers.to_string(), body }
    }

    pub fn get(&self, target: &str) -> Answer {
        self.send("GET", target, "", "")
    }

    /// Поток событий: из него читают блоки, пока соединение открыто.
    pub fn events(&self, target: &str) -> Events {
        let mut stream = TcpStream::connect(("127.0.0.1", self.port)).unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(30))).unwrap();
        write!(stream, "GET {target} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n\r\n", self.port).unwrap();
        Events(BufReader::new(stream))
    }

    /// Запрос со своей страницы.
    pub fn own(&self, method: &str, target: &str, body: &str) -> Answer {
        self.send(method, target, &format!("Origin: http://127.0.0.1:{}\r\n", self.port), body)
    }
}

pub struct Events(BufReader<TcpStream>);

impl Events {
    /// Данные следующего события с этим именем; прочие пропускаются.
    pub fn next(&mut self, name: &str) -> Value {
        let (wanted, mut line) = (format!("event: {name}"), String::new());
        let mut read = |line: &mut String| {
            line.clear();
            assert_ne!(self.0.read_line(line).unwrap(), 0, "поток закрыт, а события {name} нет");
        };
        while line.trim_end() != wanted {
            read(&mut line);
        }
        read(&mut line);
        serde_json::from_str(line.strip_prefix("data: ").unwrap_or_else(|| panic!("{name}: {line}"))).unwrap()
    }
}

fn unchunk(body: &str) -> String {
    let (mut bytes, mut out) = (body.as_bytes(), Vec::new());
    while let Some(end) = bytes.windows(2).position(|pair| pair == b"\r\n") {
        let size = usize::from_str_radix(std::str::from_utf8(&bytes[..end]).unwrap(), 16).unwrap();
        if size == 0 {
            break;
        }
        out.extend_from_slice(&bytes[end + 2..end + 2 + size]);
        bytes = &bytes[end + 2 + size + 2..];
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub fn wait<T>(what: &str, mut found: impl FnMut() -> Option<T>) -> T {
    let started = Instant::now();
    loop {
        if let Some(value) = found() {
            return value;
        }
        assert!(started.elapsed() < Duration::from_secs(30), "не дождались: {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Оба сервера отвечают одинаково: код и тело, где `same` заменяет то, что различается по смыслу (время, pid).
pub fn agree(what: &str, ours: &Answer, theirs: &Answer, same: impl Fn(&mut Value)) -> Value {
    let (mut left, mut right) = (ours.json(), theirs.json());
    same(&mut left);
    same(&mut right);
    assert_eq!(ours.status, theirs.status, "{what}: {left}\nу Node: {right}");
    // Текстом: порядок ключей — часть ответа.
    assert_eq!(left.to_string(), right.to_string(), "{what}");
    assert_eq!(ours.header("content-type"), theirs.header("content-type"), "{what}");
    assert_eq!(ours.header("cache-control"), theirs.header("cache-control"), "{what}");
    left
}
