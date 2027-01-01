//! Демон интерфейса: `burnex up` и `burnex down`, файл `ui.pid`, журнал `ui.log`, агент launchd и движок
//! на Node позади сервера. Дом временный, `launchctl` и `node` — заглушки в PATH: машина не трогается.

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::Value;

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..").canonicalize().unwrap()
}

/// Временный дом с проектом и каталогом заглушек впереди PATH.
struct Home(tempfile::TempDir);

impl Drop for Home {
    fn drop(&mut self) {
        // Демон отвязан от теста: упавшая проверка не должна оставить его работать.
        if let Some(pid) = self.record().and_then(|record| record["pid"].as_i64()) {
            Command::new("kill").arg(pid.to_string()).stderr(Stdio::null()).status().ok();
        }
    }
}

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

impl Home {
    fn new() -> Self {
        let home = Self(tempfile::tempdir().unwrap());
        for dir in ["project/.burnex", ".burnex", "stubs"] {
            fs::create_dir_all(home.path(dir)).unwrap();
        }
        fs::write(home.path("project/.burnex/config.yml"), "version: 1\n").unwrap();
        // Каждый вызов записывается; агент «загружен», пока лежит файл loaded.
        home.stub("launchctl", "echo \"$@\" >> \"$HOME/launchctl.log\"\ncase \"$1\" in\n  bootstrap) test ! -e \"$HOME/refuse\" || { echo 'Bootstrap failed: 5' >&2; exit 5; }; touch \"$HOME/loaded\";;\n  bootout) rm \"$HOME/loaded\" 2>/dev/null;;\n  *) exit 1;;\nesac");
        home
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.path().canonicalize().unwrap().join(name)
    }

    fn stub(&self, name: &str, body: &str) {
        let file = self.path("stubs").join(name);
        fs::write(&file, format!("#!/bin/sh\n{body}\n")).unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn command(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_burnex"));
        command.current_dir(self.path("project")).env_clear().env("PATH", format!("{}:/usr/bin:/bin", self.path("stubs").display())).env("HOME", self.path("")).env("BURNEX_NODE_BIN", repo().join("dist/src/bin.js")).stdin(Stdio::null());
        command
    }

    fn burnex(&self, args: &[&str]) -> (i32, String) {
        let output = self.command().args(args).output().unwrap();
        (output.status.code().unwrap(), format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr)))
    }

    fn record(&self) -> Option<Value> {
        serde_json::from_str(&fs::read_to_string(self.path(".burnex/ui.pid")).ok()?).ok()
    }

    fn log(&self) -> String {
        fs::read_to_string(self.path(".burnex/ui.log")).unwrap_or_default()
    }

    /// Сервер в этом терминале: процесс и порт, который он назвал.
    fn foreground(&self) -> (Child, u16, BufReader<std::process::ChildStdout>) {
        let mut server = self.command().args(["up", "--foreground", "--port", "0"]).stdout(Stdio::piped()).spawn().unwrap();
        let mut output = BufReader::new(server.stdout.take().unwrap());
        let mut line = String::new();
        output.read_line(&mut line).unwrap();
        let port = line.trim().strip_prefix("витрина: http://127.0.0.1:").unwrap_or_else(|| panic!("{line}")).parse().unwrap();
        (server, port, output)
    }
}

fn wait<T>(what: &str, mut found: impl FnMut() -> Option<T>) -> T {
    let started = Instant::now();
    loop {
        if let Some(value) = found() {
            return value;
        }
        assert!(started.elapsed() < Duration::from_secs(30), "не дождались: {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn get(port: u16, path: &str) -> Option<(u16, String)> {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).ok()?;
    write!(stream, "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n").ok()?;
    let mut answer = String::new();
    stream.read_to_string(&mut answer).ok()?;
    Some((answer.split(' ').nth(1)?.parse().ok()?, answer))
}

fn alive(pid: i64) -> bool {
    Command::new("kill").args(["-0", &pid.to_string()]).stderr(Stdio::null()).status().unwrap().success()
}

#[test]
fn up_leaves_a_daemon_and_down_stops_it() {
    let home = Home::new();
    let port = free_port();
    fs::write(home.path(".burnex/config.yml"), format!("version: 1\nui:\n  port: {port}\n")).unwrap();

    let (code, printed) = home.burnex(&["up"]);
    let record = home.record().unwrap();
    let pid = record["pid"].as_i64().unwrap();
    assert_eq!((code, printed), (0, format!("витрина: http://127.0.0.1:{port}\nпроцесс: {pid}\nостановить: burnex down\n")));
    assert_eq!((record["port"].as_u64(), record["cwd"].as_str()), (Some(u64::from(port)), home.path("project").to_str()));
    assert!(wait("страницы", || get(port, "/")).1.contains("<div id=\"root\">"));
    let started = record["started_at"].as_str().unwrap();
    assert_eq!(home.burnex(&["up"]), (0, format!("витрина: http://127.0.0.1:{port}\nпроцесс: {pid}, запущен {started}\n")));

    assert_eq!(home.burnex(&["down"]), (0, "витрина остановлена\n".to_string()));
    wait("остановки демона", || (!alive(pid)).then_some(()));
    assert!(home.record().is_none());
    let log = home.log();
    for line in [format!("витрина: http://127.0.0.1:{port}"), format!("наблюдение за {}", home.path(".burnex/runs").display()), format!("демон запущен, процесс {pid}"), "демон остановлен сигналом SIGTERM".to_string()] {
        assert!(log.contains(&line), "нет «{line}»:\n{log}");
    }
    assert_eq!(fs::metadata(home.path(".burnex/ui.log")).unwrap().permissions().mode() & 0o777, 0o600);
    assert_eq!(home.burnex(&["down"]), (0, "витрина не запущена\n".to_string()));

    // Прежний демон убит: о нём остаётся строка, новый поднимается.
    fs::write(home.path(".burnex/ui.pid"), r#"{"pid":999999,"port":1,"started_at":"2026-01-01T00:00:00.000Z"}"#).unwrap();
    assert_eq!(home.burnex(&["up"]).0, 0);
    assert!(home.log().contains("прежний демон (процесс 999999, запущен 2026-01-01T00:00:00.000Z) завершён не командой burnex down"));
    let pid = home.record().unwrap()["pid"].as_i64().unwrap();
    assert_eq!(home.burnex(&["down"]).0, 0);
    wait("остановки демона", || (!alive(pid)).then_some(()));
    // Вне macOS и без файла агента launchctl не зовётся.
    assert!(!home.path("launchctl.log").exists());
}

#[test]
fn foreground_server_refuses_a_busy_port_and_dies_of_the_signal() {
    let home = Home::new();
    let (mut server, port, mut output) = home.foreground();
    let (code, printed) = home.burnex(&["up", "--foreground", "--port", &port.to_string()]);
    assert!(code == 1 && printed.contains(&format!("Порт {port} занят другим процессом\n  Освободите порт или укажите другой в настройке ui.port")), "{code} {printed}");
    assert!(Command::new("kill").args(["-HUP", &server.id().to_string()]).status().unwrap().success());
    assert_eq!(server.wait().unwrap().signal(), Some(1));
    let mut rest = String::new();
    output.read_to_string(&mut rest).unwrap();
    assert!(rest.contains("демон остановлен сигналом SIGHUP"), "{rest}");

    for (args, text) in [
        (&["up", "--port", "1"][..], "--port работает только вместе с --foreground"),
        (&["up", "--foreground", "--port", "70000"], "--port: нужен номер порта от 0 до 65535, получено «70000»"),
        (&["up", "--bogus"], "--bogus"),
        (&["down", "--bogus"], "--bogus"),
    ] {
        let (code, printed) = home.burnex(args);
        assert!(code != 0 && printed.contains(text), "{args:?}: {code} {printed}");
    }
    fs::write(home.path(".burnex/config.yml"), "version: 1\nui:\n  prot: 1\n").unwrap();
    let (code, printed) = home.burnex(&["up"]);
    assert!(code == 2 && printed.contains("Конфигурация не соответствует схеме"), "{code} {printed}");
}

#[cfg(target_os = "macos")]
#[test]
fn autostart_writes_the_agent_and_takes_it_away() {
    let home = Home::new();
    let agents = home.path("Library/LaunchAgents");
    fs::create_dir_all(&agents).unwrap();
    fs::write(agents.join("ai.stepcast.daemon.plist"), "").unwrap();
    let plist = agents.join("ai.burnex.daemon.plist");
    let uid = String::from_utf8(Command::new("id").arg("-u").output().unwrap().stdout).unwrap().trim().to_string();

    let (code, printed) = home.burnex(&["up", "--install"]);
    assert_eq!((code, printed), (0, format!("автозапуск установлен: {}\nвитрина: http://127.0.0.1:7717\nубрать автозапуск: burnex down --uninstall\n", plist.display())));
    assert!(!agents.join("ai.stepcast.daemon.plist").exists());
    let calls = fs::read_to_string(home.path("launchctl.log")).unwrap();
    assert_eq!(calls, format!("bootout gui/{uid}/ai.stepcast.daemon\nbootout gui/{uid}/ai.burnex.daemon\nbootstrap gui/{uid} {}\n", plist.display()));
    let read = |key: &str| String::from_utf8(Command::new("plutil").args(["-extract", key, "raw", "-o", "-"]).arg(&plist).output().unwrap().stdout).unwrap().trim().to_string();
    assert_eq!([read("ProgramArguments.1"), read("ProgramArguments.2"), read("WorkingDirectory"), read("KeepAlive")], ["up", "--foreground", home.path("project").to_str().unwrap(), "true"]);
    assert_eq!(read("ProgramArguments.0"), env!("CARGO_BIN_EXE_burnex"));
    assert!(read("EnvironmentVariables.PATH").starts_with(home.path("stubs").to_str().unwrap()));
    assert!(!fs::read_to_string(&plist).unwrap().contains("SSH_AUTH_SOCK"));

    // Обычная остановка выгружает агент и оставляет его файл; с --uninstall уходит и файл.
    assert_eq!(home.burnex(&["down"]), (0, "витрина остановлена\n".to_string()));
    assert!(plist.exists() && !home.path("loaded").exists());
    assert_eq!(home.burnex(&["down", "--uninstall"]), (0, "витрина остановлена\nавтозапуск удалён\n".to_string()));
    assert!(!plist.exists());
    assert_eq!(home.burnex(&["down", "--uninstall"]), (0, "витрина не запущена\nавтозапуск не установлен\n".to_string()));

    fs::write(home.path("refuse"), "").unwrap();
    let (code, printed) = home.burnex(&["up", "--install"]);
    assert!(code == 1 && printed.contains("launchctl не загрузил агент автозапуска\n  Bootstrap failed: 5"), "{code} {printed}");
}

/// Установка релизами: агент запоминает путь через `current`, а не в конкретный релиз.
#[cfg(target_os = "macos")]
#[test]
fn autostart_of_a_released_engine_survives_an_update() {
    let home = Home::new();
    let releases = home.path(".burnex/releases");
    fs::create_dir_all(releases.join("v1/bin")).unwrap();
    fs::create_dir_all(releases.join("v1/dist/src")).unwrap();
    fs::write(releases.join("v1/package.json"), "{}").unwrap();
    fs::write(releases.join("v1/dist/src/bin.js"), "").unwrap();
    fs::write(releases.join("v1/bin/burnex"), "").unwrap();
    std::os::unix::fs::symlink("v1", releases.join("current")).unwrap();
    fs::write(home.path(".burnex/install.json"), serde_json::json!({ "method": "managed", "repo": "r", "ref": "v1", "version": "1", "releases_dir": releases }).to_string()).unwrap();
    let output = home.command().env("BURNEX_NODE_BIN", releases.join("current/dist/src/bin.js")).args(["up", "--install"]).output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let plist = fs::read_to_string(home.path("Library/LaunchAgents/ai.burnex.daemon.plist")).unwrap();
    assert!(plist.contains(&format!("<string>{}</string>", releases.join("current/bin/burnex").display())), "{plist}");
}

#[test]
fn old_home_moves_to_its_new_name() {
    let home = Home::new();
    fs::rename(home.path(".burnex"), home.path(".stepcast")).unwrap();
    let port = free_port();
    fs::write(home.path(".stepcast/config.yml"), format!("version: 1\nui:\n  port: {port}\n")).unwrap();
    let (code, printed) = home.burnex(&["up"]);
    assert!(code == 0 && printed.starts_with("домашний каталог ") && printed.contains(&format!("витрина: http://127.0.0.1:{port}")), "{printed}");
    assert_eq!(fs::read_link(home.path(".stepcast")).unwrap(), Path::new(".burnex"));
    assert!(home.path(".burnex/ui.pid").exists());
    assert_eq!(home.burnex(&["down"]).0, 0);
}

/// Движок на Node поднимается, только пока объявлен чужой плагин; его отказ сервер не роняет.
#[test]
fn node_runs_only_for_a_foreign_plugin() {
    let home = Home::new();
    let node = String::from_utf8(Command::new("which").arg("node").output().unwrap().stdout).unwrap().trim().to_string();
    home.stub("node", &format!("echo \"$@\" >> \"$HOME/node.log\"\ntest ! -e \"$HOME/refuse\" || exit 3\nexec {node} \"$@\""));
    let (mut server, port, _output) = home.foreground();
    let engines = || String::from_utf8(Command::new("pgrep").args(["-P", &server.id().to_string()]).output().unwrap().stdout).unwrap().trim().to_string();
    std::thread::sleep(Duration::from_millis(1500));
    assert!(get(port, "/").unwrap().0 == 200 && engines().is_empty() && !home.path("node.log").exists());

    let plugin = home.path("project/.burnex/plugins/mine");
    fs::create_dir_all(&plugin).unwrap();
    let engine: i64 = wait("движка", || engines().parse().ok());
    // Без пайплайнов движку делать нечего: он уходит и возвращается вместе с их пакетом.
    assert_eq!(home.burnex(&["package", "disable", "pipelines"]).0, 0);
    wait("остановки движка", || (!alive(engine)).then_some(()));
    assert_eq!(home.burnex(&["package", "enable", "pipelines"]).0, 0);
    let engine: i64 = wait("движка", || engines().parse().ok());
    fs::remove_dir_all(home.path("project/.burnex/plugins")).unwrap();
    wait("остановки движка", || (!alive(engine)).then_some(()));
    assert_eq!(get(port, "/").unwrap().0, 200);

    // Отказавший движок: сервер работает дальше.
    fs::write(home.path("refuse"), "").unwrap();
    let calls = || fs::read_to_string(home.path("node.log")).unwrap().lines().count();
    let before = calls();
    fs::create_dir_all(&plugin).unwrap();
    wait("новой попытки", || (calls() > before).then_some(()));
    assert_eq!(get(port, "/").unwrap().0, 200);

    // Остановленный сервер движок за собой не оставляет.
    fs::remove_file(home.path("refuse")).unwrap();
    fs::remove_dir_all(home.path("project/.burnex/plugins")).unwrap();
    std::thread::sleep(Duration::from_millis(1500));
    fs::create_dir_all(&plugin).unwrap();
    let engine: i64 = wait("движка", || engines().parse().ok());
    assert!(Command::new("kill").arg(server.id().to_string()).status().unwrap().success());
    assert_eq!(server.wait().unwrap().signal(), Some(15));
    wait("остановки движка", || (!alive(engine)).then_some(()));
}
