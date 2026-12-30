//! Операции над деревом запуска, нужные сведению: проверка чистоты, коммит до
//! наложения и откат к нему, коммит наложенной дорожки (`domain/lanes/tree.ts`).
//! Составные деревья (`project.nested_repos`) этот перенос не ведёт.

use std::collections::HashSet;
use std::fs;
use std::path::Path;

use anyhow::Result;

use crate::git::git;
use crate::util::{fault, relative, resolve, text};

/// Вернуть названные пути одноразового интеграционного дерева к его HEAD.
pub fn restore_paths_to_head(dir: &Path, paths: &[String]) -> Result<()> {
    for path in paths {
        let restored = git(dir, &["cat-file", "-e", &format!("HEAD:{path}")]).and_then(|_| git(dir, &["restore", "--source=HEAD", "--staged", "--worktree", "--", path]));
        if restored.is_err() {
            git(dir, &["reset", "--quiet", "HEAD", "--", path])?;
            let target = dir.join(path);
            let _ = if target.is_dir() && !target.is_symlink() { fs::remove_dir_all(&target) } else { fs::remove_file(&target) };
        }
    }
    Ok(())
}

/// Пути одной строки `status --porcelain`: `XY путь` либо `XY старый -> новый`.
/// Путь в кавычках разбирается как строка JSON, а не разобравшийся остаётся как есть.
fn porcelain_paths(line: &str) -> Vec<String> {
    let rest: String = line.chars().skip(3).collect();
    rest.split(" -> ")
        .map(|part| match part.starts_with('"') {
            true => serde_json::from_str::<String>(part).unwrap_or_else(|_| part.to_string()),
            false => part.to_string(),
        })
        .collect()
}

/// Дерево запуска обязано быть репозиторием git без незакоммиченных и
/// неотслеживаемых изменений. Исключение — пути `allow`: учётные файлы петли.
pub fn assert_clean_tree(dir: &Path, allow: &[&Path]) -> Result<()> {
    let Ok(status) = git(dir, &["status", "--porcelain"]) else {
        return Err(fault(format!("Дерево запуска не является репозиторием git: {}", dir.display()))
            .file(Some(&text(dir)))
            .hint("Сведение дорожек опирается на git — откатывать красную проверку больше нечем")
            .into());
    };
    let allowed: HashSet<String> = allow.iter().map(|path| relative(dir, &resolve(dir, path))).collect();
    let dirty = status.split('\n').filter(|line| !line.trim().is_empty()).any(|line| porcelain_paths(line).iter().any(|path| !allowed.contains(path)));
    if dirty {
        return Err(fault("Дерево запуска не чисто: есть незакоммиченные либо неотслеживаемые изменения")
            .file(Some(&text(dir)))
            .hint("Закоммитьте или отложите правки и повторите — откат красной проверки стирает их безвозвратно")
            .into());
    }
    Ok(())
}

/// Коммит, на который дерево вернётся при откате красной проверки.
pub fn current_commit(dir: &Path) -> Result<String> {
    Ok(git(dir, &["rev-parse", "HEAD"])?.trim().to_string())
}

/// Откатить дерево к коммиту, записанному до наложения дорожки. Игнорируемые
/// пути не трогаются.
pub fn reset_to_commit(dir: &Path, sha: &str) -> Result<()> {
    git(dir, &["reset", "--hard", sha])?;
    git(dir, &["clean", "-fd"])?;
    Ok(())
}

/// Закоммитить наложенную дорожку — если есть что коммитить. Возвращает, был ли коммит.
pub fn commit_all(dir: &Path, message: &str) -> Result<bool> {
    git(dir, &["add", "-A"])?;
    if git(dir, &["diff", "--cached", "--name-only"])?.trim().is_empty() {
        return Ok(false);
    }
    git(dir, &["commit", "-m", message])?;
    Ok(true)
}

/// Сообщение последнего коммита — `None`, если коммитов ещё нет.
pub fn head_message(dir: &Path) -> Option<String> {
    git(dir, &["log", "-1", "--format=%s"]).ok().map(|subject| subject.trim().to_string())
}
