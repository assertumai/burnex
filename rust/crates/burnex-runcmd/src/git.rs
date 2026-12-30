//! Вызовы git и якорь состояния дерева в репозитории — то, что командам нужно
//! от `domain/anchor/git.ts`.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Отказ git: его stderr.
pub(crate) struct GitError(pub String);

fn invoke(dir: &Path, quote_path: bool, args: &[&str], index: Option<&Path>) -> Result<String, GitError> {
    let mut command = Command::new("git");
    command.arg("-C").arg(dir);
    if !quote_path {
        // Иначе git экранирует не-ASCII пути в выводе.
        command.args(["-c", "core.quotePath=false"]);
    }
    command.args(args).stdin(Stdio::null());
    if let Some(index) = index {
        command.env("GIT_INDEX_FILE", index);
    }
    let output = command.output().map_err(|error| GitError(error.to_string()))?;
    if !output.status.success() {
        return Err(GitError(String::from_utf8_lossy(&output.stderr).into_owned()));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// `git -C <dir> -c core.quotePath=false …`.
pub(crate) fn git(dir: &Path, args: &[&str]) -> Result<String, GitError> {
    invoke(dir, false, args, None)
}

/// `git -C <dir> …` без настройки вывода путей.
pub(crate) fn git_plain(dir: &Path, args: &[&str]) -> Result<String, GitError> {
    invoke(dir, true, args, None)
}

pub(crate) fn is_worktree(dir: &Path) -> bool {
    git(dir, &["rev-parse", "--is-inside-work-tree"]).is_ok_and(|answer| answer.trim() == "true")
}

/// Якорь git каталога: состояние снимается и возвращается через свой индекс,
/// индекс пользователя не трогается.
pub(crate) struct GitAnchorer {
    dir: PathBuf,
    index: PathBuf,
}

impl GitAnchorer {
    pub fn new(dir: &Path, state_dir: &Path, scope: &str) -> Self {
        Self { dir: dir.to_path_buf(), index: state_dir.join(format!("{scope}.index")) }
    }

    /// Снять состояние дерева: идентификатор объекта-дерева.
    pub fn capture(&self) -> Result<String, GitError> {
        invoke(&self.dir, false, &["add", "-A"], Some(&self.index))?;
        Ok(invoke(&self.dir, false, &["write-tree"], Some(&self.index))?.trim().to_string())
    }

    /// Привести дерево к снятому состоянию целиком.
    pub fn restore(&self, tree: &str) -> Result<(), GitError> {
        git(&self.dir, &["cat-file", "-e", &format!("{tree}^{{tree}}")])?;
        invoke(&self.dir, false, &["add", "-A"], Some(&self.index))?;
        invoke(&self.dir, false, &["read-tree", "-u", "--reset", tree], Some(&self.index))?;
        Ok(())
    }
}
