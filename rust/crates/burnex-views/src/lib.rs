//! Модели экранов прогонов сервера интерфейса: чистые функции от корня прогонов
//! и параметров запроса, возвращающие тот же JSON, что сервер Node
//! (`src/parts/ui/`). Ошибка — пара «код ответа, текст поля `error`».
//!
//! Параметры запроса передаются парами «имя, значение» в порядке строки
//! запроса, уже раскодированными. Функции ничего не пишут на диск: догон
//! хранилища расхода, который у Node дописывает `usage.sqlite`, здесь
//! накладывается в памяти.

pub mod feeds;
pub mod ledger;
pub mod output;
pub mod overview;
pub mod reader;
pub mod removal;
pub mod select;
pub mod snapshot;
pub mod store;
pub mod transcript;
pub mod usage;

use std::path::Path;

use burnex_base::units::{Amount, js_to_number, parse_duration};
use serde_json::{Value, json};

use output::StepOutputQuery;
use reader::{Paths, is_safe_segment, parse_run_address};
use select::Traits;
use store::Records;

pub use transcript::{merge_tool_outcomes, parse_transcript};

/// Ответ маршрута: тело либо код и текст ошибки.
pub type Reply = Result<Value, (u16, String)>;

/// Параметры строки запроса.
pub type Query = [(String, String)];

/// Потолок числа адресов в одном отборе.
const MAX_RUN_ADDRESSES: usize = 500;

/// Потолок тела запроса у сервера Node.
const MAX_BODY_BYTES: usize = 64 * 1024;

fn get<'a>(query: &'a Query, name: &str) -> Option<&'a str> {
    query.iter().find(|(key, _)| key == name).map(|(_, value)| value.as_str())
}

fn get_all<'a>(query: &'a Query, name: &str) -> Vec<&'a str> {
    query.iter().filter(|(key, _)| key == name).map(|(_, value)| value.as_str()).collect()
}

fn refuse<T>(code: u16, message: impl Into<String>) -> Result<T, (u16, String)> {
    Err((code, message.into()))
}

/// Параметр как неотрицательное целое: `Ok(None)` — параметра нет, `Err` — значение негодно.
fn non_negative_int(query: &Query, name: &str) -> Result<Option<u64>, ()> {
    let Some(raw) = get(query, name) else { return Ok(None) };
    let value = js_to_number(raw);
    if value.is_finite() && value.fract() == 0.0 && value >= 0.0 { Ok(Some(value as u64)) } else { Err(()) }
}

/// Положительное целое либо отказ с текстом `message`.
fn positive_int(query: &Query, name: &str, message: &str) -> Result<Option<u64>, (u16, String)> {
    match non_negative_int(query, name) {
        Ok(Some(0)) | Err(()) => refuse(400, message),
        Ok(value) => Ok(value),
    }
}

/// Хранилище расхода; отказ чтения базы — ответ 500 обработчика маршрута.
///
/// Демон Node при старте переносит в хранилище все кончившиеся прогоны корня; здесь
/// тот же перенос накладывается в памяти, чтобы порядок записей (а с ним порядок
/// сложения дробных сумм) был тем же.
fn store_of(runs_root: &Path, route: &str) -> Result<Records, (u16, String)> {
    let mut records = store::read_usage_store(runs_root).map_err(|message| (500, format!("Handler failed for GET {route}: {message}")))?;
    store::catch_up_store(runs_root, None, &mut records);
    Ok(records)
}

/// Тело ответа об ошибке: `{ error }`, а у незнакомого признака отбора ещё и подсказка.
pub fn error_body(route: &str, message: &str) -> Value {
    if message.starts_with("Unknown selection trait: ") {
        let allowed = if route == "/api/usage-records" { "failed" } else { "abandoned, failed" };
        return json!({ "error": message, "hint": format!("Allowed traits: {allowed}") });
    }
    json!({ "error": message })
}

/// `GET /api/overview`: проекты и прогоны на момент `now_ms`.
pub fn overview(runs_root: &Path, now_ms: i64) -> Reply {
    Ok(overview::build_overview(runs_root, &store_of(runs_root, "/api/overview")?, now_ms))
}

/// `GET /api/run?run=<проект>/<прогон>`: снимок прогона по каталогу, а без каталога — по записи хранилища.
pub fn run(runs_root: &Path, query: &Query) -> Reply {
    let Some((key, run_id)) = parse_run_address(get(query, "run")) else { return refuse(400, "Run address must look like <project>/<run>") };
    let paths = Paths::new(runs_root, &key, &run_id);
    if paths.dir.exists() {
        return Ok(snapshot::build_snapshot(&paths));
    }
    match store_of(runs_root, "/api/run")?.get(&format!("{key}/{run_id}")) {
        Some(record) => Ok(snapshot::build_snapshot_from_record(record, &key)),
        None => refuse(404, format!("Run {run_id} not found")),
    }
}

/// `GET /api/file?run=…&path=…[&side=head]`: файл каталога прогона, не больше потолка.
pub fn file(runs_root: &Path, query: &Query) -> Reply {
    let (Some((key, run_id)), Some(requested)) = (parse_run_address(get(query, "run")), get(query, "path")) else {
        return refuse(400, "Parameters run=<project>/<run> and path are required");
    };
    let paths = Paths::new(runs_root, &key, &run_id);
    if !paths.dir.exists() {
        return refuse(404, format!("Run {run_id} not found"));
    }
    output::read_journal_file(&paths.dir, requested, get(query, "side") != Some("head"))
}

/// Адрес шага прогона: `run`, `job`, `step` и необязательный `pass`.
fn step_address<'a>(runs_root: &Path, query: &'a Query) -> Result<(Paths, &'a str, &'a str), (u16, String)> {
    let (Some((key, run_id)), Some(job), Some(step)) = (parse_run_address(get(query, "run")), get(query, "job"), get(query, "step")) else {
        return refuse(400, "Parameters run=<project>/<run>, job and step (single layout segments) are required");
    };
    if !is_safe_segment(job) || !is_safe_segment(step) {
        return refuse(400, "Parameters run=<project>/<run>, job and step (single layout segments) are required");
    }
    let paths = Paths::new(runs_root, &key, &run_id);
    if !paths.dir.exists() {
        return refuse(404, format!("Run {run_id} not found"));
    }
    Ok((paths, job, step))
}

/// `GET /api/step-output`: вывод шага по логическому адресу и смещениям.
pub fn step_output(runs_root: &Path, query: &Query) -> Reply {
    let (paths, job, step) = step_address(runs_root, query)?;
    let attempt = positive_int(query, "attempt", "attempt must be a positive integer")?;
    let pass = positive_int(query, "pass", "pass must be a positive integer")?;
    let participant = get(query, "participant");
    if participant.is_some_and(|participant| !is_safe_segment(participant)) {
        return refuse(400, "participant must be a single layout segment");
    }
    let round_message = "round must be a positive integer and needs participant";
    let round = positive_int(query, "round", round_message)?;
    if round.is_some() && participant.is_none() {
        return refuse(400, round_message);
    }
    let thread = get(query, "thread");
    if thread.is_some_and(|thread| !is_safe_segment(thread) || round.is_none()) {
        return refuse(400, "thread must be a single layout segment and needs participant and round");
    }
    let (Ok(stdout_offset), Ok(stderr_offset)) = (non_negative_int(query, "stdoutOffset"), non_negative_int(query, "stderrOffset")) else {
        return refuse(400, "stdoutOffset and stderrOffset must be non-negative numbers");
    };
    let address = StepOutputQuery { attempt, pass, participant: participant.map(str::to_string), round, thread: thread.map(str::to_string), stdout_offset, stderr_offset };
    output::read_step_output(&paths, job, step, &address).or_else(|_| refuse(404, "Step output cannot be read"))
}

/// `GET /api/review-feed`: лента шага `review`.
pub fn review_feed(runs_root: &Path, query: &Query) -> Reply {
    let (paths, job, step) = step_address(runs_root, query)?;
    let pass = positive_int(query, "pass", "pass must be a positive integer")?;
    feeds::read_review_feed(&paths, job, step, pass).ok_or_else(|| (404, format!("Step {job}/{step} has no review record")))
}

/// `GET /api/discuss-feed`: лента шага `discuss`.
pub fn discuss_feed(runs_root: &Path, query: &Query) -> Reply {
    let (paths, job, step) = step_address(runs_root, query)?;
    let pass = positive_int(query, "pass", "pass must be a positive integer")?;
    feeds::read_discuss_feed(&paths, job, step, pass).ok_or_else(|| (404, format!("Step {job}/{step} has no discuss record")))
}

/// Срок `older-than` в миллисекундах.
fn older_than(query: &Query) -> Result<Option<f64>, (u16, String)> {
    let Some(text) = get(query, "older-than") else { return Ok(None) };
    parse_duration(Amount::Text(text), Some("older-than")).map(Some).map_err(|fault| (400, fault.message))
}

/// Ключ проекта из параметра `project`.
fn project_of(query: &Query) -> Result<Option<&str>, (u16, String)> {
    match get(query, "project") {
        Some(project) if !is_safe_segment(project) => refuse(400, "Project key must be a single layout segment"),
        project => Ok(project),
    }
}

/// `GET /api/runs`: отбор прогонов к удалению — по признакам (`trait`, `older-than`,
/// `project`) либо по явным адресам (`run`, повторяемый). Только отчёт.
pub fn runs(runs_root: &Path, query: &Query, now_ms: i64) -> Reply {
    let addresses = get_all(query, "run");
    if !addresses.is_empty() {
        if ["trait", "older-than", "project"].iter().any(|name| get(query, name).is_some()) {
            return refuse(400, "The run parameter cannot be combined with trait, older-than or project: an address list and a trait are different selection modes");
        }
        let mut distinct: Vec<&str> = Vec::new();
        for value in addresses {
            if !distinct.contains(&value) {
                distinct.push(value);
            }
        }
        if distinct.len() > MAX_RUN_ADDRESSES {
            return refuse(413, format!("The address list exceeds the limit of {MAX_RUN_ADDRESSES}"));
        }
        let mut parsed = Vec::new();
        for value in distinct {
            match parse_run_address(Some(value)) {
                Some(address) => parsed.push(address),
                None => return refuse(400, format!("Run address must look like <project>/<run>: {value}")),
            }
        }
        let records = store_of(runs_root, "/api/runs")?;
        return Ok(select::select_by_addresses(runs_root, &parsed, &records, now_ms));
    }

    let mut traits = Traits { abandoned: false, failed: false, older_than_ms: None };
    for name in get_all(query, "trait") {
        match name {
            "abandoned" => traits.abandoned = true,
            "failed" => traits.failed = true,
            unknown => return refuse(400, format!("Unknown selection trait: {unknown}")),
        }
    }
    traits.older_than_ms = older_than(query)?;
    let project = project_of(query)?;
    let records = store_of(runs_root, "/api/runs")?;
    Ok(select::select_candidates(runs_root, &traits, project, &records, now_ms))
}

/// `GET /api/usage[?days=N]`: расход поперёк прогонов за период.
pub fn usage(runs_root: &Path, query: &Query, now_ms: i64) -> Reply {
    let days = match non_negative_int(query, "days") {
        Ok(days) if days.is_none_or(|days| days > 0 && days <= usage::MAX_USAGE_DAYS) => days,
        _ => return refuse(400, format!("days must be a positive integer not greater than {}", usage::MAX_USAGE_DAYS)),
    };
    let records = store_of(runs_root, "/api/usage")?;
    let overview = overview::build_overview(runs_root, &records, now_ms);
    Ok(usage::build_usage(runs_root, &overview, &records, days, now_ms))
}

/// `GET /api/usage-records`: отбор записей хранилища расхода к снятию. Только отчёт.
pub fn usage_records(runs_root: &Path, query: &Query, now_ms: i64) -> Reply {
    let mut failed = false;
    for name in get_all(query, "trait") {
        if name != "failed" {
            return refuse(400, format!("Unknown selection trait: {name}"));
        }
        failed = true;
    }
    let older_than_ms = older_than(query)?;
    let project = project_of(query)?;
    let records = store_of(runs_root, "/api/usage-records")?;
    Ok(select::select_usage_records(&records, failed, older_than_ms, project, now_ms))
}

/// Тело изменяющего запроса: пустое — `{}`.
fn body_json(body: &str) -> Result<Value, (u16, String)> {
    if body.len() > MAX_BODY_BYTES {
        return refuse(413, "Request body is too large");
    }
    serde_json::from_str(if body.is_empty() { "{}" } else { body }).or_else(|_| refuse(400, "Request body is not valid JSON"))
}

/// Отказ обработчика, который у Node уходит ответом 500.
fn handler_failed(route: &str, message: String) -> (u16, String) {
    (500, format!("Handler failed for DELETE {route}: {message}"))
}

/// Список адресов поля `name` тела запроса.
fn address_list(parsed: &Value, name: &str, what: &str) -> Result<Vec<(String, String)>, (u16, String)> {
    let list: Option<Vec<&str>> = parsed.get(name).and_then(Value::as_array).and_then(|list| list.iter().map(Value::as_str).collect());
    let Some(list) = list else { return refuse(400, format!("Request body must carry an address list: {{ \"{name}\": string[] }}")) };
    if name == "runs" {
        stats_field(parsed)?;
    }
    if list.len() > MAX_RUN_ADDRESSES {
        return refuse(413, format!("The address list exceeds the limit of {MAX_RUN_ADDRESSES}"));
    }
    list.into_iter().map(|value| parse_run_address(Some(value)).ok_or_else(|| (400, format!("{what} address must look like <project>/<run>: {value}")))).collect()
}

/// Поле `stats` тела группового удаления.
fn stats_field(parsed: &Value) -> Result<removal::Stats, (u16, String)> {
    match parsed.get("stats") {
        None => Ok(removal::Stats::Keep),
        Some(Value::String(stats)) if stats == "keep" => Ok(removal::Stats::Keep),
        Some(Value::String(stats)) if stats == "drop" => Ok(removal::Stats::Drop),
        Some(_) => refuse(400, "The stats field must be keep or drop"),
    }
}

/// `DELETE /api/run?run=<проект>/<прогон>[&stats=keep|drop]`: снять прогон из истории. Идущий прогон не удаляется.
pub fn delete_run(runs_root: &Path, query: &Query) -> Reply {
    let Some((key, run_id)) = parse_run_address(get(query, "run")) else { return refuse(400, "Run address must look like <project>/<run>") };
    let stats = match get(query, "stats") {
        None | Some("keep") => removal::Stats::Keep,
        Some("drop") => removal::Stats::Drop,
        Some(_) => return refuse(400, "stats must be keep or drop"),
    };
    if !Paths::new(runs_root, &key, &run_id).dir.exists() {
        return refuse(404, format!("Run {run_id} not found"));
    }
    match removal::remove_run_with_stats(runs_root, &key, &run_id, stats).map_err(|message| handler_failed("/api/run", message))? {
        Some(body) => Ok(body),
        None => refuse(409, "The run is in progress: stop it before deleting"),
    }
}

/// `DELETE /api/runs`: групповое удаление по явному списку адресов `{ "runs": [...], "stats"? }`.
pub fn delete_runs(runs_root: &Path, body: &str) -> Reply {
    let parsed = body_json(body)?;
    let addresses = address_list(&parsed, "runs", "Run")?;
    removal::remove_runs(runs_root, &addresses, stats_field(&parsed)?).map_err(|message| handler_failed("/api/runs", message))
}

/// `DELETE /api/usage-records`: снять записи хранилища расхода по списку `{ "records": [...] }`; файлов прогонов не трогает.
pub fn delete_usage_records(runs_root: &Path, body: &str) -> Reply {
    let parsed = body_json(body)?;
    let addresses: Vec<String> = address_list(&parsed, "records", "Record")?.into_iter().map(|(key, run_id)| format!("{key}/{run_id}")).collect();
    let failed = |message| handler_failed("/api/usage-records", message);
    let before = store::read_usage_store(runs_root).map_err(failed)?;
    let removed = ledger::remove_usage_records(runs_root, &addresses).map_err(failed)?;
    let outcomes: Vec<Value> = addresses.iter().map(|address| json!({ "address": address, "outcome": if before.contains_key(address) { "removed" } else { "skipped_missing" } })).collect();
    Ok(json!({ "outcomes": outcomes, "removed": removed }))
}

/// Итог шага для `GET /api/design-render`: работа, шаг, формат и разобранный `output.json`.
pub struct DesignOutput {
    pub job: String,
    pub step: String,
    pub format: String,
    pub output: Value,
}

/// Адрес и итог шага, который просят отрендерить. Формат — `html` либо `openspec`.
pub fn design_output(runs_root: &Path, query: &Query) -> Result<DesignOutput, (u16, String)> {
    let (paths, job, step) = step_address(runs_root, query)?;
    let pass = positive_int(query, "pass", "pass must be a positive integer")?;
    let format = get(query, "format").unwrap_or_default();
    if !matches!(format, "html" | "openspec") {
        return refuse(400, "format must be one of: html, openspec");
    }
    let output = reader::find_step_dir(&paths, job, step, pass).and_then(|dir| reader::read_json(&dir.join("output.json")));
    match output {
        Some(output) => Ok(DesignOutput { job: job.to_string(), step: step.to_string(), format: format.to_string(), output }),
        None => refuse(404, format!("Step {job}/{step} has no output")),
    }
}
