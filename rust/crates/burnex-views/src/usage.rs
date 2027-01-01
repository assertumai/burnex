//! Расход поперёк прогонов (`GET /api/usage`) — `src/parts/ui/usage.ts`.

use std::path::Path;

use burnex_base::units::json_number;
use burnex_journal::clock;
use indexmap::IndexMap;
use serde_json::{Map, Value, json};

use crate::overview::overview_from_record;
use crate::reader::{Paths, date_ms, float, put, read_usage_soft};
use crate::store::{Records, UNKNOWN_MODEL, breakdown};

/// Наибольший период, который маршрут берётся считать.
pub const MAX_USAGE_DAYS: u64 = 3650;

/// Строка разреза для прогонов, чей пайплайн назвать нечем.
const NO_PIPELINE: &str = "без пайплайна";

fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let (era, year_of_era) = (year.div_euclid(400), year.rem_euclid(400));
    let day_of_year = (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + day - 1;
    era * 146_097 + year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year - 719_468
}

fn day_key(days: i64) -> String {
    // Полночь дня в UTC печатается той же датой.
    clock::iso(days * 86_400_000)[..10].to_string()
}

/// Номер календарного дня момента в часовом поясе процесса (не UTC).
fn local_day(ms: i64) -> i64 {
    let seconds = ms.div_euclid(1000) as libc::time_t;
    // SAFETY: `localtime_r` только заполняет переданную структуру.
    let parts = unsafe {
        let mut parts: libc::tm = std::mem::zeroed();
        libc::localtime_r(&seconds, &mut parts);
        parts
    };
    days_from_civil(i64::from(parts.tm_year) + 1900, i64::from(parts.tm_mon) + 1, i64::from(parts.tm_mday))
}

#[derive(Default, Clone)]
struct Delta {
    tokens: f64,
    cost: f64,
    sources: Option<Vec<Option<String>>>,
}

fn add_delta(map: &mut IndexMap<String, Delta>, model: &str, delta: &Delta) {
    let current = map.entry(model.to_string()).or_default();
    current.tokens += delta.tokens;
    current.cost += delta.cost;
    if let Some(sources) = &delta.sources {
        current.sources.get_or_insert_default().extend(sources.iter().cloned());
    }
}

/// Сведённый источник суммы, если в ней есть оценка; сообщённая сумма поля не несёт.
fn estimate_source(sources: &[Option<String>]) -> Option<String> {
    let mut present: Vec<&String> = Vec::new();
    for source in sources.iter().flatten() {
        if !present.contains(&source) {
            present.push(source);
        }
    }
    let merged = match present[..] {
        [] => return None,
        [only] => only.clone(),
        _ => "mixed".to_string(),
    };
    (merged == "catalog" || merged == "mixed").then_some(merged)
}

struct Decomposition {
    deltas: IndexMap<String, Delta>,
    cost_unreported: i64,
    breakdown_available: bool,
}

fn decompose(records: &Records, runs_root: &Path, key: &str, run: &Value) -> Decomposition {
    let run_id = run["runId"].as_str().unwrap_or_default();
    let mut deltas = IndexMap::new();
    if let Some(record) = records.get(&format!("{key}/{run_id}")).filter(|_| run["running"] != true) {
        let mut named = false;
        for (model, slice) in &record.models {
            named |= model != UNKNOWN_MODEL;
            add_delta(&mut deltas, model, &Delta { tokens: float(&slice.billable_tokens), cost: slice.cost_usd.as_ref().map_or(0.0, float), sources: None });
        }
        return Decomposition { deltas, cost_unreported: record.cost_unreported_attempts, breakdown_available: named };
    }
    let summary = read_usage_soft(&Paths::new(runs_root, key, run_id)).data;
    let shares = breakdown(summary.as_ref(), run["usage"]["billableTokens"].as_f64().unwrap_or(0.0), run["usage"]["costUsd"].as_f64().unwrap_or(0.0));
    for (model, tokens) in &shares.tokens {
        add_delta(&mut deltas, model, &Delta { tokens: *tokens, cost: 0.0, sources: None });
    }
    for (model, cost) in &shares.cost {
        add_delta(&mut deltas, model, &Delta { tokens: 0.0, cost: *cost, sources: None });
    }
    Decomposition { deltas, cost_unreported: shares.cost_missing, breakdown_available: shares.attempts > 0 }
}

/// По убыванию денег, при равенстве — токенов; порядок равных сохраняется.
fn sort_by_cost(items: &mut [Value]) {
    let measure = |item: &Value| (item["costUsd"].as_f64().unwrap_or(0.0), item["billableTokens"].as_f64().unwrap_or(0.0));
    items.sort_by(|left, right| {
        let ((left_cost, left_tokens), (right_cost, right_tokens)) = (measure(left), measure(right));
        right_cost.total_cmp(&left_cost).then(right_tokens.total_cmp(&left_tokens))
    });
}

fn with_source(mut value: Map<String, Value>, source: Option<String>) -> Value {
    put(&mut value, "costSource", source.map(Value::from));
    Value::Object(value)
}

fn model_slices(map: &IndexMap<String, Delta>) -> Vec<Value> {
    let mut slices: Vec<Value> = map
        .iter()
        .map(|(model, delta)| {
            let mut slice = Map::new();
            slice.insert("model".into(), json!(model));
            slice.insert("billableTokens".into(), json_number(delta.tokens));
            slice.insert("costUsd".into(), json_number(delta.cost));
            with_source(slice, estimate_source(delta.sources.as_deref().unwrap_or_default()))
        })
        .collect();
    sort_by_cost(&mut slices);
    slices
}

struct Accum {
    head: Map<String, Value>,
    pipeline: String,
    pipeline_file: Option<String>,
    tokens: f64,
    cost: f64,
    sources: Vec<Option<String>>,
    cost_unreported: i64,
    runs: Vec<Value>,
}

/// Расход за период: `days` — число дней до сегодня включительно, без него — весь период наблюдений.
pub fn build_usage(runs_root: &Path, overview: &Value, records: &Records, days: Option<u64>, now_ms: i64) -> Value {
    let to = local_day(now_ms);
    // Прогон с днём старта: проект (ключ и путь), прогон обзора, день.
    let mut dated: Vec<(String, Option<String>, Value, i64)> = Vec::new();
    let mut undated = 0;
    let day_of = |run: &Value| run["startedAt"].as_str().and_then(date_ms).map(local_day);

    let mut live: Vec<String> = Vec::new();
    let mut disk_files: IndexMap<String, Option<String>> = IndexMap::new();
    for project in overview["projects"].as_array().into_iter().flatten() {
        let key = project["key"].as_str().unwrap_or_default();
        for run in project["runs"].as_array().into_iter().flatten() {
            let address = format!("{key}/{}", run["runId"].as_str().unwrap_or_default());
            disk_files.insert(address.clone(), run["pipelineFile"].as_str().map(str::to_string));
            // Живой расход не заменяется старым снимком оборванного прогона.
            if run["running"] == true {
                live.push(address);
            } else if records.contains_key(&address) {
                continue;
            }
            match day_of(run) {
                Some(day) => dated.push((key.to_string(), project["path"].as_str().map(str::to_string), run.clone(), day)),
                None => undated += 1,
            }
        }
    }
    // История существует независимо от каталога и списка прогонов.
    for (address, record) in records {
        if live.contains(address) {
            continue;
        }
        let mut run = overview_from_record(record, Some(&record.project.path));
        if let Some(Some(file)) = disk_files.get(address) {
            run["pipelineFile"] = json!(file);
        }
        match day_of(&run) {
            Some(day) => dated.push((record.project.key.clone(), Some(record.project.path.clone()), run, day)),
            None => undated += 1,
        }
    }

    let earliest = dated.iter().map(|entry| entry.3).min();
    let from = match days {
        Some(days) => to - (days as i64 - 1),
        None => earliest.unwrap_or(to),
    };

    let mut model_totals: IndexMap<String, Delta> = IndexMap::new();
    let mut day_totals: IndexMap<i64, IndexMap<String, Delta>> = IndexMap::new();
    let mut pipelines: IndexMap<String, Accum> = IndexMap::new();
    let (mut total_unreported, mut without_breakdown, mut period_runs) = (0, 0, 0);
    let (mut total_tokens, mut total_cost) = (0.0, 0.0);
    let mut total_sources: Vec<Option<String>> = Vec::new();

    for (key, path, run, day) in dated.iter().filter(|entry| entry.3 >= from && entry.3 <= to) {
        period_runs += 1;
        let Decomposition { deltas, cost_unreported, breakdown_available } = decompose(records, runs_root, key, run);
        if !breakdown_available {
            without_breakdown += 1;
        }
        total_unreported += cost_unreported;
        let usage = &run["usage"];
        // Прежняя форма с ценой — сообщённая, без цены — никакого источника.
        let source = usage["costUsd"].as_f64().map(|_| usage["costSource"].as_str().unwrap_or("reported").to_string());
        for (model, delta) in &deltas {
            let delta = if delta.cost > 0.0 { Delta { sources: Some(vec![source.clone()]), ..delta.clone() } } else { delta.clone() };
            add_delta(&mut model_totals, model, &delta);
            add_delta(day_totals.entry(*day).or_default(), model, &delta);
        }

        let pipeline = run["pipeline"].as_str().unwrap_or_default();
        let (identity, name, file) = match run["pipelineFile"].as_str() {
            Some(file) => (format!("{key} file:{file}"), pipeline, Some(file.to_string())),
            None if !pipeline.is_empty() => (format!("{key} name:{pipeline}"), pipeline, None),
            None => (format!("{key} none"), NO_PIPELINE, None),
        };
        let accum = pipelines.entry(identity).or_insert_with(|| {
            let mut head = Map::new();
            head.insert("projectKey".into(), json!(key));
            put(&mut head, "projectPath", path.clone().map(Value::from));
            Accum { head, pipeline: name.to_string(), pipeline_file: file, tokens: 0.0, cost: 0.0, sources: Vec::new(), cost_unreported: 0, runs: Vec::new() }
        });
        let run_tokens = usage["billableTokens"].as_f64().unwrap_or(0.0);
        let run_cost = usage["costUsd"].as_f64();
        total_tokens += run_tokens;
        total_cost += run_cost.unwrap_or(0.0);
        accum.tokens += run_tokens;
        accum.cost += run_cost.unwrap_or(0.0);
        total_sources.push(source.clone());
        accum.sources.push(source);
        accum.cost_unreported += cost_unreported;
        let mut entry = Map::new();
        entry.insert("runId".into(), run["runId"].clone());
        entry.insert("shortId".into(), run["shortId"].clone());
        put(&mut entry, "startedAt", run.get("startedAt").cloned());
        entry.insert("day".into(), json!(day_key(*day)));
        put(&mut entry, "status", run.get("status").cloned());
        entry.insert("billableTokens".into(), json_number(run_tokens));
        entry.insert("costUsd".into(), run_cost.map_or(Value::Null, json_number));
        put(&mut entry, "costSource", usage.get("costSource").cloned());
        put(&mut entry, "costCatalogAsOf", usage.get("costCatalogAsOf").cloned());
        entry.insert("costUnreportedAttempts".into(), json!(cost_unreported));
        entry.insert("breakdownAvailable".into(), json!(breakdown_available));
        accum.runs.push(Value::Object(entry));
    }

    let mut total = Map::new();
    total.insert("billableTokens".into(), json_number(total_tokens));
    total.insert("costUsd".into(), json_number(total_cost));
    total.insert("costUnreportedAttempts".into(), json!(total_unreported));
    total.insert("runs".into(), json!(period_runs));

    let empty = IndexMap::new();
    let day_slices: Vec<Value> = (from..=to).map(|day| json!({ "day": day_key(day), "models": model_slices(day_totals.get(&day).unwrap_or(&empty)) })).collect();

    let mut pipeline_slices: Vec<Value> = pipelines
        .into_values()
        .map(|mut accum| {
            // Новейшими первыми; прогон без читаемого времени — в конце.
            accum.runs.sort_by_key(|run| std::cmp::Reverse(run["startedAt"].as_str().and_then(date_ms).unwrap_or(0)));
            let mut slice = accum.head;
            slice.insert("pipeline".into(), json!(accum.pipeline));
            put(&mut slice, "pipelineFile", accum.pipeline_file.map(Value::from));
            slice.insert("billableTokens".into(), json_number(accum.tokens));
            slice.insert("costUsd".into(), json_number(accum.cost));
            slice.insert("costUnreportedAttempts".into(), json!(accum.cost_unreported));
            slice.insert("runs".into(), Value::Array(accum.runs));
            with_source(slice, estimate_source(&accum.sources))
        })
        .collect();
    sort_by_cost(&mut pipeline_slices);

    json!({
        "from": day_key(from),
        "to": day_key(to),
        "generatedAt": clock::iso(now_ms),
        "total": with_source(total, estimate_source(&total_sources)),
        "models": model_slices(&model_totals),
        "days": day_slices,
        "pipelines": pipeline_slices,
        "runsWithoutBreakdown": without_breakdown,
        "undated": undated,
    })
}
