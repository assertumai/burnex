//! Вывод команд `status` и `usage`: строка в строку как у команд TypeScript
//! (`src/parts/pipeline/commands/status.ts`, `usage.ts`).

use std::fs;
use std::path::Path;

use anyhow::{Context, Result, bail};
use serde::Serialize;
use serde_json::{Number, Value};

use burnex_base::units::{format_columns, format_duration, format_money, format_tokens, format_usd, js_number};
use crate::{
    AttemptRecord, BudgetDimension, BudgetStateExceeded, CostSource, JobRecord, Run, RunStatus, StatusValue, UsageAttemptReport,
    UsageReportJobsValue, alive,
};

const DASH: &str = "—";

fn num(value: &Number) -> f64 {
    value.as_f64().unwrap_or(0.0)
}

/// Значение перечня так, как оно записано в журнале.
fn wire<T: Serialize>(value: &T) -> String {
    serde_json::to_value(value).ok().and_then(|value| value.as_str().map(str::to_string)).unwrap_or_default()
}

fn label(status: StatusValue) -> &'static str {
    match status {
        StatusValue::Pending => "ожидает",
        StatusValue::Running => "идёт",
        StatusValue::Success => "успех",
        StatusValue::Failed => "отказ",
        StatusValue::Skipped => "пропущена",
        StatusValue::Canceled => "отменена",
        StatusValue::BudgetExceeded => "бюджет исчерпан",
    }
}

fn estimate_mark(source: Option<CostSource>) -> &'static str {
    if matches!(source, Some(CostSource::Catalog | CostSource::Mixed)) { "≈" } else { "" }
}

fn estimate_note(as_of: &str) -> String {
    format!("≈ — оценка по каталогу цен от {as_of}")
}

fn merge_sources(sources: impl IntoIterator<Item = Option<CostSource>>) -> Option<CostSource> {
    let mut merged = None;
    for source in sources.into_iter().flatten() {
        merged = match merged {
            None => Some(source),
            Some(seen) if seen == source => Some(seen),
            Some(_) => Some(CostSource::Mixed),
        };
    }
    merged
}

fn status_of(run: &Run) -> Result<&RunStatus> {
    run.status.as_ref().with_context(|| format!("Не удалось прочитать {}: файла нет", run.paths.status().display()))
}

/// Строки команды `status` и её код возврата.
pub fn status_lines(run: &Run) -> Result<(Vec<String>, i32)> {
    let status = status_of(run)?;
    let mut out = Vec::new();
    let sleeping = status.status == StatusValue::Running && status.wake_at.is_some();
    out.push(format!("прогон {}  {}  {}", crate::short_run_id(&status.run_id), status.pipeline, if sleeping { "спит" } else { label(status.status) }));
    out.push(format!("каталог: {}", run.paths.dir.display()));
    if let Some(engine) = run.manifest.as_ref().and_then(|manifest| manifest.engine.as_ref()) {
        out.push(format!("движок: {} → {}{}", engine.root, engine.entry, if engine.pinned { " (снимок)" } else { "" }));
    }
    if let (true, Some(wake_at)) = (sleeping, &status.wake_at) {
        out.push(format!("проснётся: {wake_at}"));
    }
    for entry in status.awaiting.iter().flatten() {
        let outcomes: Vec<&str> = entry.outcomes.keys().map(String::as_str).collect();
        let deadline = entry.deadline.as_ref().map(|deadline| format!(", срок: {deadline}")).unwrap_or_default();
        out.push(format!("ждёт решения: {}/{} — исходы: {}{deadline}", entry.job, entry.step, outcomes.join(", ")));
    }

    let rows: Vec<Vec<String>> = status
        .jobs
        .iter()
        .map(|job| {
            let detail = if job.status == StatusValue::Failed { failure_detail(job) } else { job.reason.clone().unwrap_or_default() };
            let detail = match job.attempts {
                Some(attempts) => format!("{detail} (попыток работы: {attempts})").trim_start().to_string(),
                None => detail,
            };
            vec![format!("  {}", job.id), label(job.status).to_string(), detail]
        })
        .collect();
    out.extend(format_columns(&rows));

    for entry in status.loops.iter().flatten() {
        let verdict = entry.verdict.as_ref().map(|verdict| format!("{}, ", wire(verdict))).unwrap_or_default();
        let cause = entry.cause.as_ref().map(|cause| format!(" [{}]", wire(cause))).unwrap_or_default();
        let reason = entry.reason.as_ref().map(|reason| format!(" — {reason}")).unwrap_or_default();
        out.push(format!("цикл {}: {verdict}проход {} из {}, {}{cause}{reason}", entry.id, entry.iterations, entry.max_iterations, label(entry.status)));
    }

    let budget = &status.budget;
    let limit = budget.tokens_limit.as_ref().map_or(DASH.to_string(), |limit| format_tokens(num(limit)));
    let cost_limit = budget.cost_limit_usd.as_ref().map_or(DASH.to_string(), |limit| format_usd(num(limit)));
    out.push(format!(
        "расход: {} из {limit} токенов, {}{} из {cost_limit}, {}",
        format_tokens(num(&budget.tokens_used)),
        estimate_mark(budget.cost_source),
        format_usd(budget.cost_used_usd.as_ref().map_or(0.0, num)),
        format_duration(num(&budget.wallclock_ms)),
    ));
    if let Some(as_of) = &budget.cost_catalog_as_of {
        out.push(estimate_note(as_of));
    }
    if let Some(count) = budget.cost_unreported_attempts.as_ref().map(num).filter(|count| *count > 0.0) {
        out.push(format!("цена неполна: {} попыток без сообщённой цены", js_number(count)));
    }
    if let Some(exceeded) = &budget.exceeded {
        out.push(format!("потолок перейдён: {}", describe_exceeded(exceeded)));
    }

    let mut lanes: Vec<String> = status.jobs.iter().filter_map(|job| job.lane.clone()).chain(merged_lanes(&run.paths.dir)).collect();
    lanes.sort();
    lanes.dedup();
    for lane in lanes {
        out.push(format!("дорожка {lane}: {}", describe_lane_merge(&run.paths.dir, &lane)?));
    }
    if let Some(resume) = &status.resume {
        out.push(format!("продолжить: {}", resume.command));
    }
    Ok((out, if status.status == StatusValue::Failed { 1 } else { 0 }))
}

fn describe_exceeded(exceeded: &BudgetStateExceeded) -> String {
    let (used, limit) = (num(&exceeded.used), num(&exceeded.limit));
    let amounts = match exceeded.dimension {
        None => format!("израсходовано {} при потолке {}", js_number(used), js_number(limit)),
        Some(BudgetDimension::Tokens) => format!("передано {} трафика при потолке {}", format_tokens(used), format_tokens(limit)),
        Some(BudgetDimension::Cost) => format!("потрачено {} при потолке {}", format_money(used), format_money(limit)),
        Some(BudgetDimension::Wallclock) => format!("прошло {} при потолке {}", format_duration(used), format_duration(limit)),
        Some(BudgetDimension::RateLimit) => format!("окно лимитов израсходовано на {}% при потолке {}%", js_number(used), js_number(limit)),
    };
    format!("{}: {amounts} ({}/{})", exceeded.scope, exceeded.job, exceeded.step)
}

fn failure_detail(job: &JobRecord) -> String {
    if let Some(failed) = job.steps.iter().find(|step| step.status == StatusValue::Failed) {
        let attempt = failed.attempts.last();
        let reason = attempt.and_then(|attempt| attempt.reason.clone()).or_else(|| failed.reason.clone()).unwrap_or_default();
        let tail = if reason.is_empty() { String::new() } else { format!(": {reason}") };
        return format!("шаг {}, попытка {}{tail}", failed.id, attempt.map_or(1, |attempt| attempt.attempt));
    }
    if let Some(checks) = &job.last_check {
        let names: Vec<&str> = checks.iter().filter(|item| !item.passed && item.hard).map(|item| item.predicate.as_str()).collect();
        if !names.is_empty() {
            return format!("check не пройден: {}", names.join(", "));
        }
    }
    job.reason.clone().unwrap_or_default()
}

/// Дорожки, у которых в каталоге прогона есть запись сведения `merge-<дорожка>.json`.
fn merged_lanes(run_dir: &Path) -> Vec<String> {
    let Ok(entries) = fs::read_dir(run_dir) else { return Vec::new() };
    entries
        .flatten()
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter_map(|name| name.strip_prefix("merge-").and_then(|rest| rest.strip_suffix(".json")).filter(|lane| !lane.is_empty()).map(str::to_string))
        .collect()
}

const MERGE_KINDS: &[&str] = &[
    "merged", "empty", "no_item", "unfit", "conflict", "publication_conflict", "check_failed", "no_contribution", "not_reached", "already_merged",
    "foreign_owner",
];

fn describe_lane_merge(run_dir: &Path, lane: &str) -> Result<String> {
    let file = run_dir.join(format!("merge-{lane}.json"));
    if !file.exists() {
        return Ok("сведение не выполнялось".to_string());
    }
    let record: Value = fs::read_to_string(&file)
        .map_err(anyhow::Error::from)
        .and_then(|text| serde_json::from_str(&text).map_err(anyhow::Error::from))
        .with_context(|| format!("Не удалось прочитать запись сведения дорожки {lane}"))?;
    let text = |key: &str| record.get(key).and_then(Value::as_str);
    let Some(kind) = text("kind").filter(|kind| MERGE_KINDS.contains(kind)) else {
        bail!("Запись сведения дорожки {lane} не называет знакомого исхода ({})", file.display());
    };
    if text("at").is_none_or(str::is_empty) {
        bail!("Запись сведения дорожки {lane} не называет момента ({})", file.display());
    }
    let reason = text("reason").map(|reason| format!(": {reason}")).unwrap_or_default();
    Ok(match kind {
        "merged" => {
            let commits: Vec<String> = record
                .get("commits")
                .and_then(Value::as_object)
                .filter(|commits| commits.values().all(Value::is_string))
                .map(|commits| commits.iter().map(|(repo, sha)| format!("{repo}: {}", sha.as_str().unwrap_or_default())).collect())
                .unwrap_or_default();
            let commits = if commits.is_empty() { String::new() } else { format!(" (коммиты: {})", commits.join(", ")) };
            format!("сведена, пункт «{}»{commits}", text("slug").map_or("undefined".to_string(), str::to_string))
        }
        "already_merged" => format!("уже сведена ранее{}", text("slug").map(|slug| format!(", пункт «{slug}»")).unwrap_or_default()),
        "empty" => "пропущена — слот не заполнен".to_string(),
        "no_item" => "пропущена — пункт очереди ей не доставался".to_string(),
        "check_failed" => format!("не сведена, откачена{reason}"),
        "not_reached" => format!("не сведена, не пробована{reason}"),
        _ => format!("не сведена{reason}"),
    })
}

const COLUMNS: [&str; 10] = ["бэкенд", "модель", "вход", "выход", "чт. кэша", "зап. кэша", "время", "списано", "пик", "цена"];
const TIME: usize = 6;
const BILLABLE: usize = 7;
const PEAK: usize = 8;
const COST: usize = 9;

type Cost = (Option<f64>, Option<CostSource>);

fn tokens_cell(value: Option<f64>) -> String {
    value.map_or(DASH.to_string(), format_tokens)
}

fn time_cell(value: Option<f64>) -> String {
    value.map_or(DASH.to_string(), format_duration)
}

fn cost_cell((usd, source): Cost) -> String {
    usd.map_or(DASH.to_string(), |usd| format!("{}{}", estimate_mark(source), format_usd(usd)))
}

fn total_cells(billable: Option<f64>, wallclock: Option<f64>, cost: Cost) -> Vec<String> {
    let mut cells = vec![String::new(); COLUMNS.len()];
    cells[TIME] = time_cell(wallclock);
    cells[BILLABLE] = tokens_cell(billable);
    cells[COST] = cost_cell(cost);
    cells
}

/// Сумма, если сообщено всё; иначе величина неизвестна.
fn sum_or_unreported(values: impl IntoIterator<Item = Option<f64>>) -> Option<f64> {
    values.into_iter().try_fold(0.0, |sum, value| value.map(|value| sum + value))
}

fn row(head: String, cells: Vec<String>) -> Vec<String> {
    std::iter::once(head).chain(cells).collect()
}

/// Строки команды `usage`.
pub fn usage_lines(run: &Run) -> Result<Vec<String>> {
    let status = status_of(run)?;
    let summary = run.usage.as_ref().ok();
    let budget = &status.budget;
    let mut out = vec![format!("прогон {}  {}  {}", crate::short_run_id(&status.run_id), status.pipeline, wire(&status.status))];
    let total_cost: Cost = match summary.and_then(|summary| summary.total.cost_usd.as_ref()) {
        Some(usd) => (Some(num(usd)), summary.and_then(|summary| summary.total.cost_source)),
        None => (budget.cost_used_usd.as_ref().map(num), budget.cost_source),
    };
    out.push(format!(
        "расход: {} токенов, {}, {}",
        format_tokens(summary.map_or(num(&budget.tokens_used), |summary| num(&summary.total.billable_tokens))),
        format_duration(summary.map_or(num(&budget.wallclock_ms), |summary| num(&summary.total.wallclock_ms))),
        cost_cell(total_cost),
    ));

    let report_of = |job: &str| summary.and_then(|summary| summary.jobs.get(job));
    let mut rows = vec![row(String::new(), COLUMNS.iter().map(|name| name.to_string()).collect())];
    let mut printed_lanes: Vec<&str> = Vec::new();
    for job in &status.jobs {
        if let Some(lane) = job.lane.as_deref().filter(|lane| !printed_lanes.contains(lane)) {
            printed_lanes.push(lane);
            let reports: Vec<Option<&UsageReportJobsValue>> =
                status.jobs.iter().filter(|entry| entry.lane.as_deref() == Some(lane)).map(|entry| report_of(&entry.id)).collect();
            rows.push(row(
                lane.to_string(),
                total_cells(
                    sum_or_unreported(reports.iter().map(|report| report.map(|report| num(&report.billable_tokens)))),
                    sum_or_unreported(reports.iter().map(|report| report.map(|report| num(&report.wallclock_ms)))),
                    (
                        sum_or_unreported(reports.iter().map(|report| report.and_then(|report| report.cost_usd.as_ref().map(num)))),
                        merge_sources(reports.iter().map(|report| report.and_then(|report| report.cost_source))),
                    ),
                ),
            ));
        }
        let job_report = report_of(&job.id);
        rows.push(row(
            format!("  {}", job.id),
            total_cells(
                job_report.map(|report| num(&report.billable_tokens)),
                job_report.map(|report| num(&report.wallclock_ms)),
                (job_report.and_then(|report| report.cost_usd.as_ref().map(num)), job_report.and_then(|report| report.cost_source)),
            ),
        ));
        for attempt in 1..=job.attempts.unwrap_or(0) {
            rows.push(row(format!("    попытка работы {attempt}"), job_attempt_cells(job_report, attempt)));
        }
        for step in &job.steps {
            let step_report = job_report.and_then(|report| report.steps.get(&step.id));
            let reported: Option<Vec<&UsageAttemptReport>> = step_report.map(|report| {
                report.attempts.iter().filter(|entry| job.attempts.is_none() || entry.job_attempt == job.attempts).collect()
            });
            let mut cells = total_cells(
                step_report.map(|report| num(&report.billable_tokens)),
                step_report.map(|report| num(&report.wallclock_ms)),
                (step_report.and_then(|report| report.cost_usd.as_ref().map(num)), step_report.and_then(|report| report.cost_source)),
            );
            cells[PEAK] = tokens_cell(step_report.and_then(|report| report.peak_prefix_tokens.as_ref().map(num)));
            rows.push(row(format!("    {}", step.id), cells));
            for attempt in &step.attempts {
                rows.push(row(format!("      #{}", attempt.attempt), attempt_cells(attempt, reported.as_deref())));
            }
        }
    }
    out.extend(format_columns(&rows));

    let mut notes = Vec::new();
    let catalog = summary.and_then(|summary| summary.cost_catalog_as_of.as_ref()).or(budget.cost_catalog_as_of.as_ref());
    if let Some(as_of) = catalog {
        notes.push(estimate_note(as_of));
    }
    match &run.usage {
        Err(crate::Unavailable::Missing) => notes.push("сводка расхода ещё не записана".to_string()),
        Err(crate::Unavailable::Unreadable) => notes.push("сводка расхода не прочитана: usage.json не проходит текущую схему".to_string()),
        Ok(summary) => {
            if summary.partial == Some(true) {
                notes.push(
                    if alive::is_run_alive(run) {
                        "сводка накоплена на текущий момент: прогон идёт, величины ещё вырастут"
                    } else {
                        "сводка не подведена: прогон оборван, величины остались на момент обрыва"
                    }
                    .to_string(),
                );
            }
            if !summary.unreported.is_empty() {
                notes.push(format!("учёт неполон: не сообщено — {}", summary.unreported.join(", ")));
            }
        }
    }
    if let Some(count) = budget.cost_unreported_attempts.as_ref().map(num).filter(|count| *count > 0.0) {
        notes.push(format!("цена неполна: {} {} без сообщённой цены", js_number(count), plural_attempts(count as u64)));
    }
    if !notes.is_empty() {
        out.push(String::new());
        out.extend(notes);
    }
    Ok(out)
}

fn job_attempt_cells(report: Option<&UsageReportJobsValue>, job_attempt: i64) -> Vec<String> {
    let entries: Vec<&UsageAttemptReport> = report
        .into_iter()
        .flat_map(|report| report.steps.values())
        .flat_map(|step| &step.attempts)
        .filter(|entry| entry.job_attempt == Some(job_attempt))
        .collect();
    if entries.is_empty() {
        return total_cells(None, None, (None, None));
    }
    total_cells(
        Some(entries.iter().map(|entry| num(&entry.billable_tokens)).sum()),
        Some(entries.iter().map(|entry| num(&entry.wallclock_ms)).sum()),
        (sum_or_unreported(entries.iter().map(|entry| entry.cost_usd.as_ref().map(num))), merge_sources(entries.iter().map(|entry| entry.cost_source))),
    )
}

fn attempt_cells(attempt: &AttemptRecord, reported: Option<&[&UsageAttemptReport]>) -> Vec<String> {
    let Some(usage) = &attempt.usage else { return vec![DASH.to_string(); COLUMNS.len()] };
    let billable = reported.and_then(|entries| entries.iter().find(|entry| entry.attempt == attempt.attempt));
    // Цена попытки: посчитанная движком, иначе сообщённая бэкендом.
    let own_cost: Cost = match (&usage.cost_usd, &usage.reported_cost_usd) {
        (Some(usd), _) => (Some(num(usd)), Some(usage.cost_source.unwrap_or(CostSource::Reported))),
        (None, Some(usd)) => (Some(num(usd)), Some(CostSource::Reported)),
        (None, None) => (None, None),
    };
    vec![
        usage.backend.clone(),
        usage.model.clone().unwrap_or_else(|| DASH.to_string()),
        tokens_cell(usage.tokens_in.as_ref().map(num)),
        tokens_cell(usage.tokens_out.as_ref().map(num)),
        tokens_cell(usage.cache_read.as_ref().map(num)),
        tokens_cell(usage.cache_write.as_ref().map(num)),
        time_cell(Some(num(&usage.wallclock_ms))),
        tokens_cell(billable.map(|entry| num(&entry.billable_tokens))),
        tokens_cell(billable.and_then(|entry| entry.peak_prefix_tokens.as_ref()).or(usage.peak_prefix_tokens.as_ref()).map(num)),
        cost_cell(match billable.and_then(|entry| entry.cost_usd.as_ref().map(|usd| (Some(num(usd)), entry.cost_source))) {
            Some(cost) => cost,
            None => own_cost,
        }),
    ]
}

fn plural_attempts(count: u64) -> &'static str {
    match (count % 10, count % 100) {
        (1, rest) if rest != 11 => "попытка",
        (2..=4, rest) if !(10..20).contains(&rest) => "попытки",
        _ => "попыток",
    }
}
