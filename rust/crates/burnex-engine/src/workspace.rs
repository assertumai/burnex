//! Каталог рабочего дерева в режимах `copy` и `worktree`: завести, засеять, снять.
//! Перенос `run/workspace.ts` и `run/worktrees.ts`; вложенные репозитории не поддержаны.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

use crate::anchor::{Anchor, Anchorer, Kind, git_in, is_git_worktree, walk_files};
use crate::make_dir;

/// Чем наполняется новый каталог дерева.
pub(crate) enum Seed<'a> {
    /// Состоянием проекта на момент запуска.
    None,
    /// Содержимым каталога другой работы.
    Copy(&'a Path),
    /// Состоянием, снятым якорем.
    Anchor(&'a Anchor),
}

/// Где лежит каталог дерева: свой у работы либо общий именованный.
pub(crate) fn tree_dir_path(run_dir: &Path, path: Option<&str>, shared: Option<&str>, job: &str) -> PathBuf {
    let base = path.map_or_else(|| run_dir.join("workspace"), PathBuf::from);
    match shared {
        Some(name) => base.join("trees").join(name),
        None => base.join("jobs").join(job),
    }
}

/// Файлы проекта, которые видит прогон: в git — отслеживаемые и новые не игнорируемые.
fn visible_files(root: &Path) -> Result<Vec<String>> {
    if is_git_worktree(root) {
        let listing = git_in(root, &["ls-files", "-z", "--cached", "--others", "--exclude-standard"], &[])?;
        return Ok(listing.split('\0').filter(|path| !path.is_empty()).map(str::to_string).collect());
    }
    Ok(walk_files(root))
}

fn copy_file(from: &Path, to: &Path) -> Result<()> {
    if let Some(parent) = to.parent() {
        make_dir(parent)?;
    }
    fs::copy(from, to).with_context(|| format!("не скопирован {}", from.display()))?;
    Ok(())
}

/// Перенести содержимое каталога целиком, кроме его `.git`; ссылки переносятся как есть.
fn transfer_content(from: &Path, to: &Path) -> Result<()> {
    fn visit(from: &Path, to: &Path, skipped: &Path) -> Result<()> {
        make_dir(to)?;
        for entry in fs::read_dir(from).with_context(|| format!("не прочитан {}", from.display()))? {
            let entry = entry?;
            let (source, target) = (entry.path(), to.join(entry.file_name()));
            if source == skipped {
                continue;
            }
            let kind = entry.file_type()?;
            if kind.is_dir() {
                visit(&source, &target, skipped)?;
            } else if kind.is_symlink() {
                if target.is_symlink() || target.exists() {
                    fs::remove_file(&target)?;
                }
                std::os::unix::fs::symlink(fs::read_link(&source)?, &target)?;
            } else {
                copy_file(&source, &target)?;
            }
        }
        Ok(())
    }
    visit(from, to, &from.join(".git"))
}

/// Перенести индекс git: у каталога-источника со своим `.git` — файлом, иначе — по HEAD.
fn transfer_index(from: &Path, to: &Path) -> Result<()> {
    let index = |dir: &Path| git_in(dir, &["rev-parse", "--path-format=absolute", "--git-path", "index"], &[]).map(|text| PathBuf::from(text.trim()));
    if from.join(".git").exists() {
        let source = index(from)?;
        if source.exists() {
            fs::copy(&source, index(to)?)?;
            return Ok(());
        }
    }
    git_in(to, &["read-tree", "HEAD"], &[]).map(drop)
}

fn head_of(dir: &Path) -> Option<String> {
    if !dir.join(".git").exists() {
        return None;
    }
    git_in(dir, &["rev-parse", "HEAD"], &[]).ok().map(|text| text.trim().to_string())
}

fn add_worktree(repo: &Path, path: &Path, reference: &str, no_checkout: bool) -> Result<()> {
    if let Some(parent) = path.parent() {
        make_dir(parent)?;
    }
    let path = path.to_string_lossy();
    let mut args = vec!["worktree", "add", "--detach", "--quiet"];
    if no_checkout {
        args.push("--no-checkout");
    }
    args.extend([path.as_ref(), reference]);
    git_in(repo, &args, &[]).map(drop)
}

/// Путь с раскрытыми ссылками у существующей части.
fn canonical(path: &Path) -> PathBuf {
    let mut tail = Vec::new();
    let mut head = path.to_path_buf();
    loop {
        if let Ok(real) = fs::canonicalize(&head) {
            return tail.iter().rev().fold(real, |path, part| path.join(part));
        }
        let Some(name) = head.file_name().map(|name| name.to_os_string()) else { return path.to_path_buf() };
        tail.push(name);
        if !head.pop() {
            return path.to_path_buf();
        }
    }
}

/// Снять рабочее дерево git вместе с записью о нём. `Err` — запись могла остаться.
fn remove_worktree(repo: &Path, path: &Path, run_dir: &Path) -> Result<std::result::Result<(), String>> {
    if !path.starts_with(run_dir) || path == run_dir {
        bail!("Путь рабочего дерева лежит вне директории прогона: {}", path.display());
    }
    if git_in(repo, &["worktree", "remove", "--force", &path.to_string_lossy()], &[]).is_ok() {
        return Ok(Ok(()));
    }
    if path.exists() {
        fs::remove_dir_all(path)?;
    }
    let Ok(common) = git_in(repo, &["rev-parse", "--git-common-dir"], &[]) else { return Ok(Err(format!("репозиторий {} не отвечает, запись могла остаться", repo.display()))) };
    let worktrees = repo.join(common.trim()).join("worktrees");
    let wanted = canonical(path);
    for entry in fs::read_dir(&worktrees).into_iter().flatten().flatten() {
        let Ok(gitdir) = fs::read_to_string(entry.path().join("gitdir")) else { continue };
        if Path::new(gitdir.trim()).parent().is_some_and(|dir| canonical(dir) == wanted) {
            fs::remove_dir_all(entry.path())?;
        }
    }
    Ok(Ok(()))
}

/// Снять каталог дерева. Возвращает, что снять не удалось.
pub(crate) fn discard_tree_dir(mode: &str, dir: &Path, cwd: &Path, run_dir: &Path) -> Result<Vec<String>> {
    match mode {
        "copy" => {
            if dir.exists() {
                fs::remove_dir_all(dir)?;
            }
            Ok(Vec::new())
        }
        "worktree" => Ok(remove_worktree(cwd, dir, run_dir)?.err().into_iter().collect()),
        _ => Ok(Vec::new()),
    }
}

/// Что нужно, чтобы завести каталог дерева.
pub(crate) struct OpenTree<'a> {
    pub mode: &'a str,
    pub dir: &'a Path,
    /// Каталог проекта, откуда запущен прогон.
    pub cwd: &'a Path,
    pub run_dir: &'a Path,
    pub seed: Seed<'a>,
    /// Коммит проекта на момент запуска.
    pub source_commit: Option<&'a str>,
    pub anchor_kind: Kind,
    pub anchors_dir: &'a Path,
    pub anchor_scope: &'a str,
}

/// Завести каталог дерева и наполнить его. При отказе начатое снимается.
pub(crate) fn open_tree_dir(options: &OpenTree) -> Result<()> {
    let OpenTree { mode, dir, cwd, run_dir, .. } = *options;
    if dir.exists() {
        let failures = discard_tree_dir(mode, dir, cwd, run_dir)?;
        if !failures.is_empty() {
            bail!("Прежний каталог дерева снять не удалось: {}", failures.join("; "));
        }
    }
    let prepared = (|| -> Result<()> {
        if mode == "worktree" {
            let from = match options.seed {
                Seed::Copy(from) => Some(from),
                _ => None,
            };
            let reference = from.and_then(head_of).or_else(|| options.source_commit.map(str::to_string)).unwrap_or_else(|| "HEAD".to_string());
            add_worktree(cwd, dir, &reference, from.is_some())?;
            if let Some(from) = from {
                transfer_content(from, dir)?;
                transfer_index(from, dir)?;
            }
        } else {
            make_dir(dir)?;
            match options.seed {
                Seed::Copy(from) => transfer_content(from, dir)?,
                _ => {
                    for relative in visible_files(cwd)? {
                        let source = cwd.join(&relative);
                        // Файл, названный индексом git, мог быть удалён из дерева.
                        if source.is_file() {
                            copy_file(&source, &dir.join(&relative))?;
                        }
                    }
                }
            }
        }
        if let Seed::Anchor(anchor) = options.seed {
            Anchorer::new(dir, options.anchors_dir, options.anchor_kind, options.anchor_scope, cwd)?.restore(anchor)?;
        }
        Ok(())
    })();
    if prepared.is_err() {
        let _ = discard_tree_dir(mode, dir, cwd, run_dir);
    }
    prepared
}
