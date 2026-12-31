//! `burnex apply <run>` — наложить результат изолированного прогона на текущее
//! дерево диффом между якорями. Перенос `commands/apply.ts` и `run/apply.ts`.
//!
//! Составной якорь (вложенные репозитории) ведёт движок. Неожиданный отказ git
//! посреди наложения возвращает дерево в исходное состояние и тоже отдаёт вызов
//! движку: тот повторит его и покажет свою ошибку.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use burnex_base::GitIndex;
use burnex_journal::{JobRecord, RunManifestAnchorKind, RunPaths, RunStatus, StatusValue};
use serde_json::Value;

use crate::args::Parsed;
use crate::git::{GitAnchorer, git, is_worktree};
use crate::{Call, Halt, Outcome, Output, Refusal, manifest_of, status_of};

fn isolated(job: &JobRecord) -> bool {
    job.workspace.as_ref().is_some_and(|workspace| workspace.mode != "cwd")
}

/// Пара состояний работ: `tree_before` первого шага и последний непустой `tree_id`.
fn anchor_range(jobs: &[&JobRecord]) -> Option<(String, String)> {
    let mut steps = jobs.iter().flat_map(|job| &job.steps);
    let from = steps.next()?.tree_before.clone()?;
    let to = jobs.iter().flat_map(|job| &job.steps).rev().find_map(|step| step.tree_id.clone())?;
    Some((from, to))
}

/// Пути, вокруг которых наложение не сошлось, — по известным формам отказа git.
fn conflicting_paths(output: &str) -> BTreeSet<String> {
    let mut paths = BTreeSet::new();
    for line in output.split('\n') {
        let line = line.trim();
        let Some(rest) = line.strip_prefix("error: ") else { continue };
        if let Some(found) = rest.strip_prefix("patch failed: ").and_then(|tail| tail.rsplit_once(':')).filter(|(path, number)| !path.is_empty() && !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit())) {
            paths.insert(found.0.to_string());
        }
        for suffix in [": patch does not apply", ": does not match index", ": does not exist in index", ": No such file or directory"] {
            if let Some(path) = rest.strip_suffix(suffix).filter(|path| !path.is_empty()) {
                paths.insert(path.to_string());
            }
        }
    }
    paths
}

/// Наложить дифф между двумя состояниями в каталоге `cwd`. Ответ — лёг ли дифф.
fn apply_diff(cwd: &Path, from: &str, to: &str, patch_file: &Path, subject: &str) -> Outcome<bool> {
    if from == to {
        return Ok(false);
    }
    let patch = git(cwd, &["diff", "--binary", from, to]).map_err(|_| Halt::Delegate)?;
    if patch.is_empty() {
        return Ok(false);
    }
    fs::write(patch_file, patch)?;
    if let Err(error) = git(cwd, &["apply", "--3way", &patch_file.to_string_lossy()]) {
        let paths = conflicting_paths(&error.0);
        let hint = if paths.is_empty() {
            "Текущее дерево изменилось несовместимо с результатом прогона".to_string()
        } else {
            format!("Конфликтующие пути:\n{}\nЗакоммитьте или отложите свои правки в этих файлах и повторите", paths.iter().map(|path| format!("  {path}")).collect::<Vec<_>>().join("\n"))
        };
        return Err(Refusal::new(format!("Наложение {subject} не сошлось с текущим деревом")).hint(hint).into());
    }
    Ok(true)
}

/// Один накладываемый дифф: работа либо дорожка.
struct Part {
    /// Имя файла патча; у работы — её имя.
    label: String,
    /// Предмет для сообщений: «работы a», «дорожки b».
    subject: String,
    range: Option<(String, String)>,
}

/// Наложить диффы в `cwd`; при любом отказе дерево возвращается в исходное состояние.
/// Ответ — какие части легли.
fn apply_parts(cwd: &Path, parts: &[Part]) -> Outcome<Vec<bool>> {
    if !is_worktree(cwd) {
        return Err(Refusal::new(format!("Каталог {} не является рабочим деревом git", cwd.display())).hint("Состояние такого каталога фиксируется хеш-манифестом, а не git").into());
    }
    let state = tempfile::Builder::new().prefix("stepcast-apply-").tempdir()?;
    let anchorer = GitAnchorer::new(cwd, state.path(), "apply");
    let before = anchorer.capture().map_err(|_| Halt::Delegate)?;
    let index = GitIndex::capture(cwd)?;
    let mut applied = Vec::new();
    for Part { label, subject, range } in parts {
        let result = match range {
            Some((from, to)) => apply_diff(cwd, from, to, &state.path().join(format!("{label}.patch")), subject),
            None => Err(Refusal::new(format!("У работы {label} нет якорей состояния")).hint("Прогон снят до введения якоря либо фиксация не удалась — см. events.ndjson").into()),
        };
        match result {
            Ok(done) => applied.push(done),
            Err(halt) => {
                // Частично наложенный результат недопустим — ни в дереве, ни в индексе.
                index.restore()?;
                anchorer.restore(&before).map_err(|error| anyhow::anyhow!("дерево не возвращено в исходное состояние: {}", error.0.trim()))?;
                return Err(halt);
            }
        }
    }
    Ok(applied)
}

/// Отказ в повторном наложении дорожки, чей записанный исход — «сведена».
fn refuse_if_merged(paths: &RunPaths, lane: &str) -> Outcome<()> {
    const KINDS: &[&str] = &["merged", "empty", "no_item", "unfit", "conflict", "publication_conflict", "check_failed", "no_contribution", "not_reached", "already_merged", "foreign_owner"];
    let Ok(text) = fs::read_to_string(paths.dir.join(format!("merge-{lane}.json"))) else { return Ok(()) };
    // Испорченную запись сведения разбирает движок.
    let record: Value = serde_json::from_str(&text).map_err(|_| Halt::Delegate)?;
    let kind = record.get("kind").and_then(Value::as_str).filter(|kind| KINDS.contains(kind)).ok_or(Halt::Delegate)?;
    if record.get("at").and_then(Value::as_str).is_none_or(str::is_empty) {
        return Err(Halt::Delegate);
    }
    if !matches!(kind, "merged" | "already_merged") {
        return Ok(());
    }
    let commits: Vec<String> = match record.get("commits").and_then(Value::as_object) {
        Some(commits) if commits.values().all(Value::is_string) => commits.iter().map(|(repo, sha)| format!("{repo}: {}", sha.as_str().unwrap_or_default())).collect(),
        _ => Vec::new(),
    };
    let described = if commits.is_empty() { "коммиты не записаны".to_string() } else { commits.join(", ") };
    Err(Refusal::new(format!("Дорожка «{lane}» уже сведена ({described})")).hint("Повторное наложение сведённой дорожки отсекается — если это осознанное решение, передайте --force").into())
}

fn apply_lane(paths: &RunPaths, cwd: &Path, status: &RunStatus, git_run: bool, lane: &str, force: bool, output: &mut Output) -> Outcome<()> {
    const NOTHING: &str = "изолированные работы дерево не изменили: накладывать нечего";
    if !force {
        refuse_if_merged(paths, lane)?;
    }
    let jobs: Vec<&JobRecord> = status.jobs.iter().filter(|job| job.lane.as_deref() == Some(lane) && isolated(job)).collect();
    let Some((from, to)) = anchor_range(&jobs) else {
        output.out(NOTHING);
        return Ok(());
    };
    if !git_run {
        return Err(Refusal::new(format!("Дорожка {lane} снята вне git: накладывать нечего")).hint("Объектов деревьев нет, поэтому дифф не вычислить.").into());
    }
    if from == to || !apply_parts(cwd, &[Part { label: format!("lane-{lane}"), subject: format!("дорожки {lane}"), range: Some((from, to)) }])?[0] {
        output.out(NOTHING);
        return Ok(());
    }
    output.out(format!("наложено: {}", jobs.iter().map(|job| job.id.as_str()).collect::<Vec<_>>().join(", ")));
    Ok(())
}

pub(crate) fn run(args: &Parsed, call: &Call, output: &mut Output) -> Outcome<i32> {
    let place = call.place()?;
    let paths = place.run(args.positional(0))?;
    let (job, lane) = (args.text("job"), args.text("lane"));
    if job.is_some() && lane.is_some() {
        return Err(Refusal::new("--job и --lane взаимоисключимы").hint("Укажите либо конкретную работу, либо целую дорожку").into());
    }
    let manifest = manifest_of(&paths)?;
    if manifest.anchor_kind == Some(RunManifestAnchorKind::Composite) {
        return Err(Halt::Delegate);
    }
    let git_run = manifest.anchor_kind == Some(RunManifestAnchorKind::Git);
    let status = status_of(&paths)?;

    if let Some(lane) = lane {
        apply_lane(&paths, call.cwd, &status, git_run, lane, args.on("force"), output)?;
        return Ok(0);
    }

    let isolated_jobs: Vec<&JobRecord> = status.jobs.iter().filter(|job| isolated(job)).collect();
    let jobs: Vec<&JobRecord> = match job {
        // Идущая работа исхода ещё не записала: в наложение всего прогона она не входит.
        None => isolated_jobs.into_iter().filter(|job| !matches!(job.status, StatusValue::Running | StatusValue::Pending)).collect(),
        Some(only) => match isolated_jobs.iter().find(|job| job.id == only) {
            Some(found) => vec![found],
            None => {
                let known: Vec<&str> = isolated_jobs.iter().map(|job| job.id.as_str()).collect();
                let hint = if known.is_empty() { "Все работы прогона исполнялись в каталоге запуска".to_string() } else { format!("Есть: {}", known.join(", ")) };
                return Err(Refusal::new(format!("В прогоне нет изолированной работы {only}")).hint(hint).into());
            }
        },
    };
    if jobs.is_empty() {
        output.out("прогон исполнялся в каталоге запуска: результат уже на месте, ничего не изменено");
        return Ok(0);
    }
    if !git_run {
        let place = jobs.iter().map(|job| format!("  {}: {}", job.id, job.workspace.as_ref().map(|workspace| workspace.path.as_str()).unwrap_or_default())).collect::<Vec<_>>().join("\n");
        return Err(Refusal::new("Прогон снят вне git: накладывать нечего").hint(format!("Объектов деревьев нет, поэтому дифф не вычислить. Результат лежит здесь:\n{place}")).into());
    }

    let parts: Vec<Part> = jobs.iter().map(|job| Part { label: job.id.clone(), subject: format!("работы {}", job.id), range: anchor_range(&[job]) }).collect();
    let applied = apply_parts(call.cwd, &parts)?;
    let names: Vec<&str> = jobs.iter().zip(applied).filter(|(_, done)| *done).map(|(job, _)| job.id.as_str()).collect();
    if names.is_empty() {
        output.out("изолированные работы дерево не изменили: накладывать нечего");
    } else {
        output.out(format!("наложено: {}", names.join(", ")));
    }
    Ok(0)
}
