//! Вызов git внешним процессом — с теми же доводами, что у Node.

use std::ffi::OsStr;
use std::fmt;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

use anyhow::{Context, Result};

/// Отказ git: текст, как у `execFileSync`, и отдельно stderr.
#[derive(Debug)]
pub struct GitFailure {
    pub message: String,
    pub stderr: String,
}

impl fmt::Display for GitFailure {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(out, "{}", self.message)
    }
}

impl std::error::Error for GitFailure {}

/// stderr отказа git — либо текст ошибки целиком, если отказал не git.
pub(crate) fn stderr_of(error: &anyhow::Error) -> String {
    error.downcast_ref::<GitFailure>().map_or_else(|| error.to_string(), |failure| failure.stderr.clone())
}

/// Один вызов git.
#[derive(Default)]
pub(crate) struct Call<'a> {
    /// `-c core.quotePath=false`: пути не-ASCII без экранирования.
    pub plain_paths: bool,
    pub index_file: Option<&'a Path>,
    pub input: Option<&'a str>,
    /// Имя и почта автора по умолчанию — для коммитов, которые делает движок.
    pub identity: bool,
}

impl Call<'_> {
    pub fn run(&self, dir: &Path, args: &[&str]) -> Result<String> {
        let mut command = Command::new("git");
        command.arg("-C").arg(dir);
        if self.plain_paths {
            command.args(["-c", "core.quotePath=false"]);
        }
        command.args(args).stdout(Stdio::piped()).stderr(Stdio::piped());
        command.stdin(if self.input.is_some() { Stdio::piped() } else { Stdio::null() });
        if let Some(index) = self.index_file {
            command.env("GIT_INDEX_FILE", index);
        }
        if self.identity {
            for (name, value) in [("GIT_AUTHOR_NAME", "Burnex"), ("GIT_AUTHOR_EMAIL", "stepcast@localhost"), ("GIT_COMMITTER_NAME", "Burnex"), ("GIT_COMMITTER_EMAIL", "stepcast@localhost")] {
                if std::env::var_os(name).is_none() {
                    command.env(name, OsStr::new(value));
                }
            }
        }
        let mut child = command.spawn().context("git не запущен")?;
        if let (Some(input), Some(mut stdin)) = (self.input, child.stdin.take()) {
            let _ = stdin.write_all(input.as_bytes());
        }
        let output = child.wait_with_output().context("git не дождался")?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
            let shown: Vec<String> = ["-C".to_string(), dir.to_string_lossy().into_owned()].into_iter().chain(self.plain_paths.then(|| ["-c".to_string(), "core.quotePath=false".to_string()]).into_iter().flatten()).chain(args.iter().map(|arg| arg.to_string())).collect();
            return Err(GitFailure { message: format!("Command failed: git {}\n{stderr}", shown.join(" ")), stderr }.into());
        }
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    }
}

/// `git -C <dir> <args>` без добавок.
pub(crate) fn git(dir: &Path, args: &[&str]) -> Result<String> {
    Call::default().run(dir, args)
}

/// `git -C <dir> -c core.quotePath=false <args>`.
pub(crate) fn git_plain(dir: &Path, args: &[&str]) -> Result<String> {
    Call { plain_paths: true, ..Call::default() }.run(dir, args)
}
