//! Снятие прогонов из истории (`DELETE /api/run`, `DELETE /api/runs`): каталог
//! прогона, его рабочие деревья git, ярлык `latest`, запись проекта в указателе
//! и судьба записи хранилища расхода. Перенос `src/parts/pipeline/run/cleanup.ts`
//! (`removeRun`, `removeRunWithStats`, `removeRuns`) и `run/worktrees.ts`.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use burnex_document::paths::{dirname, join, relative, resolve};
use indexmap::IndexMap;
use serde_json::{Map, Value, json};

use crate::ledger::{ensure_usage_record, remove_usage_records};
use crate::reader::{Paths, is_run_alive, list_projects, list_runs, read_manifest_soft, read_status_soft};
use crate::select::dir_size;
use crate::store::read_usage_store;

/// Что остаётся в каталоге прогона, когда снять его целиком нельзя: всё прочее уходит.
const REMOVED_PARTS: [&str; 9] = ["pipeline.lock.yml", "events.ndjson", "merge-events.jsonl", "artifacts", "jobs", "workspace", "anchors", "engine", "decisions"];

fn failure(error: impl std::fmt::Display) -> String {
    error.to_string()
}

fn inside(path: &str, dir: &str) -> bool {
    path == dir || path.starts_with(&format!("{dir}/"))
}

fn text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// Каталоги, которые снятие прогона обязано оставить: путь → перенявший их прогон.
/// Владелец — последний перенявший из тех, что ещё есть на диске.
fn adopted_directories(runs_root: &Path, key: &str, run_id: &str) -> IndexMap<String, String> {
    let mut adoptions = Vec::new();
    for other in list_runs(runs_root, key) {
        let Some(status) = read_status_soft(&Paths::new(runs_root, key, &other)).data else { continue };
        for workspace in status.jobs.into_iter().filter_map(|job| job.workspace) {
            if let Some(from) = workspace.adopted_from {
                adoptions.push((other.clone(), workspace.path, from));
            }
        }
    }
    let mut preserved = IndexMap::new();
    for (owner, path, _) in &adoptions {
        // Свой каталог прогон снимает сам; перехваченный следующим звеном цепочки ему уже не принадлежит.
        if owner == run_id || adoptions.iter().any(|(_, _, from)| from == owner) || !Path::new(path).exists() {
            continue;
        }
        preserved.entry(path.clone()).or_insert_with(|| owner.clone());
    }
    preserved
}

fn is_preserved(path: &str, preserved: &IndexMap<String, String>) -> bool {
    preserved.keys().any(|kept| inside(path, kept))
}

/// `rmSync(path, { recursive: true, force: true })`: отсутствующий путь — не отказ.
fn remove_all(path: &Path) -> Result<(), String> {
    match fs::symlink_metadata(path) {
        Err(_) => Ok(()),
        Ok(meta) if meta.is_dir() => fs::remove_dir_all(path).map_err(failure),
        Ok(_) => fs::remove_file(path).map_err(failure),
    }
}

/// Снять содержимое каталога, кроме перенятых путей и дороги к ним.
fn remove_contents_except(dir: &Path, preserved: &IndexMap<String, String>) -> Result<(), String> {
    let Ok(entries) = fs::read_dir(dir) else { return Ok(()) };
    for entry in entries.flatten() {
        let full = entry.path();
        let name = text(&full);
        if is_preserved(&name, preserved) {
            continue;
        }
        if entry.file_type().is_ok_and(|kind| kind.is_dir()) && preserved.keys().any(|kept| kept.starts_with(&format!("{name}/"))) {
            remove_contents_except(&full, preserved)?;
            continue;
        }
        remove_all(&full)?;
    }
    Ok(())
}

fn git(repo_dir: &str, args: &[&str]) -> Option<String> {
    let out = Command::new("git").args(["-C", repo_dir, "-c", "core.quotePath=false"]).args(args).stdin(Stdio::null()).output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Путь с разрешёнными ссылками — по ближайшему существующему предку.
fn canonical_path(path: &str) -> PathBuf {
    let absolute = PathBuf::from(resolve(&std::env::current_dir().map(|dir| text(&dir)).unwrap_or_else(|_| "/".to_string()), path));
    let mut tail = Vec::new();
    let mut head = absolute.clone();
    loop {
        if let Ok(real) = head.canonicalize() {
            return tail.iter().rev().fold(real, |path, part| path.join(part));
        }
        let (Some(parent), Some(name)) = (head.parent().map(Path::to_path_buf), head.file_name().map(|name| name.to_os_string())) else { return absolute };
        tail.push(name);
        head = parent;
    }
}

/// Снять рабочее дерево git вместе с его учётной записью. Отказ — причина, по которой запись могла остаться.
fn remove_worktree(repo_dir: &str, path: &str, run_dir: &str) -> Result<(), String> {
    let base = std::env::current_dir().map(|dir| text(&dir)).unwrap_or_else(|_| "/".to_string());
    let from_run = relative(&resolve(&base, run_dir), &resolve(&base, path));
    if from_run.is_empty() || from_run.starts_with("..") {
        return Err(format!("Путь рабочего дерева лежит вне директории прогона: {path}"));
    }
    if git(repo_dir, &["worktree", "remove", "--force", path]).is_some() {
        return Ok(());
    }
    // Резервный путь: каталог снимается средствами файловой системы, запись — вручную.
    remove_all(Path::new(path))?;
    let Some(common) = git(repo_dir, &["rev-parse", "--git-common-dir"]) else {
        return Err(format!("репозиторий {repo_dir} не отвечает, запись могла остаться"));
    };
    let records = PathBuf::from(join(&[&resolve(&resolve(&base, repo_dir), common.trim()), "worktrees"]));
    let wanted = canonical_path(path);
    for entry in fs::read_dir(records).into_iter().flatten().flatten() {
        let Ok(gitdir) = fs::read_to_string(entry.path().join("gitdir")) else { continue };
        // `gitdir` записи указывает на файл `.git` самого рабочего дерева.
        if canonical_path(&dirname(gitdir.trim())) == wanted {
            remove_all(&entry.path())?;
            break;
        }
    }
    Ok(())
}

/// Рабочие деревья, заведённые прогоном: репозиторий, путь и каталог прогона, где дерево лежит.
/// Части идут раньше корня, по записи на путь.
fn run_worktrees(paths: &Paths) -> Vec<(String, String, String)> {
    let project_root = read_manifest_soft(paths).data.map(|manifest| manifest.project_root);
    let jobs = read_status_soft(paths).data.map(|status| status.jobs).unwrap_or_default();
    let own = text(&paths.dir);
    let mut by_path: IndexMap<String, (String, String)> = IndexMap::new();
    for workspace in jobs.into_iter().filter_map(|job| job.workspace).filter(|workspace| workspace.mode == "worktree") {
        // Перенятый каталог лежит в директории прогона, который его завёл.
        let run_dir = match workspace.adopted_from {
            None => own.clone(),
            Some(_) => list_runs(&paths.runs_root, &paths.key).into_iter().map(|run| text(&Paths::new(&paths.runs_root, &paths.key, &run).dir)).find(|dir| inside(&workspace.path, dir)).unwrap_or_else(|| own.clone()),
        };
        for part in workspace.nested.iter().flatten().rev() {
            by_path.insert(join(&[&workspace.path, &part.dir]), (part.repo.clone(), run_dir.clone()));
        }
        if let Some(root) = &project_root {
            by_path.insert(workspace.path.clone(), (root.clone(), run_dir.clone()));
        }
    }
    by_path.into_iter().map(|(path, (repo, run_dir))| (repo, path, run_dir)).collect()
}

/// Итог снятия одного прогона: неснятые записи деревьев и сохранённые каталоги.
pub struct Cleanup {
    pub unresolved: Vec<String>,
    pub preserved: IndexMap<String, String>,
}

impl Cleanup {
    /// Поля ответа: пустой перечень в ответ не попадает.
    fn describe(&self, body: &mut Map<String, Value>) {
        if !self.unresolved.is_empty() {
            body.insert("unresolvedWorktrees".to_string(), json!(self.unresolved));
        }
        if !self.preserved.is_empty() {
            let kept: Vec<Value> = self.preserved.iter().map(|(path, adopted_by)| json!({ "path": path, "adoptedBy": adopted_by })).collect();
            body.insert("preservedWorkspaces".to_string(), Value::Array(kept));
        }
    }
}

/// Ярлык `latest` после удаления: на новейший оставшийся прогон либо никуда.
fn repoint_latest(runs_root: &Path, key: &str) {
    let link = runs_root.join(key).join("latest");
    if fs::symlink_metadata(&link).is_ok() && fs::remove_file(&link).is_err() {
        return;
    }
    if let Some(newest) = list_runs(runs_root, key).first() {
        let _ = std::os::unix::fs::symlink(newest, &link);
    }
}

/// Запись проекта в указателе: без прогонов она называет пустой каталог.
fn drop_project_entry(runs_root: &Path, key: &str) -> Result<(), String> {
    let index_path = runs_root.join("projects.json");
    let Ok(raw) = fs::read_to_string(&index_path) else { return Ok(()) };
    // Повреждённый указатель перепишет первый же прогон.
    let Ok(Value::Object(mut index)) = serde_json::from_str::<Value>(&raw) else { return Ok(()) };
    if index.shift_remove(key).is_none() {
        return Ok(());
    }
    let document = serde_json::to_string_pretty(&Value::Object(index)).map_err(failure)?;
    fs::write(&index_path, format!("{document}\n")).map_err(failure)?;
    remove_all(&runs_root.join(key))
}

/// Уборка при старте сервера (`createUiServer`): дописать в хранилище расхода прогоны, которых в нём нет,
/// и вычеркнуть проекты, чьего каталога больше нет, — с их прогонами и расходом. Возвращает пути вычеркнутых.
pub fn tidy_runs_root(runs_root: &Path) -> Result<Vec<String>, String> {
    let projects = list_projects(runs_root);
    // Хранилище выводится из прогонов: отказ записи (корень только для чтения) старту не мешает.
    if let Ok(present) = present_addresses(runs_root) {
        let runs = projects.iter().flat_map(|(key, _)| list_runs(runs_root, key).into_iter().map(move |run| (key, run)));
        let _ = runs.filter(|(key, run)| !present.contains(&format!("{key}/{run}"))).try_for_each(|(key, run)| ensure_usage_record(runs_root, key, &run).map(drop));
    }
    let orphans: Vec<(String, String)> = projects.into_iter().filter_map(|(key, path)| Some((key, path.filter(|path| !Path::new(path).exists())?))).collect();
    if orphans.is_empty() {
        return Ok(Vec::new());
    }
    let addresses: Vec<String> = present_addresses(runs_root)?.into_iter().filter(|address| orphans.iter().any(|(key, _)| address.split_once('/').is_some_and(|(owner, _)| owner == key))).collect();
    remove_usage_records(runs_root, &addresses)?;
    orphans.iter().try_for_each(|(key, _)| drop_project_entry(runs_root, key))?;
    Ok(orphans.into_iter().map(|(_, path)| path).collect())
}

/// Снять прогон целиком — из истории, а не только его содержимое.
pub fn remove_run(runs_root: &Path, key: &str, run_id: &str) -> Result<Cleanup, String> {
    let paths = Paths::new(runs_root, key, run_id);
    let preserved = adopted_directories(runs_root, key, run_id);
    let mut unresolved = Vec::new();
    for (repo, path, run_dir) in run_worktrees(&paths) {
        // Каталог перенят более поздним прогоном: он в этом дереве и работает.
        if is_preserved(&path, &preserved) {
            continue;
        }
        if let Err(reason) = remove_worktree(&repo, &path, &run_dir) {
            unresolved.push(format!("{path}: {reason}"));
        }
    }
    let own = text(&paths.dir);
    if preserved.keys().any(|path| inside(path, &own)) {
        // Перенятый каталог остаётся, а с ним и каталог прогона: прогон обязан пережить
        // удаление читаемым, поэтому снимается содержимое, а минимум журнала остаётся.
        for name in REMOVED_PARTS {
            let target = paths.dir.join(name);
            if name == "workspace" { remove_contents_except(&target, &preserved)? } else { remove_all(&target)? }
        }
    } else {
        remove_all(&paths.dir)?;
    }
    repoint_latest(runs_root, key);
    if list_runs(runs_root, key).is_empty() {
        drop_project_entry(runs_root, key)?;
    }
    Ok(Cleanup { unresolved, preserved })
}

/// Что сделать с записью расхода при снятии файлов прогона.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stats {
    /// Убедиться, что запись в хранилище есть, и не снимать её.
    Keep,
    /// Снять запись после того, как файлы сняты целиком.
    Drop,
}

/// Адреса, у которых в хранилище есть запись.
fn present_addresses(runs_root: &Path) -> Result<Vec<String>, String> {
    Ok(read_usage_store(runs_root)?.into_keys().collect())
}

/// Запись прогона заводится до того, как уйдёт его каталог; снятию она не нужна.
fn stats_before_removal(runs_root: &Path, key: &str, run_id: &str, stats: Stats, present: &mut Vec<String>) -> Result<(), String> {
    if stats == Stats::Keep && ensure_usage_record(runs_root, key, run_id)? {
        present.push(format!("{key}/{run_id}"));
    }
    Ok(())
}

/// Что стало с записью: `missing` — у прогона её не было и не появилось.
fn stats_outcome(address: &str, stats: Stats, files_gone: bool, present: &[String]) -> &'static str {
    match present.iter().any(|known| known == address) {
        false => "missing",
        true if stats == Stats::Drop && files_gone => "removed",
        true => "kept",
    }
}

/// Одиночное удаление (`DELETE /api/run`). `None` — прогон идёт: удалять нельзя.
pub fn remove_run_with_stats(runs_root: &Path, key: &str, run_id: &str, stats: Stats) -> Result<Option<Value>, String> {
    let paths = Paths::new(runs_root, key, run_id);
    if is_run_alive(&paths) {
        return Ok(None);
    }
    let address = format!("{key}/{run_id}");
    let mut present = present_addresses(runs_root)?;
    stats_before_removal(runs_root, key, run_id, stats, &mut present)?;
    let cleanup = remove_run(runs_root, key, run_id)?;
    let outcome = stats_outcome(&address, stats, !paths.dir.exists(), &present);
    if outcome == "removed" {
        remove_usage_records(runs_root, std::slice::from_ref(&address))?;
    }
    let mut body = Map::new();
    body.insert("removed".to_string(), json!(address));
    body.insert("stats".to_string(), json!(outcome));
    cleanup.describe(&mut body);
    Ok(Some(Value::Object(body)))
}

/// Групповое удаление (`DELETE /api/runs`): по исходу на адрес, отказ на одном не останавливает остальные.
pub fn remove_runs(runs_root: &Path, addresses: &[(String, String)], stats: Stats) -> Result<Value, String> {
    let mut outcomes = Vec::new();
    let mut freed: u64 = 0;
    let mut present = present_addresses(runs_root)?;
    let mut to_drop = Vec::new();
    for (key, run_id) in addresses {
        let address = format!("{key}/{run_id}");
        let paths = Paths::new(runs_root, key, run_id);
        if !paths.dir.exists() {
            outcomes.push(json!({ "address": address, "outcome": "skipped_missing" }));
            continue;
        }
        if is_run_alive(&paths) {
            outcomes.push(json!({ "address": address, "outcome": "skipped_alive" }));
            continue;
        }
        let size = dir_size(&paths.dir);
        let removed = stats_before_removal(runs_root, key, run_id, stats, &mut present).and_then(|()| remove_run(runs_root, key, run_id));
        match removed {
            Ok(cleanup) => {
                let outcome = stats_outcome(&address, stats, !paths.dir.exists(), &present);
                if outcome == "removed" {
                    to_drop.push(address.clone());
                }
                freed += size;
                let mut body = Map::new();
                body.insert("address".to_string(), json!(address));
                body.insert("outcome".to_string(), json!("removed"));
                body.insert("sizeBytes".to_string(), json!(size));
                body.insert("stats".to_string(), json!(outcome));
                cleanup.describe(&mut body);
                outcomes.push(Value::Object(body));
            }
            Err(reason) => outcomes.push(json!({ "address": address, "outcome": "failed", "reason": reason })),
        }
    }
    // Одна транзакция на группу — после того, как файлы сняты.
    remove_usage_records(runs_root, &to_drop)?;
    Ok(json!({ "outcomes": outcomes, "freedBytes": freed }))
}
