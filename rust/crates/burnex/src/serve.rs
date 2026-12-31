//! Команда `burnex serve`: передний сервер демона. Держит порт интерфейса,
//! маршруты ядра и пакетов исполняет сам, остальное пересылает движку на Node,
//! который поднимает позади себя на свободном порту.

use std::net::{Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use burnex_kernel::Kernel;
use burnex_manifest::{INTERFACE, PIPELINES};
use burnex_server::Upstream;
use tokio::net::{TcpListener, TcpStream};
use tokio::process::{Child, Command};

const DEFAULT_PORT: u16 = 7717;
const NODE_START: Duration = Duration::from_secs(30);
/// Как часто сервер смотрит, не отключили ли пакеты, от которых он зависит.
const FOLLOW: Duration = Duration::from_millis(500);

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
    tokio::runtime::Builder::new_multi_thread().enable_all().build()?.block_on(serve(kernel, port, upstream))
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

/// Движок на Node позади переднего сервера: живёт, пока работает пакет пайплайнов.
struct Engine {
    kernel: Arc<Kernel>,
    /// Чем поднимать движок; `None` — его адрес задан снаружи либо движка в поставке нет.
    bin: Option<PathBuf>,
    upstream: Upstream,
    child: Option<Child>,
}

impl Engine {
    /// Привести движок к состоянию пакета: поднять, остановить или заметить его падение.
    async fn follow(&mut self) -> Result<()> {
        let Some(bin) = &self.bin else { return Ok(()) };
        match (&mut self.child, self.kernel.require_builtin(PIPELINES)) {
            (None, Ok(())) => {
                let (child, address) = start_node(bin).await?;
                self.child = Some(child);
                self.upstream.set(Some(address));
            }
            (Some(child), Ok(())) => {
                if let Some(status) = child.try_wait()? {
                    bail!("движок на Node остановился: {status}");
                }
            }
            (Some(_), Err(_)) => self.stop().await,
            (None, Err(_)) => {}
        }
        Ok(())
    }

    /// Остановить движок. Начатые прогоны — отдельные процессы, их это не касается.
    async fn stop(&mut self) {
        self.upstream.set(None);
        if let Some(mut child) = self.child.take() {
            child.kill().await.ok();
        }
    }

    /// Следить за пакетами, пока интерфейс не отключат.
    async fn supervise(&mut self) -> Result<i32> {
        loop {
            tokio::time::sleep(FOLLOW).await;
            if let Err(reason) = self.kernel.require_builtin(INTERFACE) {
                println!("сервер остановлен: {reason:#}");
                return Ok(0);
            }
            self.follow().await?;
        }
    }
}

async fn serve(kernel: Arc<Kernel>, port: u16, address: Option<String>) -> Result<i32> {
    let listener = TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, port))).await.with_context(|| format!("порт {port} занят. Остановить прежний демон: burnex down"))?;
    let port = listener.local_addr()?.port();

    let node_bin = std::env::var_os("BURNEX_NODE_BIN").map(PathBuf::from);
    // Страница и экраны, которые строит Rust: нужен корень поставки движка рядом с его `bin.js`.
    let place = crate::checks::engine_root(node_bin.as_deref()).map(|engine_root| burnex_server::schedule::Place {
        burnex_home: kernel.paths.home.clone(),
        user_home: std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default(),
        engine_root,
    });
    let mut engine = Engine { kernel: kernel.clone(), bin: node_bin.filter(|_| address.is_none()), upstream: Upstream::from(address), child: None };
    engine.follow().await?;
    println!("интерфейс: http://127.0.0.1:{port}");
    if engine.upstream.get().is_none() {
        println!("движок пайплайнов не запущен: работают только маршруты ядра и пакетов");
    }

    let server = burnex_server::serve(listener, kernel, engine.upstream.clone(), place);
    let outcome = tokio::select! {
        outcome = server => outcome.map(|()| 0),
        outcome = engine.supervise() => outcome,
        _ = stop_signal() => Ok(0),
    };
    // Движок позади не должен пережить передний сервер: порт интерфейса уже никто не держит.
    engine.stop().await;
    outcome
}

/// Прерывание из терминала или просьба остановиться (`kill`, launchd).
async fn stop_signal() {
    #[cfg(unix)]
    {
        let mut terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).expect("обработчик SIGTERM");
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = terminate.recv() => {}
        }
    }
    #[cfg(not(unix))]
    tokio::signal::ctrl_c().await.ok();
}
