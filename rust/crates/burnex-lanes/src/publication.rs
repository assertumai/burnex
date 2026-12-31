//! Публикация результата сведения в checkout с сохранением локальных слоёв
//! индекса и дерева, и публикация `--onto`: сдвиг ref'а ветки с проверкой
//! старого значения (`domain/lanes/publication.ts`).

use std::collections::HashSet;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::Result;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::events::{MergeEvent, MergeEvents};
use crate::git::{Call, stderr_of};
use crate::lockfile::with_backlog_lock;
use crate::util::{fault, text, uuid};
use crate::worktrees::{add_worktree, remove_worktree};

/// Подготовленный перенос локального слоя поверх коммита результата.
#[derive(Debug, Clone, PartialEq)]
pub struct PreparedPublication {
    pub base: String,
    pub target: String,
    /// Итоговый индекс после переноса staged-слоя на target.
    pub index_tree: String,
    /// Итоговое видимое дерево после переноса staged и unstaged слоёв.
    pub worktree_tree: String,
    pub changed_paths: Vec<String>,
    pub fingerprint: String,
    /// Исходное состояние — для повторной проверки и аварийного возврата.
    pub source_head: String,
    pub source_index_tree: String,
    pub source_worktree_tree: String,
}

impl PreparedPublication {
    /// Поля записи восстановления, в порядке Node.
    pub fn fields(&self) -> Map<String, Value> {
        let document = json!({
            "base": self.base,
            "target": self.target,
            "indexTree": self.index_tree,
            "worktreeTree": self.worktree_tree,
            "changedPaths": self.changed_paths,
            "fingerprint": self.fingerprint,
            "sourceHead": self.source_head,
            "sourceIndexTree": self.source_index_tree,
            "sourceWorktreeTree": self.source_worktree_tree,
        });
        document.as_object().cloned().unwrap_or_default()
    }
}

fn git(dir: &Path, args: &[&str]) -> Result<String> {
    Call { plain_paths: true, identity: true, ..Call::default() }.run(dir, args)
}

fn git_index(dir: &Path, index: &Path, args: &[&str]) -> Result<String> {
    Call { plain_paths: true, identity: true, index_file: Some(index), ..Call::default() }.run(dir, args)
}

fn oid(dir: &Path, expression: &str) -> Result<String> {
    Ok(git(dir, &["rev-parse", expression])?.trim().to_string())
}

fn listed(output: &str) -> Vec<String> {
    output.split('\0').filter(|path| !path.is_empty()).map(str::to_string).collect()
}

fn paths_between(dir: &Path, from: &str, to: &str) -> Result<Vec<String>> {
    if from == to {
        return Ok(Vec::new());
    }
    Ok(listed(&git(dir, &["diff-tree", "-r", "--name-only", "--no-commit-id", "-z", from, to])?))
}

fn fingerprint(head: &str, index_tree: &str, worktree_tree: &str) -> String {
    let digest = Sha256::new().chain_update(head).chain_update("\0").chain_update(index_tree).chain_update("\0").chain_update(worktree_tree).finalize();
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn make_private_dir(dir: &Path) -> Result<()> {
    Ok(fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)?)
}

fn write_private(path: &Path, content: &str) -> Result<()> {
    Ok(OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(path)?.write_all(content.as_bytes())?)
}

struct Current {
    head: String,
    index_tree: String,
    worktree_tree: String,
    fingerprint: String,
}

/// Состояние checkout'а: HEAD, дерево индекса и дерево рабочей копии (снятое
/// отдельным индексным файлом, как якорь состояния).
fn capture_current(repo_dir: &Path, state_dir: &Path) -> Result<Current> {
    make_private_dir(state_dir)?;
    let head = oid(repo_dir, "HEAD")?;
    let index_tree = git(repo_dir, &["write-tree"])?.trim().to_string();
    let index = state_dir.join(format!("capture-{}.index", uuid()));
    let anchor = Call { plain_paths: true, index_file: Some(&index), ..Call::default() };
    let captured = anchor.run(repo_dir, &["add", "-A"]).and_then(|_| anchor.run(repo_dir, &["write-tree"]));
    let _ = fs::remove_file(&index);
    let worktree_tree = captured?.trim().to_string();
    let fingerprint = fingerprint(&head, &index_tree, &worktree_tree);
    Ok(Current { head, index_tree, worktree_tree, fingerprint })
}

/// Заменить объявленные живые пути их версиями из базового коммита.
fn without_paths(repo_dir: &Path, tree: &str, base: &str, exclude: &[String], state_dir: &Path) -> Result<String> {
    if exclude.is_empty() {
        return Ok(tree.to_string());
    }
    let index = state_dir.join(format!("exclude-{}.index", uuid()));
    let mut reset = vec!["reset", "-q", base, "--"];
    reset.extend(exclude.iter().map(String::as_str));
    let written = git_index(repo_dir, &index, &["read-tree", tree]).and_then(|_| git_index(repo_dir, &index, &reset)).and_then(|_| git_index(repo_dir, &index, &["write-tree"]));
    let _ = fs::remove_file(&index);
    Ok(written?.trim().to_string())
}

fn conflict_paths(dir: &Path) -> Result<Vec<String>> {
    Ok(listed(&git(dir, &["diff", "--name-only", "--diff-filter=U", "-z"])?))
}

pub struct PrepareOptions<'a> {
    pub repo_dir: &'a Path,
    pub base: &'a str,
    pub target: &'a str,
    pub state_dir: &'a Path,
    pub exclude: &'a [String],
}

/// Проверить в одноразовом worktree, что локальные staged/unstaged изменения
/// переносятся поверх результата. Исходный checkout не меняется.
pub fn prepare_publication(options: &PrepareOptions) -> Result<PreparedPublication> {
    let PrepareOptions { repo_dir, base, target, state_dir, exclude } = *options;
    let source = capture_current(repo_dir, state_dir)?;
    if source.head != base {
        return Err(fault("Ветка сдвинулась после начала прогона").file(Some(&text(repo_dir))).hint(format!("Ожидался {base}, сейчас {}; результат сохранён в {target}", source.head)).into());
    }
    let staged_tree = without_paths(repo_dir, &source.index_tree, base, exclude, state_dir)?;
    let visible_tree = without_paths(repo_dir, &source.worktree_tree, base, exclude, state_dir)?;
    let staged_commit = git(repo_dir, &["commit-tree", &staged_tree, "-p", base, "-m", "burnex local staged overlay"])?.trim().to_string();
    let visible_commit = git(repo_dir, &["commit-tree", &visible_tree, "-p", &staged_commit, "-m", "burnex local unstaged overlay"])?.trim().to_string();
    let worktree = state_dir.join(format!("preflight-{}", uuid()));
    add_worktree(repo_dir, &worktree, target)?;

    let pick = |commit: &str, layer: &str| -> Result<()> {
        if git(&worktree, &["cherry-pick", "--quiet", commit]).is_ok() {
            return Ok(());
        }
        let conflicts = conflict_paths(&worktree)?;
        let shown = if conflicts.is_empty() { String::new() } else { format!(": {}", conflicts.join(", ")) };
        Err(fault(format!("Конфликт локальных {layer}-изменений с результатом{shown}")).file(Some(&text(repo_dir))).into())
    };
    let prepared = (|| -> Result<PreparedPublication> {
        if staged_tree != oid(repo_dir, &format!("{base}^{{tree}}"))? {
            pick(&staged_commit, "staged")?;
        }
        let index_tree = oid(&worktree, "HEAD^{tree}")?;
        if visible_tree != staged_tree {
            pick(&visible_commit, "unstaged")?;
        }
        let worktree_tree = oid(&worktree, "HEAD^{tree}")?;
        Ok(PreparedPublication {
            base: base.to_string(),
            target: target.to_string(),
            index_tree,
            changed_paths: paths_between(repo_dir, &source.worktree_tree, &worktree_tree)?,
            worktree_tree,
            fingerprint: source.fingerprint.clone(),
            source_head: source.head.clone(),
            source_index_tree: source.index_tree.clone(),
            source_worktree_tree: source.worktree_tree.clone(),
        })
    })();
    let removed = remove_worktree(repo_dir, &worktree, state_dir);
    let prepared = prepared?;
    removed?;
    Ok(prepared)
}

fn remove_any(path: &Path) {
    let _ = match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => fs::remove_dir_all(path),
        Ok(_) => fs::remove_file(path),
        Err(_) => Ok(()),
    };
}

/// Привести перечисленные пути рабочей копии к дереву `tree`.
fn materialize(repo_dir: &Path, tree: &str, paths: &[String], state_dir: &Path) -> Result<()> {
    if paths.is_empty() {
        return Ok(());
    }
    let present: HashSet<String> = listed(&git(repo_dir, &["ls-tree", "-r", "--name-only", "-z", tree])?).into_iter().collect();
    let index = state_dir.join(format!("materialize-{}.index", uuid()));
    let done = (|| -> Result<()> {
        git_index(repo_dir, &index, &["read-tree", tree])?;
        for path in paths.iter().filter(|path| !present.contains(*path)) {
            remove_any(&repo_dir.join(path));
        }
        let mut restore = vec!["checkout-index", "--force", "--"];
        restore.extend(paths.iter().filter(|path| present.contains(*path)).map(String::as_str));
        if restore.len() > 3 {
            git_index(repo_dir, &index, &restore)?;
        }
        Ok(())
    })();
    let _ = fs::remove_file(&index);
    done
}

/// Опубликовать уже проверенный результат, сохранив локальные слои индекса и дерева.
pub fn publish_prepared(repo_dir: &Path, prepared: &PreparedPublication, state_dir: &Path) -> Result<()> {
    let current = capture_current(repo_dir, state_dir)?;
    if current.fingerprint != prepared.fingerprint {
        return Err(fault("Рабочее дерево изменилось после проверки публикации")
            .file(Some(&text(repo_dir)))
            .hint(format!("Результат сохранён в коммите {}; повторите публикацию после завершения параллельных правок", prepared.target))
            .into());
    }
    let recovery = state_dir.join("publication-recovery.json");
    let mut document = Map::new();
    document.insert("repoDir".into(), json!(text(repo_dir)));
    document.extend(prepared.fields());
    write_private(&recovery, &format!("{}\n", serde_json::to_string_pretty(&Value::Object(document))?))?;
    let mut ref_updated = false;
    let published = (|| -> Result<()> {
        git(repo_dir, &["update-ref", "HEAD", &prepared.target, &prepared.base])?;
        ref_updated = true;
        git(repo_dir, &["read-tree", &prepared.index_tree])?;
        materialize(repo_dir, &prepared.worktree_tree, &prepared.changed_paths, state_dir)?;
        let _ = fs::remove_file(&recovery);
        Ok(())
    })();
    let Err(error) = published else { return Ok(()) };
    let rolled_back = (|| -> Result<()> {
        if ref_updated {
            git(repo_dir, &["update-ref", "HEAD", &prepared.source_head, &prepared.target])?;
        }
        git(repo_dir, &["read-tree", &prepared.source_index_tree])?;
        let paths = paths_between(repo_dir, &prepared.worktree_tree, &prepared.source_worktree_tree)?;
        materialize(repo_dir, &prepared.source_worktree_tree, &paths, state_dir)
    })();
    match rolled_back {
        Ok(()) => Err(error),
        Err(rollback) => Err(fault("Публикация прервалась, автоматический возврат не завершён")
            .file(Some(&text(&recovery)))
            .hint(format!("Данные восстановления сохранены; исходная ошибка: {}; ошибка возврата: {}", stderr_of(&error).trim(), stderr_of(&rollback).trim()))
            .into()),
    }
}

/// Обратить уже завершённую публикацию одного репозитория.
pub fn rollback_prepared(repo_dir: &Path, prepared: &PreparedPublication, state_dir: &Path) -> Result<()> {
    let current = capture_current(repo_dir, state_dir)?;
    if current.fingerprint != fingerprint(&prepared.target, &prepared.index_tree, &prepared.worktree_tree) {
        return Err(fault("Опубликованное дерево изменилось до составного возврата")
            .file(Some(&text(repo_dir)))
            .hint(format!("Ожидался коммит {}; данные восстановления оставлены на диске", prepared.target))
            .into());
    }
    git(repo_dir, &["update-ref", "HEAD", &prepared.source_head, &prepared.target])?;
    git(repo_dir, &["read-tree", &prepared.source_index_tree])?;
    let paths = paths_between(repo_dir, &prepared.worktree_tree, &prepared.source_worktree_tree)?;
    materialize(repo_dir, &prepared.source_worktree_tree, &paths, state_dir)
}

/// Рабочая копия, где выложена ветка, — `None`, если ни в одной не выложена.
pub fn find_branch_worktree(repo_dir: &Path, branch: &str) -> Result<Option<PathBuf>> {
    let listing = git(repo_dir, &["worktree", "list", "--porcelain"])?;
    let wanted = format!("branch refs/heads/{branch}");
    for record in listing.split("\n\n") {
        let lines: Vec<&str> = record.split('\n').collect();
        let Some(path) = lines.iter().find_map(|line| line.strip_prefix("worktree ")) else { continue };
        // Запись об удалённом каталоге ещё не вычищена: выкладывать некуда.
        if lines.contains(&wanted.as_str()) && Path::new(path).exists() {
            return Ok(Some(PathBuf::from(path)));
        }
    }
    Ok(None)
}

/// Пути копии, по которым она грязна вне `allow`: отслеживаемые и
/// неотслеживаемые изменения, игнорируемое не в счёт.
pub fn dirty_paths(copy: &Path, allow: &[String]) -> Result<Vec<String>> {
    let status = git(copy, &["status", "--porcelain", "-z", "--untracked-files=all"])?;
    let mut entries = status.split('\0');
    let mut dirty: Vec<String> = Vec::new();
    while let Some(entry) = entries.next() {
        if entry.is_empty() {
            continue;
        }
        let mut paths = vec![entry.chars().skip(3).collect::<String>()];
        // Переименование и копирование несут второй путь отдельной записью.
        if entry.chars().take(2).any(|sign| sign == 'R' || sign == 'C') {
            paths.extend(entries.next().map(str::to_string));
        }
        for path in paths {
            if !allow.contains(&path) && !dirty.contains(&path) {
                dirty.push(path);
            }
        }
    }
    dirty.sort_by(|left, right| left.encode_utf16().cmp(right.encode_utf16()));
    Ok(dirty)
}

/// Интервалы ожидания чистой копии; умолчания — договор.
#[derive(Debug, Clone, Copy)]
pub struct WaitOptions {
    /// Как часто копия опрашивается.
    pub poll_ms: u64,
    /// Как часто повторяется `merge.dirty_waiting`, пока грязь держится.
    pub repeat_ms: u64,
}

impl Default for WaitOptions {
    fn default() -> Self {
        Self { poll_ms: 5_000, repeat_ms: 10 * 60_000 }
    }
}

/// Дождаться, пока копия станет чистой вне `allow`. События: `dirty_waiting`
/// в начале и затем раз в `repeat_ms`, `dirty_resolved` — один раз при очистке.
pub fn wait_for_clean_copy(copy: &Path, allow: &[String], wait: WaitOptions, events: &mut MergeEvents) -> Result<()> {
    let mut started: Option<Instant> = None;
    let mut next_report = Duration::ZERO;
    loop {
        let dirty = dirty_paths(copy, allow)?;
        let waited = started.map(|started| started.elapsed());
        match (dirty.is_empty(), waited) {
            (true, None) => return Ok(()),
            (true, Some(waited)) => return events.emit(MergeEvent::DirtyResolved { waited_ms: waited.as_millis() as u64 }),
            (false, None) => {
                started = Some(Instant::now());
                next_report = Duration::from_millis(wait.repeat_ms);
                events.emit(MergeEvent::DirtyWaiting { paths: dirty, waited_ms: 0 })?;
            }
            (false, Some(waited)) if waited >= next_report => {
                next_report += Duration::from_millis(wait.repeat_ms);
                events.emit(MergeEvent::DirtyWaiting { paths: dirty, waited_ms: waited.as_millis() as u64 })?;
            }
            (false, Some(_)) => {}
        }
        std::thread::sleep(Duration::from_millis(wait.poll_ms));
    }
}

/// Исход публикации в ветку.
#[derive(Debug, Clone, PartialEq)]
pub enum OntoOutcome {
    Published,
    /// Ветка ушла из-под ожидаемого значения: ни ветка, ни копия не тронуты.
    BranchMoved { expected: String, actual: String },
}

pub struct PublishOnto<'a> {
    pub repo_dir: &'a Path,
    pub branch: &'a str,
    /// Вершина, которую ветка обязана иметь сейчас.
    pub expected: &'a str,
    /// Коммит дорожки, потомок `expected`.
    pub commit: &'a str,
    /// Копия, где выложена ветка.
    pub copy: Option<&'a Path>,
    /// Файлы очереди относительно корня копии: их грязь допустима, их байты не перезаписываются.
    pub queue_paths: &'a [String],
    /// Живой файл очереди: по нему берётся lock очереди.
    pub queue_file: &'a Path,
    pub state_dir: &'a Path,
    /// Запись восстановления: пишется до `update-ref`, стирается после.
    pub recovery_path: &'a Path,
    pub recovery: Map<String, Value>,
    pub wait: WaitOptions,
}

/// Опубликовать коммит дорожки в ветку: ждать чистой копии, затем под lock'ом
/// очереди повторить проверку чистоты и сдвинуть ref с проверкой старого
/// значения. `on_published` — отметка пункта в живой очереди, под тем же lock'ом.
pub fn publish_onto_branch(options: &PublishOnto, events: &mut MergeEvents, on_published: &dyn Fn() -> Result<()>) -> Result<OntoOutcome> {
    let PublishOnto { repo_dir, branch, expected, commit, copy, queue_paths, state_dir, .. } = *options;
    let reference = format!("refs/heads/{branch}");
    loop {
        if let Some(copy) = copy {
            wait_for_clean_copy(copy, queue_paths, options.wait, events)?;
        }
        let attempt = with_backlog_lock(options.queue_file, "merge-lanes", || {
            // Копию могли испачкать, пока шло ожидание lock'а очереди.
            if let Some(copy) = copy
                && !dirty_paths(copy, queue_paths)?.is_empty()
            {
                return Ok(None);
            }
            make_private_dir(state_dir)?;
            let mut recovery = options.recovery.clone();
            recovery.insert("branch".into(), json!(branch));
            recovery.insert("expected".into(), json!(expected));
            recovery.insert("commit".into(), json!(commit));
            if let Some(copy) = copy {
                recovery.insert("copy".into(), json!(text(copy)));
            }
            write_private(options.recovery_path, &format!("{}\n", serde_json::to_string_pretty(&Value::Object(recovery))?))?;
            if let Err(error) = git(repo_dir, &["update-ref", &reference, commit, expected]) {
                let actual = oid(repo_dir, &reference)?;
                if actual == expected {
                    return Err(error);
                }
                let _ = fs::remove_file(options.recovery_path);
                return Ok(Some(OntoOutcome::BranchMoved { expected: expected.to_string(), actual }));
            }
            if let Some(copy) = copy {
                git(copy, &["read-tree", commit])?;
                let changed: Vec<String> = paths_between(repo_dir, expected, commit)?.into_iter().filter(|path| !queue_paths.contains(path)).collect();
                materialize(copy, commit, &changed, state_dir)?;
            }
            on_published()?;
            let _ = fs::remove_file(options.recovery_path);
            Ok(Some(OntoOutcome::Published))
        })?;
        if let Some(outcome) = attempt {
            return Ok(outcome);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    /// Отказ после сдвига ветки: ветка, индекс и дерево возвращаются к состоянию до публикации.
    #[test]
    fn failure_after_the_branch_moved_is_rolled_back() {
        let base = tempfile::tempdir().unwrap();
        let (repo, state) = (base.path().join("repo"), base.path().join("state"));
        fs::create_dir_all(&repo).unwrap();
        make_private_dir(&state).unwrap();
        let run = |args: &[&str]| git(&repo, args).unwrap().trim().to_string();
        run(&["init", "-q", "-b", "main"]);
        for (name, value) in [("user.name", "test"), ("user.email", "test@example.com"), ("commit.gpgsign", "false"), ("core.hooksPath", ".git/hooks")] {
            run(&["config", name, value]);
        }
        let commit = |content: &str| {
            fs::write(repo.join("a.txt"), content).unwrap();
            run(&["add", "-A"]);
            run(&["commit", "-q", "-m", content]);
            run(&["rev-parse", "HEAD"])
        };
        let source = commit("было");
        let target = commit("стало");
        run(&["reset", "-q", "--hard", &source]);
        fs::write(repo.join("b.txt"), "своё").unwrap();
        run(&["add", "b.txt"]);
        let prepared = prepare_publication(&PrepareOptions { repo_dir: &repo, base: &source, target: &target, state_dir: &state, exclude: &[] }).unwrap();

        // Сдвиг ветки занимает индекс, поэтому следующий шаг публикации отказывает; обратный сдвиг его освобождает.
        let hook = repo.join(".git/hooks/reference-transaction");
        fs::create_dir_all(hook.parent().unwrap()).unwrap();
        fs::write(&hook, format!("#!/bin/sh\n[ \"$1\" = committed ] || exit 0\nif grep -q ' {target} '; then : > '{0}'; else rm -f '{0}'; fi\n", repo.join(".git/index.lock").display())).unwrap();
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();

        let error = publish_prepared(&repo, &prepared, &state).unwrap_err();
        assert!(stderr_of(&error).contains("index.lock"), "{}", stderr_of(&error));
        assert_eq!(run(&["rev-parse", "HEAD"]), source);
        assert_eq!(run(&["status", "--porcelain"]), "A  b.txt");
        assert_eq!(fs::read_to_string(repo.join("a.txt")).unwrap(), "было");
        assert_eq!(fs::read_to_string(repo.join("b.txt")).unwrap(), "своё");

        fs::remove_file(&hook).unwrap();
        publish_prepared(&repo, &prepared, &state).unwrap();
        assert_eq!(run(&["rev-parse", "HEAD"]), target);
        assert_eq!(fs::read_to_string(repo.join("a.txt")).unwrap(), "стало");
    }
}
