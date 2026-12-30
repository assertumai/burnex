//! Детальный снимок прогона (`GET /api/run`) — `src/parts/ui/snapshot.ts` и
//! раскладка графа `src/parts/ui/graph.ts`.

use std::collections::HashMap;
use std::fs;
use std::path::Path;

use burnex_document::interpolate::{Mode, Scope, interpolate, placeholder_namespaces};
use burnex_document::lock::{LockJob, LockStep, read_lock};
use burnex_journal::{ContextReport, CostSource, JobRecord, LoopRecord, RunStatus, StatusValue, StepRecord, UsageRecord, UsageReport};
use serde_json::{Map, Number, Value, json};

use crate::reader::{Paths, dir_names, find_step_dir, float, is_run_alive, list_loop_passes, num, plain, put, read_json, read_manifest_soft, read_status_soft, read_usage_soft};

/// Ссылка на файл журнала: имя, путь от каталога прогона, размер.
pub fn file_ref(run_dir: &Path, absolute: &Path) -> Option<Value> {
    let bytes = fs::metadata(absolute).ok()?.len();
    let relative = absolute.strip_prefix(run_dir).ok()?.to_string_lossy().replace('\\', "/");
    let name = relative.rsplit('/').next().unwrap_or_default().to_string();
    Some(json!({ "name": name, "path": relative, "bytes": bytes }))
}

fn step_files(run_dir: &Path, dir: Option<&Path>) -> Vec<Value> {
    let Some(dir) = dir.filter(|dir| dir.exists()) else { return Vec::new() };
    dir_names(dir).iter().filter_map(|name| file_ref(run_dir, &dir.join(name))).collect()
}

fn context_breakdown(dir: Option<&Path>) -> Option<Value> {
    let report: ContextReport = serde_json::from_value(read_json(&dir?.join("context.json"))?).ok()?;
    let mut levels = [0.0_f64; 4];
    let mut profile = 0.0;
    for entry in &report.entries {
        match ["upstream", "pipeline", "job", "step"].iter().position(|level| *level == entry.origin) {
            Some(index) => levels[index] += float(&entry.tokens),
            None if entry.origin.starts_with("profile:") => profile += float(&entry.tokens),
            None => return None,
        }
    }
    let number = burnex_base::units::json_number;
    let mut out = Map::new();
    for (name, value) in ["upstream", "pipeline", "job", "step"].iter().zip(levels) {
        out.insert((*name).to_string(), number(value));
    }
    if profile != 0.0 {
        out.insert("profile".into(), number(profile));
    }
    Some(json!({ "levels": out, "total": num(&report.total_tokens) }))
}

/// Расход строкой снимка: `null` на месте несообщённого.
pub fn usage_snapshot(tokens: Option<&Number>, wallclock: Option<&Number>, cost: Option<&Number>, source: Option<&CostSource>) -> Value {
    let mut out = Map::new();
    out.insert("billableTokens".into(), tokens.map_or(Value::Null, num));
    out.insert("wallclockMs".into(), wallclock.map_or(Value::Null, num));
    out.insert("costUsd".into(), cost.map_or(Value::Null, num));
    put(&mut out, "costSource", source.map(plain));
    Value::Object(out)
}

fn attempt_models(summary: Option<&UsageReport>, job: &str, step: &str) -> Vec<Value> {
    let Some(all) = summary.and_then(|summary| summary.jobs.get(job)).and_then(|job| job.steps.get(step)).map(|step| &step.attempts) else { return Vec::new() };
    let last = all.iter().map(|attempt| attempt.job_attempt.unwrap_or(0)).fold(0, i64::max);
    all.iter()
        .filter(|attempt| last == 0 || attempt.job_attempt == Some(last))
        .map(|attempt| {
            let mut out = Map::new();
            out.insert("attempt".into(), json!(attempt.attempt));
            put(&mut out, "model", attempt.model.clone().map(Value::from));
            Value::Object(out)
        })
        .collect()
}

fn build_step(paths: &Paths, job: &str, definition: Option<&LockStep>, record: Option<&StepRecord>, summary: Option<&UsageReport>, status: Option<&RunStatus>) -> Value {
    let id = definition.map(|step| step.id.clone()).or(record.map(|step| step.id.clone())).unwrap_or_default();
    let dir = find_step_dir(paths, job, &id, None);
    let kind = definition.map(|step| json!(step.kind)).or(record.map(|step| plain(&step.kind))).unwrap_or(json!("run"));
    let breakdown = if kind == "agent" { context_breakdown(dir.as_deref()) } else { None };
    let awaiting = status.and_then(|status| status.awaiting.as_ref()).and_then(|list| list.iter().find(|item| item.job == job && item.step == id));

    let text = |value: Option<&String>| value.cloned().map(Value::from);
    let mut out = Map::new();
    out.insert("id".into(), json!(id));
    out.insert("kind".into(), kind);
    put(&mut out, "status", record.map(|record| plain(&record.status)));
    put(&mut out, "reason", record.and_then(|record| text(record.reason.as_ref())));
    put(&mut out, "awaiting", awaiting.map(plain));
    put(&mut out, "decision", record.and_then(|record| record.decision.as_ref()).map(plain));
    out.insert("attempts".into(), json!(record.map_or(0, |record| record.attempts.len())));
    put(&mut out, "startedAt", record.and_then(|record| record.attempts.first()).map(|attempt| json!(attempt.started_at)));
    put(&mut out, "finishedAt", record.and_then(|record| record.attempts.last()).map(|attempt| json!(attempt.finished_at)));
    put(&mut out, "agent", definition.and_then(|step| text(step.agent.as_ref())));
    put(&mut out, "model", definition.and_then(|step| text(step.model.as_ref())));
    out.insert("attemptModels".into(), Value::Array(attempt_models(summary, job, &id)));
    if let Some(step) = definition {
        put(&mut out, "prompt", text(step.prompt.as_ref()));
        put(&mut out, "command", text(step.command.as_ref()));
        put(&mut out, "scriptPath", text(step.script_path.as_ref()));
        put(&mut out, "scriptRunner", text(step.script_runner.as_ref()));
        put(&mut out, "hasScriptInput", step.has_script_input.map(Value::from));
        put(&mut out, "scriptOutputSchemaPath", text(step.script_output_schema_path.as_ref()));
        put(&mut out, "usesName", text(step.uses_name.as_ref()));
        put(&mut out, "usesLayer", text(step.uses_layer.as_ref()));
        put(&mut out, "usesManifestPath", text(step.uses_manifest_path.as_ref()));
        put(&mut out, "usesParams", step.uses_params.clone().map(Value::Object));
    }
    let plugin_step = record.and_then(|record| record.plugin_step.as_ref());
    if let Some(name) = definition.and_then(|step| step.plugin_kind_name.clone()).or(plugin_step.map(|plugin| plugin.name.clone())) {
        let plugin = plugin_step.map(|plugin| plugin.plugin.clone());
        out.insert("pluginKindName".into(), json!(name));
        put(&mut out, "pluginPlugin", plugin.clone().map(Value::from));
        put(&mut out, "pluginFields", definition.and_then(|step| step.plugin_fields.clone()));
        let note = match plugin {
            None => format!("fields shown from the run lock: step kind {name} was contributed by a plugin the journal does not name"),
            Some(plugin) => format!("fields shown from the run lock: step kind {name} was contributed by plugin {plugin}"),
        };
        out.insert("pluginNote".into(), json!(note));
    }
    out.insert("context".into(), json!(definition.map(|step| step.context.clone()).unwrap_or_default()));
    put(&mut out, "contextBreakdown", breakdown);
    out.insert("files".into(), Value::Array(step_files(&paths.dir, dir.as_deref())));
    let usage = summary.and_then(|summary| summary.jobs.get(job)).and_then(|job| job.steps.get(&id));
    out.insert(
        "usage".into(),
        usage_snapshot(usage.map(|step| &step.billable_tokens), usage.map(|step| &step.wallclock_ms), usage.and_then(|step| step.cost_usd.as_ref()), usage.and_then(|step| step.cost_source.as_ref())),
    );
    Value::Object(out)
}

fn build_loop(paths: &Paths, job: &str, loops: Option<&Vec<LoopRecord>>) -> Option<Value> {
    let found = loops?.iter().find(|candidate| candidate.jobs.iter().any(|member| member == job))?;
    let mut out = Map::new();
    out.insert("id".into(), json!(found.id));
    out.insert("iterations".into(), json!(found.iterations));
    out.insert("maxIterations".into(), json!(found.max_iterations));
    if found.status == StatusValue::Running {
        out.insert("current".into(), json!(found.iterations));
    }
    put(&mut out, "verdict", found.verdict.as_ref().map(plain));
    out.insert("status".into(), plain(&found.status));
    out.insert("passes".into(), json!(list_loop_passes(paths, job)));
    Some(Value::Object(out))
}

/// Подпись работы, раскрытая против данных работ прогона; неразрешимое поле опускается.
fn render_display(templates: Option<&Map<String, Value>>, data: &Value) -> Option<Value> {
    let scope = Scope { values: json!({ "jobs": data }), mode: Mode::Late, ..Scope::default() };
    let mut out = Map::new();
    for (key, template) in templates? {
        let Some(template) = template.as_str() else { continue };
        if placeholder_namespaces(template).iter().any(|namespace| *namespace != "jobs") {
            continue;
        }
        if let Ok(rendered) = interpolate(template, &scope, None) {
            out.insert(key.clone(), json!(rendered.value));
        }
    }
    (!out.is_empty()).then_some(Value::Object(out))
}

struct JobContext<'a> {
    paths: &'a Paths,
    /// Опубликованные выходы в порядке каталога `artifacts/`.
    published: &'a [String],
    summary: Option<&'a UsageReport>,
    data: &'a Value,
    status: Option<&'a RunStatus>,
}

fn build_job(context: &JobContext, definition: Option<&LockJob>, record: Option<&JobRecord>) -> Value {
    let paths = context.paths;
    let id = definition.map(|job| job.id.clone()).or(record.map(|job| job.id.clone())).unwrap_or_default();
    let needs: Vec<String> = definition.map(|job| job.needs.clone()).unwrap_or_default();
    let published = |job: &String| context.published.contains(job);
    let upstream: Vec<String> =
        if needs.iter().any(|need| need == "all") { context.published.iter().filter(|job| **job != id).cloned().collect() } else { needs.iter().filter(|job| published(job)).cloned().collect() };
    let artifact = |job: &String| file_ref(&paths.dir, &paths.artifacts().join(format!("{job}.json")));
    let inputs: Vec<Value> = upstream.iter().filter_map(artifact).collect();
    let output = if published(&id) { artifact(&id) } else { None };

    let step_ids: Vec<String> = match (definition, record) {
        (Some(job), _) => job.steps.iter().map(|step| step.id.clone()).collect(),
        (None, Some(job)) => job.steps.iter().map(|step| step.id.clone()).collect(),
        (None, None) => Vec::new(),
    };
    let steps: Vec<Value> = step_ids
        .iter()
        .map(|step_id| {
            build_step(
                paths,
                &id,
                definition.and_then(|job| job.steps.iter().find(|step| step.id == *step_id)),
                record.and_then(|job| job.steps.iter().find(|step| step.id == *step_id)),
                context.summary,
                context.status,
            )
        })
        .collect();

    let text = |value: Option<&String>| value.cloned().map(Value::from);
    let mut out = Map::new();
    out.insert("id".into(), json!(id));
    put(&mut out, "description", definition.and_then(|job| text(job.description.as_ref())));
    put(&mut out, "status", record.map(|job| plain(&job.status)));
    put(&mut out, "reason", record.and_then(|job| text(job.reason.as_ref())));
    put(&mut out, "startedAt", record.and_then(|job| text(job.started_at.as_ref())));
    put(&mut out, "finishedAt", record.and_then(|job| text(job.finished_at.as_ref())));
    out.insert("needs".into(), json!(needs));
    put(&mut out, "if", definition.and_then(|job| text(job.condition.as_ref())));
    out.insert("on".into(), json!(definition.map_or("success", |job| job.on.as_str())));
    put(&mut out, "lane", definition.and_then(|job| text(job.lane.as_ref())));
    put(&mut out, "sessionGroup", definition.and_then(|job| text(job.session_group.as_ref())));
    out.insert("context".into(), json!(definition.map(|job| job.context.clone()).unwrap_or_default()));
    out.insert("inputs".into(), Value::Array(inputs));
    put(&mut out, "output", output);
    out.insert("outputDeclared".into(), json!(definition.is_some_and(|job| job.publishes_output)));
    put(&mut out, "loop", build_loop(paths, &id, context.status.and_then(|status| status.loops.as_ref())));
    put(&mut out, "display", render_display(definition.and_then(|job| job.display.as_ref()), context.data));
    put(&mut out, "data", record.and_then(|job| job.data.as_ref()).map(plain));
    out.insert("steps".into(), Value::Array(steps));
    let usage = context.summary.and_then(|summary| summary.jobs.get(&id));
    out.insert(
        "usage".into(),
        usage_snapshot(usage.map(|job| &job.billable_tokens), usage.map(|job| &job.wallclock_ms), usage.and_then(|job| job.cost_usd.as_ref()), usage.and_then(|job| job.cost_source.as_ref())),
    );
    Value::Object(out)
}

/// Исход, из-за которого зависимая работа не может выполниться.
fn cancels(status: Option<&str>, on: &str) -> bool {
    match (on, status) {
        ("always", _) | (_, None | Some("running" | "pending")) => false,
        ("success", Some(status)) => status != "success",
        (_, Some(status)) => status == "success",
    }
}

/// Раскладка работ графом по зависимостям. Вход — работы снимка (`id`, `needs`,
/// `on`, необязательные `if`, `status`, `display`, `loop`).
pub fn layout_jobs(jobs: &[Value]) -> Value {
    let id_of = |job: &Value| job["id"].as_str().unwrap_or_default().to_string();
    let declared = |job: &Value| -> Vec<String> { job["needs"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_string).collect() };
    let ids: Vec<String> = jobs.iter().map(id_of).collect();
    let terminal: Vec<String> = jobs.iter().filter(|job| declared(job).iter().any(|need| need == "all")).map(id_of).collect();
    let main: Vec<String> = ids.iter().filter(|id| !terminal.contains(id)).cloned().collect();
    // Одноимённые работы: действует последняя запись, как у `Map` в Node.
    let mut needs_of: HashMap<String, Vec<String>> = HashMap::new();
    for job in jobs {
        let id = id_of(job);
        let needs = if terminal.contains(&id) { main.clone() } else { declared(job).into_iter().filter(|need| ids.contains(need) && *need != id).collect() };
        needs_of.insert(id, needs);
    }

    fn depth(id: &str, needs_of: &HashMap<String, Vec<String>>, column: &mut HashMap<String, u64>, seen: &mut Vec<String>) -> u64 {
        if let Some(cached) = column.get(id) {
            return *cached;
        }
        // Цикл линт не пропустит, но раскладка не должна на нём зависать.
        if seen.iter().any(|entry| entry == id) {
            return 0;
        }
        seen.push(id.to_string());
        let mut value = 0;
        for need in needs_of.get(id).into_iter().flatten() {
            value = value.max(depth(need, needs_of, column, seen) + 1);
        }
        seen.pop();
        column.insert(id.to_string(), value);
        value
    }
    let mut column: HashMap<String, u64> = HashMap::new();
    for id in &ids {
        depth(id, &needs_of, &mut column, &mut Vec::new());
    }

    let status_of: HashMap<String, Option<String>> = jobs.iter().map(|job| (id_of(job), job["status"].as_str().map(str::to_string))).collect();
    let on_of: HashMap<String, String> = jobs.iter().map(|job| (id_of(job), job["on"].as_str().unwrap_or("success").to_string())).collect();
    let mut rows: Vec<(u64, u64)> = Vec::new();
    let (mut nodes, mut edges) = (Vec::new(), Vec::new());
    for job in jobs {
        let id = id_of(job);
        let at = column.get(&id).copied().unwrap_or(0);
        let row = match rows.iter_mut().find(|(column, _)| *column == at) {
            Some((_, next)) => {
                *next += 1;
                *next - 1
            }
            None => {
                rows.push((at, 1));
                0
            }
        };
        let needs = needs_of.get(&id).cloned().unwrap_or_default();
        let on = on_of.get(&id).cloned().unwrap_or_else(|| "success".to_string());
        let blocked: Vec<String> = if job["status"] == "skipped" {
            needs.iter().filter(|need| cancels(status_of.get(*need).and_then(|status| status.as_deref()), &on)).cloned().collect()
        } else {
            Vec::new()
        };
        for need in &needs {
            edges.push(json!({ "from": need, "to": id, "blocking": blocked.contains(need) }));
        }
        let mut node = Map::new();
        node.insert("id".into(), json!(id));
        node.insert("column".into(), json!(at));
        node.insert("row".into(), json!(row));
        node.insert("needs".into(), json!(needs));
        node.insert("on".into(), json!(on));
        put(&mut node, "if", job.get("if").cloned());
        node.insert("conditional".into(), json!(job.get("if").is_some() || on != "success"));
        put(&mut node, "status", job.get("status").cloned());
        put(&mut node, "display", job.get("display").cloned());
        put(&mut node, "loop", job.get("loop").cloned());
        node.insert("blockedBy".into(), json!(blocked));
        nodes.push(Value::Object(node));
    }
    json!({ "nodes": nodes, "edges": edges, "columns": rows.len() })
}

/// Вход раскладки из работы снимка: перечень проходов узлу не нужен.
fn graph_input(job: &Value) -> Value {
    let mut out = Map::new();
    for key in ["id", "needs", "on", "if", "status", "display"] {
        put(&mut out, key, job.get(key).cloned());
    }
    if let Some(Value::Object(found)) = job.get("loop") {
        let mut pass = found.clone();
        pass.shift_remove("passes");
        out.insert("loop".into(), Value::Object(pass));
    }
    Value::Object(out)
}

/// Опубликованные выходы: файлы `artifacts/*.json` в порядке каталога.
fn published_outputs(paths: &Paths) -> Vec<String> {
    let names = fs::read_dir(paths.artifacts()).into_iter().flatten().flatten().filter_map(|entry| entry.file_name().into_string().ok());
    names.filter_map(|name| name.strip_suffix(".json").map(str::to_string)).collect()
}

/// Снимок прогона по его каталогу.
pub fn build_snapshot(paths: &Paths) -> Value {
    let status = read_status_soft(paths);
    let manifest = read_manifest_soft(paths);
    let usage = read_usage_soft(paths);
    let problem = manifest.problem.clone().or(status.told()).or(usage.told());
    let (status, manifest, summary) = (status.data, manifest.data, usage.data);

    let swept = !paths.jobs().exists();
    let definitions = read_lock(&paths.lock().to_string_lossy()).jobs;
    let published = published_outputs(paths);
    let records: &[JobRecord] = status.as_ref().map_or(&[], |status| &status.jobs);

    let mut data = Map::new();
    for job in records {
        if let Some(own) = &job.data {
            data.insert(job.id.clone(), json!({ "data": own }));
        }
    }
    let data = Value::Object(data);

    let mut ids: Vec<String> = definitions.iter().map(|job| job.id.clone()).collect();
    for record in records {
        if !ids.contains(&record.id) {
            ids.push(record.id.clone());
        }
    }
    let context = JobContext { paths, published: &published, summary: summary.as_ref(), data: &data, status: status.as_ref() };
    let jobs: Vec<Value> = ids.iter().map(|id| build_job(&context, definitions.iter().find(|job| job.id == *id), records.iter().find(|job| job.id == *id))).collect();
    let graph = layout_jobs(&jobs.iter().map(graph_input).collect::<Vec<_>>());

    let mut out = Map::new();
    out.insert("runId".into(), json!(paths.run_id));
    out.insert("projectKey".into(), json!(paths.key));
    out.insert("pipeline".into(), json!(status.as_ref().map_or("", |status| status.pipeline.as_str())));
    put(&mut out, "status", status.as_ref().map(|status| plain(&status.status)));
    out.insert("jobs".into(), Value::Array(jobs));
    out.insert("graph".into(), graph);
    put(&mut out, "mode", manifest.as_ref().and_then(|manifest| manifest.mode.clone()).map(Value::from));
    put(&mut out, "agentOverride", manifest.as_ref().and_then(|manifest| manifest.agent_override.clone()).map(Value::from));
    out.insert("swept".into(), json!(swept));
    out.insert("filesGone".into(), json!(false));
    if is_run_alive(paths) {
        out.insert("alive".into(), json!(true));
    }
    put(&mut out, "costCatalogAsOf", summary.as_ref().and_then(|summary| summary.cost_catalog_as_of.clone()).map(Value::from));
    put(&mut out, "problem", problem);
    Value::Object(out)
}

/// Снимок прогона без каталога — по записи хранилища расхода.
pub fn build_snapshot_from_record(record: &UsageRecord, key: &str) -> Value {
    let jobs: Vec<Value> = record
        .jobs
        .iter()
        .map(|(job_id, job)| {
            let steps: Vec<Value> = job
                .steps
                .iter()
                .map(|(step_id, step)| {
                    json!({
                        "id": step_id,
                        "kind": "agent",
                        "attempts": 0,
                        "attemptModels": [],
                        "context": [],
                        "files": [],
                        "usage": usage_snapshot(Some(&step.billable_tokens), Some(&step.wallclock_ms), step.cost_usd.as_ref(), step.cost_source.as_ref()),
                    })
                })
                .collect();
            json!({
                "id": job_id,
                "needs": [],
                "on": "success",
                "context": [],
                "inputs": [],
                "outputDeclared": false,
                "steps": steps,
                "usage": usage_snapshot(Some(&job.billable_tokens), Some(&job.wallclock_ms), job.cost_usd.as_ref(), job.cost_source.as_ref()),
            })
        })
        .collect();
    let graph = layout_jobs(&jobs.iter().map(graph_input).collect::<Vec<_>>());

    let cost = |slice: &Option<Number>| slice.as_ref().map_or(0.0, float);
    let mut models: Vec<(&String, &burnex_journal::UsageStoreModelSlice)> = record.models.iter().collect();
    // Устойчивая сортировка: по убыванию денег, при равенстве — токенов.
    models.sort_by(|(_, left), (_, right)| {
        cost(&right.cost_usd).total_cmp(&cost(&left.cost_usd)).then(float(&right.billable_tokens).total_cmp(&float(&left.billable_tokens)))
    });
    let models: Vec<Value> =
        models.iter().map(|(model, slice)| json!({ "model": model, "billableTokens": num(&slice.billable_tokens), "costUsd": slice.cost_usd.as_ref().map_or(Value::Null, num) })).collect();

    let mut out = Map::new();
    out.insert("runId".into(), json!(record.run_id));
    out.insert("projectKey".into(), json!(key));
    out.insert("pipeline".into(), json!(record.pipeline.name));
    out.insert("status".into(), plain(&record.status));
    out.insert("jobs".into(), Value::Array(jobs));
    out.insert("graph".into(), graph);
    out.insert("swept".into(), json!(false));
    out.insert("filesGone".into(), json!(true));
    out.insert("total".into(), usage_snapshot(Some(&record.total.billable_tokens), Some(&record.total.wallclock_ms), record.total.cost_usd.as_ref(), record.total.cost_source.as_ref()));
    put(&mut out, "costCatalogAsOf", record.cost_catalog_as_of.clone().map(Value::from));
    out.insert("models".into(), Value::Array(models));
    Value::Object(out)
}
