//! Обзор проектов и прогонов (`GET /api/overview`) — `src/parts/ui/overview.ts`.

use std::path::Path;

use burnex_journal::{StatusValue, UsageRecord, clock};
use serde_json::{Map, Value, json};

use crate::reader::{Paths, date_ms, is_run_alive, list_runs, num, plain, put, read_json, read_manifest_soft, read_status_soft, read_usage_soft, shown_projects};
use crate::store::Records;

/// Хвост идентификатора прогона после последнего дефиса.
pub fn short_id(run_id: &str) -> &str {
    run_id.rsplit('-').next().unwrap_or(run_id)
}

/// Сегменты абсолютного пути без `.`, `..` и пустых.
fn segments(path: &str) -> Vec<&str> {
    let mut out = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                out.pop();
            }
            part => out.push(part),
        }
    }
    out
}

/// Файл пайплайна относительно корня проекта; всё, что вне корня, — как есть.
fn pipeline_file_view(project: Option<&str>, absolute: &str) -> String {
    let Some(project) = project.filter(|project| project.starts_with('/') && absolute.starts_with('/')) else { return absolute.to_string() };
    let (base, target) = (segments(project), segments(absolute));
    if target.len() <= base.len() || target[..base.len()] != base[..] {
        return absolute.to_string();
    }
    target[base.len()..].join("/")
}

fn duration(started: Option<&str>, finished: Option<&str>, now_ms: i64) -> Option<i64> {
    let from = date_ms(started?)?;
    let to = match finished {
        Some(finished) => date_ms(finished)?,
        None => now_ms,
    };
    Some((to - from).max(0))
}

/// Поля прогона, опубликованные работами: `run-description.json`, `run-result.json`.
fn run_data(dir: &Path, out: &mut Map<String, Value>) {
    for key in ["description", "result"] {
        if let Some(Value::String(text)) = read_json(&dir.join(format!("run-{key}.json"))) {
            out.insert(key.to_string(), json!(text));
        }
    }
}

fn record_usage(record: &UsageRecord) -> Value {
    let mut out = Map::new();
    out.insert("billableTokens".into(), num(&record.total.billable_tokens));
    out.insert("wallclockMs".into(), num(&record.total.wallclock_ms));
    out.insert(
        "breakdown".into(),
        json!({
            "tokensIn": num(&record.total.tokens_in),
            "tokensOut": num(&record.total.tokens_out),
            "cacheRead": num(&record.total.cache_read),
            "cacheWrite": num(&record.total.cache_write),
        }),
    );
    out.insert("costUsd".into(), record.total.cost_usd.as_ref().map_or(Value::Null, num));
    put(&mut out, "costSource", record.total.cost_source.as_ref().map(plain));
    put(&mut out, "costCatalogAsOf", record.cost_catalog_as_of.clone().map(Value::from));
    out.insert("aggregated".into(), json!(true));
    out.insert("partial".into(), json!(false));
    out.insert("unreported".into(), json!(record.unreported));
    Value::Object(out)
}

/// Сохранённый прогон для исторического расхода.
pub fn overview_from_record(record: &UsageRecord, project: Option<&str>) -> Value {
    let duration = record.finished_at.as_deref().and_then(|finished| Some((date_ms(finished)? - date_ms(&record.started_at)?).max(0)));
    let mut out = Map::new();
    out.insert("runId".into(), json!(record.run_id));
    out.insert("shortId".into(), json!(short_id(&record.run_id)));
    out.insert("pipeline".into(), json!(record.pipeline.name));
    out.insert("pipelineFile".into(), json!(pipeline_file_view(project, &record.pipeline.file)));
    out.insert("status".into(), plain(&record.status));
    out.insert("running".into(), json!(false));
    out.insert("abandoned".into(), json!(false));
    out.insert("startedAt".into(), json!(record.started_at));
    put(&mut out, "finishedAt", record.finished_at.clone().map(Value::from));
    put(&mut out, "durationMs", duration.map(Value::from));
    out.insert("swept".into(), json!(false));
    out.insert("filesGone".into(), json!(true));
    out.insert("unreadable".into(), json!(false));
    out.insert("usage".into(), record_usage(record));
    Value::Object(out)
}

fn read_run(runs_root: &Path, key: &str, run_id: &str, now_ms: i64, project: Option<&str>, record: Option<&UsageRecord>) -> Value {
    let paths = Paths::new(runs_root, key, run_id);
    let manifest_read = read_manifest_soft(&paths);
    let manifest = manifest_read.data.as_ref();
    let mut pipeline = manifest.map(|manifest| manifest.pipeline.clone()).unwrap_or_default();
    let pipeline_file = manifest.map(|manifest| manifest.pipeline_address.clone().unwrap_or_else(|| pipeline_file_view(project, &manifest.pipeline_file)));
    let mut status: Option<StatusValue> = manifest.and_then(|manifest| manifest.status);

    let state_read = read_status_soft(&paths);
    let state = state_read.data.as_ref();
    let mut usage = None;
    let mut usage_problem = None;
    if let Some(state) = state {
        status = Some(state.status);
        if pipeline.is_empty() {
            pipeline = state.pipeline.clone();
        }
        usage = Some(match record.filter(|record| state.status != StatusValue::Running && record.status != StatusValue::Running) {
            Some(record) => record_usage(record),
            None => {
                let read = read_usage_soft(&paths);
                usage_problem = read.told();
                let summary = read.data.as_ref();
                let budget = &state.budget;
                let cost = summary.and_then(|summary| summary.total.cost_usd.as_ref()).or(budget.cost_used_usd.as_ref());
                let source = summary.and_then(|summary| summary.total.cost_source.as_ref()).or(budget.cost_source.as_ref());
                let as_of = summary.and_then(|summary| summary.cost_catalog_as_of.clone()).or(budget.cost_catalog_as_of.clone());
                let mut out = Map::new();
                out.insert("billableTokens".into(), num(summary.map_or(&budget.tokens_used, |summary| &summary.total.billable_tokens)));
                out.insert("wallclockMs".into(), num(summary.map_or(&budget.wallclock_ms, |summary| &summary.total.wallclock_ms)));
                if let Some(summary) = summary {
                    out.insert(
                        "breakdown".into(),
                        json!({
                            "tokensIn": num(&summary.total.tokens_in),
                            "tokensOut": num(&summary.total.tokens_out),
                            "cacheRead": num(&summary.total.cache_read),
                            "cacheWrite": num(&summary.total.cache_write),
                        }),
                    );
                }
                out.insert("costUsd".into(), cost.map_or(Value::Null, num));
                put(&mut out, "costSource", source.map(plain));
                put(&mut out, "costCatalogAsOf", as_of.map(Value::from));
                out.insert("aggregated".into(), json!(summary.is_some()));
                out.insert("partial".into(), json!(summary.is_some_and(|summary| summary.partial == Some(true))));
                out.insert("unreported".into(), json!(summary.map(|summary| summary.unreported.clone()).unwrap_or_default()));
                Value::Object(out)
            }
        });
    }

    let problem = manifest_read.problem.clone().or(state_read.told()).or(usage_problem);
    let unreadable = manifest.is_none() || (state.is_none() && status.is_none());
    let started = manifest.map(|manifest| manifest.started_at.as_str());
    let finished = manifest.and_then(|manifest| manifest.finished_at.as_deref());
    let running = status == Some(StatusValue::Running);
    let abandoned = running && !is_run_alive(&paths);
    let awaiting = state.and_then(|state| state.awaiting.as_ref()).filter(|list| !list.is_empty());

    let mut out = Map::new();
    out.insert("runId".into(), json!(run_id));
    run_data(&paths.dir, &mut out);
    out.insert("shortId".into(), json!(short_id(run_id)));
    out.insert("pipeline".into(), json!(pipeline));
    put(&mut out, "pipelineFile", pipeline_file.map(Value::from));
    put(&mut out, "status", status.as_ref().map(plain));
    out.insert("running".into(), json!(running));
    out.insert("abandoned".into(), json!(abandoned));
    put(&mut out, "startedAt", started.map(Value::from));
    put(&mut out, "finishedAt", finished.map(Value::from));
    put(&mut out, "wakeAt", state.and_then(|state| state.wake_at.clone()).map(Value::from));
    put(&mut out, "awaiting", awaiting.map(plain));
    put(&mut out, "durationMs", duration(started, finished, now_ms).map(Value::from));
    if let Some(trigger) = manifest.and_then(|manifest| manifest.trigger.as_ref()) {
        let mut entry = Map::new();
        entry.insert("entry".into(), json!(trigger.entry));
        entry.insert("cron".into(), json!(trigger.cron));
        put(&mut entry, "timezone", trigger.timezone.clone().map(Value::from));
        entry.insert("moment".into(), json!(trigger.moment));
        entry.insert("catchup".into(), json!(trigger.catchup));
        out.insert("trigger".into(), Value::Object(entry));
    }
    put(&mut out, "mode", manifest.and_then(|manifest| manifest.mode.clone()).map(Value::from));
    put(&mut out, "agentOverride", manifest.and_then(|manifest| manifest.agent_override.clone()).map(Value::from));
    out.insert("swept".into(), json!(!paths.jobs().exists()));
    out.insert("filesGone".into(), json!(false));
    out.insert("unreadable".into(), json!(unreadable));
    put(&mut out, "problem", problem);
    put(&mut out, "usage", usage);
    Value::Object(out)
}

/// Обзор всего корня прогонов на момент `now_ms`.
pub fn build_overview(runs_root: &Path, records: &Records, now_ms: i64) -> Value {
    let mut projects = Vec::new();
    for (key, path) in shown_projects(runs_root) {
        let path = path.or_else(|| records.values().find(|record| record.project.key == key).map(|record| record.project.path.clone()));
        let runs: Vec<Value> =
            list_runs(runs_root, &key).iter().map(|run_id| read_run(runs_root, &key, run_id, now_ms, path.as_deref(), records.get(&format!("{key}/{run_id}")))).collect();
        // Проект без единого прогона показывать незачем.
        if runs.is_empty() {
            continue;
        }
        let mut project = Map::new();
        project.insert("key".into(), json!(key));
        put(&mut project, "path", path.map(Value::from));
        project.insert("runs".into(), Value::Array(runs));
        projects.push(Value::Object(project));
    }
    json!({ "projects": projects, "generatedAt": clock::iso(now_ms) })
}
