//! Процесс шага: запуск в своей группе, тайм-аут и отмена через SIGTERM с добиванием.

use std::fs::{self, File};
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use indexmap::IndexMap;

/// Сколько процессу даётся на завершение после SIGTERM.
const GRACE: Duration = Duration::from_secs(30);

/// Чем кончился процесс.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Ended {
    /// Завершился сам; кода нет, если его сняли сигналом со стороны.
    Exited(Option<i32>),
    Timeout { force_killed: bool },
    Canceled,
    /// Слушатель вывода потребовал обрыва: расход перешёл потолок. Код есть, если процесс успел выйти сам.
    Aborted(Option<i32>),
    SpawnFailed,
}

pub(crate) fn log_file(path: &Path) -> Result<File> {
    fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(path).with_context(|| format!("не создан {}", path.display()))
}

/// Почему процессу послан SIGTERM.
#[derive(Clone, Copy)]
enum Stop {
    Canceled,
    Timeout,
    Aborted,
}

/// Что запускать и как.
pub(crate) struct Spawn<'a> {
    /// Команда: одна строка для оболочки либо программа с аргументами.
    pub argv: &'a [String],
    pub shell: bool,
    pub cwd: &'a Path,
    pub env: &'a IndexMap<String, String>,
    pub timeout: Duration,
    pub stdout: &'a Path,
    pub stderr: &'a Path,
    /// Что подать процессу на вход; `None` — вход закрыт.
    pub stdin: Option<&'a str>,
}

/// Исполнить команду и дождаться конца. Вывод пишется в файлы.
pub(crate) fn run_process(spawn: &Spawn, cancel: &AtomicBool) -> Result<Ended> {
    watch_process(spawn, cancel, None)
}

/// Исполнить команду; `on_line` получает каждую строку вывода по мере прихода и,
/// вернув `true`, обрывает процесс. Строки, пришедшие до конца процесса, читаются все.
pub(crate) fn watch_process(spawn: &Spawn, cancel: &AtomicBool, mut on_line: Option<&mut dyn FnMut(&str) -> bool>) -> Result<Ended> {
    let mut process = if spawn.shell {
        let mut process = Command::new("/bin/sh");
        process.arg("-c").arg(&spawn.argv[0]);
        process
    } else {
        let mut process = Command::new(&spawn.argv[0]);
        process.args(&spawn.argv[1..]);
        process
    };
    process.current_dir(spawn.cwd).env_clear().envs(spawn.env).stdin(if spawn.stdin.is_some() { Stdio::piped() } else { Stdio::null() }).stderr(log_file(spawn.stderr)?).process_group(0);
    let log = log_file(spawn.stdout)?;
    if on_line.is_some() {
        process.stdout(Stdio::piped());
    } else {
        process.stdout(log.try_clone()?);
    }
    let Ok(mut child) = process.spawn() else { return Ok(Ended::SpawnFailed) };
    // Вывод читает отдельный поток: пишет его в файл как есть и отдаёт строками.
    let lines = child.stdout.take().map(|pipe| {
        let (sender, receiver) = std::sync::mpsc::channel::<String>();
        let mut log = log;
        std::thread::spawn(move || {
            let mut reader = std::io::BufReader::new(pipe);
            let mut line = Vec::new();
            while std::io::BufRead::read_until(&mut reader, b'\n', &mut line).is_ok_and(|read| read > 0) {
                let _ = std::io::Write::write_all(&mut log, &line);
                if sender.send(String::from_utf8_lossy(&line).trim_end_matches(['\n', '\r']).to_string()).is_err() {
                    break;
                }
                line.clear();
            }
        });
        receiver
    });
    // Вход пишется отдельным потоком: процесс может не читать его, пока не заполнит свой вывод.
    if let (Some(text), Some(mut pipe)) = (spawn.stdin, child.stdin.take()) {
        let text = text.to_string();
        std::thread::spawn(move || drop(std::io::Write::write_all(&mut pipe, text.as_bytes())));
    }
    let group = format!("-{}", child.id());
    let signal = |name: &str| drop(Command::new("kill").arg(name).arg(&group).stderr(Stdio::null()).status());
    let started = Instant::now();
    // Отмена обрывает процесс, шедший в её момент. Начатый после неё — завершающая
    // работа `needs: all` — идёт до конца: ей и убирать за отменённым прогоном.
    let cancelable = !cancel.load(Ordering::Relaxed);
    // Почему процессу послан SIGTERM и когда.
    let mut stopped: Option<(Stop, Instant)> = None;
    let mut force_killed = false;
    loop {
        let exited = child.try_wait()?;
        // Процесс кончился — остаток вывода дочитывается до конца потока.
        if let (Some(lines), Some(on_line)) = (&lines, on_line.as_mut()) {
            loop {
                let line = if exited.is_some() { lines.recv().ok() } else { lines.try_recv().ok() };
                let Some(line) = line else { break };
                if on_line(&line) && stopped.is_none() {
                    if exited.is_none() {
                        signal("-TERM");
                    }
                    stopped = Some((Stop::Aborted, Instant::now()));
                }
            }
        }
        if let Some(status) = exited {
            return Ok(match stopped {
                Some((Stop::Canceled, _)) => Ended::Canceled,
                Some((Stop::Aborted, _)) => Ended::Aborted(status.code()),
                Some((Stop::Timeout, _)) => Ended::Timeout { force_killed },
                None => Ended::Exited(status.code()),
            });
        }
        match stopped {
            None if cancelable && cancel.load(Ordering::Relaxed) => {
                signal("-TERM");
                stopped = Some((Stop::Canceled, Instant::now()));
            }
            None if started.elapsed() >= spawn.timeout => {
                signal("-TERM");
                stopped = Some((Stop::Timeout, Instant::now()));
            }
            Some((_, at)) if !force_killed && at.elapsed() >= GRACE => {
                signal("-KILL");
                force_killed = true;
            }
            _ => {}
        }
        std::thread::sleep(Duration::from_millis(if started.elapsed() < Duration::from_millis(200) { 1 } else { 10 }));
    }
}
