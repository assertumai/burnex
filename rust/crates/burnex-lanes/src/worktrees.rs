//! Заведение и адресное снятие рабочих деревьев git (`run/worktrees.ts`).

use std::fs;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};

use anyhow::Result;

use crate::git::git_plain;
use crate::util::{fault, relative, resolve};

/// Завести отделённое рабочее дерево из коммита или ссылки.
pub fn add_worktree(repo_dir: &Path, path: &Path, reference: &str) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::DirBuilder::new().recursive(true).mode(0o700).create(parent)?;
    }
    git_plain(repo_dir, &["worktree", "add", "--detach", "--quiet", &path.to_string_lossy(), reference])?;
    Ok(())
}

/// Путь с разрешёнными ссылками — по ближайшему существующему предку.
fn canonical_path(path: &Path) -> PathBuf {
    let absolute = resolve(&std::env::current_dir().unwrap_or_default(), path);
    let mut head = absolute.clone();
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    loop {
        if let Ok(real) = head.canonicalize() {
            return tail.iter().rev().fold(real, |joined, part| joined.join(part));
        }
        match (head.parent(), head.file_name()) {
            (Some(parent), Some(name)) => {
                tail.push(name.to_os_string());
                head = parent.to_path_buf();
            }
            _ => return absolute,
        }
    }
}

/// Учётная запись рабочего дерева в репозитории: `Ok(None)` — записи нет,
/// `Err` — репозиторий не ответил.
fn locate_record(repo_dir: &Path, path: &Path) -> Result<Option<PathBuf>> {
    let common = git_plain(repo_dir, &["rev-parse", "--git-common-dir"])?;
    let worktrees = resolve(repo_dir, common.trim()).join("worktrees");
    let Ok(entries) = fs::read_dir(&worktrees) else { return Ok(None) };
    let wanted = canonical_path(path);
    for entry in entries.flatten() {
        let Ok(gitdir) = fs::read_to_string(entry.path().join("gitdir")) else { continue };
        // `gitdir` записи указывает на файл `.git` самого рабочего дерева.
        if Path::new(gitdir.trim()).parent().is_some_and(|tree| canonical_path(tree) == wanted) {
            return Ok(Some(entry.path()));
        }
    }
    Ok(None)
}

/// Снять рабочее дерево адресно: и каталог, и учётную запись репозитория.
/// Путь вне директории прогона — отказ, а не снесённое чужое дерево.
pub fn remove_worktree(repo_dir: &Path, path: &Path, run_dir: &Path) -> Result<()> {
    let base = std::env::current_dir().unwrap_or_default();
    let inside = relative(&resolve(&base, run_dir), &resolve(&base, path));
    if inside.is_empty() || inside.starts_with("..") {
        return Err(fault(format!("Путь рабочего дерева лежит вне директории прогона: {}", path.display())).hint(format!("Директория прогона: {}", run_dir.display())).into());
    }
    if git_plain(repo_dir, &["worktree", "remove", "--force", &path.to_string_lossy()]).is_ok() {
        return Ok(());
    }
    let _ = fs::remove_dir_all(path);
    if let Ok(Some(record)) = locate_record(repo_dir, path) {
        let _ = fs::remove_dir_all(record);
    }
    Ok(())
}
