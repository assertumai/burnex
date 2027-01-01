//! Короткие процессы сервера: пробы моделей, проверка обновления, выбор папки, источники секретов.
//! Программа запускается без оболочки, аргументы — списком; срок общий с дочитыванием вывода.

use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;

/// Отсрочка добивания: проба ничего не пишет и ничего не завершает.
const GRACE: Duration = Duration::from_secs(1);
/// Сколько после выхода процесса ждать вывода, который ещё держит его потомок.
const DRAIN: Duration = Duration::from_secs(2);
/// Предел собранного вывода: сверх него текст отбрасывается.
const OUTPUT_LIMIT: u64 = 16 * 1024 * 1024;

/// Что запускать.
pub(crate) struct Spawn<'a> {
    pub argv: &'a [String],
    pub cwd: &'a Path,
    /// Окружение целиком; `None` — окружение сервера.
    pub env: Option<Vec<(String, String)>>,
    pub stdin: &'a str,
    pub timeout: Option<Duration>,
}

/// Чем кончился процесс.
pub(crate) enum Ended {
    NotStarted(std::io::Error),
    Timeout,
    /// Кода нет, если процесс сняли сигналом.
    Exited { code: Option<i32>, stdout: String, stderr: String },
}

/// Снимает группу процессов, если ожидание бросили: браузер закрыл соединение.
struct Group(Option<i32>);

impl Group {
    fn signal(&self, signal: i32) {
        if let Some(group) = self.0 {
            // SAFETY: группу завёл этот сервер, её номер — номер живого либо ещё не забранного процесса.
            unsafe { libc::killpg(group, signal) };
        }
    }
}

impl Drop for Group {
    fn drop(&mut self) {
        self.signal(libc::SIGKILL);
    }
}

async fn read_all(stream: Option<impl AsyncRead + Unpin>) -> Vec<u8> {
    let mut bytes = Vec::new();
    if let Some(stream) = stream {
        let _ = stream.take(OUTPUT_LIMIT).read_to_end(&mut bytes).await;
    }
    bytes
}

pub(crate) async fn run(spawn: Spawn<'_>) -> Ended {
    let Some((program, args)) = spawn.argv.split_first() else { return Ended::NotStarted(std::io::ErrorKind::InvalidInput.into()) };
    let mut command = Command::new(program);
    command.args(args).current_dir(spawn.cwd).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).process_group(0).kill_on_drop(true);
    if let Some(env) = spawn.env {
        command.env_clear().envs(env);
    }
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => return Ended::NotStarted(error),
    };
    let mut group = Group(child.id().and_then(|id| i32::try_from(id).ok()));
    let (stdin, stdout, stderr) = (child.stdin.take(), child.stdout.take(), child.stderr.take());
    let input = spawn.stdin.as_bytes().to_vec();
    // Процесс вправе не читать вход: закрытый канал — не отказ.
    tokio::spawn(async move {
        if let Some(mut stdin) = stdin {
            let _ = stdin.write_all(&input).await;
        }
    });
    let output = tokio::spawn(async move { tokio::join!(read_all(stdout), read_all(stderr)) });
    let status = match spawn.timeout {
        None => child.wait().await,
        Some(limit) => match tokio::time::timeout(limit, child.wait()).await {
            Ok(status) => status,
            Err(_) => {
                group.signal(libc::SIGTERM);
                let _ = tokio::time::timeout(GRACE, child.wait()).await;
                return Ended::Timeout;
            }
        },
    };
    // Завершившийся сам процесс вправе оставить потомка; номер его группы уже не наш.
    group.0 = None;
    let (stdout, stderr) = tokio::time::timeout(DRAIN, output).await.ok().and_then(Result::ok).unwrap_or_default();
    let text = |bytes: Vec<u8>| String::from_utf8_lossy(&bytes).into_owned();
    match status {
        Ok(status) => Ended::Exited { code: status.code(), stdout: text(stdout), stderr: text(stderr) },
        Err(error) => Ended::NotStarted(error),
    }
}

/// Вывод удавшейся команды; `None` — не запустилась, отказала либо не уложилась в срок.
pub(crate) async fn capture(argv: &[&str], cwd: &Path, timeout: Option<Duration>) -> Option<String> {
    let argv: Vec<String> = argv.iter().map(|word| (*word).to_string()).collect();
    match run(Spawn { argv: &argv, cwd, env: None, stdin: "", timeout }).await {
        Ended::Exited { code: Some(0), stdout, .. } => Some(stdout),
        _ => None,
    }
}
