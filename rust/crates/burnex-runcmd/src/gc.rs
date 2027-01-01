//! `burnex gc --older-than <срок>` — снять содержимое старых прогонов, оставив
//! `run.json`, `status.json` и `usage.json`. Перенос `commands/gc.ts` и уборки
//! из `run/cleanup.ts` (`cleanupRun`).
//!
//! Отчёт без ключей и цель `--stats` работают с хранилищем расхода (`usage.sqlite`).

use std::fs;
use std::path::{Path, PathBuf};

use burnex_base::units::{Amount, format_bytes, format_columns, parse_duration};
use burnex_document::paths::{relative, resolve};
use burnex_journal::clock::{iso, now_ms, parse_iso};
use burnex_journal::alive::is_run_alive;
use burnex_journal::{Run, RunPaths, UsageRecord, list_runs, project_key, read_manifest, read_status, short_run_id};
use burnex_lanes::lanes::status_word;
use burnex_views::ledger::{backfill_usage_store, open_usage_store, remove_usage_records};
use burnex_views::select::is_failure;
use indexmap::IndexMap;

use burnex_base::Fault;
use burnex_base::cli::Args;
use crate::git::git;
use crate::{Outcome, Output, Place};

/// Размер каталога в байтах; ссылки не считаются, отсутствующий путь — 0.
fn dir_size(path: &Path) -> u64 {
    let Ok(entries) = fs::read_dir(path) else { return 0 };
    let mut total = 0;
    for entry in entries.flatten() {
        let Ok(kind) = entry.file_type() else { continue };
        if kind.is_symlink() {
            continue;
        }
        if kind.is_dir() {
            total += dir_size(&entry.path());
        } else {
            total += fs::metadata(entry.path()).map_or(0, |meta| meta.len());
        }
    }
    total
}

struct Candidate {
    run_id: String,
    paths: RunPaths,
    /// Момент завершения, у незавершённого — запуска.
    ended_at: String,
    /// Возраст в мс; `None` — момент прогона не разбирается.
    age_ms: Option<i64>,
    size: u64,
}

/// Время каталога прогона — опора для возраста, когда журнал не читается.
fn dir_time(path: &Path, now: i64) -> String {
    let modified = fs::metadata(path).and_then(|meta| meta.modified()).ok().and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok());
    iso(modified.map_or(now, |since| (since.as_secs_f64() * 1000.0).round() as i64))
}

fn candidate(paths: RunPaths, run_id: &str, now: i64) -> Candidate {
    let moment = read_manifest(&paths).ok().map(|manifest| manifest.finished_at.unwrap_or(manifest.started_at)).unwrap_or_else(|| dir_time(&paths.dir, now));
    Candidate { run_id: run_id.to_string(), age_ms: parse_iso(&moment).map(|at| (now - at).max(0)), size: dir_size(&paths.dir), ended_at: moment, paths }
}

fn inside(path: &str, dir: &str) -> bool {
    path == dir || path.starts_with(&format!("{dir}/"))
}

/// Каталоги, которые уборка прогона обязана оставить: путь → перенявший их прогон.
/// Владелец — последний перенявший из тех, что ещё есть на диске.
fn adopted_directories(runs_root: &Path, key: &str, run_id: &str) -> IndexMap<String, String> {
    let mut adoptions = Vec::new();
    for other in list_runs(runs_root, key) {
        let Ok(status) = read_status(&RunPaths::new(runs_root, key, &other)) else { continue };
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

fn remove_all(path: &Path) -> std::io::Result<()> {
    match fs::symlink_metadata(path) {
        Err(_) => Ok(()),
        Ok(meta) if meta.is_dir() => fs::remove_dir_all(path),
        Ok(_) => fs::remove_file(path),
    }
}

/// Снять содержимое каталога, кроме перенятых путей и дороги к ним.
fn remove_contents_except(dir: &Path, preserved: &IndexMap<String, String>) -> std::io::Result<()> {
    let Ok(entries) = fs::read_dir(dir) else { return Ok(()) };
    for entry in entries.flatten() {
        let full = entry.path();
        let text = full.to_string_lossy().into_owned();
        if is_preserved(&text, preserved) {
            continue;
        }
        if entry.file_type().is_ok_and(|kind| kind.is_dir()) && preserved.keys().any(|kept| kept.starts_with(&format!("{text}/"))) {
            remove_contents_except(&full, preserved)?;
            continue;
        }
        remove_all(&full)?;
    }
    Ok(())
}

/// Путь с разрешёнными ссылками; несуществующий хвост остаётся как есть.
fn canonical_path(path: &str) -> PathBuf {
    let absolute = PathBuf::from(resolve("/", path));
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

/// Снять рабочее дерево git вместе с его учётной записью. Ошибка — запись могла остаться.
fn remove_worktree(repo_dir: &str, path: &str, run_dir: &str) -> Result<(), String> {
    let from_run = relative(run_dir, path);
    if from_run.is_empty() || from_run.starts_with("..") {
        return Err(format!("Путь рабочего дерева лежит вне директории прогона: {path}"));
    }
    if git(Path::new(repo_dir), &["worktree", "remove", "--force", path]).is_ok() {
        return Ok(());
    }
    // Резервный путь: каталог снимается средствами файловой системы, запись — вручную.
    remove_all(Path::new(path)).map_err(|error| error.to_string())?;
    let Ok(common) = git(Path::new(repo_dir), &["rev-parse", "--git-common-dir"]) else {
        return Err(format!("репозиторий {repo_dir} не отвечает, запись могла остаться"));
    };
    let records = PathBuf::from(resolve(&resolve(repo_dir, common.trim()), "worktrees"));
    let wanted = canonical_path(path);
    for entry in fs::read_dir(records).into_iter().flatten().flatten() {
        let Ok(gitdir) = fs::read_to_string(entry.path().join("gitdir")) else { continue };
        // `gitdir` записи указывает на файл `.git` самого рабочего дерева.
        if Path::new(gitdir.trim()).parent().is_some_and(|dir| canonical_path(&dir.to_string_lossy()) == wanted) {
            remove_all(&entry.path()).map_err(|error| error.to_string())?;
            break;
        }
    }
    Ok(())
}

/// Рабочие деревья, заведённые прогоном: части раньше корня, по записи на путь.
fn run_worktrees(paths: &RunPaths, runs_root: &Path, key: &str) -> Vec<(String, String, String)> {
    let project_root = read_manifest(paths).ok().map(|manifest| manifest.project_root);
    let jobs = read_status(paths).map(|status| status.jobs).unwrap_or_default();
    let own = paths.dir.to_string_lossy().into_owned();
    let mut by_path: IndexMap<String, (String, String)> = IndexMap::new();
    for workspace in jobs.into_iter().filter_map(|job| job.workspace).filter(|workspace| workspace.mode == "worktree") {
        // Перенятый каталог лежит в директории прогона, который его завёл.
        let run_dir = match workspace.adopted_from {
            None => own.clone(),
            Some(_) => list_runs(runs_root, key).into_iter().map(|run| RunPaths::new(runs_root, key, &run).dir.to_string_lossy().into_owned()).find(|dir| inside(&workspace.path, dir)).unwrap_or_else(|| own.clone()),
        };
        for part in workspace.nested.iter().flatten().rev() {
            by_path.insert(burnex_document::paths::join(&[&workspace.path, &part.dir]), (part.repo.clone(), run_dir.clone()));
        }
        if let Some(root) = &project_root {
            by_path.insert(workspace.path.clone(), (root.clone(), run_dir.clone()));
        }
    }
    by_path.into_iter().map(|(path, (repo, run_dir))| (repo, path, run_dir)).collect()
}

/// Итог уборки одного прогона: неснятые записи деревьев и сохранённые каталоги.
struct Cleanup {
    unresolved: Vec<String>,
    preserved: IndexMap<String, String>,
}

/// Удалить всё содержимое прогона, кроме минимума, переживающего уборку.
fn cleanup_run(paths: &RunPaths, runs_root: &Path, key: &str, run_id: &str) -> Outcome<Cleanup> {
    let preserved = adopted_directories(runs_root, key, run_id);
    let mut unresolved = Vec::new();
    for (repo, path, run_dir) in run_worktrees(paths, runs_root, key) {
        if is_preserved(&path, &preserved) {
            continue;
        }
        if let Err(reason) = remove_worktree(&repo, &path, &run_dir) {
            unresolved.push(format!("{path}: {reason}"));
        }
    }
    for name in ["pipeline.lock.yml", "events.ndjson", "merge-events.jsonl", "artifacts", "jobs", "workspace", "anchors", "engine", "decisions"] {
        let target = paths.dir.join(name);
        if name == "workspace" && !preserved.is_empty() {
            remove_contents_except(&target, &preserved)?;
        } else {
            remove_all(&target)?;
        }
    }
    Ok(Cleanup { unresolved, preserved })
}

const HINT_REMOVE_FILES: &str = "удаление файлов: burnex gc --older-than <длительность>, например 30d";
const HINT_REMOVE_STATS: &str = "снятие записей: burnex gc --stats --older-than <срок> | --stats --failed | --stats --project <ключ> (весь проект)";

fn corrupted_note(corrupted: usize) -> String {
    if corrupted > 0 { format!(", испорченных строк: {corrupted}") } else { String::new() }
}

/// Хранилище с дописанными прогонами диска.
fn usage_store(runs_root: &Path) -> Outcome<(Vec<UsageRecord>, usize)> {
    backfill_usage_store(runs_root).map_err(anyhow::Error::msg)?;
    let (records, corrupted) = open_usage_store(runs_root).map_err(anyhow::Error::msg)?;
    Ok((records.into_values().collect(), corrupted))
}

/// Цель «записи хранилища расхода»: файлов прогонов вызов не касается. Область — проект
/// каталога запуска либо названный `--project`; названный — сам признак отбора.
fn stats(args: &Args, place: &Place, output: &mut Output) -> Outcome<i32> {
    let (mut records, corrupted) = usage_store(&place.runs_root)?;
    let project = args.text("project").map_or_else(|| project_key(&place.project_root), str::to_string);
    let threshold = args.text("older-than").map(|text| parse_duration(Amount::Text(text), Some("--older-than"))).transpose()?;
    let failed = args.on("failed");
    records.retain(|record| record.project.key == project);

    if !failed && threshold.is_none() && args.text("project").is_none() {
        if records.is_empty() {
            output.out("записей хранилища расхода ещё нет, снимать нечего");
            return Ok(0);
        }
        let rows: Vec<Vec<String>> = records.iter().map(|record| vec![format!("  {project}/{}", short_run_id(&record.run_id)), moment_of(record).to_string(), status_word(record.status).to_string()]).collect();
        format_columns(&rows).into_iter().for_each(|line| output.out(line));
        output.out(format!("записей: {}{}", records.len(), corrupted_note(corrupted)));
        output.out(HINT_REMOVE_STATS);
        return Ok(0);
    }

    let now = now_ms();
    records.retain(|record| {
        let age = parse_iso(moment_of(record)).map(|at| (now - at).max(0) as f64);
        (!failed || is_failure(&record.status)) && threshold.is_none_or(|threshold| age.is_some_and(|age| age >= threshold))
    });
    if records.is_empty() {
        output.out("нет записей, подходящих под признак отбора");
        return Ok(0);
    }
    let addresses: Vec<String> = records.iter().map(|record| format!("{project}/{}", record.run_id)).collect();
    let removed = remove_usage_records(&place.runs_root, &addresses).map_err(anyhow::Error::msg)?;
    addresses.iter().for_each(|address| output.out(format!("снята запись: {address}")));
    output.out(format!("снято записей: {removed}"));
    Ok(0)
}

fn moment_of(record: &UsageRecord) -> &str {
    record.finished_at.as_deref().unwrap_or(&record.started_at)
}

/// Отчёт без ключей: что лежит на диске и в хранилище расхода.
fn report(candidates: &[Candidate], key: &str, place: &Place, output: &mut Output) -> Outcome<i32> {
    let (records, corrupted) = usage_store(&place.runs_root)?;
    let count = records.iter().filter(|record| record.project.key == key).count();
    if candidates.is_empty() && count == 0 {
        output.out("прогонов ещё не было, убирать нечего");
        return Ok(0);
    }
    if candidates.is_empty() {
        output.out("каталогов прогонов нет");
    } else {
        let rows: Vec<Vec<String>> = candidates.iter().map(|candidate| vec![format!("  {}", short_run_id(&candidate.run_id)), candidate.ended_at.clone(), format_bytes(candidate.size as f64)]).collect();
        format_columns(&rows).into_iter().for_each(|line| output.out(line));
        output.out(format!("итого: {}, прогонов {}", format_bytes(candidates.iter().map(|candidate| candidate.size).sum::<u64>() as f64), candidates.len()));
    }
    output.out(format!("записей хранилища расхода: {count}{}", corrupted_note(corrupted)));
    output.out(HINT_REMOVE_FILES);
    output.out(HINT_REMOVE_STATS);
    Ok(0)
}

pub(crate) fn run(args: &Args, place: &Place, output: &mut Output) -> Outcome<i32> {
    if args.on("stats") {
        return stats(args, place, output);
    }
    if args.on("failed") || args.text("project").is_some() {
        return Err(Fault::new("--failed и --project снимают записи хранилища расхода и действуют только вместе с --stats")
            .hint("За один вызов gc снимает либо файлы (--older-than), либо записи (--stats) — не то и другое сразу")
            .into());
    }
    let key = project_key(&place.project_root);
    let now = now_ms();
    let candidates: Vec<Candidate> = list_runs(&place.runs_root, &key).iter().map(|run_id| candidate(RunPaths::new(&place.runs_root, &key, run_id), run_id, now)).collect();
    let Some(older_than) = args.text("older-than") else { return report(&candidates, &key, place, output) };
    if candidates.is_empty() {
        output.out("прогонов ещё не было, убирать нечего");
        return Ok(0);
    }
    let threshold = parse_duration(Amount::Text(older_than), Some("--older-than"))?;
    let selected: Vec<&Candidate> = candidates.iter().filter(|candidate| candidate.age_ms.is_some_and(|age| age as f64 >= threshold)).collect();
    if selected.is_empty() {
        output.out("нет прогонов старше указанного порога");
        return Ok(0);
    }

    let (mut freed, mut removed) = (0, 0);
    for candidate in &selected {
        // Момент завершения у живого прогона не записан, и возраст считается от запуска.
        if Run::read(candidate.paths.clone()).is_ok_and(|run| is_run_alive(&run)) {
            output.out(format!("пропущен, ещё идёт: {}", short_run_id(&candidate.run_id)));
            continue;
        }
        removed += 1;
        let result = cleanup_run(&candidate.paths, &place.runs_root, &key, &candidate.run_id)?;
        freed += candidate.size;
        output.out(format!("удалён: {} ({})", short_run_id(&candidate.run_id), format_bytes(candidate.size as f64)));
        for item in &result.unresolved {
            output.out(format!("  не снята запись рабочего дерева: {item}"));
        }
        for (path, adopted_by) in &result.preserved {
            output.out(format!("  каталог сохранён ради продолжения прогоном {}: {path}", short_run_id(adopted_by)));
        }
    }
    output.out(format!("освобождено: {}, прогонов {}", format_bytes(freed as f64), removed));
    Ok(0)
}
