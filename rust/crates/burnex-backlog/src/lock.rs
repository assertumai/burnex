//! Lock очереди: один на репозиторий, берётся на цикл «прочитать → поправить →
//! записать» файлов `backlog.md` / `archived.md` (`backlog/lock.ts`), и общее
//! устройство lock-файла с владельцем (`domain/lockfile.ts`). Формат файла и
//! правила снятия брошенного lock'а те же, что у Node: оба движка ждут друг друга.

use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::process::{Command, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant, SystemTime};

use burnex_base::units::js_number;
use burnex_journal::{alive::is_process_alive, clock};
use serde_json::{Value, json};

use crate::text::{Fail, Kind, Res, dirname, join, node_io_message, resolve};

/// Вспомогательный `.break` живёт мгновения; старше этого — остаток упавшего процесса.
const STALE_BREAK: Duration = Duration::from_secs(10);

/// Опрос занятого lock'а и предел ожидания.
#[derive(Debug, Clone, Copy)]
pub struct LockWait {
    pub interval_ms: u64,
    pub timeout_ms: u64,
}

impl Default for LockWait {
    fn default() -> Self {
        Self { interval_ms: 50, timeout_ms: 10_000 }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct LockOwner {
    pub pid: f64,
    pub host: String,
    pub command: String,
    pub acquired_at: String,
}

/// Что лежит в lock-файле.
#[derive(Debug, Clone, PartialEq)]
pub enum Held {
    Free,
    Unreadable,
    Owner(LockOwner),
}

pub fn hostname() -> String {
    let mut buffer = [0u8; 256];
    // SAFETY: буфер действителен на всю длину, вызов его только заполняет.
    let failed = unsafe { libc::gethostname(buffer.as_mut_ptr().cast(), buffer.len()) } != 0;
    if failed {
        return String::new();
    }
    let end = buffer.iter().position(|byte| *byte == 0).unwrap_or(buffer.len());
    String::from_utf8_lossy(&buffer[..end]).into_owned()
}

/// Владелец lock'а: объект, нечитаемое содержимое (пустой или битый файл) или отсутствие файла.
pub fn read_owner(path: &str) -> Held {
    let text = match fs::read(path) {
        Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
        Err(error) if error.kind() == ErrorKind::NotFound => return Held::Free,
        Err(_) => return Held::Unreadable,
    };
    let Ok(raw) = serde_json::from_str::<Value>(&text) else { return Held::Unreadable };
    match (raw.get("pid").and_then(Value::as_f64), raw.get("host").and_then(Value::as_str), raw.get("command").and_then(Value::as_str), raw.get("acquired_at").and_then(Value::as_str)) {
        (Some(pid), Some(host), Some(command), Some(acquired_at)) if raw.is_object() => Held::Owner(LockOwner { pid, host: host.to_string(), command: command.to_string(), acquired_at: acquired_at.to_string() }),
        _ => Held::Unreadable,
    }
}

fn same_owner(left: &LockOwner, right: &LockOwner) -> bool {
    left.pid == right.pid && left.acquired_at == right.acquired_at
}

/// Брошен ли lock: машина та же, а процесса уже нет. Чужую машину не проверить.
pub fn is_abandoned(owner: &LockOwner) -> bool {
    owner.host == hostname() && !is_process_alive(owner.pid as i32, clock::parse_iso(&owner.acquired_at))
}

fn create_new(path: &str) -> std::io::Result<fs::File> {
    OpenOptions::new().write(true).create_new(true).mode(0o644).open(path)
}

fn internal(error: &std::io::Error, call: &str, path: &str) -> Fail {
    Fail::new(node_io_message(error, call, path)).kind(Kind::Internal)
}

/// Снять брошенный lock. Под вспомогательным `.break` владелец перечитывается и
/// снимается, только если он всё ещё тот, кого признали брошенным: иначе два
/// ожидающих ломали бы свежие lock'и друг друга.
fn break_abandoned(path: &str, abandoned: &LockOwner) -> Res<bool> {
    let break_path = format!("{path}.break");
    match create_new(&break_path) {
        Ok(_) => {}
        Err(error) if error.kind() == ErrorKind::AlreadyExists => {
            // Чужой `.break` либо мгновенный, либо остаток упавшего процесса.
            let stale = fs::metadata(&break_path).and_then(|meta| meta.modified()).is_ok_and(|modified| SystemTime::now().duration_since(modified).is_ok_and(|age| age > STALE_BREAK));
            if stale {
                fs::remove_file(&break_path).map_err(|error| internal(&error, "unlink", &break_path))?;
            }
            return Ok(stale);
        }
        Err(error) => return Err(internal(&error, "open", &break_path)),
    }
    if matches!(read_owner(path), Held::Owner(current) if same_owner(&current, abandoned)) {
        let _ = fs::remove_file(path);
    }
    let _ = fs::remove_file(&break_path);
    Ok(true)
}

/// Попытка занять lock: файл создаётся, только если его нет, и запись владельца
/// идёт тем же дескриптором.
fn try_create(path: &str, command: &str) -> Res<Option<LockOwner>> {
    let mut file = match create_new(path) {
        Ok(file) => file,
        Err(error) if error.kind() == ErrorKind::AlreadyExists => return Ok(None),
        Err(error) => return Err(internal(&error, "open", path)),
    };
    let owner = LockOwner { pid: f64::from(std::process::id()), host: hostname(), command: command.to_string(), acquired_at: clock::iso(clock::now_ms()) };
    let line = format!("{}\n", json!({ "pid": std::process::id(), "host": owner.host, "command": owner.command, "acquired_at": owner.acquired_at }));
    if let Err(error) = file.write_all(line.as_bytes()) {
        let _ = fs::remove_file(path);
        return Err(internal(&error, "write", path));
    }
    Ok(Some(owner))
}

/// Освободить lock, только если он всё ещё наш.
fn release(path: &str, mine: &LockOwner) {
    if matches!(read_owner(path), Held::Owner(current) if same_owner(&current, mine)) {
        let _ = fs::remove_file(path);
    }
}

/// Путь lock'а файла очереди: общий каталог git (дерево дорожки, интеграционное
/// дерево и основная копия правят одну логическую очередь), вне git — рядом с файлом.
pub fn backlog_lock_path(file: &str) -> String {
    // Относительный путь отсчитывается от рабочего каталога процесса.
    let base = std::env::current_dir().map(|cwd| cwd.to_string_lossy().into_owned()).unwrap_or_else(|_| "/".to_string());
    let dir = dirname(&resolve(&base, file)).to_string();
    let common = Command::new("git").args(["-C", &dir, "rev-parse", "--git-common-dir"]).stdin(Stdio::null()).stderr(Stdio::null()).output();
    match common {
        Ok(output) if output.status.success() => {
            let resolved = resolve(&dir, String::from_utf8_lossy(&output.stdout).trim());
            let real = fs::canonicalize(&resolved).map_or(resolved, |real| real.to_string_lossy().into_owned());
            join(&real, "burnex-backlog.lock")
        }
        _ => join(&dir, ".backlog.lock"),
    }
}

fn timeout_error(path: &str, command: &str, waited_ms: u128) -> Fail {
    let who = match read_owner(path) {
        Held::Free => "владельца прочитать не удалось".to_string(),
        Held::Unreadable => "содержимое lock-файла нечитаемо".to_string(),
        Held::Owner(owner) => format!("владелец: {}, pid {}, host {}, с {}", owner.command, js_number(owner.pid), owner.host, owner.acquired_at),
    };
    let seconds = (waited_ms as f64 / 1000.0 + 0.5).floor();
    Fail::new(format!("очередь занята другим писателем: lock {path} не освободился за {} с ({who}); «{command}» очередь не тронул", js_number(seconds)))
        .file(path)
        .hint("если процесс-владелец мёртв на другой машине или имя машины сменилось, удалите lock-файл руками")
        .kind(Kind::LockTimeout)
}

fn acquire(path: &str, command: &str, wait: LockWait) -> Res<LockOwner> {
    let started = Instant::now();
    loop {
        if let Some(mine) = try_create(path, command)? {
            return Ok(mine);
        }
        match read_owner(path) {
            // Освободился между попытками.
            Held::Free => continue,
            Held::Owner(owner) if is_abandoned(&owner) && break_abandoned(path, &owner)? => continue,
            _ => {}
        }
        let waited = started.elapsed().as_millis();
        if waited >= u128::from(wait.timeout_ms) {
            return Err(timeout_error(path, command, waited));
        }
        sleep(Duration::from_millis(wait.interval_ms.min(wait.timeout_ms - waited as u64)));
    }
}

/// Выполнить цикл правки очереди под lock'ом. `command` — имя писателя для
/// lock-файла: по нему видно, кто держит очередь. Ожидание блокирует поток.
pub fn with_backlog_lock<T>(file: &str, command: &str, wait: LockWait, action: impl FnOnce() -> Res<T>) -> Res<T> {
    let path = backlog_lock_path(file);
    let mine = acquire(&path, command, wait)?;
    let result = action();
    release(&path, &mine);
    result
}
