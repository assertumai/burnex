//! Хранилище расхода (`usage.sqlite` и прежний `usage.ndjson`) — только чтение.
//! Запись хранилища собирается тем же правилом, что в
//! `src/parts/pipeline/run/journal/usageStore.ts`; догон (`catchUp…`) у Node
//! дописывает базу, здесь он накладывается в памяти и базу не трогает.

use std::fs;
use std::path::Path;

use burnex_journal::{RunManifest, RunStatus, UsageRecord, UsageRecordPipeline, UsageRecordProject, UsageRecordTotal, UsageReport, UsageStoreJobSlice, UsageStoreModelSlice, UsageStoreStepSlice};
use indexmap::IndexMap;
use rusqlite::{Connection, OpenFlags};
use serde_json::Number;

use crate::reader::{Paths, float, is_run_alive, list_projects, list_runs, read_manifest_soft, read_status_soft, read_usage_soft};

/// Доля расхода, чью модель назвать нечем.
pub const UNKNOWN_MODEL: &str = "model not reported";

/// Записи хранилища по адресу `<ключ проекта>/<прогон>`, в порядке таблицы.
pub type Records = IndexMap<String, UsageRecord>;

fn address_of(record: &UsageRecord) -> String {
    format!("{}/{}", record.project.key, record.run_id)
}

fn parse_record(line: &str) -> Option<UsageRecord> {
    serde_json::from_str(line).ok()
}

/// Прочитать хранилище. Прежний файл и база сводятся так же, как это делает
/// перенос у Node: запись нового движка и снятый адрес важнее строки файла.
pub fn read_usage_store(runs_root: &Path) -> Result<Records, String> {
    let mut legacy = Records::new();
    if let Ok(text) = fs::read_to_string(runs_root.join("usage.ndjson")) {
        for line in text.split('\n').filter(|line| !line.trim().is_empty()) {
            if let Some(record) = parse_record(line) {
                legacy.insert(address_of(&record), record);
            }
        }
    }
    let database = runs_root.join("usage.sqlite");
    if !database.exists() {
        return Ok(legacy);
    }
    let failure = |error: rusqlite::Error| error.to_string();
    let db = Connection::open_with_flags(&database, OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(failure)?;
    let version: i64 = db.query_row("PRAGMA user_version", [], |row| row.get(0)).map_err(failure)?;
    if version > 1 {
        return Err(format!("Unsupported usage database schema version: {version}"));
    }
    // Пустой файл версии 0 остаётся после отказа создания схемы.
    if version != 1 {
        return Ok(legacy);
    }
    let mut records = Records::new();
    let mut statement = db.prepare("SELECT address, record, source FROM usage_records").map_err(failure)?;
    let rows = statement.query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?, row.get::<_, String>(2)?))).map_err(failure)?;
    for row in rows {
        let (address, record, source) = row.map_err(failure)?;
        let from_file = legacy.shift_remove(&address);
        let Some(text) = record else { continue };
        let stored = match (source.as_str(), from_file) {
            ("legacy", Some(newer)) => Some(newer),
            _ => parse_record(&text),
        };
        if let Some(stored) = stored {
            records.insert(address_of(&stored), stored);
        }
    }
    // Хвост прежнего файла, ещё не перенесённый в базу.
    records.extend(legacy);
    Ok(records)
}

/// Разложить известный итог по долям — `spread` из `usageSpread.ts`.
pub fn spread(shares: &IndexMap<String, f64>, total: f64, integral: bool) -> IndexMap<String, f64> {
    let sum: f64 = shares.values().fold(0.0, |sum, value| sum + value);
    let mut result = IndexMap::new();
    if sum <= total {
        for (model, value) in shares {
            if *value > 0.0 {
                result.insert(model.clone(), *value);
            }
        }
        let remainder = total - sum;
        if remainder > 0.0 {
            *result.entry(UNKNOWN_MODEL.to_string()).or_insert(0.0) += remainder;
        }
        return result;
    }
    let (mut exact, mut given) = (0.0, 0.0);
    for (model, value) in shares {
        exact += (value / sum) * total;
        let upto = if integral { burnex_base::units::js_round(exact) } else { exact };
        let share = upto - given;
        given = upto;
        if share > 0.0 {
            result.insert(model.clone(), share);
        }
    }
    result
}

/// Разложение сводки по моделям: токены, деньги, число попыток без цены и было ли что раскладывать.
pub struct Breakdown {
    pub tokens: IndexMap<String, f64>,
    pub cost: IndexMap<String, f64>,
    /// Попытки без цены либо с неполной ценой — счёт записи хранилища.
    pub cost_unreported: i64,
    /// Попытки без поля цены — счёт экрана расхода для прогона без записи.
    pub cost_missing: i64,
    pub attempts: usize,
}

pub fn breakdown(report: Option<&UsageReport>, total_tokens: f64, total_cost: f64) -> Breakdown {
    let (mut tokens, mut cost) = (IndexMap::new(), IndexMap::new());
    let (mut attempts, mut cost_unreported, mut cost_missing) = (0, 0, 0);
    for attempt in report.into_iter().flat_map(|report| report.jobs.values()).flat_map(|job| job.steps.values()).flat_map(|step| &step.attempts) {
        attempts += 1;
        let model = attempt.model.clone().unwrap_or_else(|| UNKNOWN_MODEL.to_string());
        *tokens.entry(model.clone()).or_insert(0.0) += float(&attempt.billable_tokens);
        if attempt.cost_usd.is_none() {
            cost_missing += 1;
        }
        if attempt.cost_usd.is_none() || attempt.cost_incomplete.is_some() {
            cost_unreported += 1;
        }
        if let Some(value) = &attempt.cost_usd {
            *cost.entry(model).or_insert(0.0) += float(value);
        }
    }
    Breakdown { tokens: spread(&tokens, total_tokens, true), cost: spread(&cost, total_cost, false), cost_unreported, cost_missing, attempts }
}

fn number(value: f64) -> Number {
    match burnex_base::units::json_number(value) {
        serde_json::Value::Number(number) => number,
        _ => Number::from(0),
    }
}

/// Запись хранилища из манифеста, состояния и сводки расхода прогона.
pub fn usage_record(key: &str, manifest: &RunManifest, status: &RunStatus, report: &UsageReport) -> UsageRecord {
    let shares = breakdown(Some(report), float(&report.total.billable_tokens), report.total.cost_usd.as_ref().map_or(0.0, float));
    let mut models: IndexMap<String, UsageStoreModelSlice> = IndexMap::new();
    for (model, tokens) in &shares.tokens {
        models.insert(model.clone(), UsageStoreModelSlice { billable_tokens: number(*tokens), cost_usd: None, rest: IndexMap::new() });
    }
    for (model, cost) in &shares.cost {
        let tokens = models.get(model).map_or(Number::from(0), |slice| slice.billable_tokens.clone());
        models.insert(model.clone(), UsageStoreModelSlice { billable_tokens: tokens, cost_usd: Some(number(*cost)), rest: IndexMap::new() });
    }
    let jobs = report
        .jobs
        .iter()
        .map(|(job_id, job)| {
            let steps = job
                .steps
                .iter()
                .map(|(step_id, step)| {
                    let slice = UsageStoreStepSlice {
                        billable_tokens: step.billable_tokens.clone(),
                        wallclock_ms: step.wallclock_ms.clone(),
                        cost_usd: step.cost_usd.clone(),
                        cost_source: step.cost_source,
                        rest: IndexMap::new(),
                    };
                    (step_id.clone(), slice)
                })
                .collect();
            let slice = UsageStoreJobSlice {
                billable_tokens: job.billable_tokens.clone(),
                wallclock_ms: job.wallclock_ms.clone(),
                cost_usd: job.cost_usd.clone(),
                cost_source: job.cost_source,
                steps,
                rest: IndexMap::new(),
            };
            (job_id.clone(), slice)
        })
        .collect();
    UsageRecord {
        format: 1,
        project: UsageRecordProject { key: key.to_string(), path: manifest.project_root.clone(), rest: IndexMap::new() },
        pipeline: UsageRecordPipeline { name: manifest.pipeline.clone(), file: manifest.pipeline_address.clone().unwrap_or_else(|| manifest.pipeline_file.clone()), rest: IndexMap::new() },
        run_id: manifest.run_id.clone(),
        started_at: manifest.started_at.clone(),
        finished_at: manifest.finished_at.clone(),
        status: status.status,
        total: UsageRecordTotal {
            tokens_in: report.total.tokens_in.clone(),
            tokens_out: report.total.tokens_out.clone(),
            cache_read: report.total.cache_read.clone(),
            cache_write: report.total.cache_write.clone(),
            billable_tokens: report.total.billable_tokens.clone(),
            wallclock_ms: report.total.wallclock_ms.clone(),
            cost_usd: report.total.cost_usd.clone(),
            cost_source: report.total.cost_source,
            rest: IndexMap::new(),
        },
        cost_catalog_as_of: report.cost_catalog_as_of.clone(),
        unreported: report.unreported.clone(),
        cost_unreported_attempts: shares.cost_unreported,
        models,
        jobs,
        rest: IndexMap::new(),
    }
}

/// Шаг догона: прогон без записи, чья сводка уже есть и который не жив, получает запись.
fn catch_up_run(runs_root: &Path, key: &str, run_id: &str, records: &mut Records) {
    let address = format!("{key}/{run_id}");
    if records.contains_key(&address) {
        return;
    }
    let paths = Paths::new(runs_root, key, run_id);
    if is_run_alive(&paths) {
        return;
    }
    let (Some(manifest), Some(status), Some(report)) = (read_manifest_soft(&paths).data, read_status_soft(&paths).data, read_usage_soft(&paths).data) else { return };
    let record = usage_record(key, &manifest, &status, &report);
    records.insert(address_of(&record), record);
}

/// Догон по области: один проект либо все проекты корня.
pub fn catch_up_store(runs_root: &Path, project: Option<&str>, records: &mut Records) {
    let keys: Vec<String> = match project {
        Some(key) => vec![key.to_string()],
        None => list_projects(runs_root).into_iter().map(|(key, _)| key).collect(),
    };
    for key in keys {
        for run_id in list_runs(runs_root, &key) {
            catch_up_run(runs_root, &key, &run_id, records);
        }
    }
}
