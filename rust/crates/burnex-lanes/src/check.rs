//! Команда проверки дерева после наложения: строка для оболочки, с окружением
//! процесса `merge-lanes` (`domain/lanes/check.ts`, `run/exec/process.ts`).

use std::io::Read;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use crate::util::{length, slice};

/// Потолок-предохранитель: время проверки ограничивает шаг, которым вызвана команда.
const CHECK_TIMEOUT: Duration = Duration::from_secs(60 * 60);
/// Отсрочка между мягким сигналом и добиванием.
const GRACE: Duration = Duration::from_secs(30);
/// Сколько вывода остаётся в памяти.
const CAPTURE_LIMIT: usize = 1_000_000;

/// Исход проверки: зелёная — процесс завершился сам с кодом 0.
pub struct Checked {
    pub green: bool,
    pub stdout: String,
    pub stderr: String,
}

impl Checked {
    /// Вывод для причины отказа: stderr, а если он пуст — stdout.
    pub fn output(&self) -> &str {
        if self.stderr.trim().is_empty() { &self.stdout } else { &self.stderr }
    }
}

fn collect(stream: Option<impl Read + Send + 'static>) -> thread::JoinHandle<String> {
    thread::spawn(move || {
        let mut bytes = Vec::new();
        if let Some(mut stream) = stream {
            let _ = stream.read_to_end(&mut bytes);
        }
        let captured = String::from_utf8_lossy(&bytes).into_owned();
        if length(&captured) > CAPTURE_LIMIT { format!("{}\n[вывод обрезан]", slice(&captured, 0, CAPTURE_LIMIT)) } else { captured }
    })
}

/// Исполнить команду проверки в каталоге `cwd`. Процесс идёт своей группой:
/// по истечении срока убивается всё его дерево.
pub fn run_check(command: &str, cwd: &Path) -> Checked {
    let spawned = Command::new("/bin/sh").arg("-c").arg(command).current_dir(cwd).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).process_group(0).spawn();
    let Ok(mut child) = spawned else { return Checked { green: false, stdout: String::new(), stderr: String::new() } };
    let (stdout, stderr) = (collect(child.stdout.take()), collect(child.stderr.take()));
    let group = -(child.id() as i32);
    let (done, finished) = mpsc::channel();
    let waiter = thread::spawn(move || {
        let status = child.wait();
        let _ = done.send(());
        status
    });
    let mut timed_out = false;
    if finished.recv_timeout(CHECK_TIMEOUT).is_err() {
        timed_out = true;
        // SAFETY: сигнал группе процессов, которую завели выше.
        unsafe { libc::kill(group, libc::SIGTERM) };
        if finished.recv_timeout(GRACE).is_err() {
            // SAFETY: то же, добивание после отсрочки.
            unsafe { libc::kill(group, libc::SIGKILL) };
        }
    }
    let status = waiter.join().ok().and_then(Result::ok);
    Checked { green: !timed_out && status.is_some_and(|status| status.code() == Some(0)), stdout: stdout.join().unwrap_or_default(), stderr: stderr.join().unwrap_or_default() }
}
