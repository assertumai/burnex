//! Процесс шага: запуск в своей группе, тайм-аут и отмена через SIGTERM с добиванием.

use std::fs::{self, File};
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, OwnedFd, RawFd};
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};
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

/// Предел хвоста без перевода строки, который ждёт продолжения ради маскирования.
const PENDING_LIMIT: usize = 64 * 1024;
/// Предел одной строки для слушателя. Запись агента несёт и картинки, и длинные ответы; строка сверх
/// предела доходит началом в `PENDING_LIMIT` байт.
const LINE_LIMIT: usize = 32 * 1024 * 1024;

/// Не ждать на чтении и записи своего конца канала.
fn unblock(pipe: &impl AsRawFd) -> std::io::Result<()> {
    // SAFETY: дескриптор открыт и принадлежит `pipe`.
    let done = unsafe {
        let flags = libc::fcntl(pipe.as_raw_fd(), libc::F_GETFL);
        flags >= 0 && libc::fcntl(pipe.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK) >= 0
    };
    if done { Ok(()) } else { Err(std::io::Error::last_os_error()) }
}

/// Поток вывода: дописывает файл (с маскировщиком — без значений секретов) и режет вывод на строки слушателю.
struct Reader {
    /// `None` — поток закрыт.
    pipe: Option<File>,
    log: File,
    mask: Option<crate::secrets::Masker>,
    /// Хвост без перевода строки: значение секрета на стыке двух кусков иначе прошло бы невредимым.
    pending: Vec<u8>,
    listened: bool,
    line: Vec<u8>,
    /// Строка перешла предел и слушателю уже отдана: остальное до перевода строки пропускается.
    skipping: bool,
    ready: Vec<String>,
}

impl Reader {
    fn new(pipe: OwnedFd, log: File, mask: Option<crate::secrets::Masker>, listened: bool) -> std::io::Result<Self> {
        unblock(&pipe)?;
        Ok(Self { pipe: Some(pipe.into()), log, mask, pending: Vec::new(), listened, line: Vec::new(), skipping: false, ready: Vec::new() })
    }

    /// Прочесть один кусок. `false` — читать пока нечего.
    fn read(&mut self, buffer: &mut [u8]) -> bool {
        let Some(pipe) = &mut self.pipe else { return false };
        match pipe.read(buffer) {
            Ok(0) => self.close(),
            Ok(count) => {
                self.take(&buffer[..count]);
                return true;
            }
            Err(error) if matches!(error.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted) => {}
            Err(_) => self.close(),
        }
        false
    }

    fn take(&mut self, chunk: &[u8]) {
        let Some(mask) = self.mask.take() else { return self.accept(chunk) };
        self.pending.extend_from_slice(chunk);
        if let Some(cut) = self.pending.iter().rposition(|byte| *byte == b'\n') {
            let rest = self.pending.split_off(cut + 1);
            let whole = std::mem::replace(&mut self.pending, rest);
            self.accept(mask.mask(&String::from_utf8_lossy(&whole)).as_bytes());
        }
        if self.pending.len() > PENDING_LIMIT {
            // Символ, разрезанный границей куска, ждёт продолжения вместе с хвостом. Маскируется весь хвост,
            // и лишь потом сбрасывается всё, кроме места под начало значения, которому не хватает продолжения.
            let split = self.pending.utf8_chunks().last().map_or(0, |last| last.invalid().len());
            let partial = self.pending.split_off(self.pending.len() - split);
            let masked = mask.mask(&String::from_utf8_lossy(&self.pending));
            let mut cut = masked.len().saturating_sub(mask.longest().saturating_sub(1));
            while !masked.is_char_boundary(cut) {
                cut -= 1;
            }
            self.accept(&masked.as_bytes()[..cut]);
            self.pending = [&masked.as_bytes()[cut..], &partial].concat();
        }
        self.mask = Some(mask);
    }

    /// Вывод без значений секретов: в файл и по строкам слушателю.
    fn accept(&mut self, text: &[u8]) {
        let _ = self.log.write_all(text);
        if !self.listened {
            return;
        }
        for part in text.split_inclusive(|byte| *byte == b'\n') {
            let ended = part.ends_with(b"\n");
            if !self.skipping {
                self.line.extend_from_slice(part);
                if self.line.len() > LINE_LIMIT {
                    self.line.truncate(PENDING_LIMIT);
                    self.deliver();
                    self.skipping = true;
                } else if ended {
                    self.deliver();
                }
            }
            self.skipping &= !ended;
        }
    }

    fn deliver(&mut self) {
        let line = std::mem::take(&mut self.line);
        self.ready.push(String::from_utf8_lossy(&line).trim_end_matches(['\n', '\r']).to_string());
    }

    /// Закрыть поток. Незаконченная строка — тоже вывод: она уходит в файл и слушателю.
    fn close(&mut self) {
        self.pipe = None;
        if let Some(mask) = self.mask.take() {
            let rest = std::mem::take(&mut self.pending);
            self.accept(mask.mask(&String::from_utf8_lossy(&rest)).as_bytes());
        }
        if !self.line.trim_ascii().is_empty() {
            self.deliver();
        }
        self.line = Vec::new();
    }
}

/// Дождаться готовности каналов, но не дольше срока. Пустой список — просто выждать.
fn wait_for(pipes: impl Iterator<Item = (RawFd, libc::c_short)>, limit: Duration) {
    let mut polled: Vec<libc::pollfd> = pipes.map(|(fd, events)| libc::pollfd { fd, events, revents: 0 }).collect();
    // SAFETY: список живёт до конца вызова; отказ (сигнал) равен раннему пробуждению.
    unsafe { libc::poll(polled.as_mut_ptr(), polled.len() as libc::nfds_t, limit.as_millis() as libc::c_int) };
}

/// Исполнить команду; `on_line` получает каждую строку вывода по мере прихода и,
/// вернув `true`, обрывает процесс. Строки, пришедшие до конца процесса, читаются все.
///
/// Каналы ведёт одна нить — эта же: очереди строк нет, и к возврату закрыты все.
pub(crate) fn watch_process(spawn: &Spawn, cancel: &AtomicBool, on_line: Option<&mut dyn FnMut(&str) -> bool>) -> Result<Ended> {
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
    let group = child.id() as i32;
    let ended = supervise(spawn, cancel, on_line, &mut child, (log, errors), mask);
    if ended.is_err() {
        // Надзор отказал: без него процесс остался бы работать сам по себе.
        signal_group(group, libc::SIGKILL);
        let _ = child.wait();
    }
    ended
}

fn supervise(spawn: &Spawn, cancel: &AtomicBool, mut on_line: Option<&mut dyn FnMut(&str) -> bool>, child: &mut Child, (log, errors): (File, File), mask: Option<crate::secrets::Masker>) -> Result<Ended> {
    let mut readers = Vec::new();
    if let Some(pipe) = child.stdout.take() {
        readers.push(Reader::new(pipe.into(), log, mask.clone(), on_line.is_some())?);
    }
    if let Some(pipe) = child.stderr.take() {
        readers.push(Reader::new(pipe.into(), errors, mask, false)?);
    }
    // Вход пишется по мере чтения: процесс может не читать его, пока не заполнит свой вывод.
    let mut input = child.stdin.take().zip(spawn.stdin.map(str::as_bytes));
    if let Some((pipe, _)) = &input {
        unblock(pipe)?;
    }
    let group = child.id() as i32;
    let started = Instant::now();
    let mut buffer = vec![0; 64 * 1024];
    // Молчание судится по росту файлов вывода: их пишет либо сам процесс, либо этот цикл.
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
        if let Some((pipe, rest)) = &mut input {
            let done = match pipe.write(rest) {
                Ok(count) => {
                    *rest = &rest[count..];
                    rest.is_empty()
                }
                Err(error) => !matches!(error.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted),
            };
            if done || exited.is_some() {
                input = None;
            }
        }
        for reader in &mut readers {
            // Болтливый процесс не должен заслонить отмену и срок: за круг читается ограниченная часть.
            for _ in 0..16 {
                if !reader.read(&mut buffer) {
                    break;
                }
            }
        }
        // Остановленный процесс уходит вместе с потомками: кто не послушал SIGTERM, будет добит.
        // Сам завершившийся вправе оставить демона, и ждать его поток дольше срока незачем.
        let over = exited.is_some_and(|(_, at)| !(signaled && signal_group(group, 0)) && (readers.iter().all(|reader| reader.pipe.is_none()) || at.elapsed() >= DRAIN));
        if over {
            readers.iter_mut().filter(|reader| reader.pipe.is_some()).for_each(Reader::close);
        }
        if let Some(on_line) = on_line.as_mut() {
            for line in readers.iter_mut().flat_map(|reader| std::mem::take(&mut reader.ready)) {
                if on_line(&line) && stopped.is_none() {
                    if exited.is_none() {
                        signaled = signal_group(group, libc::SIGTERM);
                    }
                    stopped = Some((Stop::Aborted, Instant::now()));
                }
            }
        }
        if let Some((status, _)) = exited.filter(|_| over) {
            return Ok(match stopped {
                Some((Stop::Canceled, _)) => Ended::Canceled,
                Some((Stop::Aborted, _)) => Ended::Aborted(status.code()),
                Some((Stop::Timeout, _)) => Ended::Timeout { force_killed },
                None => Ended::Exited(status.code()),
            });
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
        let reading = readers.iter().filter_map(|reader| Some((reader.pipe.as_ref()?.as_raw_fd(), libc::POLLIN)));
        let writing = input.iter().map(|(pipe, _)| (pipe.as_raw_fd(), libc::POLLOUT));
        wait_for(reading.chain(writing), Duration::from_millis(if started.elapsed() < Duration::from_millis(200) { 1 } else { 10 }));
    }
}

/// Сколько текста вывода видят проверки, в единицах UTF-16: на диске лежит всё.
pub(crate) const CAPTURE_LIMIT: usize = 1_000_000;

/// Начало текста в пределах, которые видят проверки; у обрезанного — пометка.
pub(crate) fn captured(text: String) -> String {
    let mut units = 0;
    match text.char_indices().find(|(_, char)| {
        units += char.len_utf16();
        units > CAPTURE_LIMIT
    }) {
        None => text,
        Some((end, _)) => format!("{}\n[вывод обрезан]", &text[..end]),
    }
}

/// Вывод попытки из её файла — не больше, чем видят проверки.
pub(crate) fn captured_log(path: &Path) -> String {
    let mut bytes = Vec::new();
    // Единица UTF-16 занимает в UTF-8 не больше трёх байт; лишние четыре показывают, что файл длиннее.
    let _ = File::open(path).and_then(|file| file.take(CAPTURE_LIMIT as u64 * 3 + 4).read_to_end(&mut bytes));
    captured(String::from_utf8_lossy(&bytes).into_owned())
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

    /// То же с маскировщиком и входом: что дошло до слушателя и до файла.
    fn masked(script: &str, secret: &str, stdin: Option<&str>) -> (Ended, Vec<String>, String) {
        let dir = tempfile::tempdir().unwrap();
        let env = IndexMap::from([("PATH".to_string(), std::env::var("PATH").unwrap())]);
        let mask = crate::secrets::Masker::new([secret.to_string()]);
        let mut lines = Vec::new();
        let mut on_line = |line: &str| {
            lines.push(line.to_string());
            false
        };
        let spawn = Spawn { argv: &[script.to_string()], shell: true, cwd: dir.path(), env: &env, timeout: LONG, stdout: &dir.path().join("out"), stderr: &dir.path().join("err"), stdin, mask: Some(&mask), grace: LONG, stall: None };
        let ended = watch_process(&spawn, &AtomicBool::new(false), Some(&mut on_line)).unwrap();
        (ended, lines, String::from_utf8(fs::read(dir.path().join("out")).unwrap()).unwrap())
    }

    /// Незаконченная строка — тоже вывод, даже если поток держит потомок.
    #[test]
    fn a_tail_without_a_newline_survives_a_descendant_holding_the_output() {
        let (ended, lines, _) = sh("sleep 20 & printf '{\"ok\":true}'", LONG, LONG, &AtomicBool::new(false), None);
        assert_eq!((ended, lines), (Ended::Exited(Some(0)), vec!["{\"ok\":true}".to_string()]));
        let (ended, lines, log) = masked("sleep 20 & printf 'ключ sekret-123 тут'", "sekret-123", None);
        assert_eq!((ended, lines, log), (Ended::Exited(Some(0)), vec!["ключ *** тут".to_string()], "ключ *** тут".to_string()));
    }

    /// Сколько шагов ни оставь демона, дескрипторов и нитей у прогона не прибавляется.
    #[test]
    fn nothing_is_left_open_after_a_step_with_a_descendant() {
        // Своих каналов в процессе теста быть может сколько угодно: считаются те, чей второй конец держит потомок.
        let marker = tempfile::tempdir().unwrap();
        let pid = marker.path().join("pid");
        let (ended, ..) = masked(&format!("sh -c 'echo $$ > {}; trap \"\" PIPE; while :; do echo ещё || exit 0; sleep 0.05; done' &", pid.display()), "sekret-123", Some("вход"));
        assert_eq!(ended, Ended::Exited(Some(0)));
        // Запись в закрытый канал отказывает, и потомок уходит сам: читателя больше нет.
        let pid: i32 = fs::read_to_string(&pid).unwrap().trim().parse().unwrap();
        let started = Instant::now();
        while unsafe { libc::kill(pid, 0) } == 0 {
            if started.elapsed() > Duration::from_secs(10) {
                unsafe { libc::kill(pid, libc::SIGKILL) };
                panic!("канал вывода остался открыт");
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Хвост без перевода строки не копится: он уходит частями, а значение на стыке частей всё равно закрыто.
    #[test]
    fn an_endless_line_is_masked_in_parts() {
        let mask = crate::secrets::Masker::new(["щит-sekret".to_string()]);
        let dir = tempfile::tempdir().unwrap();
        let (pipe, _writer) = std::io::pipe().unwrap();
        let mut reader = Reader::new(pipe.into(), log_file(&dir.path().join("out")).unwrap(), Some(mask), false).unwrap();
        // Простая длина куска режет и символы, и значение в разных местах.
        let text = "ы".repeat(PENDING_LIMIT / 2 - 3) + &"щит-sekret|".repeat(20_000);
        let mut peak = 0;
        for chunk in text.as_bytes().chunks(4093) {
            reader.take(chunk);
            peak = peak.max(reader.pending.len());
        }
        assert!(peak <= PENDING_LIMIT + 4093, "{peak}");
        reader.close();
        assert_eq!(fs::read_to_string(dir.path().join("out")).unwrap(), text.replace("щит-sekret", "***"));
    }

    #[test]
    fn a_line_over_the_limit_reaches_the_listener_by_its_beginning() {
        let (ended, lines, _) = sh(&format!("head -c {} /dev/zero | tr '\\0' x; echo; echo дальше", LINE_LIMIT + 10), LONG, LONG, &AtomicBool::new(false), None);
        assert_eq!(ended, Ended::Exited(Some(0)));
        assert_eq!(lines.iter().map(String::len).collect::<Vec<_>>(), [PENDING_LIMIT, "дальше".len()]);
    }

    /// Вход и вывод больше ёмкости канала идут навстречу друг другу и не запирают друг друга.
    #[test]
    fn a_long_input_and_output_do_not_block_each_other() {
        let text = "строка входа\n".repeat(20_000);
        let (ended, lines, _) = masked("cat", "sekret-123", Some(&text));
        assert_eq!((ended, lines.len()), (Ended::Exited(Some(0)), 20_000));
    }

    #[test]
    fn checks_see_a_bounded_beginning_of_the_output() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("out");
        fs::write(&log, "ы€".repeat(500_000)).unwrap();
        assert_eq!(captured_log(&log), "ы€".repeat(500_000));
        fs::write(&log, "€".repeat(1_000_001)).unwrap();
        assert_eq!(captured_log(&log), "€".repeat(1_000_000) + "\n[вывод обрезан]");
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
