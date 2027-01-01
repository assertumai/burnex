//! Операции над деревом запуска, нужные сведению: проверка чистоты, коммит до
//! наложения и откат к нему, коммит наложенной дорожки (`domain/lanes/tree.ts`).
//! У составного дерева (`project.nested_repos`) состояние каждой части снимается отдельно:
//! `git status` корня в неё не заглядывает.

use std::collections::HashSet;
use std::fs;
use std::path::Path;

use anyhow::Result;

use crate::git::git;
use crate::util::{fault, length, real, relative, resolve, text, trim};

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

/// Объявленный каталог обязан быть рабочим деревом собственного репозитория: у подкаталога
/// корневого `status` был бы состоянием корня под чужим именем.
fn assert_own_worktree(dir: &Path, declared: &str) -> Result<()> {
    let full = resolve(dir, declared);
    let refuse = |message: String, hint: &str| Err(fault(message).file(Some(&text(dir))).hint(hint).into());
    let Ok(meta) = fs::metadata(&full) else {
        return refuse(format!("Объявленный вложенный репозиторий не существует: {declared}"), "Проверьте путь в project.nested_repos — опечатку или несклонированный подмодуль");
    };
    if !meta.is_dir() || !is_worktree(&full) {
        return refuse(format!("Объявленный вложенный репозиторий не является рабочим деревом git: {declared}"), "project.nested_repos называет каталог, который сам является отдельным git-репозиторием");
    }
    let toplevel = git(&full, &["rev-parse", "--show-toplevel"])?.trim().to_string();
    if real(Path::new(&toplevel)) != real(&full) {
        return refuse(format!("Объявленный вложенный репозиторий {declared} принадлежит репозиторию {toplevel}, а не собственному"), "project.nested_repos называет каталог собственного репозитория, а не подкаталог корневого");
    }
    Ok(())
}

pub fn is_worktree(dir: &Path) -> bool {
    git(dir, &["rev-parse", "--is-inside-work-tree"]).is_ok_and(|answer| answer.trim() == "true")
}

/// Репозиторий, которому принадлежит путь дерева, и путь внутри него. Выигрывает самый
/// длинный объявленный каталог; сам этот каталог — запись gitlink, и она принадлежит корню.
fn route<'a>(nested: &'a [String], path: &str) -> (Option<&'a str>, String) {
    let mut by_length: Vec<&String> = nested.iter().collect();
    by_length.sort_by_key(|declared| std::cmp::Reverse(length(declared)));
    for declared in by_length {
        if path == declared {
            break;
        }
        if let Some(rest) = path.strip_prefix(declared.as_str()).and_then(|rest| rest.strip_prefix('/')) {
            return (Some(declared), rest.to_string());
        }
    }
    (None, path.to_string())
}

/// Объявленный каталог, в чьём рабочем дереве лежит путь; `None` — путь принадлежит корню.
pub fn nested_repo_of<'a>(dir: &Path, nested: &'a [String], path: &Path) -> Option<&'a str> {
    route(nested, &relative(dir, &resolve(dir, path))).0
}

/// Дерево запуска и каждый объявленный вложенный репозиторий обязаны быть без
/// незакоммиченных и неотслеживаемых изменений. Исключение — пути `allow`: учётные файлы
/// петли; каждый прощается только тому дереву, где лежит.
pub fn assert_clean_tree(dir: &Path, allow: &[&Path], nested: &[String]) -> Result<()> {
    let Ok(status) = git(dir, &["status", "--porcelain"]) else {
        return Err(fault(format!("Дерево запуска не является репозиторием git: {}", dir.display()))
            .file(Some(&text(dir)))
            .hint("Сведение дорожек опирается на git — откатывать красную проверку больше нечем")
            .into());
    };
    nested.iter().try_for_each(|declared| assert_own_worktree(dir, declared))?;
    let allowed: HashSet<(Option<&str>, String)> = allow.iter().map(|path| route(nested, &relative(dir, &resolve(dir, path)))).collect();
    let is_dirty = |status: &str, repo: Option<&str>| status.split('\n').filter(|line| !trim(line).is_empty()).any(|line| porcelain_paths(line).into_iter().any(|path| !allowed.contains(&(repo, path))));
    let mut dirty: Vec<&str> = Vec::new();
    if is_dirty(&status, None) {
        dirty.push("корень");
    }
    for declared in nested {
        let Ok(status) = git(&resolve(dir, declared), &["status", "--porcelain"]) else {
            return Err(fault(format!("Состояние объявленного вложенного репозитория {declared} не снять"))
                .file(Some(&text(dir)))
                .hint("git отказал на status в этом каталоге — проверьте репозиторий вручную")
                .into());
        };
        if is_dirty(&status, Some(declared)) {
            dirty.push(declared);
        }
    }
    if dirty.is_empty() {
        return Ok(());
    }
    // Без объявленного состава дерево одно, и называть его незачем.
    let detail = if nested.is_empty() { "есть незакоммиченные либо неотслеживаемые изменения".to_string() } else { format!("незакоммиченные либо неотслеживаемые изменения есть в: {}", dirty.join(", ")) };
    Err(fault(format!("Дерево запуска не чисто: {detail}")).file(Some(&text(dir))).hint("Закоммитьте или отложите правки и повторите — откат красной проверки стирает их безвозвратно").into())
}

/// Ведёт ли дерево каталог записью gitlink.
pub fn tracks_gitlink(dir: &Path, declared: &str) -> bool {
    git(dir, &["ls-files", "--stage", "--", declared]).is_ok_and(|listing| listing.split('\n').any(|line| line.starts_with("160000 ")))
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
