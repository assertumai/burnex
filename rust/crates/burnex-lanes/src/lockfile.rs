//! Lock-файл с владельцем (`domain/lockfile.ts`) и два lock'а на нём: очереди
//! (`domain/backlog/lock.ts`) и сведения (`domain/lanes/mergeLock.ts`).

use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime};

use anyhow::{Error, Result};
use burnex_journal::{alive, clock};
use serde_json::{Value, json};

use crate::git::git;
use crate::util::{fault, real, resolve, text};

/// Вспомогательный `.break` живёт мгновения; старше этого — остаток упавшего процесса.
const STALE_BREAK: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, PartialEq)]
pub struct LockOwner {
    pub pid: f64,
    pub host: String,
    pub command: String,
    pub acquired_at: String,
}

/// Что прочитано из lock-файла.
#[derive(Debug, Clone, PartialEq)]
pub enum OwnerRead {
    Owner(LockOwner),
    /// Файл есть, но владельца прочитать нельзя.
    Unreadable,
    Missing,
}

fn hostname() -> String {
    let mut buffer = [0u8; 256];
    // SAFETY: буфер действителен, длина передана его собственная.
    let failed = unsafe { libc::gethostname(buffer.as_mut_ptr().cast(), buffer.len()) } != 0;
    if failed {
        return String::new();
    }
    let end = buffer.iter().position(|byte| *byte == 0).unwrap_or(buffer.len());
    String::from_utf8_lossy(&buffer[..end]).into_owned()
}

pub fn read_owner(path: &Path) -> OwnerRead {
    let content = match fs::read_to_string(path) {
        Ok(content) => content,
        Err(error) if error.kind() == ErrorKind::NotFound => return OwnerRead::Missing,
        Err(_) => return OwnerRead::Unreadable,
    };
    let Ok(raw) = serde_json::from_str::<Value>(&content) else { return OwnerRead::Unreadable };
    let word = |key: &str| raw.get(key).and_then(Value::as_str).map(str::to_string);
    match (raw.get("pid").and_then(Value::as_f64), word("host"), word("command"), word("acquired_at")) {
        (Some(pid), Some(host), Some(command), Some(acquired_at)) => OwnerRead::Owner(LockOwner { pid, host, command, acquired_at }),
        _ => OwnerRead::Unreadable,
    }
}

fn same_owner(left: &LockOwner, right: &LockOwner) -> bool {
    left.pid == right.pid && left.acquired_at == right.acquired_at
}

/// Брошен ли lock: машина та же, а процесса уже нет.
fn is_abandoned(owner: &LockOwner) -> bool {
    owner.host == hostname() && !alive::is_process_alive(owner.pid as i32, clock::parse_iso(&owner.acquired_at))
}

/// Снять брошенный lock под вспомогательным `.break`: владелец перечитывается
/// и снимается, только если он всё ещё тот, кого признали брошенным.
fn break_abandoned(path: &Path, abandoned: &LockOwner) -> Result<bool> {
    let break_path = PathBuf::from(format!("{}.break", path.display()));
    match OpenOptions::new().write(true).create_new(true).mode(0o644).open(&break_path) {
        Ok(_) => {}
        Err(error) if error.kind() == ErrorKind::AlreadyExists => {
            let stale = fs::metadata(&break_path).and_then(|meta| meta.modified()).is_ok_and(|modified| SystemTime::now().duration_since(modified).is_ok_and(|age| age > STALE_BREAK));
            if stale {
                let _ = fs::remove_file(&break_path);
            }
            return Ok(stale);
        }
        Err(error) => return Err(error.into()),
    }
    let removed = match read_owner(path) {
        OwnerRead::Owner(current) if same_owner(&current, abandoned) => fs::remove_file(path),
        _ => Ok(()),
    };
    fs::remove_file(&break_path)?;
    removed?;
    Ok(true)
}

/// Попытка занять lock: файл создаётся, только если его нет.
fn try_create(path: &Path, command: &str) -> Result<Option<LockOwner>> {
    let mut file = match OpenOptions::new().write(true).create_new(true).mode(0o644).open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == ErrorKind::AlreadyExists => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let owner = LockOwner { pid: f64::from(std::process::id()), host: hostname(), command: command.to_string(), acquired_at: clock::iso(clock::now_ms()) };
    let line = format!("{}\n", json!({ "pid": std::process::id(), "host": owner.host, "command": owner.command, "acquired_at": owner.acquired_at }));
    if let Err(error) = file.write_all(line.as_bytes()) {
        let _ = fs::remove_file(path);
        return Err(error.into());
    }
    Ok(Some(owner))
}

/// Освободить lock, только если он всё ещё наш.
fn release(path: &Path, mine: &LockOwner) -> Result<()> {
    match read_owner(path) {
        OwnerRead::Owner(current) if same_owner(&current, mine) => match fs::remove_file(path) {
            Err(error) if error.kind() != ErrorKind::NotFound => Err(error.into()),
            _ => Ok(()),
        },
        _ => Ok(()),
    }
}

/// Предел ожидания lock'а и отказ, которым оно кончается.
struct Limit<'a> {
    timeout_ms: u64,
    timeout_error: &'a dyn Fn(u64) -> Error,
}

/// Занять lock, опрашивая занятый раз в `interval_ms`. `on_busy` зовётся один
/// раз, когда lock занят живым владельцем.
fn acquire(path: &Path, command: &str, interval_ms: u64, limit: Option<Limit>, on_busy: Option<&dyn Fn(&OwnerRead)>) -> Result<LockOwner> {
    let started = Instant::now();
    let mut reported = false;
    loop {
        if let Some(mine) = try_create(path, command)? {
            return Ok(mine);
        }
        let owner = read_owner(path);
        match &owner {
            OwnerRead::Missing => continue,
            OwnerRead::Owner(found) if is_abandoned(found) && break_abandoned(path, found)? => continue,
            _ => {}
        }
        if let (false, Some(report)) = (reported, on_busy) {
            reported = true;
            report(&owner);
        }
        let waited = started.elapsed().as_millis() as u64;
        let pause = match &limit {
            None => interval_ms,
            Some(limit) if waited >= limit.timeout_ms => return Err((limit.timeout_error)(waited)),
            Some(limit) => interval_ms.min(limit.timeout_ms - waited),
        };
        std::thread::sleep(Duration::from_millis(pause));
    }
}

/// Общий каталог git для каталога `dir`, с разрешёнными ссылками.
fn git_common_dir(dir: &Path) -> Result<PathBuf> {
    let common = git(dir, &["rev-parse", "--git-common-dir"])?;
    Ok(real(&resolve(dir, common.trim())))
}

/// Число в сообщении, как его печатает JavaScript.
fn shown(number: f64) -> String {
    if number.fract() == 0.0 { format!("{}", number as i64) } else { number.to_string() }
}

// ----- lock очереди -----

/// Опрос занятого lock'а очереди и предел ожидания.
const BACKLOG_POLL_MS: u64 = 50;
const BACKLOG_WAIT_MS: u64 = 10_000;

/// Путь lock'а файла очереди: общий каталог git, вне git — рядом с файлом.
pub fn backlog_lock_path(file: &Path) -> PathBuf {
    let absolute = resolve(&std::env::current_dir().unwrap_or_default(), file);
    let dir = absolute.parent().unwrap_or(Path::new("/")).to_path_buf();
    match git_common_dir(&dir) {
        Ok(common) => common.join("burnex-backlog.lock"),
        Err(_) => dir.join(".backlog.lock"),
    }
}

fn backlog_timeout(path: &Path, command: &str, waited_ms: u64) -> Error {
    let who = match read_owner(path) {
        OwnerRead::Missing => "владельца прочитать не удалось".to_string(),
        OwnerRead::Unreadable => "содержимое lock-файла нечитаемо".to_string(),
        OwnerRead::Owner(owner) => format!("владелец: {}, pid {}, host {}, с {}", owner.command, shown(owner.pid), owner.host, owner.acquired_at),
    };
    fault(format!("очередь занята другим писателем: lock {} не освободился за {} с ({who}); «{command}» очередь не тронул", path.display(), (waited_ms as f64 / 1000.0).round() as u64))
        .file(Some(&text(path)))
        .hint("если процесс-владелец мёртв на другой машине или имя машины сменилось, удалите lock-файл руками")
        .into()
}

/// Сколько раз этот процесс уже держит lock данного пути (повторный вход).
static HELD: Mutex<Option<HashMap<PathBuf, usize>>> = Mutex::new(None);

fn held(path: &Path, change: impl FnOnce(usize) -> usize) -> usize {
    let mut guard = HELD.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let map = guard.get_or_insert_with(HashMap::new);
    let depth = map.get(path).copied().unwrap_or(0);
    match change(depth) {
        0 => map.remove(path),
        next => map.insert(path.to_path_buf(), next),
    };
    depth
}

/// Выполнить цикл правки очереди под lock'ом. Повторный вход в пределах
/// процесса диска не трогает.
pub fn with_backlog_lock<T>(file: &Path, command: &str, action: impl FnOnce() -> Result<T>) -> Result<T> {
    let path = backlog_lock_path(file);
    if held(&path, |depth| depth) > 0 {
        held(&path, |depth| depth + 1);
        let result = action();
        held(&path, |depth| depth - 1);
        return result;
    }
    let timeout = |waited: u64| backlog_timeout(&path, command, waited);
    let mine = acquire(&path, command, BACKLOG_POLL_MS, Some(Limit { timeout_ms: BACKLOG_WAIT_MS, timeout_error: &timeout }), None)?;
    held(&path, |_| 1);
    let result = action();
    held(&path, |_| 0);
    release(&path, &mine)?;
    result
}

// ----- lock сведения -----

/// Опрос занятого merge lock'а: сведение долгое, частить незачем.
pub const MERGE_POLL_MS: u64 = 500;

/// `<общий каталог git>/stepcast-merge.lock`: общий для основной копии и всех worktree.
pub fn merge_lock_path(cwd: &Path) -> Result<PathBuf> {
    Ok(git_common_dir(cwd)?.join("stepcast-merge.lock"))
}

/// Запись восстановления публикации `--onto` — рядом с merge lock'ом.
pub fn merge_recovery_path(cwd: &Path) -> Result<PathBuf> {
    Ok(git_common_dir(cwd)?.join("stepcast-merge-recovery.json"))
}

/// Выполнить обход под merge lock'ом. Предела ожидания нет.
pub fn with_merge_lock<T>(cwd: &Path, command: &str, interval_ms: u64, on_busy: &dyn Fn(&OwnerRead), action: impl FnOnce() -> Result<T>) -> Result<T> {
    let path = merge_lock_path(cwd)?;
    let mine = acquire(&path, command, interval_ms, None, Some(on_busy))?;
    let result = action();
    release(&path, &mine)?;
    result
}

/// Строка о занятом merge lock'е.
pub(crate) fn describe_busy(owner: &OwnerRead) -> String {
    match owner {
        OwnerRead::Owner(owner) => format!("merge lock занят владельцем {} (pid {}, host {}, с {}): жду освобождения", owner.command, shown(owner.pid), owner.host, owner.acquired_at),
        _ => "merge lock занят, владельца прочитать не удалось: жду освобождения".to_string(),
    }
}
