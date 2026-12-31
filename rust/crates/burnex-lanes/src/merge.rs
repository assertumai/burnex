//! Обход дорожек прогона: наложение, проверка, коммит зелёной, откат красной
//! (`domain/lanes/merge.ts`). Возвращает исход каждой дорожки перечня — печать
//! и код возврата остаются заботой команды.
//!
//! Путей три: прежний (в дереве запуска), изолированный (интеграционное дерево
//! и публикация с сохранением локальных правок) и `--onto` (на текущую вершину
//! ветки под merge lock'ом). Составной прогон (`project.nested_repos`) этот
//! перенос не ведёт: его исполняет движок на Node.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Result, anyhow};
use burnex_document::lock::parse_lock;
use burnex_document::model::{LiveFile, Publication};
use burnex_journal::{RunManifestAnchorKind, RunPaths, RunStatus, atomic_write, clock};
use indexmap::IndexMap;
use serde_json::{Map, Value, json};

use crate::apply::{ApplyOutcome, apply_lane, describe_commits, lane_anchor_range, read_manifest, read_status};
use crate::backlog::{FinishOutcome, FinishOwner, REASON_LIMIT, finish_item, foreign_owner_of, parse_backlog_file, read_backlog_file, tail_line, with_fields, with_own_block};
use crate::check::run_check;
use crate::events::open_merge_events;
use crate::git::git;
use crate::item::{LaneItem, has_lane_item, read_lane_item};
use crate::lanes::{LaneOutcome, evaluate_lane, known_lanes, status_word};
use crate::live::{LiveSnapshot, assert_live_files_unchanged, snapshot_live_files, sync_live_files, writeback_live_files};
use crate::lockfile::{MERGE_POLL_MS, describe_busy, merge_recovery_path, with_backlog_lock, with_merge_lock};
use crate::publication::{OntoOutcome, PrepareOptions, PreparedPublication, PublishOnto, WaitOptions, find_branch_worktree, prepare_publication, publish_onto_branch, publish_prepared, rollback_prepared};
use crate::record::{LaneMergeRecord, read_lane_merge, write_lane_merge};
use crate::tree::{assert_clean_tree, commit_all, current_commit, head_message, reset_to_commit, restore_paths_to_head};
use crate::util::{as_fault, fault, length, message_of, real, relative, text, uuid};
use crate::worktrees::{add_worktree, remove_worktree};

const COMMAND: &str = "merge-lanes";

/// Дорожки к обходу: названный перечень либо все известные прогону.
#[derive(Debug, Clone, PartialEq)]
pub enum Lanes {
    All,
    Listed(Vec<String>),
}

pub struct MergeLanesOptions<'a> {
    pub paths: &'a RunPaths,
    /// Дерево запуска: команда коммитит и, при красной проверке, стирает его правки.
    pub cwd: &'a Path,
    pub lanes: Lanes,
    /// Команда проверки корня, строка для оболочки.
    pub check: &'a str,
    /// Файл очереди улучшений.
    pub file: &'a Path,
    /// Объявленный состав вложенных репозиториев; непустой этим переносом не сводится.
    pub nested_repos: &'a [String],
    /// Исход пунктов проставляется от имени прогона: пункт другого владельца не правится.
    pub finish_owner: Option<FinishOwner<'a>>,
    /// Свести на текущую вершину этой ветки, а не на стартовый коммит прогона.
    pub onto: Option<&'a str>,
    /// С `onto`: несведённый пункт остаётся за прогоном, а не получает `failed`.
    pub keep_claim: bool,
    /// Строки вывода режима `onto`: владелец занятого lock'а и события ожидания.
    pub write: &'a dyn Fn(&str),
    /// Интервалы опроса режима `onto`; `None` и умолчание — договор.
    pub lock_interval_ms: Option<u64>,
    pub wait: WaitOptions,
}

/// Исход сведения одной дорожки. `kind` — слово из `record::MERGE_KINDS`.
#[derive(Debug, Clone, PartialEq)]
pub struct LaneMergeResult {
    pub lane: String,
    pub kind: &'static str,
    pub slug: Option<String>,
    pub reason: Option<String>,
    pub repos: Option<Vec<String>>,
    /// Коммит сведения на репозиторий, где он действительно возник.
    pub commits: Option<IndexMap<String, String>>,
}

impl LaneMergeResult {
    fn plain(lane: &str, kind: &'static str) -> Self {
        Self { lane: lane.to_string(), kind, slug: None, reason: None, repos: None, commits: None }
    }

    fn because(lane: &str, kind: &'static str, reason: impl Into<String>) -> Self {
        Self { reason: Some(reason.into()), ..Self::plain(lane, kind) }
    }

    /// Пункт дорожки забрал другой владелец: результат не коммитится.
    fn foreign(lane: &str, slug: &str, claimed_by: &str) -> Self {
        Self { slug: Some(slug.to_string()), ..Self::because(lane, "foreign_owner", format!("пункт «{slug}» забрал {claimed_by}: результат дорожки не сведён, исход не проставлен")) }
    }
}

/// Исходы дорожек: и в перечень для вызывающего, и в `merge-<дорожка>.json`.
struct Recorder<'a> {
    run_dir: &'a Path,
    results: Vec<LaneMergeResult>,
}

impl Recorder<'_> {
    fn record(&mut self, result: LaneMergeResult) -> Result<()> {
        // Запись первого сведения остаётся: на ней держится отказ от повторного наложения, и в ней коммиты.
        if result.kind == "already_merged" {
            self.results.push(result);
            return Ok(());
        }
        write_lane_merge(
            self.run_dir,
            &LaneMergeRecord { lane: result.lane.clone(), kind: result.kind.to_string(), at: clock::iso(clock::now_ms()), slug: result.slug.clone(), reason: result.reason.clone(), repos: result.repos.clone(), commits: result.commits.clone() },
        )?;
        self.results.push(result);
        Ok(())
    }
}

/// Причина с хвостом чужого вывода: приставка целиком, вывод — сколько влезло.
fn reason_with_output(prefix: &str, output: &str) -> String {
    format!("{prefix}{}", tail_line(output, REASON_LIMIT as i64 - length(prefix) as i64))
}

/// Сколько вывода красной проверки остаётся в причине дорожки, откат которой не подтверждён.
const RED_OUTPUT_ON_UNCONFIRMED: i64 = 120;

/// Путь рабочего дерева дорожки — последняя её работа, несущая `workspace`.
fn workspace_of(status: &RunStatus, lane: &str) -> String {
    status.jobs.iter().rev().filter(|job| job.lane.as_deref() == Some(lane)).find_map(|job| job.workspace.as_ref()).map_or_else(|| "неизвестно".to_string(), |workspace| workspace.path.clone())
}

/// Затронут ли корень дорожкой: снятые состояния до и после различаются.
fn affected(status: &RunStatus, lane: &str) -> bool {
    lane_anchor_range(status, lane).is_some_and(|(from, to)| from != to)
}

fn unfit_reason(jobs: &[crate::lanes::LaneJobStatus]) -> String {
    format!("работы дорожки не все успешны: {}", jobs.iter().map(|job| format!("{}={}", job.id, status_word(job.status))).collect::<Vec<_>>().join(", "))
}

/// Перечень дорожек к обходу. Явный перечень обязан называть каждую известную
/// прогону дорожку: недостающая иначе пропадает без следа.
fn resolve_lanes(requested: &Lanes, known: Vec<String>) -> Result<Vec<String>> {
    let Lanes::Listed(requested) = requested else {
        if known.is_empty() {
            return Err(fault("в прогоне нет ни одной работы с меткой lane").hint("--lanes all требует хотя бы одной объявленной дорожки").into());
        }
        return Ok(known);
    };
    let unknown: Vec<&str> = requested.iter().filter(|lane| !known.contains(lane)).map(String::as_str).collect();
    if !unknown.is_empty() {
        let hint = if known.is_empty() { "В прогоне нет ни одной работы с меткой lane".to_string() } else { format!("Известны: {}", known.join(", ")) };
        return Err(fault(format!("дорожка «{}» неизвестна прогону", unknown.join(", "))).hint(hint).into());
    }
    let missing: Vec<&str> = known.iter().filter(|lane| !requested.contains(lane)).map(String::as_str).collect();
    if !missing.is_empty() {
        return Err(fault(format!("перечень --lanes не называет дорожку «{}», известную прогону", missing.join(", ")))
            .hint("Сведите её явно — --lanes all, — либо снимите метку lane с работ этой цепочки, если сводить её не надо")
            .into());
    }
    Ok(requested.clone())
}

/// Исход дорожки, уже сведённой в этом или в прежнем обходе: заново она не сводится.
fn already_merged(run_dir: &Path, lane: &str) -> Result<Option<LaneMergeResult>> {
    let merged = read_lane_merge(run_dir, lane)?.filter(LaneMergeRecord::is_merged);
    Ok(merged.map(|record| LaneMergeResult::because(lane, "already_merged", format!("уже сведена ({})", describe_commits(record.commits.as_ref())))))
}

/// Чужой владелец пункта дорожки — без владельца прогона или без файла судить не о чем.
fn foreign_owner(file: &Path, slug: &str, owner: Option<&FinishOwner>) -> Result<Option<String>> {
    match owner {
        Some(owner) if file.exists() => foreign_owner_of(file, COMMAND, slug, owner),
        _ => Ok(None),
    }
}

/// Проставить пункту сведённой дорожки `done`. Возвращает владельца, если
/// пункт успели забрать: тогда отметки нет, и наложенное надо снять.
fn finish_done(file: &Path, slug: &str, owner: Option<&FinishOwner>) -> Result<Option<String>> {
    let foreign = std::cell::RefCell::new(None);
    let outcome = finish_item(file, COMMAND, slug, None, owner, Some(&|claimed_by, _| *foreign.borrow_mut() = Some(claimed_by.to_string())))?;
    Ok(if outcome == FinishOutcome::ForeignOwner { foreign.into_inner() } else { None })
}

/// Проставить дорожке `failed`, только если ей вообще достался пункт очереди.
fn mark_failed(options: &MergeLanesOptions, lane: &str, reason: &str) -> Result<()> {
    let run_dir = &options.paths.dir;
    if !has_lane_item(run_dir, lane) {
        return Ok(());
    }
    finish_item(options.file, COMMAND, &read_lane_item(run_dir, lane)?.slug, Some(reason), options.finish_owner.as_ref(), None)?;
    Ok(())
}

fn commit_message(item: &LaneItem) -> String {
    format!("{}: {}", item.slug, item.title.as_deref().unwrap_or("улучшение из очереди"))
}

/// Диагностика обрыва между коммитами: `HEAD` несёт сообщение `<слаг>: …`
/// пункта, чей исход в очереди не проставлен. Недостающий коммит команда не
/// дописывает сама.
fn assert_no_broken_merge(options: &MergeLanesOptions, lanes: &[String]) -> Result<()> {
    let (file, run_dir) = (options.file, &options.paths.dir);
    let entries = if file.exists() { parse_backlog_file(file, &fs::read_to_string(file)?)? } else { Vec::new() };
    for lane in lanes.iter().filter(|lane| has_lane_item(run_dir, lane)) {
        let item = read_lane_item(run_dir, lane)?;
        if entries.iter().find(|entry| entry.slug == item.slug).is_some_and(|entry| entry.is_final()) {
            continue;
        }
        if !head_message(options.cwd).is_some_and(|subject| subject.starts_with(&format!("{}: ", item.slug))) {
            continue;
        }
        return Err(fault(format!("сведение дорожки «{lane}» оборвалось между коммитами: пункт «{}» закоммичен в ., но не в (нет), а очередь не отмечает исход", item.slug))
            .at(Some(&item.slug))
            .file(Some(&text(file)))
            .hint("Проверьте состояние репозиториев и очереди вручную и проставьте исход — самолечения здесь нет")
            .into());
    }
    Ok(())
}

/// Основание прекратить обход прежнего пути: дерево в неизвестном состоянии.
struct Stopped {
    lane: String,
    basis: &'static str,
    prefix: String,
    output: String,
}

fn merge_lanes_legacy(options: &MergeLanesOptions) -> Result<Vec<LaneMergeResult>> {
    let MergeLanesOptions { paths, cwd, check, file, .. } = *options;
    let run_dir = paths.dir.as_path();
    let owner = options.finish_owner.as_ref();

    // Перечень дорожек разрешается раньше первой диагностики дерева: неверный
    // --lanes — ошибка вызова, а не сведения.
    let status = read_status(paths)?;
    let lanes = resolve_lanes(&options.lanes, known_lanes(&status.jobs))?;

    // Диагностика обрыва — раньше проверки чистоты: иначе это состояние
    // объяснялось бы общим «дерево не чисто».
    assert_no_broken_merge(options, &lanes)?;
    // Файл очереди из проверки чистоты исключён: отметку `in_progress` в него
    // ставит голова той же петли, и к сведению она не закоммичена.
    let assert_run_tree_clean = || assert_clean_tree(cwd, &[file]);
    assert_run_tree_clean()?;
    read_manifest(paths)?;

    let mut recorder = Recorder { run_dir, results: Vec::new() };
    let mut stopped: Option<Stopped> = None;

    // Вернуть дерево к записанному коммиту, восстановив снятую откатом очередь.
    // `git reset --hard` переписывает и живой файл очереди — под её lock'ом.
    let rollback = |commit: Option<&str>, backlog: Option<&[u8]>| {
        with_backlog_lock(file, COMMAND, || {
            if let Some(commit) = commit {
                reset_to_commit(cwd, commit)?;
            }
            if let Some(backlog) = backlog {
                fs::write(file, backlog)?;
            }
            Ok(())
        })
    };

    for lane in &lanes {
        if let Some(already) = already_merged(run_dir, lane)? {
            recorder.record(already)?;
            continue;
        }
        if let Some(stopped) = &stopped {
            let basis = if stopped.basis == "conflict" { "конфликт наложения" } else { "неподтверждённый откат" };
            let reason = reason_with_output(&format!("сведение остановилось на дорожке «{}» ({basis}): {}", stopped.lane, stopped.prefix), &stopped.output);
            mark_failed(options, lane, &reason)?;
            recorder.record(LaneMergeResult::because(lane, "not_reached", reason))?;
            continue;
        }
        match evaluate_lane(&status.jobs, lane) {
            LaneOutcome::Empty => {
                recorder.record(LaneMergeResult::plain(lane, "empty"))?;
                continue;
            }
            LaneOutcome::Unfit { jobs } => {
                let reason = unfit_reason(&jobs);
                mark_failed(options, lane, &reason)?;
                recorder.record(LaneMergeResult::because(lane, "unfit", reason))?;
                continue;
            }
            _ => {}
        }
        // Пункт читается до наложения: дорожка, которой пункт не достался,
        // пропускается, не тронув дерево.
        if !has_lane_item(run_dir, lane) {
            recorder.record(LaneMergeResult::plain(lane, "no_item"))?;
            continue;
        }
        let item = read_lane_item(run_dir, lane)?;
        if let Some(claimed_by) = foreign_owner(file, &item.slug, owner)? {
            recorder.record(LaneMergeResult::foreign(lane, &item.slug, &claimed_by))?;
            continue;
        }

        let touched = affected(&status, lane);
        // Коммит запоминается до наложения — к нему вернёт откат красной проверки.
        let commit_before = if touched { Some(current_commit(cwd)?) } else { None };
        let backlog_before = fs::read(file).ok();

        let applied = match apply_lane(paths, cwd, lane, false) {
            Ok(applied) => applied,
            Err(error) if as_fault(&error).is_some() => {
                let prefix = format!("наложение дорожки не сошлось с текущим деревом (рабочее дерево: {}): ", workspace_of(&status, lane));
                let output = message_of(&error);
                let reason = reason_with_output(&prefix, &output);
                mark_failed(options, lane, &reason)?;
                recorder.record(LaneMergeResult::because(lane, "conflict", reason))?;
                stopped = Some(Stopped { lane: lane.clone(), basis: "conflict", prefix, output });
                continue;
            }
            Err(error) => return Err(error),
        };
        if applied == ApplyOutcome::NothingToApply {
            let reason = "дорожка не изменила дерево";
            mark_failed(options, lane, reason)?;
            recorder.record(LaneMergeResult::because(lane, "no_contribution", reason))?;
            continue;
        }

        let checked = touched.then(|| run_check(check, cwd)).filter(|checked| !checked.green);
        if let Some(checked) = checked {
            let red_prefix = format!("проверка после наложения красная (рабочее дерево: {}): ", workspace_of(&status, lane));
            rollback(commit_before.as_deref(), backlog_before.as_deref())?;
            // То, чего откат не покрывает (файл, созданный самой командой
            // проверки), проверка чистоты превращает в остановку обхода.
            let unconfirmed = match assert_run_tree_clean() {
                Ok(()) => None,
                Err(error) if as_fault(&error).is_some() => Some((format!("откат дорожки «{lane}» не подтверждён: "), message_of(&error))),
                Err(error) => return Err(error),
            };
            let reason = match &unconfirmed {
                None => reason_with_output(&red_prefix, checked.output()),
                Some((prefix, output)) => reason_with_output(&format!("{red_prefix}{}; {prefix}", tail_line(checked.output(), RED_OUTPUT_ON_UNCONFIRMED)), output),
            };
            mark_failed(options, lane, &reason)?;
            recorder.record(LaneMergeResult::because(lane, "check_failed", reason))?;
            if let Some((prefix, output)) = unconfirmed {
                stopped = Some(Stopped { lane: lane.clone(), basis: "unconfirmed_rollback", prefix, output });
            }
            continue;
        }

        // Правка очереди идёт до коммита: улучшение и его бухгалтерия остаются
        // одним коммитом, который `git revert` снимает целиком.
        if let Some(claimed_by) = finish_done(file, &item.slug, owner)? {
            // Пункт забрали, пока шла проверка: наложенное снимается, а очередь
            // возвращается к нынешнему содержимому — с записью нового владельца.
            rollback(commit_before.as_deref(), fs::read(file).ok().as_deref())?;
            recorder.record(LaneMergeResult::foreign(lane, &item.slug, &claimed_by))?;
            match assert_run_tree_clean() {
                Ok(()) => {}
                Err(error) if as_fault(&error).is_some() => stopped = Some(Stopped { lane: lane.clone(), basis: "unconfirmed_rollback", prefix: format!("откат дорожки «{lane}» не подтверждён: "), output: message_of(&error) }),
                Err(error) => return Err(error),
            }
            continue;
        }
        // В перечень исхода репозиторий попадает, только если коммит возник.
        let mut commits = IndexMap::new();
        if commit_all(cwd, &commit_message(&item))? {
            commits.insert(".".to_string(), current_commit(cwd)?);
        }
        recorder.record(LaneMergeResult { slug: Some(item.slug.clone()), repos: Some(commits.keys().cloned().collect()), commits: Some(commits), ..LaneMergeResult::plain(lane, "merged") })?;
    }
    Ok(recorder.results)
}

/// Что решено про дорожку до наложения: пропустить с исходом либо накладывать.
enum BeforeApply {
    Skip { result: LaneMergeResult, failure: Option<String> },
    Ready(LaneItem),
}

/// Дорожка до наложения: пустая, негодная, без пункта или с пунктом, который
/// забрал другой прогон, пропускается, не тронув дерево.
fn judge_before_apply(options: &MergeLanesOptions, status: &RunStatus, lane: &str) -> Result<BeforeApply> {
    let run_dir = &options.paths.dir;
    match evaluate_lane(&status.jobs, lane) {
        LaneOutcome::Empty => return Ok(BeforeApply::Skip { result: LaneMergeResult::plain(lane, "empty"), failure: None }),
        LaneOutcome::Unfit { jobs } => {
            let reason = unfit_reason(&jobs);
            return Ok(BeforeApply::Skip { result: LaneMergeResult::because(lane, "unfit", reason.clone()), failure: Some(reason) });
        }
        _ => {}
    }
    if !has_lane_item(run_dir, lane) {
        return Ok(BeforeApply::Skip { result: LaneMergeResult::plain(lane, "no_item"), failure: None });
    }
    let item = read_lane_item(run_dir, lane)?;
    Ok(match foreign_owner(options.file, &item.slug, options.finish_owner.as_ref())? {
        Some(claimed_by) => BeforeApply::Skip { result: LaneMergeResult::foreign(lane, &item.slug, &claimed_by), failure: None },
        None => BeforeApply::Ready(item),
    })
}

/// Отказ наложения дорожки на интеграционное дерево: исход, причина для пункта
/// и признак остановки обхода (после конфликта дерево в неизвестном состоянии).
struct Rejected {
    result: LaneMergeResult,
    failure: String,
    stops: bool,
}

fn apply_lane_to_tree(paths: &RunPaths, status: &RunStatus, root: &Path, lane: &str, before_apply: impl FnOnce() -> Result<()>) -> Result<Option<Rejected>> {
    match before_apply().and_then(|()| apply_lane(paths, root, lane, false)) {
        Ok(ApplyOutcome::Applied { .. }) => Ok(None),
        Ok(ApplyOutcome::NothingToApply) => {
            let reason = "дорожка не изменила дерево";
            Ok(Some(Rejected { result: LaneMergeResult::because(lane, "no_contribution", reason), failure: reason.to_string(), stops: false }))
        }
        Err(error) if as_fault(&error).is_some() => {
            let reason = reason_with_output(&format!("наложение дорожки не сошлось с интеграционным деревом (рабочее дерево: {}): ", workspace_of(status, lane)), &message_of(&error));
            Ok(Some(Rejected { result: LaneMergeResult::because(lane, "conflict", reason.clone()), failure: reason, stops: true }))
        }
        Err(error) => Err(error),
    }
}

/// Красная проверка интеграционного дерева: приставка причины и вывод.
fn red_check(status: &RunStatus, lane: &str, root: &Path, check: &str) -> Option<String> {
    if !affected(status, lane) {
        return None;
    }
    let checked = run_check(check, root);
    (!checked.green).then(|| reason_with_output(&format!("проверка после наложения красная (интеграционное дерево: {}): ", root.display()), checked.output()))
}

/// Незавершённую публикацию нельзя перекрывать новым обходом.
fn assert_no_pending_publication(run_dir: &Path) -> Result<()> {
    let recovery = run_dir.join("publication-recovery.json");
    if !recovery.exists() {
        return Ok(());
    }
    Err(fault("Предыдущая публикация прервалась и требует восстановления")
        .file(Some(&text(&recovery)))
        .hint("Файл называет исходные и целевые коммиты каждого репозитория; завершите либо обратите только эти обновления перед повторным merge-lanes")
        .into())
}

/// Объявление публикации из замка прогона; нечитаемый замок его не несёт.
fn publication_of(paths: &RunPaths) -> Option<Publication> {
    fs::read_to_string(paths.dir.join("pipeline.lock.yml")).ok().and_then(|content| parse_lock(&content).workspace)
}

fn lock_file(paths: &RunPaths) -> String {
    text(&paths.dir.join("pipeline.lock.yml"))
}

/// Причина остановки обхода на путях с интеграционным деревом.
struct StoppedAt {
    lane: String,
    reason: String,
}

fn not_reached_reason(stopped: &StoppedAt) -> String {
    format!("сведение остановилось на дорожке «{}»: {}", stopped.lane, stopped.reason)
}

/// Изолированный путь: код накладывается и проверяется только в worktree
/// прогона, а checkout получает уже готовые коммиты через публикацию.
fn merge_lanes_isolated(options: &MergeLanesOptions, policy: &Publication) -> Result<Vec<LaneMergeResult>> {
    let MergeLanesOptions { paths, cwd, file, .. } = *options;
    let run_dir = paths.dir.as_path();
    let status = read_status(paths)?;
    let lanes = resolve_lanes(&options.lanes, known_lanes(&status.jobs))?;
    assert_no_pending_publication(run_dir)?;
    let manifest = read_manifest(paths)?;
    let queue_path = relative(cwd, file);
    let Some(declared) = policy.live_files.iter().find(|live| live.path == queue_path) else {
        return Err(fault(format!("Файл очереди не объявлен живым файлом pipeline: {queue_path}")).file(Some(&lock_file(paths))).at(Some("workspace.live_files")).into());
    };
    if !declared.commit_on_success {
        return Err(fault(format!("Файл очереди {queue_path} должен коммититься при успехе")).file(Some(&lock_file(paths))).at(Some("workspace.live_files")).into());
    }
    let integration_dir = run_dir.join("integration").join(uuid());
    let integration_root = integration_dir.join("tree");
    let Some(root_base) = manifest.source_commits.as_ref().and_then(|commits| commits.get(".")) else {
        return Err(fault("Манифест прогона не содержит исходный коммит корня").file(Some(&text(&paths.manifest()))).hint("Повторите прогон новой версией Burnex").into());
    };
    add_worktree(cwd, &integration_root, root_base)?;
    let mut retain = false;
    let results = isolated_pass(options, policy, &status, &lanes, root_base, &integration_dir, &mut retain);
    if !retain {
        remove_worktree(cwd, &integration_root, &integration_dir)?;
    }
    results
}

/// Каталог состояния публикации корня дорожки.
fn publication_state_dir(integration_dir: &Path, lane: &str) -> PathBuf {
    integration_dir.join("publication").join(lane).join("root")
}

#[allow(clippy::too_many_arguments)]
fn isolated_pass(options: &MergeLanesOptions, policy: &Publication, status: &RunStatus, lanes: &[String], root_base: &str, integration_dir: &Path, retain: &mut bool) -> Result<Vec<LaneMergeResult>> {
    let MergeLanesOptions { paths, cwd, check, file, .. } = *options;
    let run_dir = paths.dir.as_path();
    let owner = options.finish_owner.as_ref();
    let live_files: &[LiveFile] = &policy.live_files;
    let integration_root = integration_dir.join("tree");
    let integration_root = integration_root.as_path();
    let integration_file = integration_root.join(relative(cwd, file));
    let mut source_base = root_base.to_string();
    let mut snapshot: LiveSnapshot = sync_live_files(cwd, integration_root, live_files)?;
    let mut recorder = Recorder { run_dir, results: Vec::new() };
    let mut stopped: Option<StoppedAt> = None;

    let writeback_only: Vec<&LiveFile> = live_files.iter().filter(|live| !live.commit_on_success).collect();
    let writeback_paths: Vec<String> = writeback_only.iter().map(|live| live.path.clone()).collect();
    let committed_paths: Vec<String> = live_files.iter().filter(|live| live.commit_on_success).map(|live| live.path.clone()).collect();
    let live_allowed: Vec<PathBuf> = live_files.iter().map(|live| integration_root.join(&live.path)).collect();
    let integration_tree_clean = || assert_clean_tree(integration_root, &live_allowed.iter().map(PathBuf::as_path).collect::<Vec<_>>());
    let restore_writeback_only = || if writeback_paths.is_empty() { Ok(()) } else { restore_paths_to_head(integration_root, &writeback_paths) };
    // Отметка `failed` — правка живой очереди: сверка до неё, перенос после.
    let mark_failed_live = |snapshot: &mut LiveSnapshot, lane: &str, reason: &str| -> Result<()> {
        if !has_lane_item(run_dir, lane) {
            return Ok(());
        }
        assert_live_files_unchanged(cwd, live_files, snapshot)?;
        finish_item(file, COMMAND, &read_lane_item(run_dir, lane)?.slug, Some(reason), owner, None)?;
        *snapshot = sync_live_files(cwd, integration_root, live_files)?;
        Ok(())
    };
    // Откат интеграционного дерева к коммиту до наложения, с прежней очередью.
    let rollback = |commit: Option<&str>, backlog: Option<&[u8]>| {
        with_backlog_lock(&integration_file, COMMAND, || {
            if let Some(commit) = commit {
                reset_to_commit(integration_root, commit)?;
            }
            match backlog {
                Some(backlog) => fs::write(&integration_file, backlog)?,
                None => drop(fs::remove_file(&integration_file)),
            }
            Ok(())
        })
    };
    let unconfirmed = |lane: &str| -> Result<Option<StoppedAt>> {
        match integration_tree_clean() {
            Ok(()) => Ok(None),
            Err(error) if as_fault(&error).is_some() => Ok(Some(StoppedAt { lane: lane.to_string(), reason: format!("откат интеграционного дерева не подтверждён: {}", message_of(&error)) })),
            Err(error) => Err(error),
        }
    };

    for lane in lanes {
        if let Some(already) = already_merged(run_dir, lane)? {
            recorder.record(already)?;
            continue;
        }
        if let Some(stopped) = &stopped {
            let reason = not_reached_reason(stopped);
            mark_failed_live(&mut snapshot, lane, &reason)?;
            recorder.record(LaneMergeResult::because(lane, "not_reached", reason))?;
            continue;
        }
        let item = match judge_before_apply(options, status, lane)? {
            BeforeApply::Skip { result, failure } => {
                if let Some(failure) = failure {
                    mark_failed_live(&mut snapshot, lane, &failure)?;
                }
                recorder.record(result)?;
                continue;
            }
            BeforeApply::Ready(item) => item,
        };
        let commit_before = if affected(status, lane) { Some(current_commit(integration_root)?) } else { None };
        let backlog_before = fs::read(&integration_file).ok();

        if let Some(rejected) = apply_lane_to_tree(paths, status, integration_root, lane, restore_writeback_only)? {
            mark_failed_live(&mut snapshot, lane, &rejected.failure)?;
            recorder.record(rejected.result)?;
            if rejected.stops {
                stopped = Some(StoppedAt { lane: lane.clone(), reason: rejected.failure });
                *retain = true;
            }
            continue;
        }

        if let Some(reason) = red_check(status, lane, integration_root, check) {
            rollback(commit_before.as_deref(), backlog_before.as_deref())?;
            mark_failed_live(&mut snapshot, lane, &reason)?;
            recorder.record(LaneMergeResult::because(lane, "check_failed", reason))?;
            if let Some(found) = unconfirmed(lane)? {
                stopped = Some(found);
                *retain = true;
            }
            continue;
        }

        // Сверка и возврат живых файлов в checkout — одной правкой под lock'ом:
        // среди них может быть и файл очереди.
        let written_back = with_backlog_lock(file, COMMAND, || {
            assert_live_files_unchanged(cwd, live_files, &snapshot)?;
            writeback_live_files(cwd, integration_root, &writeback_only, &snapshot)?;
            snapshot_live_files(cwd, live_files)
        })
        .and_then(|fresh| restore_writeback_only().map(|()| fresh));
        match written_back {
            Ok(fresh) => snapshot = fresh,
            Err(error) if as_fault(&error).is_some() => {
                let reason = reason_with_output("результат сохранён в интеграционном дереве, но живой файл изменился параллельно: ", &message_of(&error));
                recorder.record(LaneMergeResult::because(lane, "publication_conflict", reason.clone()))?;
                stopped = Some(StoppedAt { lane: lane.clone(), reason });
                *retain = true;
                continue;
            }
            Err(error) => return Err(error),
        }

        if let Some(claimed_by) = finish_done(&integration_file, &item.slug, owner)? {
            rollback(commit_before.as_deref(), backlog_before.as_deref())?;
            recorder.record(LaneMergeResult::foreign(lane, &item.slug, &claimed_by))?;
            if let Some(found) = unconfirmed(lane)? {
                stopped = Some(found);
                *retain = true;
            }
            continue;
        }
        let mut commits: IndexMap<String, String> = IndexMap::new();
        if commit_all(integration_root, &commit_message(&item))? {
            commits.insert(".".to_string(), current_commit(integration_root)?);
        }
        let committed: Vec<String> = commits.keys().cloned().collect();

        let state_dir = publication_state_dir(integration_dir, lane);
        let recovery_path = run_dir.join("publication-recovery.json");
        // Запись восстановления: при обрыве известны оба SHA, оба дерева и порядок.
        let write_recovery = |prepared: Option<&PreparedPublication>, published: &[String]| -> Result<()> {
            let mut repositories = Map::new();
            for repo in &committed {
                let mut entry = Map::new();
                entry.insert("dir".into(), json!(text(cwd)));
                entry.insert("state_dir".into(), json!(text(&state_dir)));
                if let Some(prepared) = prepared {
                    entry.insert("prepared".into(), Value::Object(prepared.fields()));
                }
                repositories.insert(repo.clone(), Value::Object(entry));
            }
            let document = json!({ "version": 1, "lane": lane, "integration_dir": text(integration_dir), "order": committed, "published": published, "repositories": repositories });
            atomic_write(&recovery_path, &format!("{}\n", serde_json::to_string_pretty(&document)?)).map_err(|error| fault(format!("{error:#}")).file(Some(&text(&recovery_path))).into())
        };
        let mut prepared: Option<PreparedPublication> = None;
        let mut published: Vec<String> = Vec::new();
        let publication = (|| -> Result<()> {
            assert_live_files_unchanged(cwd, live_files, &snapshot)?;
            if let Some(target) = commits.get(".") {
                prepared = Some(prepare_publication(&PrepareOptions { repo_dir: cwd, base: &source_base, target, state_dir: &state_dir, exclude: &committed_paths })?);
            }
            write_recovery(prepared.as_ref(), &published)?;
            // Публикация кладёт в checkout очередь из коммита результата — это
            // запись живой очереди, и под её lock'ом живые файлы сверяются заново.
            with_backlog_lock(file, COMMAND, || {
                assert_live_files_unchanged(cwd, live_files, &snapshot)?;
                if let (Some(ready), Some(target)) = (&prepared, commits.get(".")) {
                    publish_prepared(cwd, ready, &state_dir)?;
                    source_base = target.clone();
                    published.push(".".to_string());
                    write_recovery(prepared.as_ref(), &published)?;
                }
                Ok(())
            })?;
            let _ = fs::remove_file(&recovery_path);
            Ok(())
        })();
        if let Err(error) = publication {
            if as_fault(&error).is_none() {
                return Err(error);
            }
            let mut reason = reason_with_output("результат сохранён в интеграционном дереве, но конфликтует с локальными изменениями: ", &message_of(&error));
            // Возврат тоже переписывает живую очередь — под тем же lock'ом.
            let returned = with_backlog_lock(file, COMMAND, || {
                if let (Some(ready), true) = (&prepared, !published.is_empty()) {
                    rollback_prepared(cwd, ready, &state_dir)?;
                    source_base = ready.base.clone();
                    published.clear();
                    write_recovery(prepared.as_ref(), &published)?;
                }
                Ok(())
            });
            match returned {
                Ok(()) => drop(fs::remove_file(&recovery_path)),
                Err(error) => reason = reason_with_output(&format!("{reason}; составной возврат не завершён, данные восстановления сохранены: "), &message_of(&error)),
            }
            if let Err(error) = mark_failed_live(&mut snapshot, lane, &reason) {
                reason = reason_with_output(&format!("{reason}; очередь не перезаписана, потому что изменилась параллельно: "), &message_of(&error));
            }
            recorder.record(LaneMergeResult::because(lane, "publication_conflict", reason.clone()))?;
            stopped = Some(StoppedAt { lane: lane.clone(), reason });
            *retain = true;
            continue;
        }
        recorder.record(LaneMergeResult { slug: Some(item.slug.clone()), repos: Some(committed), commits: Some(commits), ..LaneMergeResult::plain(lane, "merged") })?;
    }
    Ok(recorder.results)
}

/// Границы режима `--onto` — отказ до lock'а и до первой правки: ветка, копия
/// и очередь остаются как были.
pub fn assert_onto_applicable(options: &MergeLanesOptions) -> Result<()> {
    let MergeLanesOptions { paths, cwd, file, .. } = *options;
    let Some(onto) = options.onto else {
        if options.keep_claim {
            return Err(fault("ключ --keep-claim применим только вместе с --onto").hint("Без --onto повторное сведение дорожки не предусмотрено, и оставленный за прогоном пункт был бы потерян").into());
        }
        return Ok(());
    };
    let anchor = read_manifest(paths)?.anchor_kind.unwrap_or(RunManifestAnchorKind::Git);
    if anchor != RunManifestAnchorKind::Git {
        let word = serde_json::to_value(anchor)?.as_str().unwrap_or_default().to_string();
        return Err(fault(format!("--onto требует прогона со снятием состояния git-якорем, а этот снят якорем «{word}»")).into());
    }
    if git(cwd, &["rev-parse", "--verify", "--quiet", &format!("refs/heads/{onto}^{{commit}}")]).is_err() {
        return Err(fault(format!("ветки «{onto}» нет: --onto называет существующую локальную ветку (refs/heads/{onto})")).file(Some(&text(cwd))).into());
    }
    // Живая очередь — файл каталога запуска, а выкладывается ветка в свою копию:
    // при разных каталогах `done` ушёл бы не в ту копию.
    if let Some(copy) = find_branch_worktree(cwd, onto)? {
        let own = git(cwd, &["rev-parse", "--show-toplevel"])?.trim().to_string();
        if real(&copy) != real(Path::new(&own)) {
            return Err(fault(format!("ветка «{onto}» выложена в другой рабочей копии: {}", copy.display()))
                .file(Some(&own))
                .hint("Живой файл очереди берётся из каталога запуска, поэтому --onto сводит только на ветку этой же копии либо на ветку, не выложенную ни в одну копию")
                .into());
        }
    }
    let queue_path = relative(cwd, file);
    let extra: Vec<String> = publication_of(paths).into_iter().flat_map(|publication| publication.live_files).map(|live| live.path).filter(|path| *path != queue_path).collect();
    if !extra.is_empty() {
        return Err(fault(format!("--onto не поддерживает живые файлы помимо файла очереди: {}", extra.join(", ")))
            .file(Some(&lock_file(paths)))
            .at(Some("workspace.live_files"))
            .hint("writeback и commit_on_success этих файлов в режиме --onto не определены")
            .into());
    }
    Ok(())
}

/// Пути `paths`, изменённые в дереве относительно HEAD: отслеживаемые и новые.
fn touched_paths(root: &Path, paths: &[String]) -> Result<Vec<String>> {
    let mut args = vec!["status", "--porcelain", "-z", "--untracked-files=all", "--"];
    args.extend(paths.iter().map(String::as_str));
    let mut touched: Vec<String> = Vec::new();
    for entry in git(root, &args)?.split('\0').filter(|entry| length(entry) > 3) {
        let path: String = entry.chars().skip(3).collect();
        if !touched.contains(&path) {
            touched.push(path);
        }
    }
    touched.sort_by(|left, right| left.encode_utf16().cmp(right.encode_utf16()));
    Ok(touched)
}

/// Текст очереди с проставленным пункту `done` — без записи на диск.
fn live_text_with_done(file: &Path, content: String, slug: &str) -> Result<String> {
    match parse_backlog_file(file, &content)?.iter().find(|entry| entry.slug == slug) {
        Some(entry) if !entry.is_final() => Ok(with_fields(&content, slug, &[("status", "done")])?),
        _ => Ok(content),
    }
}

/// `posix.join(posix.dirname(path), 'archived.md')`.
fn archived_beside(queue_path: &str) -> String {
    match queue_path.rsplit_once('/') {
        Some((dir, _)) if !dir.is_empty() => format!("{dir}/archived.md"),
        Some(_) => "/archived.md".to_string(),
        None => "archived.md".to_string(),
    }
}

/// Третий путь обхода: дорожки сводятся на текущую вершину ветки под merge
/// lock'ом. База — вершина, прочитанная после захвата lock'а, а публикация —
/// `update-ref` с проверкой старого значения.
fn merge_lanes_onto(options: &MergeLanesOptions, branch: &str) -> Result<Vec<LaneMergeResult>> {
    let MergeLanesOptions { paths, cwd, .. } = *options;
    let run_dir = paths.dir.as_path();
    let status = read_status(paths)?;
    let lanes = resolve_lanes(&options.lanes, known_lanes(&status.jobs))?;
    let on_busy = |owner: &crate::lockfile::OwnerRead| (options.write)(&describe_busy(owner));
    with_merge_lock(cwd, "merge-lanes --onto", options.lock_interval_ms.unwrap_or(MERGE_POLL_MS), &on_busy, || {
        assert_no_pending_publication(run_dir)?;
        let recovery_path = merge_recovery_path(cwd)?;
        if recovery_path.exists() {
            return Err(fault("Публикация --onto одного из прогонов прервалась и требует восстановления")
                .file(Some(&text(&recovery_path)))
                .hint("Файл называет прогон, ref, ожидаемую вершину, коммит дорожки и копию; завершите выкладку копии либо верните ref и сотрите файл перед повторным merge-lanes --onto")
                .into());
        }
        let tip = git(cwd, &["rev-parse", &format!("refs/heads/{branch}")])?.trim().to_string();
        let integration_dir = run_dir.join("integration").join(uuid());
        let integration_root = integration_dir.join("tree");
        add_worktree(cwd, &integration_root, &tip)?;
        let mut retain = false;
        let results = onto_pass(options, branch, &status, &lanes, tip, &integration_dir, &recovery_path, &mut retain);
        if !retain {
            remove_worktree(cwd, &integration_root, &integration_dir)?;
        }
        results
    })
}

#[allow(clippy::too_many_arguments)]
fn onto_pass(options: &MergeLanesOptions, branch: &str, status: &RunStatus, lanes: &[String], mut tip: String, integration_dir: &Path, recovery_path: &Path, retain: &mut bool) -> Result<Vec<LaneMergeResult>> {
    let MergeLanesOptions { paths, cwd, check, file, .. } = *options;
    let run_dir = paths.dir.as_path();
    let owner = options.finish_owner.as_ref();
    let integration_root = integration_dir.join("tree");
    let integration_root = integration_root.as_path();
    let mut events = open_merge_events(&run_dir.join("merge-events.jsonl"), options.write);
    let queue_path = relative(cwd, file);
    let queue_paths = [queue_path.clone(), archived_beside(&queue_path)];
    let mut recorder = Recorder { run_dir, results: Vec::new() };
    let mut stopped: Option<StoppedAt> = None;
    // `--keep-claim`: причина остаётся в `merge-<дорожка>.json`, а пункт — за прогоном.
    let mark = |lane: &str, reason: &str| if options.keep_claim { Ok(()) } else { mark_failed(options, lane, reason) };

    for lane in lanes {
        if let Some(already) = already_merged(run_dir, lane)? {
            recorder.record(already)?;
            continue;
        }
        if let Some(stopped) = &stopped {
            let reason = not_reached_reason(stopped);
            mark(lane, &reason)?;
            recorder.record(LaneMergeResult::because(lane, "not_reached", reason))?;
            continue;
        }
        let item = match judge_before_apply(options, status, lane)? {
            BeforeApply::Skip { result, failure } => {
                if let Some(failure) = failure {
                    mark(lane, &failure)?;
                }
                recorder.record(result)?;
                continue;
            }
            BeforeApply::Ready(item) => item,
        };
        let head_before = current_commit(integration_root)?;

        if let Some(rejected) = apply_lane_to_tree(paths, status, integration_root, lane, || Ok(()))? {
            mark(lane, &rejected.failure)?;
            recorder.record(rejected.result)?;
            if rejected.stops {
                stopped = Some(StoppedAt { lane: lane.clone(), reason: rejected.failure });
                *retain = true;
            }
            continue;
        }

        // Из очереди коммит несёт только свой блок пункта, поэтому собственные
        // правки дорожки в файлах очереди потерялись бы молча. Такая дорожка не
        // сводится; её результат цел в её дереве.
        let queue_touched = touched_paths(integration_root, &queue_paths)?;
        if !queue_touched.is_empty() {
            let reason = format!("дорожка правит файлы очереди ({}): в режиме --onto из очереди в коммит попадает только отметка своего пункта (рабочее дерево: {})", queue_touched.join(", "), workspace_of(status, lane));
            reset_to_commit(integration_root, &head_before)?;
            assert_clean_tree(integration_root, &[])?;
            mark(lane, &reason)?;
            recorder.record(LaneMergeResult::because(lane, "conflict", reason))?;
            continue;
        }

        // Откат интеграционного дерева; неподтверждённый останавливает обход.
        let rollback_integration = || -> Result<Option<StoppedAt>> {
            reset_to_commit(integration_root, &head_before)?;
            match assert_clean_tree(integration_root, &[]) {
                Ok(()) => Ok(None),
                Err(error) if as_fault(&error).is_some() => Ok(Some(StoppedAt { lane: lane.clone(), reason: format!("откат интеграционного дерева не подтверждён: {}", message_of(&error)) })),
                Err(error) => Err(error),
            }
        };

        if let Some(reason) = red_check(status, lane, integration_root, check) {
            if let Some(found) = rollback_integration()? {
                stopped = Some(found);
                *retain = true;
            }
            mark(lane, &reason)?;
            recorder.record(LaneMergeResult::because(lane, "check_failed", reason))?;
            continue;
        }

        // Пункт могли забрать, пока шла проверка: наложенное снимается, исход не проставляется.
        if let Some(claimed_by) = foreign_owner(file, &item.slug, owner)? {
            if let Some(found) = rollback_integration()? {
                stopped = Some(found);
                *retain = true;
            }
            recorder.record(LaneMergeResult::foreign(lane, &item.slug, &claimed_by))?;
            continue;
        }

        // Файл очереди коммита — версия вершины и свой блок, а не живой файл
        // целиком: в нём незакоммиченные отметки соседних прогонов.
        if let (Ok(tip_queue), true) = (git(integration_root, &["show", &format!("HEAD:{queue_path}")]), file.exists()) {
            let live = live_text_with_done(file, read_backlog_file(file)?, &item.slug)?;
            fs::write(integration_root.join(&queue_path), with_own_block(&tip_queue, &live, &item.slug)?)?;
        }

        let committed = commit_all(integration_root, &commit_message(&item))?;
        let commit = current_commit(integration_root)?;
        if !committed {
            let reason = "дорожка не изменила дерево";
            mark(lane, reason)?;
            recorder.record(LaneMergeResult::because(lane, "no_contribution", reason))?;
            continue;
        }
        let copy = find_branch_worktree(cwd, branch)?;
        let recovery = json!({ "version": 2, "mode": "onto", "run_dir": text(run_dir), "lane": lane, "integration_dir": text(integration_dir) });
        let outcome = publish_onto_branch(
            &PublishOnto {
                repo_dir: cwd,
                branch,
                expected: &tip,
                commit: &commit,
                copy: copy.as_deref(),
                queue_paths: &queue_paths,
                queue_file: file,
                state_dir: &integration_dir.join("publication").join(lane),
                recovery_path,
                recovery: recovery.as_object().cloned().unwrap_or_default(),
                wait: options.wait,
            },
            &mut events,
            &|| {
                if file.exists() {
                    finish_item(file, COMMAND, &item.slug, None, owner, None)?;
                }
                Ok(())
            },
        )?;
        if let OntoOutcome::BranchMoved { expected, actual } = outcome {
            // Вершины названы первыми: причину срежет предел поля очереди с хвоста.
            let reason = format!("ветка {branch} сдвинулась мимо сведения: ожидалась вершина {expected}, сейчас {actual}; коммит дорожки {commit} сохранён в интеграционном дереве {}", integration_root.display());
            mark(lane, &reason)?;
            recorder.record(LaneMergeResult::because(lane, "publication_conflict", reason.clone()))?;
            stopped = Some(StoppedAt { lane: lane.clone(), reason });
            *retain = true;
            continue;
        }
        // Следующая дорожка ложится на коммит этой: интеграционное дерево уже на нём.
        tip = commit.clone();
        recorder.record(LaneMergeResult { slug: Some(item.slug.clone()), repos: Some(vec![".".to_string()]), commits: Some(IndexMap::from([(".".to_string(), commit)])), ..LaneMergeResult::plain(lane, "merged") })?;
    }
    Ok(recorder.results)
}

/// Свести дорожки прогона. Составной прогон (`project.nested_repos`, якорь
/// `composite`) — отказ: этот перенос его не ведёт.
pub fn merge_lanes(options: &MergeLanesOptions) -> Result<Vec<LaneMergeResult>> {
    if !options.nested_repos.is_empty() {
        return Err(anyhow!("сведение составного прогона (project.nested_repos) на Rust не перенесено"));
    }
    assert_onto_applicable(options)?;
    // Раньше проверки `preserve_local_changes`: `--onto` не зависит от того, как
    // объявлен pipeline, — база и публикация у него свои.
    if let Some(branch) = options.onto {
        return merge_lanes_onto(options, branch);
    }
    match publication_of(options.paths) {
        Some(policy) if policy.preserve_local_changes => merge_lanes_isolated(options, &policy),
        _ => merge_lanes_legacy(options),
    }
}
