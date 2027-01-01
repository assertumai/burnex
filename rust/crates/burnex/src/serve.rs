//! Команда `burnex serve`: сервер интерфейса, он же демон (`burnex up`). Все адреса ведёт сам;
//! движок на Node поднимает позади себя, только если объявлен чужой плагин на JavaScript.

use std::net::{Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use burnex_base::Fault;
use burnex_journal::clock::now_ms;
use burnex_kernel::Kernel;
use burnex_manifest::{INTERFACE, PIPELINES};
use burnex_server::Upstream;
use burnex_server::recover::signal_name;
use burnex_server::schedule::{Place, needs_node, runs_root};
use burnex_shellviews::exit_log::{Note, note_line};
use burnex_views::removal::tidy_runs_root;
use tokio::net::{TcpListener, TcpStream};
use tokio::process::{Child, Command};
use tokio::signal::unix::{Signal, SignalKind, signal};

const DEFAULT_PORT: u16 = 7717;
const NODE_START: Duration = Duration::from_secs(30);
/// Как часто сервер смотрит, не отключили ли пакеты, от которых он зависит, и не объявили ли плагин.
const FOLLOW: Duration = Duration::from_millis(500);
/// Через сколько отказавший движок поднимают снова.
const NODE_RETRY: Duration = Duration::from_secs(30);

pub fn run(kernel: Arc<Kernel>, words: &[&str]) -> Result<i32> {
    let (mut port, mut upstream) = (DEFAULT_PORT, None);
    let mut rest = words.iter();
    while let Some(word) = rest.next() {
        match *word {
            "--port" => port = rest.next().and_then(|value| value.parse().ok()).context("после --port нужен номер порта")?,
            "--upstream" => upstream = Some(rest.next().context("после --upstream нужен адрес сервера движка")?.to_string()),
            other => bail!("неизвестный флаг {other}. Вызов: burnex serve [--port <порт>] [--upstream <адрес>]"),
        }
    }
    runtime()?.block_on(serve(kernel, port, upstream, false)).map(Stopped::code)
}

/// Поднять движок на Node на свободном порту и дождаться, пока он начнёт слушать.
async fn start_node(bin: &Path) -> Result<(Child, String)> {
    // Порт выбирает система: слушатель закрывается, и тот же номер достаётся движку.
    let port = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?.local_addr()?.port();
    let mut child = Command::new("node")
        .arg(bin)
        .args(["up", "--foreground", "--port", &port.to_string()])
        .stdout(std::process::Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .context("не запущен node")?;
    let started = tokio::time::Instant::now();
    while TcpStream::connect((Ipv4Addr::LOCALHOST, port)).await.is_err() {
        if let Some(status) = child.try_wait()? {
            bail!("движок на Node не поднялся: {status}");
        }
        ensure!(started.elapsed() < NODE_START, "движок на Node не начал слушать порт {port} за {} с", NODE_START.as_secs());
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    Ok((child, format!("http://127.0.0.1:{port}")))
}

/// Движок на Node позади сервера: поднимается, только пока объявлен чужой плагин на JavaScript
/// и работает пакет пайплайнов. Всё остальное сервер ведёт сам.
struct Engine {
    kernel: Arc<Kernel>,
    /// Чем поднимать движок; `None` — его адрес задан снаружи либо движка в поставке нет.
    bin: Option<PathBuf>,
    place: Option<Place>,
    cwd: PathBuf,
    upstream: Upstream,
    child: Option<Child>,
    /// Движок отказал: до этого момента новой попытки нет.
    retry: Option<tokio::time::Instant>,
}

impl Engine {
    async fn needed(&self) -> bool {
        let (Some(place), Ok(())) = (self.place.clone(), self.kernel.require_builtin(PIPELINES)) else { return false };
        let cwd = self.cwd.clone();
        tokio::task::spawn_blocking(move || needs_node(&place, &cwd)).await.unwrap_or(false)
    }

    /// Привести движок к объявленным плагинам: поднять, остановить или заметить его падение.
    /// Отказ движка сервер не останавливает: без плагинов остальной интерфейс работает.
    async fn follow(&mut self) {
        let Some(bin) = self.bin.clone() else { return };
        let needed = self.needed().await;
        if let Some(child) = &mut self.child {
            match child.try_wait() {
                Ok(None) if needed => return,
                Ok(Some(status)) if needed => {
                    println!("движок на Node остановился: {status}");
                    self.retry = Some(tokio::time::Instant::now() + NODE_RETRY);
                }
                _ => {}
            }
            self.stop().await;
        }
        if !needed {
            self.retry = None;
            return;
        }
        if self.retry.is_some_and(|at| tokio::time::Instant::now() < at) {
            return;
        }
        match start_node(&bin).await {
            Ok((child, address)) => {
                self.child = Some(child);
                self.upstream.set(Some(address));
            }
            Err(error) => {
                println!("{error:#}. Экраны и виджеты плагинов недоступны, остальной интерфейс работает");
                self.retry = Some(tokio::time::Instant::now() + NODE_RETRY);
            }
        }
    }

    /// Остановить движок. Начатые прогоны — отдельные процессы, их это не касается.
    async fn stop(&mut self) {
        if let Some(mut child) = self.child.take() {
            self.upstream.set(None);
            child.kill().await.ok();
        }
    }

    /// Следить за пакетами и плагинами, пока интерфейс не отключат.
    async fn supervise(&mut self) -> i32 {
        loop {
            if let Err(reason) = self.kernel.require_builtin(INTERFACE) {
                println!("сервер остановлен: {reason:#}");
                return 0;
            }
            self.follow().await;
            tokio::time::sleep(FOLLOW).await;
        }
    }
}

/// Сервер демона (`burnex up --foreground`): его журнал говорит, когда и почему он завершился.
pub fn daemon(kernel: Arc<Kernel>, port: u16) -> Result<i32> {
    let note = |note: Note| println!("{}", note_line(now_ms(), &note));
    let outcome = runtime()?.block_on(serve(kernel, port, None, true));
    match &outcome {
        Ok(Stopped::Signal(signal)) => {
            note(Note::Stopped { signal: signal_name(*signal).as_str() });
            // Сигнал посылается себе повторно уже без обработчика: процесс завершается так же, как без этой записи.
            signal_hook::low_level::emulate_default_handler(*signal)?;
        }
        Ok(Stopped::Done(code)) => note(Note::Exited { code: *code }),
        Err(error) => {
            println!("burnex: {error:#}");
            note(Note::Exited { code: 1 });
        }
    }
    Ok(outcome.map_or(1, Stopped::code))
}

/// Чем кончился сервер.
enum Stopped {
    Signal(i32),
    Done(i32),
}

impl Stopped {
    fn code(self) -> i32 {
        match self {
            Self::Signal(_) => 0,
            Self::Done(code) => code,
        }
    }
}

fn runtime() -> Result<tokio::runtime::Runtime> {
    Ok(tokio::runtime::Builder::new_multi_thread().enable_all().build()?)
}

async fn serve(kernel: Arc<Kernel>, port: u16, address: Option<String>, daemon: bool) -> Result<Stopped> {
    let listener = match TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, port))).await {
        Ok(listener) => listener,
        Err(error) if daemon && error.kind() == std::io::ErrorKind::AddrInUse => bail!(Fault::new(format!("Порт {port} занят другим процессом")).hint("Освободите порт или укажите другой в настройке ui.port")),
        Err(error) => return Err(error).with_context(|| format!("порт {port} занят. Остановить прежний демон: burnex down")),
    };
    let port = listener.local_addr()?.port();
    let mut signals = Signals::listen()?;

    let node_bin = std::env::var_os("BURNEX_NODE_BIN").map(PathBuf::from);
    // Страница и экраны: нужен корень поставки движка рядом с его `bin.js`.
    let place = crate::checks::engine_root(node_bin.as_deref()).map(|engine_root| Place {
        burnex_home: kernel.paths.home.clone(),
        user_home: std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default(),
        engine_root,
    });
    let runs_root = place.as_ref().and_then(runs_root);
    if let Some(runs_root) = runs_root.clone() {
        // Отказ уборки старту не мешает: экраны прочтут то, что есть.
        match tokio::task::spawn_blocking(move || tidy_runs_root(&runs_root)).await? {
            Ok(forgotten) if !forgotten.is_empty() => println!("forgot {} orphaned project(s): {}", forgotten.len(), forgotten.join(", ")),
            Ok(_) => {}
            Err(reason) => println!("корень прогонов не прибран: {reason}"),
        }
    }
    println!("{}: http://127.0.0.1:{port}", if daemon { "витрина" } else { "интерфейс" });
    if let Some(runs_root) = runs_root.filter(|_| daemon) {
        println!("наблюдение за {}", runs_root.display());
    }
    if place.is_none() {
        println!("поставка движка не найдена: страница и экраны пайплайнов не работают, работают маршруты ядра и пакетов");
    }
    if daemon {
        println!("{}", note_line(now_ms(), &Note::Started { pid: std::process::id() }));
    }
    let upstream = Upstream::from(address.clone());
    let mut engine = Engine { kernel: kernel.clone(), bin: node_bin.filter(|_| address.is_none()), place: place.clone(), cwd: std::env::current_dir()?, upstream: upstream.clone(), child: None, retry: None };

    let server = burnex_server::serve(listener, kernel, upstream, place);
    let outcome = tokio::select! {
        outcome = server => outcome.map(|()| Stopped::Done(0)),
        code = engine.supervise() => Ok(Stopped::Done(code)),
        signal = signals.received() => Ok(Stopped::Signal(signal)),
    };
    // Движок позади не должен пережить передний сервер: порт интерфейса уже никто не держит.
    engine.stop().await;
    outcome
}

/// Просьбы остановиться: прерывание из терминала, закрытый терминал, `kill` и launchd.
struct Signals {
    terminate: Signal,
    interrupt: Signal,
    hangup: Signal,
}

impl Signals {
    fn listen() -> Result<Self> {
        Ok(Self { terminate: signal(SignalKind::terminate())?, interrupt: signal(SignalKind::interrupt())?, hangup: signal(SignalKind::hangup())? })
    }

    async fn received(&mut self) -> i32 {
        tokio::select! {
            _ = self.terminate.recv() => libc::SIGTERM,
            _ = self.interrupt.recv() => libc::SIGINT,
            _ = self.hangup.recv() => libc::SIGHUP,
        }
    }
}
