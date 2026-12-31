//! Замок прогона `pipeline.lock.yml`: раскрытый пайплайн, записанный так, чтобы
//! прогон был воспроизводим. Отсюда же — хеш определения работы, на котором
//! держится ключ шага. Состав и порядок ключей те же, что в `document/lock.ts`:
//! хеш считается от текста, и перестановка ключа меняла бы его.

use std::fs;
use std::sync::Arc;

use burnex_base::units::{Num, format_duration, format_tokens};
use serde::Serialize;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::model::*;
use crate::strategy::hex;
use crate::yaml_out;

fn plain<T: Serialize>(value: &T) -> Value {
    serde_json::to_value(value).unwrap_or(Value::Null)
}

/// Объект в порядке вставки; отсутствующее значение ключа не оставляет.
#[derive(Default)]
struct Fields(Map<String, Value>);

impl Fields {
    fn put(mut self, key: &str, value: impl Serialize) -> Self {
        self.0.insert(key.to_string(), plain(&value));
        self
    }

    fn opt(self, key: &str, value: Option<impl Serialize>) -> Self {
        match value {
            Some(value) => self.put(key, value),
            None => self,
        }
    }

    fn when(self, condition: bool, key: &str, value: impl Serialize) -> Self {
        if condition { self.put(key, value) } else { self }
    }

    fn done(self) -> Value {
        Value::Object(self.0)
    }
}

fn budget_to_plain(budget: &Budget) -> Value {
    Fields::default()
        .opt("tokens", budget.tokens.map(|tokens| format_tokens(tokens.0)))
        .opt("wallclock", budget.wallclock_ms.map(|ms| format_duration(ms.0)))
        .opt("rate_limit_pct", budget.rate_limit_pct)
        .put("on_exceed", &budget.on_exceed)
        .done()
}

fn pipeline_workspace_to_plain(workspace: &Workspace, publication: Option<&Publication>) -> Value {
    let Some(publication) = publication else { return plain(workspace) };
    let live_files: Vec<Value> = publication.live_files.iter().map(|entry| json!({ "path": entry.path, "writeback": entry.writeback, "commit_on_success": entry.commit_on_success })).collect();
    Fields::default()
        .put("mode", &workspace.mode)
        .opt("path", workspace.path.as_ref())
        .put("source", &publication.source)
        .put("preserve_local_changes", publication.preserve_local_changes)
        .put("live_files", live_files)
        .done()
}

fn participant_to_plain(entry: &Participant) -> Value {
    Fields::default()
        .put("id", &entry.id)
        .put("agent", &entry.agent)
        .opt("model", entry.model.as_ref())
        .opt("effort", entry.effort.as_ref())
        .opt("profile", entry.profile.as_ref())
        .when(entry.local_profile, "local_profile", true)
        .opt("profile_context", entry.profile_context.as_ref())
        .opt("profile_context_fingerprint", entry.profile_context_fingerprint.as_ref())
        .opt("focus", entry.focus.as_ref())
        .opt("prompt", entry.prompt.as_ref())
        .done()
}

/// Участник для хеша: без имени профиля, а у профиля самой стратегии — и без
/// его контекста (он уже учтён отпечатком стратегии).
fn participant_for_hash(entry: &Participant, review: bool) -> Participant {
    let mut entry = entry.clone();
    if !review {
        return entry;
    }
    entry.profile = None;
    if entry.local_profile {
        entry.profile_context = None;
        entry.profile_context_fingerprint = None;
    }
    entry
}

fn strategy_to_plain(strategy: &StrategyOrigin, for_hash: bool) -> Fields {
    Fields::default()
        .put("ref", &strategy.reference)
        .opt("name", strategy.name.as_ref())
        .opt("layer", strategy.layer.as_ref().filter(|_| !for_hash))
        .opt("path", strategy.path.as_ref().filter(|_| !for_hash))
        .opt("fingerprint", strategy.fingerprint.as_ref())
}

/// Шаг в замке. `for_hash` снимает справочные поля: имя профиля, слой и путь
/// стратегии ревью — их смена не должна лишать `resume` переиспользования.
fn step_to_plain(step: &Step, for_hash: bool) -> Value {
    let common = &step.common;
    let attempts = Fields::default().put("max", common.attempts.max).when(!common.attempts.escalation.is_empty(), "escalation", &common.attempts.escalation).done();
    let fields = Fields::default()
        .put("id", &common.id)
        .put("index", common.index)
        .put("timeout", format_duration(common.timeout_ms.0))
        .when(!common.env.is_empty(), "env", &common.env)
        .when(!common.context.is_empty(), "context", &common.context)
        .when(!common.context_inherit, "context_inherit", false)
        .when(!common.context_exclude.is_empty(), "context_exclude", &common.context_exclude)
        .opt("context_max_tokens", common.context_max_tokens.map(|tokens| format_tokens(tokens.0)))
        .opt("budget", common.budget.as_ref().map(budget_to_plain))
        .when(!common.expect.is_empty(), "expect", &common.expect)
        .put("attempts", attempts)
        .opt("secrets", common.secrets.as_ref());
    let members = |list: &[Participant], review: bool| -> Vec<Value> { list.iter().map(|entry| participant_to_plain(&participant_for_hash(entry, for_hash && review))).collect() };
    let member = |entry: &Option<Participant>, review: bool| entry.as_ref().map(|entry| participant_to_plain(&participant_for_hash(entry, for_hash && review)));
    match &step.body {
        StepBody::Run { command, on_fail, .. } => fields.put("run", command).opt("on_fail", on_fail.as_ref()),
        StepBody::Script { path, args, runner, on_fail, input, output_schema_path, outcome, uses, .. } => {
            let (resolved, unresolved) = match outcome {
                ScriptOutcome::Resolved(resolved) => (
                    Some(
                        Fields::default()
                            .put("absolute_path", &resolved.absolute_path)
                            .put("layer", &resolved.layer)
                            .opt("package", resolved.package.as_ref())
                            .put("runner", &resolved.runner)
                            .put("argv", &resolved.argv)
                            .put("fingerprint", &resolved.fingerprint)
                            .done(),
                    ),
                    None,
                ),
                ScriptOutcome::Unresolved(unresolved) => (None, Some(unresolved)),
            };
            let uses = uses.as_ref().map(|uses| {
                Fields::default()
                    .put("name", &uses.name)
                    .opt("layer", uses.layer.as_ref())
                    .opt("package", uses.package.as_ref())
                    .opt("manifest_path", uses.manifest_path.as_ref())
                    .opt("manifest_fingerprint", uses.manifest_fingerprint.as_ref())
                    .opt("params", uses.params.as_ref())
                    .done()
            });
            fields
                .put("script", path)
                .when(!args.is_empty(), "args", args)
                .opt("runner", runner.as_ref())
                .opt("on_fail", on_fail.as_ref())
                .opt("input", input.as_ref())
                .opt("output_schema", output_schema_path.as_ref())
                .opt("resolved", resolved)
                .opt("unresolved", unresolved)
                .opt("uses", uses)
        }
        StepBody::Review { prompt, prompt_source, output_schema_path, permissions, strategy, mode, rounds, reviewers, aggregator, defender, implementer, unresolved } => fields
            .put("review", strategy_to_plain(strategy, for_hash).put("mode", mode).opt("defend", rounds.map(|rounds| json!({ "rounds": rounds }))).done())
            .opt("implementer", implementer.as_ref().map(|implementer| format!("{}.{}", implementer.job, implementer.step)))
            .put("prompt", prompt)
            .opt("prompt_source", prompt_source.as_ref())
            .put("output_schema", output_schema_path)
            .opt("permissions", permissions.as_ref())
            .put("reviewers", members(reviewers, true))
            .opt("aggregator", member(aggregator, true))
            .opt("defender", member(defender, true))
            .opt("unresolved", unresolved.as_ref()),
        StepBody::Discuss { prompt, prompt_source, output_schema_path, permissions, strategy, rounds, participants, author, aggregator, unresolved } => fields
            .put("discuss", strategy_to_plain(strategy, false).put("rounds", rounds).done())
            .put("prompt", prompt)
            .opt("prompt_source", prompt_source.as_ref())
            .put("output_schema", output_schema_path)
            .opt("permissions", permissions.as_ref())
            .put("participants", members(participants, false))
            .opt("author", member(author, false))
            .opt("aggregator", member(aggregator, false))
            .opt("unresolved", unresolved.as_ref()),
        StepBody::Plugin { name, fields: own } => fields.put(name, own),
        StepBody::Agent { agent, model, effort, session, prompt, prompt_source, output_schema_path, permissions, mcp, profile, profile_context, profile_context_fingerprint } => fields
            .put("agent", agent)
            .opt("model", model.as_ref())
            .opt("effort", effort.as_ref())
            .put("session", session)
            .put("prompt", prompt)
            .opt("prompt_source", prompt_source.as_ref())
            .opt("output_schema", output_schema_path.as_ref())
            .opt("permissions", permissions.as_ref())
            .opt("mcp", mcp.as_ref())
            .opt("profile", profile.as_ref().filter(|_| !for_hash))
            .opt("profile_context", profile_context.as_ref())
            .opt("profile_context_fingerprint", profile_context_fingerprint.as_ref()),
    }
    .done()
}

/// Рабочая директория работы в замке: неявное дерево по умолчанию не пишется.
fn job_workspace_to_plain(workspace: &Workspace) -> Value {
    let mut value = plain(workspace);
    if workspace.tree.as_deref() == Some(DEFAULT_TREE)
        && let Some(fields) = value.as_object_mut()
    {
        fields.shift_remove("tree");
    }
    value
}

fn job_to_plain_with(job: &Job, for_hash: bool) -> Value {
    Fields::default()
        .put("id", &job.id)
        .opt("description", job.description.as_ref())
        .put("source", &job.source)
        .put("needs", &job.needs)
        .put("on", &job.on)
        .opt("if", job.condition.as_ref())
        .opt("lane", job.lane.as_ref())
        .opt("display", job.display.as_ref())
        .put("session", &job.session)
        .opt("session_group", job.session_group.as_ref())
        .put("workspace", if for_hash { plain(&Workspace { tree: None, ..(*job.workspace).clone() }) } else { job_workspace_to_plain(&job.workspace) })
        .when(!job.env.is_empty(), "env", &job.env)
        .when(!job.context.is_empty(), "context", &job.context)
        .put("context_upstream", &job.context_upstream)
        .opt("output", job.output.as_ref())
        .when(!job.data.is_empty(), "data", &job.data)
        .when(!job.outputs.is_empty(), "outputs", &job.outputs)
        .opt("budget", job.budget.as_ref().map(budget_to_plain))
        .when(job.attempts.max.0 > 1.0, "attempts", json!({ "max": job.attempts.max }))
        .opt("permissions", job.permissions.as_ref())
        .opt("mcp", job.mcp.as_ref())
        .put("steps", job.steps.iter().map(|step| step_to_plain(step, for_hash)).collect::<Vec<_>>())
        .done()
}

/// Работа в замке.
pub fn job_to_plain(job: &Job) -> Value {
    job_to_plain_with(job, false)
}

fn loop_to_plain(entry: &Loop) -> Value {
    Fields::default()
        .put("id", &entry.id)
        .put("jobs", &entry.jobs)
        .opt("while", entry.condition.as_ref())
        .put("max_iterations", entry.max_iterations)
        .opt("cost_micro_usd", entry.cost_micro_usd)
        .opt("wallclock_ms", entry.wallclock_ms)
        .done()
}

/// Верх замка без работ и циклов.
fn pipeline_head(pipeline: &Pipeline) -> Fields {
    let secrets: Map<String, Value> = pipeline
        .secrets
        .iter()
        .map(|secret| {
            let mut entry = Fields::default().put("provider", &secret.provider).put("env", &secret.env).0;
            entry.extend(secret.params.iter().map(|(key, value)| (key.clone(), value.clone())));
            (secret.name.clone(), Value::Object(entry))
        })
        .collect();
    let triggers = pipeline.triggers.as_ref().map(|triggers| json!({ "schedule": triggers.schedule.iter().map(|entry| Fields::default().opt("cron", entry.cron.as_ref()).opt("timezone", entry.timezone.as_ref()).done()).collect::<Vec<_>>() }));
    Fields::default()
        .put("version", 1)
        .put("kind", "pipeline.lock")
        .put("name", &pipeline.name)
        .put("file", &pipeline.file)
        .put("inputs", &pipeline.inputs)
        .put("workspace", pipeline_workspace_to_plain(&pipeline.workspace, pipeline.publication.as_ref()))
        .when(!pipeline.env.is_empty(), "env", &pipeline.env)
        .when(!pipeline.env_files.is_empty(), "env_files", &pipeline.env_files)
        .put("env_deny", &pipeline.env_deny)
        .when(!secrets.is_empty(), "secrets", &secrets)
        .when(!pipeline.context.is_empty(), "context", &pipeline.context)
        .put("context_upstream", &pipeline.context_upstream)
        .opt("budget", pipeline.budget.as_ref().map(budget_to_plain))
        .opt("mcp", pipeline.mcp.as_ref())
        .put("concurrency", pipeline.concurrency)
        .put("fail_fast", pipeline.fail_fast)
        .opt("triggers", triggers)
}

/// Ключ, который JavaScript считает индексом массива: такие ключи объекта
/// идут первыми, по возрастанию, прежде остальных.
fn index_key(key: &str) -> Option<u32> {
    let canonical = key == "0" || (!key.starts_with('0') && !key.is_empty() && key.bytes().all(|byte| byte.is_ascii_digit()));
    key.parse::<u32>().ok().filter(|index| canonical && *index < u32::MAX)
}

/// Порядок ключей объектов — как у объектов JavaScript: от него зависят и текст
/// замка, и хеш работы.
fn js_key_order(value: Value) -> Value {
    match value {
        Value::Array(items) => Value::Array(items.into_iter().map(js_key_order).collect()),
        Value::Object(fields) => {
            let mut entries: Vec<(String, Value)> = fields.into_iter().map(|(key, item)| (key, js_key_order(item))).collect();
            // Сортировка устойчива: прочие ключи остаются в порядке вставки.
            entries.sort_by_key(|(key, _)| index_key(key).map_or((1, 0), |index| (0, index)));
            Value::Object(entries.into_iter().collect())
        }
        other => other,
    }
}

/// Весь замок деревом значений.
pub fn pipeline_to_plain(pipeline: &Pipeline) -> Value {
    js_key_order(
        pipeline_head(pipeline)
            .put("jobs", pipeline.jobs.iter().map(job_to_plain).collect::<Vec<_>>())
            .when(!pipeline.loops.is_empty(), "loops", pipeline.loops.iter().map(loop_to_plain).collect::<Vec<_>>())
            .done(),
    )
}

/// Объекты замка, которые прежний движок кладёт одним и тем же объектом: печать
/// YAML даёт такому якорь, а повторам — ссылку. Каждая группа — пути в дереве.
fn shared_objects(pipeline: &Pipeline, tree: &Value) -> Vec<Vec<String>> {
    let mut groups: Vec<Vec<String>> = Vec::new();
    // Рабочая директория: объект пайплайна и работы, которым он достался как есть.
    let own = serde_json::to_string(&*pipeline.workspace).unwrap_or_default();
    let mut workspace: Vec<String> = if pipeline.publication.is_none() { vec!["/workspace".to_string()] } else { Vec::new() };
    let mut context: Vec<String> = if pipeline.context_upstream.is_array() { vec!["/context_upstream".to_string()] } else { Vec::new() };
    let mut pipeline_mcp: Vec<String> = pipeline.mcp.iter().map(|_| "/mcp".to_string()).collect();
    for (index, job) in pipeline.jobs.iter().enumerate() {
        let at = format!("/jobs/{index}");
        let same = Arc::ptr_eq(&job.workspace, &pipeline.workspace);
        let default_tree = job.workspace.tree.as_deref() == Some(DEFAULT_TREE);
        if same || (default_tree && tree.pointer(&format!("{at}/workspace")).map(|value| value.to_string()).as_deref() == Some(&own)) {
            workspace.push(format!("{at}/workspace"));
        }
        if pipeline.context_upstream.is_array() && Arc::ptr_eq(&job.context_upstream, &pipeline.context_upstream) {
            context.push(format!("{at}/context_upstream"));
        }
        let mut permissions: Vec<String> = job.permissions.iter().map(|_| format!("{at}/permissions")).collect();
        let mut job_mcp: Vec<String> = job.mcp.iter().map(|_| format!("{at}/mcp")).collect();
        for (position, step) in job.steps.iter().enumerate() {
            let at = format!("{at}/steps/{position}");
            let (step_permissions, step_mcp) = match &step.body {
                StepBody::Agent { permissions, mcp, .. } => (permissions.as_ref(), mcp.as_ref()),
                StepBody::Review { permissions, .. } | StepBody::Discuss { permissions, .. } => (permissions.as_ref(), None),
                _ => (None, None),
            };
            if let (Some(own), Some(shared)) = (step_permissions, &job.permissions)
                && Arc::ptr_eq(own, shared)
            {
                permissions.push(format!("{at}/permissions"));
            }
            if let Some(own) = step_mcp {
                if job.mcp.as_ref().is_some_and(|shared| Arc::ptr_eq(own, shared)) {
                    job_mcp.push(format!("{at}/mcp"));
                } else if pipeline.mcp.as_ref().is_some_and(|shared| Arc::ptr_eq(own, shared)) {
                    pipeline_mcp.push(format!("{at}/mcp"));
                }
            }
            // Вход шага `uses` — тот же объект, что его сведённые параметры.
            if let StepBody::Script { uses: Some(UsesOrigin { params: Some(_), .. }), input: Some(_), .. } = &step.body {
                groups.push(vec![format!("{at}/input"), format!("{at}/uses/params")]);
            }
        }
        groups.push(permissions);
        groups.push(job_mcp);
    }
    groups.push(workspace);
    groups.push(context);
    groups.push(pipeline_mcp);
    groups.retain(|group| group.len() > 1);
    groups
}

/// Текст замка.
pub fn serialize_lock(pipeline: &Pipeline) -> String {
    let tree = pipeline_to_plain(pipeline);
    yaml_out::stringify(&tree, &shared_objects(pipeline, &tree))
}

fn short_hash(text: &str) -> String {
    hex(&Sha256::digest(text.as_bytes()))[..16].to_string()
}

/// Часть пути под корнем поставки, если это её ресурс.
fn package_resource_path<'a>(value: &'a str, root: &str) -> Option<&'a str> {
    let relative = value.strip_prefix(root)?.strip_prefix('/')?;
    ["schema", "src/builtin", "dist"].iter().any(|dir| relative == *dir || relative.strip_prefix(dir).is_some_and(|rest| rest.starts_with('/'))).then_some(relative)
}

/// Пути ресурсов поставки — переносимой формой: имя и отпечаток содержимого
/// вместо абсолютного пути выпуска.
fn normalize_package_paths(value: &Value, root: &str) -> Value {
    match value {
        Value::String(text) => match package_resource_path(text, root) {
            None => value.clone(),
            Some(relative) => {
                let fingerprint = fs::metadata(text).ok().filter(|meta| meta.is_file()).and_then(|_| fs::read(text).ok()).map(|content| format!("#sha256:{}", &hex(&Sha256::digest(content))[..16]));
                Value::String(format!("stepcast-package:{relative}{}", fingerprint.unwrap_or_default()))
            }
        },
        Value::Array(items) => Value::Array(items.iter().map(|item| normalize_package_paths(item, root)).collect()),
        Value::Object(fields) => Value::Object(fields.iter().map(|(key, item)| (key.clone(), normalize_package_paths(item, root))).collect()),
        other => other.clone(),
    }
}

/// Текст, от которого берётся хеш определения работы: общие настройки
/// пайплайна, сама работа и цикл, в котором она состоит.
pub fn job_lock_material(pipeline: &Pipeline, job: &Job, engine_root: &str) -> String {
    let mut shared = pipeline_head(pipeline).0;
    // Область и деревья — раскладка каталогов, а не определение работы.
    if let Some(workspace) = shared.get_mut("workspace").and_then(Value::as_object_mut) {
        workspace.shift_remove("scope");
        workspace.shift_remove("trees");
    }
    let mut material = Fields::default().put("shared", shared).put("job", job_to_plain_with(job, true));
    if let Some(entry) = pipeline.loops.iter().find(|entry| entry.jobs.contains(&job.id)) {
        material = material.put("loop", loop_to_plain(entry));
    }
    normalize_package_paths(&js_key_order(material.done()), engine_root).to_string()
}

/// Хеш определения одной работы: на нём держится ключ шага.
pub fn job_lock_hash(pipeline: &Pipeline, job: &Job, engine_root: &str) -> String {
    short_hash(&job_lock_material(pipeline, job, engine_root))
}

/// Ключ шага: по нему возобновление узнаёт, что шаг, его входы и бэкенд те же.
/// `job_lock` — хеш определения работы, `backend_command` — команда бэкенда шага агента,
/// `upstream` — выходы работ выше по графу, по порядку имён.
pub fn step_key(job_lock: &str, job_id: &str, step: &Step, inputs: Option<&str>, backend_command: Option<&str>, upstream: &Value, engine_root: &str) -> String {
    step_key_with(job_lock, job_id, step, inputs, &|_| backend_command.map(str::to_string), upstream, engine_root)
}

/// Ключ шага с командами бэкендов по имени: у шагов `review` и `discuss` в ключ входят
/// команды всех участников.
pub fn step_key_with(job_lock: &str, job_id: &str, step: &Step, inputs: Option<&str>, command_of: &dyn Fn(&str) -> Option<String>, upstream: &Value, engine_root: &str) -> String {
    let mut plain = serde_json::to_value(step).unwrap_or_default();
    // Имя профиля — справочное поле: исполнения оно не меняет. Слой и путь стратегии ревью — тоже;
    // контекст локального профиля уже входит в отпечаток стратегии.
    let nameless = |entry: &mut Value, review: bool| {
        let Some(fields) = entry.as_object_mut() else { return };
        fields.shift_remove("profile");
        if review && fields.get("localProfile") == Some(&Value::Bool(true)) {
            fields.shift_remove("profileContext");
            fields.shift_remove("profileContextFingerprint");
        }
    };
    nameless(&mut plain, false);
    if matches!(step.body, StepBody::Review { .. }) {
        if let Some(strategy) = plain.get_mut("strategy").and_then(Value::as_object_mut) {
            strategy.shift_remove("layer");
            strategy.shift_remove("path");
        }
        plain.get_mut("reviewers").and_then(Value::as_array_mut).into_iter().flatten().for_each(|entry| nameless(entry, true));
        for role in ["aggregator", "defender"] {
            if let Some(entry) = plain.get_mut(role) {
                nameless(entry, true);
            }
        }
    }
    // У шага `discuss` происхождение стратегии входит в ключ целиком, в порядке Node: место стратегии, затем имя и отпечаток.
    if matches!(step.body, StepBody::Discuss { .. })
        && let Some(strategy) = plain.get_mut("strategy").and_then(Value::as_object_mut)
    {
        let mut ordered = Map::new();
        for key in ["ref", "layer", "path", "name", "fingerprint"] {
            if let Some(value) = strategy.shift_remove(key) {
                ordered.insert(key.to_string(), value);
            }
        }
        ordered.append(strategy);
        *strategy = ordered;
    }
    let commands = |members: Vec<(&str, &str)>| -> Value {
        if members.is_empty() {
            return Value::Null;
        }
        serde_json::json!({ "commands": members.into_iter().map(|(id, agent)| (id.to_string(), serde_json::json!(command_of(agent)))).collect::<Map<String, Value>>() })
    };
    let backend = match &step.body {
        StepBody::Agent { agent, model, .. } => serde_json::json!({ "name": agent, "command": command_of(agent), "model": model }),
        // Участники в порядке вызовов: ревьюеры, агрегатор, свежий защитник режима `defend`.
        StepBody::Review { reviewers, aggregator: Some(aggregator), defender, mode, .. } => {
            let mut members: Vec<(&str, &str)> = reviewers.iter().map(|entry| (entry.id.as_str(), entry.agent.as_str())).collect();
            members.push(("aggregator", &aggregator.agent));
            if let Some(defender) = defender.as_ref().filter(|_| mode == "defend") {
                members.push(("defender", &defender.agent));
            }
            commands(members)
        }
        StepBody::Discuss { participants, author: Some(author), aggregator: Some(aggregator), .. } => {
            let mut members: Vec<(&str, &str)> = participants.iter().map(|entry| (entry.id.as_str(), entry.agent.as_str())).collect();
            members.push(("author", &author.agent));
            members.push(("aggregator", &aggregator.agent));
            commands(members)
        }
        _ => Value::Null,
    };
    let material = serde_json::json!({ "lock": job_lock, "job": job_id, "step": normalize_package_paths(&plain, engine_root), "inputs": inputs, "backend": backend, "upstream": upstream });
    short_hash(&material.to_string())
}

/// Хеш определения всего пайплайна — отпечаток прогона в манифесте.
pub fn pipeline_lock_hash(pipeline: &Pipeline) -> String {
    short_hash(&serialize_lock(pipeline))
}

/// Записать замок; файл виден только владельцу.
pub fn write_lock(pipeline: &Pipeline, path: &str) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let mut file = fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(path)?;
    file.write_all(serialize_lock(pipeline).as_bytes())
}

fn number(value: &Value) -> Option<Num> {
    value.as_f64().map(Num)
}

// ── Чтение замка ────────────────────────────────────────────────────────────
// Замок читают витрина, сравнение прогонов и план возобновления. Читается он
// терпимо: незнакомое и негодное пропускается, отказом служит `readable: false`.

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LockParticipant {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub focus: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LockReview {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rounds: Option<Num>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub implementer: Option<String>,
    pub reviewers: Vec<LockParticipant>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub aggregator: Option<LockParticipant>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub defender: Option<LockParticipant>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LockDiscuss {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rounds: Option<Num>,
    pub participants: Vec<LockParticipant>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub author: Option<LockParticipant>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub aggregator: Option<LockParticipant>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LockStep {
    pub id: String,
    /// `agent`, `run`, `script`, `plugin`, `review` или `discuss`.
    pub kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub script_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub script_runner: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub has_script_input: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub script_output_schema_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub uses_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub uses_layer: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub uses_manifest_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub uses_params: Option<Map<String, Value>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plugin_kind_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plugin_fields: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub secrets: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub review: Option<LockReview>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub discuss: Option<LockDiscuss>,
    pub context: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LockJob {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub needs: Vec<String>,
    #[serde(rename = "if", skip_serializing_if = "Option::is_none")]
    pub condition: Option<String>,
    pub on: String,
    pub publishes_output: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub display: Option<Map<String, Value>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lane: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_group: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attempts: Option<JobAttempts>,
    pub context: Vec<String>,
    pub steps: Vec<LockStep>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LockLoop {
    pub id: String,
    pub jobs: Vec<String>,
    pub max_iterations: Num,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize)]
pub struct LockRead {
    pub readable: bool,
    pub jobs: Vec<LockJob>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub loops: Option<Vec<LockLoop>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workspace: Option<Publication>,
}

fn word(record: &Value, key: &str) -> Option<String> {
    record.get(key).and_then(Value::as_str).map(str::to_string)
}

fn words(value: Option<&Value>) -> Vec<String> {
    value.and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(str::to_string).collect()
}

fn lock_participant(value: Option<&Value>) -> Option<LockParticipant> {
    let record = value.filter(|value| value.is_object())?;
    Some(LockParticipant { id: word(record, "id")?, agent: word(record, "agent"), model: word(record, "model"), focus: word(record, "focus") })
}

fn lock_participants(value: Option<&Value>) -> Vec<LockParticipant> {
    value.and_then(Value::as_array).into_iter().flatten().filter_map(|entry| lock_participant(Some(entry))).collect()
}

/// Подписи записей контекста: путь либо первая строка текста.
fn context_labels(value: Option<&Value>) -> Vec<String> {
    let mut out = Vec::new();
    for entry in value.and_then(Value::as_array).into_iter().flatten() {
        if let Some(path) = entry.as_str().map(str::to_string).or_else(|| entry.as_object().and_then(|_| word(entry, "path"))) {
            out.push(path);
        } else if let Some(text) = entry.as_object().and_then(|_| word(entry, "text")) {
            out.push(format!("текст: {}", burnex_base::units::js_trim(&text).split('\n').next().unwrap_or_default()));
        }
    }
    out
}

const LOCK_COMMON_KEYS: [&str; 12] = ["id", "index", "timeout", "env", "context", "context_inherit", "context_exclude", "context_max_tokens", "budget", "expect", "attempts", "secrets"];

fn lock_step(value: &Value) -> Option<LockStep> {
    let record = value.as_object()?;
    let id = word(value, "id")?;
    let prompt = word(value, "prompt");
    let command = match record.get("run") {
        Some(Value::String(command)) => Some(command.clone()),
        Some(Value::Array(parts)) => Some(parts.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(" ")),
        _ => None,
    };
    let script_path = word(value, "script");
    let uses = record.get("uses").filter(|uses| uses.is_object());
    let review = record.get("review").filter(|strategy| strategy.is_object()).map(|strategy| LockReview {
        mode: word(strategy, "mode"),
        rounds: strategy.get("defend").filter(|defend| defend.is_object()).and_then(|defend| defend.get("rounds")).and_then(number),
        implementer: word(value, "implementer"),
        reviewers: lock_participants(record.get("reviewers")),
        aggregator: lock_participant(record.get("aggregator")),
        defender: lock_participant(record.get("defender")),
    });
    let discuss = record.get("discuss").filter(|strategy| strategy.is_object()).map(|strategy| LockDiscuss {
        rounds: strategy.get("rounds").and_then(number),
        participants: lock_participants(record.get("participants")),
        author: lock_participant(record.get("author")),
        aggregator: lock_participant(record.get("aggregator")),
    });
    let builtin = script_path.is_some() || prompt.is_some() || record.contains_key("run") || review.is_some() || discuss.is_some();
    let plugin = if builtin { None } else { record.keys().find(|key| !LOCK_COMMON_KEYS.contains(&key.as_str())).cloned() };
    let kind = if script_path.is_some() {
        "script"
    } else if review.is_some() {
        "review"
    } else if discuss.is_some() {
        "discuss"
    } else if prompt.is_some() {
        "agent"
    } else if plugin.is_some() {
        "plugin"
    } else {
        "run"
    };
    Some(LockStep {
        id,
        kind,
        agent: word(value, "agent"),
        model: word(value, "model"),
        prompt,
        command,
        script_runner: record.get("resolved").filter(|resolved| resolved.is_object()).and_then(|resolved| word(resolved, "runner")),
        has_script_input: script_path.as_ref().map(|_| record.contains_key("input")),
        script_output_schema_path: script_path.as_ref().and_then(|_| word(value, "output_schema")),
        script_path,
        uses_name: uses.and_then(|uses| word(uses, "name")),
        uses_layer: uses.and_then(|uses| word(uses, "layer")),
        uses_manifest_path: uses.and_then(|uses| word(uses, "manifest_path")),
        uses_params: uses.and_then(|uses| uses.get("params")).and_then(Value::as_object).cloned(),
        plugin_fields: plugin.as_ref().and_then(|name| record.get(name)).cloned(),
        plugin_kind_name: plugin,
        secrets: record.get("secrets").filter(|names| names.is_array()).map(|names| words(Some(names))),
        review,
        discuss,
        context: context_labels(record.get("context")),
    })
}

fn lock_job(value: &Value) -> Option<LockJob> {
    let record = value.as_object()?;
    let display: Map<String, Value> = record.get("display").and_then(Value::as_object).into_iter().flatten().filter(|(_, item)| item.is_string()).map(|(key, item)| (key.clone(), item.clone())).collect();
    let attempts = record.get("attempts").filter(|attempts| attempts.is_object()).and_then(|attempts| attempts.get("max")).and_then(number).filter(|max| max.0 > 1.0);
    Some(LockJob {
        id: word(value, "id")?,
        description: word(value, "description"),
        needs: if record.get("needs").and_then(Value::as_str) == Some("all") { vec!["all".to_string()] } else { words(record.get("needs")) },
        condition: word(value, "if"),
        on: word(value, "on").filter(|on| on == "failure" || on == "always").unwrap_or_else(|| "success".to_string()),
        publishes_output: record.get("output").is_some_and(Value::is_object),
        display: (!display.is_empty()).then_some(display),
        lane: word(value, "lane"),
        session_group: word(value, "session_group"),
        attempts: attempts.map(|max| JobAttempts { max }),
        context: context_labels(record.get("context")),
        steps: record.get("steps").and_then(Value::as_array).into_iter().flatten().filter_map(lock_step).collect(),
    })
}

/// Прочитать замок из текста.
pub fn parse_lock(text: &str) -> LockRead {
    let Ok(document) = yaml_serde::from_str::<Value>(text) else { return LockRead::default() };
    let Some(jobs) = document.get("jobs").and_then(Value::as_array) else { return LockRead::default() };
    let workspace = document.get("workspace").filter(|workspace| workspace.is_object());
    let live_files: Vec<LiveFile> = workspace
        .and_then(|workspace| workspace.get("live_files"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|entry| {
            let commit_on_success = entry.get("commit_on_success").and_then(Value::as_bool)?;
            (entry.get("writeback").and_then(Value::as_str) == Some("always")).then_some(())?;
            Some(LiveFile { path: word(entry, "path")?, writeback: "always".to_string(), commit_on_success })
        })
        .collect();
    let publication = workspace.filter(|workspace| workspace.get("source").and_then(Value::as_str) == Some("commit")).and_then(|workspace| {
        Some(Publication { source: "commit".to_string(), preserve_local_changes: workspace.get("preserve_local_changes").and_then(Value::as_bool)?, live_files })
    });
    let loops: Vec<LockLoop> = document
        .get("loops")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|entry| Some(LockLoop { id: word(entry, "id")?, jobs: words(entry.get("jobs")), max_iterations: entry.get("max_iterations").and_then(number)? }))
        .collect();
    LockRead { readable: true, jobs: jobs.iter().filter_map(lock_job).collect(), loops: (!loops.is_empty()).then_some(loops), workspace: publication }
}

/// Описана ли работа в двух замках одинаково.
pub fn same_job(left: &str, right: &str, id: &str) -> bool {
    let job = |text: &str| {
        let document: Value = yaml_serde::from_str(text).ok()?;
        document.get("jobs")?.as_array()?.iter().find(|job| job.get("id").and_then(Value::as_str) == Some(id)).cloned()
    };
    job(left).is_some_and(|left| job(right) == Some(left))
}

/// Прочитать замок с диска; нечитаемый файл — `readable: false`.
pub fn read_lock(path: &str) -> LockRead {
    fs::read_to_string(path).map_or_else(|_| LockRead::default(), |text| parse_lock(&text))
}
