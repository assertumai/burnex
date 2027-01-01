//! Что ядро открывает пакету на самом компьютере: папки и программы.

use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use burnex_kernel::{Paths, Verdict};
use burnex_manifest::{FileAccess, FileMode};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;
use wasmtime_wasi::{FsPerms, WasiCtxBuilder};

use crate::exec::Output;

/// Предел каждого потока вывода программы.
const MAX_OUTPUT: u64 = 16 * 1024 * 1024;
/// Окружение программы. Остальное — секреты шага и настройки прогона — ей не достаётся.
const PROGRAM_ENV: [&str; 9] = ["PATH", "HOME", "USER", "LOGNAME", "SHELL", "LANG", "LC_ALL", "TMPDIR", "SSH_AUTH_SOCK"];

/// Открыть пакету папку под тем именем, которым её называет манифест. Выйти из неё по
/// символической ссылке или через `..` WASI не даёт.
pub(crate) fn open_folder(builder: &mut WasiCtxBuilder, paths: &Paths, access: &FileAccess) -> Result<(), (Verdict, String)> {
    let failed = |reason: String| (Verdict::Failed, reason);
    let folder = if let Some(rest) = access.path.strip_prefix("~/") {
        PathBuf::from(std::env::var_os("HOME").ok_or_else(|| failed("не задан HOME".to_string()))?).join(rest)
    } else if let Some(rest) = access.path.strip_prefix("./") {
        paths.project.as_ref().ok_or_else(|| failed("пакет вызван вне проекта".to_string()))?.join(rest)
    } else {
        PathBuf::from(&access.path)
    };
    let real = folder.canonicalize().map_err(|error| failed(format!("папка не открыта: {error}")))?;
    if covers_kernel(&real, &paths.home) {
        return Err((Verdict::Denied, "в папке лежит состояние самого Burnex: согласия, подключения и пакеты".to_string()));
    }
    let rights = match access.mode {
        FileMode::Read => FsPerms::ReadOnly,
        FileMode::Write => FsPerms::ReadWrite,
    };
    builder.preopened_dir(&real, &access.path, rights).map(drop).map_err(|error| failed(format!("папка не открыта: {error}")))
}

/// Папка внутри домашнего каталога Burnex либо содержит его. Сверяются сами каталоги, а не
/// пути: один каталог бывает виден под несколькими именами.
fn covers_kernel(folder: &Path, kernel: &Path) -> bool {
    let identity = |path: &Path| std::fs::metadata(path).ok().map(|meta| (meta.dev(), meta.ino()));
    let Ok(kernel) = kernel.canonicalize() else { return false };
    let within = |inner: &Path, outer: &Path| identity(outer).is_some_and(|outer| inner.ancestors().any(|dir| identity(dir) == Some(outer)));
    // Второй вход ко всем томам macOS в предках домашнего каталога не числится.
    within(folder, &kernel) || within(&kernel, folder) || Path::new("/System/Volumes").starts_with(folder) || folder == Path::new("/System/Volumes/Data")
}

/// Программа по имени из `PATH` самого Burnex: пакет на выбор файла не влияет.
pub fn find_program(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path).filter(|dir| dir.is_absolute()).map(|dir| dir.join(name)).find(|file| std::fs::metadata(file).is_ok_and(|meta| meta.is_file() && meta.mode() & 0o111 != 0))
}

/// Снимает программу вместе с её потомками, если вызов пакета оборвали.
struct Group(Option<i32>);

impl Drop for Group {
    fn drop(&mut self) {
        if let Some(group) = self.0 {
            unsafe { libc::killpg(group, libc::SIGKILL) };
        }
    }
}

async fn read_bounded(pipe: Option<impl AsyncRead + Unpin>) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    let Some(pipe) = pipe else { return Ok(bytes) };
    pipe.take(MAX_OUTPUT + 1).read_to_end(&mut bytes).await.map_err(|error| error.to_string())?;
    if bytes.len() as u64 > MAX_OUTPUT { Err(format!("вывод программы больше {} МБ", MAX_OUTPUT / 1024 / 1024)) } else { Ok(bytes) }
}

/// Запустить программу и дождаться конца. Срок ставит вызов пакета: оборванный снимает и её.
pub(crate) async fn run_program(name: &str, args: &[String], stdin: &[u8], cwd: &Path) -> Result<Output, String> {
    let file = find_program(name).ok_or_else(|| format!("программа {name} не найдена в PATH"))?;
    let env = PROGRAM_ENV.iter().filter_map(|name| Some((name, std::env::var_os(name)?)));
    let mut child = Command::new(file).args(args).env_clear().envs(env).current_dir(cwd).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).process_group(0).spawn().map_err(|error| format!("программа {name} не запущена: {error}"))?;
    let mut group = Group(child.id().map(|id| id as i32));
    let (input, stdout, stderr) = (child.stdin.take(), child.stdout.take(), child.stderr.take());
    let feed = async {
        // Программа вправе не читать вход: закрытый поток — не ошибка.
        if let Some(mut pipe) = input {
            let _ = pipe.write_all(stdin).await;
        }
        Ok(())
    };
    let ((), stdout, stderr) = tokio::try_join!(feed, read_bounded(stdout), read_bounded(stderr))?;
    let status = child.wait().await.map_err(|error| error.to_string())?;
    group.0 = None;
    Ok(Output { code: status.code(), stdout, stderr })
}
