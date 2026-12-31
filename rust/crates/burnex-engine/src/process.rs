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
pub(crate) const GRACE: Duration = Duration::from_secs(30);
/// Сколько после выхода процесса дочитывается вывод, который ещё держит его потомок:
/// демон сборки или `npm run dev &` наследует поток и сам его не закроет.
const DRAIN: Duration = Duration::from_secs(2);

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
    /// Маскировщик значений секретов: строки вывода доходят до файлов и слушателя уже без них.
    pub mask: Option<&'a crate::secrets::Masker>,
    pub grace: Duration,
    /// Сколько молчания терпеть молча и кому о нём сказать: молчание — не отказ, шаг может думать.
    pub stall: Option<(Duration, &'a dyn Fn(Duration))>,
}

/// Послать сигнал группе процесса.
fn signal_group(group: i32, signal: i32) -> bool {
    unsafe { libc::killpg(group, signal) == 0 }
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
    // С маскировщиком оба потока идут через движок: значение секрета не должно дойти до файла.
    let mask = spawn.mask.filter(|mask| mask.active()).cloned();
    let errors = log_file(spawn.stderr)?;
    process.current_dir(spawn.cwd).env_clear().envs(spawn.env).stdin(if spawn.stdin.is_some() { Stdio::piped() } else { Stdio::null() }).process_group(0);
    if mask.is_some() {
        process.stderr(Stdio::piped());
    } else {
        process.stderr(errors.try_clone()?);
    }
    let log = log_file(spawn.stdout)?;
    let listened = on_line.is_some();
    if listened || mask.is_some() {
        process.stdout(Stdio::piped());
    } else {
        process.stdout(log.try_clone()?);
    }
    let Ok(mut child) = process.spawn() else { return Ok(Ended::SpawnFailed) };
    // Поток читает отдельная нить: пишет его в файл (с маскировщиком — построчно без значений секретов) и отдаёт строками.
    fn pump(pipe: impl std::io::Read + Send + 'static, mut log: File, mask: Option<crate::secrets::Masker>, sender: Option<std::sync::mpsc::Sender<String>>) -> std::thread::JoinHandle<()> {
        std::thread::spawn(move || {
            let mut reader = std::io::BufReader::new(pipe);
            let mut line = Vec::new();
            while std::io::BufRead::read_until(&mut reader, b'\n', &mut line).is_ok_and(|read| read > 0) {
                if let Some(mask) = &mask {
                    line = mask.mask(&String::from_utf8_lossy(&line)).into_bytes();
                }
                let _ = std::io::Write::write_all(&mut log, &line);
                if let Some(sender) = &sender
                    && sender.send(String::from_utf8_lossy(&line).trim_end_matches(['\n', '\r']).to_string()).is_err()
                {
                    break;
                }
                line.clear();
            }
        })
    }
    let mut pumps = Vec::new();
    let lines = child.stdout.take().and_then(|pipe| {
        let (sender, receiver) = std::sync::mpsc::channel::<String>();
        pumps.push(pump(pipe, log, mask.clone(), listened.then_some(sender)));
        listened.then_some(receiver)
    });
    if let Some(pipe) = child.stderr.take() {
        pumps.push(pump(pipe, errors, mask, None));
    }
    // Вход пишется отдельным потоком: процесс может не читать его, пока не заполнит свой вывод.
    if let (Some(text), Some(mut pipe)) = (spawn.stdin, child.stdin.take()) {
        let text = text.to_string();
        std::thread::spawn(move || drop(std::io::Write::write_all(&mut pipe, text.as_bytes())));
    }
    let group = child.id() as i32;
    let started = Instant::now();
    // Молчание судится по росту файлов вывода: их пишет либо сам процесс, либо нити чтения.
    let written = || [spawn.stdout, spawn.stderr].iter().map(|path| fs::metadata(path).map_or(0, |meta| meta.len())).sum::<u64>();
    let mut heard = (0, started);
    // Чем и когда кончился сам процесс: его потомки могли остаться.
    let mut exited: Option<(std::process::ExitStatus, Instant)> = None;
    // Почему процессу послан SIGTERM и когда.
    let mut stopped: Option<(Stop, Instant)> = None;
    let (mut signaled, mut force_killed) = (false, false);
    loop {
        if exited.is_none() {
            exited = child.try_wait()?.map(|status| (status, Instant::now()));
            // Потомок, рождённый в сам миг рассылки сигнала группе, его не получил.
            if exited.is_some() && signaled {
                signal_group(group, libc::SIGTERM);
            }
        }
        let drained = pumps.iter().all(std::thread::JoinHandle::is_finished);
        if let (Some(lines), Some(on_line)) = (&lines, on_line.as_mut()) {
            while let Ok(line) = lines.try_recv() {
                if on_line(&line) && stopped.is_none() {
                    if exited.is_none() {
                        signaled = signal_group(group, libc::SIGTERM);
                    }
                    stopped = Some((Stop::Aborted, Instant::now()));
                }
            }
        }
        if let Some((status, at)) = exited {
            // Остановленный процесс уходит вместе с потомками: кто не послушал SIGTERM, будет добит.
            // Сам завершившийся вправе оставить демона, и ждать его поток дольше срока незачем.
            if !(signaled && signal_group(group, 0)) && (drained || at.elapsed() >= DRAIN) {
                return Ok(match stopped {
                    Some((Stop::Canceled, _)) => Ended::Canceled,
                    Some((Stop::Aborted, _)) => Ended::Aborted(status.code()),
                    Some((Stop::Timeout, _)) => Ended::Timeout { force_killed },
                    None => Ended::Exited(status.code()),
                });
            }
        }
        match stopped {
            None if exited.is_none() && cancel.load(Ordering::Relaxed) => {
                signaled = signal_group(group, libc::SIGTERM);
                stopped = Some((Stop::Canceled, Instant::now()));
            }
            None if exited.is_none() && started.elapsed() >= spawn.timeout => {
                signaled = signal_group(group, libc::SIGTERM);
                stopped = Some((Stop::Timeout, Instant::now()));
            }
            Some((_, at)) if signaled && !force_killed && at.elapsed() >= spawn.grace => {
                signal_group(group, libc::SIGKILL);
                force_killed = true;
            }
            _ => {}
        }
        if let Some((limit, tell)) = spawn.stall
            && exited.is_none()
        {
            let size = written();
            if size != heard.0 {
                heard = (size, Instant::now());
            } else if heard.1.elapsed() >= limit {
                tell(limit);
                heard.1 = Instant::now();
            }
        }
        std::thread::sleep(Duration::from_millis(if started.elapsed() < Duration::from_millis(200) { 1 } else { 10 }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Исполнить строку оболочки; вывод идёт через нити чтения, как у агента.
    fn sh(script: &str, timeout: Duration, grace: Duration, cancel: &AtomicBool, stall: Option<(Duration, &dyn Fn(Duration))>) -> (Ended, Vec<String>, Duration) {
        let dir = tempfile::tempdir().unwrap();
        let env = IndexMap::from([("PATH".to_string(), std::env::var("PATH").unwrap())]);
        let mut lines = Vec::new();
        let mut on_line = |line: &str| {
            lines.push(line.to_string());
            line == "стоп"
        };
        let spawn = Spawn { argv: &[script.to_string()], shell: true, cwd: dir.path(), env: &env, timeout, stdout: &dir.path().join("out"), stderr: &dir.path().join("err"), stdin: None, mask: None, grace, stall };
        let started = Instant::now();
        let ended = watch_process(&spawn, cancel, Some(&mut on_line)).unwrap();
        (ended, lines, started.elapsed())
    }

    const LONG: Duration = Duration::from_secs(60);

    #[test]
    fn a_descendant_holding_the_output_does_not_hold_the_step() {
        let (ended, lines, took) = sh("sleep 20 & echo готово", LONG, LONG, &AtomicBool::new(false), None);
        assert_eq!((ended, lines), (Ended::Exited(Some(0)), vec!["готово".to_string()]));
        assert!(took < Duration::from_secs(10), "{took:?}");
    }

    #[test]
    fn a_descendant_deaf_to_sigterm_is_killed_after_the_grace() {
        // Главный процесс слушается SIGTERM и уходит сразу, потомок — нет.
        let script = "sh -c 'trap \"\" TERM; echo $$; while :; do sleep 0.1; done' & wait";
        let (ended, lines, _) = sh(script, Duration::from_millis(500), Duration::from_millis(500), &AtomicBool::new(false), None);
        assert_eq!(ended, Ended::Timeout { force_killed: true });
        let pid: i32 = lines[0].parse().unwrap();
        assert_ne!(unsafe { libc::kill(pid, 0) }, 0, "потомок пережил добивание");
    }

    #[test]
    fn cancellation_stops_a_process_started_after_it() {
        let (ended, _, took) = sh("sleep 20", LONG, LONG, &AtomicBool::new(true), None);
        assert_eq!(ended, Ended::Canceled);
        assert!(took < Duration::from_secs(10), "{took:?}");
    }

    #[test]
    fn silence_is_told_each_time_the_limit_passes_and_output_resets_it() {
        let told = std::cell::Cell::new(0);
        let tell = |_: Duration| told.set(told.get() + 1);
        let limit = Duration::from_millis(600);
        let (ended, ..) = sh("for i in 1 2 3 4 5; do echo $i; sleep 0.2; done", LONG, LONG, &AtomicBool::new(false), Some((limit, &tell)));
        assert_eq!((ended, told.get()), (Ended::Exited(Some(0)), 0));
        sh("sleep 1.6", LONG, LONG, &AtomicBool::new(false), Some((limit, &tell)));
        assert_eq!(told.get(), 2);
    }

    #[test]
    fn the_listener_stops_the_process() {
        let (ended, _, took) = sh("echo стоп; sleep 20", LONG, LONG, &AtomicBool::new(false), None);
        assert_eq!(ended, Ended::Aborted(None));
        assert!(took < Duration::from_secs(10), "{took:?}");
    }
}
