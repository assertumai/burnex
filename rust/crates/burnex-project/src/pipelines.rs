//! Пайплайны показанных проектов (`GET /api/pipelines`): раскрытие каждого
//! файла конфигурацией его проекта, карточки шагов, граф работ. Правила те же,
//! что в `src/parts/ui/pipelines.ts` и `src/parts/pipeline/domain/project/pipelines.ts`.
//!
//! Проект с плагинами помимо бэкендов поставки знает только движок на Node:
//! тогда модель не строится (`None`), и запрос уходит ему.

use std::fs;
use std::path::Path;
use std::sync::LazyLock;

use burnex_base::Fault;
use burnex_document::config::merge::{Source, describe_source};
use burnex_document::config::resolve::{ResolveOptions, Resolved, cabinet_dir, has_foreign_plugins, resolve_config};
use burnex_document::config::typed::{AgentSelection, Config};
use burnex_document::expand::{ExpandOptions, expand_pipeline};
use burnex_document::load::read_yaml_document;
use burnex_document::model::{ChoiceOrigin, ExpandedPipeline, Job, ScriptOutcome, Step, StepBody, StrategyOrigin};
use burnex_document::packages::{PackageLayer, active_packages, build_package_index};
use burnex_document::paths::relative;
use serde_json::{Map, Value, json};

use crate::Place;
use crate::graph::layout_jobs;
use crate::projects::shown_projects;

/// Файл пайплайна проекта либо пакета.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PipelineEntry {
    pub path: String,
    /// Адрес `<пакет>:<имя>` — у пайплайна пакета.
    pub address: Option<String>,
    pub package: Option<(String, &'static str)>,
}

/// Строка `kind: pipeline` в начале файла: `/^kind:\s*pipeline\s*$/m` по первым 4096 знакам.
pub fn is_pipeline_file(path: &Path) -> bool {
    let Ok(bytes) = fs::read(path) else { return false };
    let text: String = char::decode_utf16(String::from_utf8_lossy(&bytes).encode_utf16().take(4096)).map(|unit| unit.unwrap_or('\u{fffd}')).collect();
    let terminator = |unit: char| matches!(unit, '\n' | '\r' | '\u{2028}' | '\u{2029}');
    let space = |unit: char| unit.is_whitespace() || unit == '\u{feff}';
    let mut starts = vec![0];
    starts.extend(text.char_indices().filter(|(_, unit)| terminator(*unit)).map(|(index, unit)| index + unit.len_utf8()));
    starts.into_iter().any(|start| {
        let Some(rest) = text[start..].strip_prefix("kind:") else { return false };
        let Some(rest) = rest.trim_start_matches(space).strip_prefix("pipeline") else { return false };
        rest.chars().take_while(|unit| !terminator(*unit)).all(space)
    })
}

/// Файлы пайплайнов проекта: файл по умолчанию и каталог `pipelines` кабинета.
pub fn list_pipeline_files(project: &Path) -> Vec<String> {
    let mut files = Vec::new();
    let root = if !project.join("burnex.yml").exists() && project.join("stepcast.yml").exists() { project.join("stepcast.yml") } else { project.join("burnex.yml") };
    if root.exists() {
        files.push(root);
    }
    let dir = cabinet_dir(project).join("pipelines");
    let mut names: Vec<String> = fs::read_dir(&dir).into_iter().flatten().flatten().filter_map(|entry| entry.file_name().into_string().ok()).filter(|name| name.ends_with(".yml") || name.ends_with(".yaml")).collect();
    names.sort();
    files.extend(names.into_iter().map(|name| dir.join(name)));
    files.into_iter().filter(|file| is_pipeline_file(file)).map(|file| file.to_string_lossy().into_owned()).collect()
}

/// Пайплайны проекта вместе с пайплайнами действующих пакетов: проектные, затем домашние.
pub fn list_pipeline_entries(project: &Path, global_config: &Path) -> Vec<PipelineEntry> {
    let mut entries: Vec<PipelineEntry> = list_pipeline_files(project).into_iter().map(|path| PipelineEntry { path, address: None, package: None }).collect();
    let index = build_package_index(Some(&project.to_string_lossy()), &global_config.to_string_lossy());
    for layer in [PackageLayer::Project, PackageLayer::Home] {
        for pack in active_packages(&index, layer) {
            let dir = Path::new(&pack.dir).join("pipelines");
            let mut names: Vec<String> = fs::read_dir(&dir)
                .into_iter()
                .flatten()
                .flatten()
                .filter_map(|entry| entry.file_name().into_string().ok())
                .filter_map(|file| [".yml", ".yaml"].iter().find_map(|suffix| file.strip_suffix(suffix).filter(|name| !name.is_empty()).map(str::to_string)))
                .collect();
            names.sort();
            names.dedup();
            for name in names {
                // `.yml` предпочтительнее `.yaml`.
                let Some(path) = [".yml", ".yaml"].iter().map(|suffix| dir.join(format!("{name}{suffix}"))).find(|path| path.exists()) else { continue };
                if is_pipeline_file(&path) {
                    entries.push(PipelineEntry { path: path.to_string_lossy().into_owned(), address: Some(format!("{}:{name}", pack.name)), package: Some((pack.name.clone(), layer.name())) });
                }
            }
        }
    }
    entries
}

/// Входы для показа: обязательный вход без значения по умолчанию получает заглушку своего типа.
pub fn display_inputs(pipeline: &Path) -> Map<String, Value> {
    let Ok(document) = read_yaml_document(pipeline) else { return Map::new() };
    let declared = document.get("inputs").and_then(Value::as_object);
    declared
        .into_iter()
        .flatten()
        .filter(|(_, spec)| spec.is_object() && spec.get("required") == Some(&Value::Bool(true)) && spec.get("default").is_none())
        .map(|(name, spec)| {
            let stub = match spec.get("type").and_then(Value::as_str) {
                Some("int") => json!(0),
                Some("bool") => json!(false),
                _ => json!(format!("<{name}>")),
            };
            (name.clone(), stub)
        })
        .collect()
}

/// Шаги встроенного вида без объявленного `external`: с ними shadow-режим не начнётся.
pub fn steps_missing_external(jobs: &[Job]) -> Vec<String> {
    jobs.iter()
        .flat_map(|job| job.steps.iter().filter(|step| !matches!(step.body, StepBody::Plugin { .. } | StepBody::Review { .. } | StepBody::Discuss { .. }) && step.common.external.is_none()).map(move |step| format!("{}.{}", job.id, step.common.id)))
        .collect()
}

/// Отказ в полях карточки: текст, файл относительно проекта, место и подсказка.
pub fn failure_fields(fault: &Fault, project: &str) -> Map<String, Value> {
    let mut fields = Map::new();
    fields.insert("error".into(), json!(fault.message));
    if let Some(file) = &fault.file {
        let inside = relative(project, file);
        let shown = if inside == ".." || inside.starts_with("../") { file.clone() } else { inside };
        if !shown.is_empty() {
            fields.insert("errorFile".into(), json!(shown));
        }
    }
    if let Some(at) = &fault.at {
        fields.insert("errorAt".into(), json!(at));
    }
    if let Some(hint) = &fault.hint {
        fields.insert("errorHint".into(), json!(hint));
    }
    fields
}

fn error_view(key: &str, project: &str, file: &str, entry: &PipelineEntry, failure: &Map<String, Value>) -> Value {
    let mut view = Map::new();
    view.insert("projectKey".into(), json!(key));
    view.insert("projectPath".into(), json!(project));
    view.insert("file".into(), json!(file));
    if let Some((package, layer)) = &entry.package {
        view.insert("package".into(), json!(package));
        view.insert("packageLayer".into(), json!(layer));
    }
    view.insert("name".into(), json!(file));
    view.insert("jobs".into(), json!([]));
    view.insert("inputs".into(), json!([]));
    view.insert("envNames".into(), json!([]));
    view.insert("shadow".into(), json!({ "ready": false, "steps": [] }));
    view.extend(failure.clone());
    Value::Object(view)
}

const INCONSISTENT: &str = "This is an inconsistency inside the daemon: restart `burnex up` and report it";

/// Слой раскрытия в форму витрины: слой `config` называет файл, победивший в проекте.
fn origin_view(origin: Option<&ChoiceOrigin>, config_file: Option<&str>, what: &str, at: &str) -> Result<Value, Fault> {
    let Some(origin) = origin else { return Err(Fault::new(format!("Resolution did not name the layer that supplied the step {what}")).at(Some(at)).hint(INCONSISTENT)) };
    if origin.layer != "config" {
        return Ok(json!(origin));
    }
    match config_file {
        Some(file) => Ok(json!({ "layer": "config", "file": file })),
        None => Err(Fault::new(format!("The step {what} came from settings, but the file that set it is unknown")).at(Some(at)).hint(INCONSISTENT)),
    }
}

/// Запись выбора пользователя как её видит карточка, с отметкой, почему правка с экрана может не действовать.
fn entry_view(key: &str, entry: &AgentSelection, unused: Option<&str>, global_file: &str) -> Value {
    let mut view = Map::new();
    view.insert("key".into(), json!(key));
    let fields = [("agent", &entry.agent), ("model", &entry.model), ("modelTier", &entry.model_tier), ("effort", &entry.effort)];
    for (name, field) in fields {
        if let Some(field) = field {
            view.insert(name.into(), json!(field));
        }
    }
    let from_project = fields.iter().any(|(_, field)| field.as_ref().is_some_and(|field| field.file != global_file));
    if let Some(mark) = unused.or(from_project.then_some("shadowed_by_project")) {
        view.insert("mark".into(), json!(mark));
    }
    Value::Object(view)
}

/// Работа документа до раскрытия дорожек: `implement-a` дорожки `a` — это `implement`.
fn lane_base<'a>(job: &'a str, lane: Option<&str>) -> Option<&'a str> {
    let lane = lane.filter(|lane| !lane.is_empty())?;
    job.strip_suffix(lane)?.strip_suffix('-')
}

fn strategy_view(origin: &StrategyOrigin) -> Value {
    // Порядок полей — как у движка: имя документа дописывается после слоя и пути.
    let mut view = Map::new();
    view.insert("ref".into(), json!(origin.reference));
    for (key, value) in [("layer", &origin.layer), ("path", &origin.path), ("name", &origin.name)] {
        if let Some(value) = value {
            view.insert(key.into(), json!(value));
        }
    }
    Value::Object(view)
}

static STEP_KINDS: LazyLock<Value> = LazyLock::new(|| serde_json::from_str(include_str!("../../burnex-document/schemas/step-kinds.json")).unwrap_or(Value::Null));

/// Поля схемы с подписями — как их показывает карточка шага.
pub fn param_views(schema: &Value) -> Vec<Value> {
    let required: Vec<&str> = schema.get("required").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).collect();
    schema
        .get("properties")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .map(|(name, field)| {
            let mut view = Map::new();
            view.insert("name".into(), json!(name));
            if let Some(kind) = field.get("type").filter(|kind| kind.is_string()) {
                view.insert("type".into(), kind.clone());
            }
            view.insert("required".into(), json!(required.contains(&name.as_str())));
            if let Some(default) = field.get("default") {
                view.insert("default".into(), default.clone());
            }
            if let Some(description) = field.get("description").filter(|description| description.is_string()) {
                view.insert("description".into(), description.clone());
            }
            Value::Object(view)
        })
        .collect()
}

/// Ключи объекта в порядке JavaScript: сначала номера по возрастанию, затем остальные как объявлены.
pub fn js_keys<'a>(keys: impl Iterator<Item = &'a String>) -> Vec<&'a String> {
    let index = |key: &str| key.parse::<u32>().ok().filter(|number| *number != u32::MAX && number.to_string() == key);
    let (mut numbers, names): (Vec<&String>, Vec<&String>) = keys.partition(|key| index(key).is_some());
    numbers.sort_by_key(|key| index(key));
    numbers.into_iter().chain(names).collect()
}

/// Что карточке нужно знать помимо раскрытия.
struct ViewContext<'a> {
    expanded: &'a ExpandedPipeline,
    config: &'a Config,
    model_file: Option<&'a str>,
    effort_file: Option<&'a str>,
    policy_file: &'a str,
}

fn step_view(job: &Job, step: &Step, ctx: &ViewContext) -> Result<Value, Fault> {
    let at = format!("jobs.{}.steps.{}", job.id, step.common.id);
    let key = format!("{}/{}", job.id, step.common.id);
    let expanded = ctx.expanded;
    let mut view = Map::new();
    view.insert("id".into(), json!(step.common.id));
    view.insert("kind".into(), json!(step.body.kind()));
    match &step.body {
        StepBody::Agent { agent, model, effort, .. } => {
            let agent_origin = expanded.agent_origins.get(&key);
            let model_origin = origin_view(expanded.model_origins.get(&key), ctx.model_file, "model", &at)?;
            let effort_origin = origin_view(expanded.effort_origins.get(&key), ctx.effort_file, "effort", &at)?;
            view.insert("agent".into(), json!(agent));
            if let Some(model) = model {
                view.insert("model".into(), json!(model));
            }
            if let Some(effort) = effort {
                view.insert("effort".into(), json!(effort));
            }
            let wins = agent_origin.is_some_and(|origin| origin.layer == "step_agents") || [&model_origin, &effort_origin].iter().any(|origin| origin["layer"] == "step_agents" || (origin["layer"] == "tier" && origin["tierLayer"] == "step_agents"));
            view.insert("modelOrigin".into(), model_origin);
            view.insert("effortOrigin".into(), effort_origin);
            if let Some(origin) = agent_origin {
                view.insert("agentOrigin".into(), json!(origin));
            }
            // Запись `step_agents` шага: точная запись дорожки ближе общей записи работы.
            let jobs = expanded.agent_entry_name.as_ref().and_then(|name| Some((name, ctx.config.step_agents.get(name)?)));
            if let Some((name, jobs)) = jobs {
                let base = lane_base(&job.id, job.lane.as_deref());
                let job_key = if jobs.contains_key(&job.id) { Some(job.id.as_str()) } else { base.filter(|base| jobs.contains_key(*base)) };
                if let Some(job_key) = job_key
                    && let Some(entry) = jobs[job_key].get(&step.common.id)
                {
                    let entry_key = format!("step_agents.{name}.{job_key}.{}", step.common.id);
                    view.insert("agentEntry".into(), entry_view(&entry_key, entry, (!wins).then_some("loses_to_document"), &ctx.config.global_config_file));
                }
            }
        }
        StepBody::Run { command, .. } => {
            let shown = match command {
                Value::Array(words) => words.iter().map(|word| word.as_str().map_or_else(|| word.to_string(), str::to_string)).collect::<Vec<_>>().join(" "),
                other => other.as_str().map_or_else(|| other.to_string(), str::to_string),
            };
            view.insert("command".into(), json!(shown));
        }
        StepBody::Script { path, input, output_schema_path, outcome, uses, .. } => {
            view.insert("scriptPath".into(), json!(path));
            if let ScriptOutcome::Resolved(resolved) = outcome {
                view.insert("scriptRunner".into(), json!(resolved.runner));
            }
            view.insert("hasScriptInput".into(), json!(input.is_some()));
            if let Some(schema) = output_schema_path {
                view.insert("scriptOutputSchemaPath".into(), json!(schema));
            }
            if let Some(uses) = uses {
                view.insert("usesName".into(), json!(uses.name));
                if let Some(layer) = &uses.layer {
                    view.insert("usesLayer".into(), json!(layer));
                }
                if let Some(params) = &uses.params {
                    view.insert("usesParams".into(), json!(params));
                }
            }
        }
        StepBody::Plugin { name, .. } => {
            view.insert("pluginKindName".into(), json!(name));
            match STEP_KINDS.as_array().into_iter().flatten().find(|kind| kind["name"] == name.as_str()) {
                Some(kind) => {
                    view.insert("pluginKindTitle".into(), kind["title"].clone());
                    view.insert("pluginFields".into(), json!(param_views(&kind["fields"])));
                    // Выгрузка видов шага схему выхода не несёт; у единственного вида поставки (`decision`) она есть.
                    view.insert("pluginHasOutput".into(), json!(true));
                }
                None => {
                    view.insert("pluginUnknownReason".into(), json!(format!("step kind {name} is unknown to the active registry")));
                }
            }
        }
        StepBody::Review { strategy, .. } => {
            view.insert("reviewStrategy".into(), strategy_view(strategy));
        }
        StepBody::Discuss { strategy, .. } => {
            view.insert("discussStrategy".into(), strategy_view(strategy));
        }
    }
    Ok(Value::Object(view))
}

fn job_view(job: &Job, ctx: &ViewContext) -> Result<Value, Fault> {
    let name = ctx.expanded.agent_entry_name.as_deref();
    let mut view = Map::new();
    view.insert("id".into(), json!(job.id));
    if let Some(description) = &job.description {
        view.insert("description".into(), json!(description));
    }
    view.insert("needs".into(), if job.needs == "all" { json!(["all"]) } else { job.needs.clone() });
    view.insert("on".into(), json!(job.on));
    if let Some(condition) = &job.condition {
        view.insert("if".into(), json!(condition));
    }
    view.insert("publishesOutput".into(), json!(job.output.is_some()));
    // Ключ работы для записи с экрана: точная запись дорожки, иначе работа до раскрытия дорожек.
    let entry_job = match lane_base(&job.id, job.lane.as_deref()) {
        Some(base) if !name.and_then(|name| ctx.config.step_agents.get(name)).is_some_and(|jobs| jobs.contains_key(&job.id)) => base,
        _ => &job.id,
    };
    view.insert("agentEntryJob".into(), json!(entry_job));
    view.insert("steps".into(), Value::Array(job.steps.iter().map(|step| step_view(job, step, ctx)).collect::<Result<_, _>>()?));
    Ok(Value::Object(view))
}

fn pipeline_view(key: &str, project: &str, file: &str, ctx: &ViewContext) -> Result<Map<String, Value>, Fault> {
    let pipeline = &ctx.expanded.pipeline;
    let name = ctx.expanded.agent_entry_name.as_deref();
    let jobs: Vec<Value> = pipeline.jobs.iter().map(|job| job_view(job, ctx)).collect::<Result<_, _>>()?;
    let mut view = Map::new();
    view.insert("projectKey".into(), json!(key));
    view.insert("projectPath".into(), json!(project));
    view.insert("file".into(), json!(file));
    view.insert("name".into(), json!(pipeline.name));
    view.insert("concurrency".into(), json!(pipeline.concurrency));
    view.insert("failFast".into(), json!(pipeline.fail_fast));
    view.insert("jobs".into(), json!(jobs));
    view.insert("agentPolicy".into(), json!(ctx.config.agent_policy));
    view.insert("agentPolicyFile".into(), json!(ctx.policy_file));
    let pipeline_key = format!("pipeline_agents.{}", name.unwrap_or_default());
    if let Some(entry) = name.and_then(|name| ctx.config.pipeline_agents.get(name)) {
        let unused = ctx.expanded.unused_agent_entries.iter().find(|entry| entry.key == pipeline_key).map(|entry| if matches!(entry.reason, burnex_document::model::AgentEntryReason::NoAgentSteps) { "no_agent_steps" } else { "loses_to_document" });
        view.insert("agentEntry".into(), entry_view(&pipeline_key, entry, unused, &ctx.config.global_config_file));
    }
    if let Some(name) = name {
        view.insert("agentEntryName".into(), json!(name));
    }
    view.insert("inputs".into(), json!(js_keys(pipeline.inputs.keys())));
    view.insert("envNames".into(), json!(js_keys(pipeline.env.keys())));
    let missing = steps_missing_external(&pipeline.jobs);
    view.insert("shadow".into(), if missing.is_empty() { json!({ "ready": true }) } else { json!({ "ready": false, "steps": missing }) });
    // Цикл по определению: прогона нет, проходов ноль, статус «ожидает».
    let nodes: Vec<Value> = jobs
        .iter()
        .map(|job| {
            let mut node = Map::new();
            for field in ["id", "needs", "on", "if"] {
                if let Some(value) = job.get(field) {
                    node.insert(field.into(), value.clone());
                }
            }
            if let Some(group) = pipeline.loops.iter().rev().find(|group| group.jobs.iter().any(|member| job["id"] == member.as_str())) {
                node.insert("loop".into(), json!({ "id": group.id, "iterations": 0, "maxIterations": group.max_iterations, "status": "pending" }));
            }
            Value::Object(node)
        })
        .collect();
    view.insert("graph".into(), layout_jobs(&nodes));
    Ok(view)
}

/// Конфигурация проекта и то, что из неё нужно карточкам.
pub struct ProjectSection {
    pub resolved: Resolved,
    /// Конфигурация демона с секциями проекта: ею раскрываются пайплайны проекта.
    pub config: Config,
    pub model_file: Option<String>,
    pub effort_file: Option<String>,
    pub policy_file: String,
}

/// Секции проекта поверх конфигурации демона. `Ok(None)` — в проекте есть плагины, которых Rust не исполняет.
pub fn project_section(place: &Place, project: &Path, daemon: &Config) -> Result<Option<ProjectSection>, Fault> {
    let resolved = resolve_config(&ResolveOptions { cwd: project.to_path_buf(), home: place.user_home.clone(), global_path: Some(place.burnex_home.join("config.yml")), ..ResolveOptions::default() })?;
    if has_foreign_plugins(&resolved, project) {
        return Ok(None);
    }
    let file_of = |key: &str| resolved.merged.provenance.get(key).map(describe_source);
    let own = &resolved.config;
    let config = Config {
        project: own.project.clone(),
        defaults: own.defaults.clone(),
        backends: own.backends.clone(),
        agent_policy: own.agent_policy,
        pipeline_agents: own.pipeline_agents.clone(),
        step_agents: own.step_agents.clone(),
        agents: own.agents.clone(),
        global_config_dir: own.global_config_dir.clone(),
        global_config_file: own.global_config_file.clone(),
        ..daemon.clone()
    };
    Ok(Some(ProjectSection { model_file: file_of("defaults.model"), effort_file: file_of("defaults.effort"), policy_file: file_of("agent_policy").unwrap_or_else(|| describe_source(&Source::Builtin)), config, resolved }))
}

/// Раскрытый пайплайн проекта и его карточка.
pub struct ProjectPipeline {
    pub entry: PipelineEntry,
    /// Раскрытие; `None` — пайплайн не разбирается, карточка несёт объяснение.
    pub expanded: Option<ExpandedPipeline>,
    pub view: Value,
}

/// Пайплайны одного проекта и его проектные профили. `None` — проект с плагинами: его знает только Node.
pub fn project_pipelines(place: &Place, key: &str, project: &str, daemon: &Config) -> Option<(Vec<ProjectPipeline>, Vec<Value>)> {
    let entries = list_pipeline_entries(Path::new(project), &place.burnex_home.join("config.yml"));
    if entries.is_empty() {
        return Some((Vec::new(), Vec::new()));
    }
    let section = match project_section(place, Path::new(project), daemon) {
        Ok(Some(section)) => Ok(section),
        Ok(None) => return None,
        Err(fault) => Err(failure_fields(&fault, project)),
    };
    let mut profiles = Vec::new();
    if let Ok(section) = &section {
        for profile in section.config.agents.values().filter(|profile| profile.file != section.config.global_config_file) {
            let mut view = Map::new();
            view.insert("projectKey".into(), json!(key));
            view.insert("projectPath".into(), json!(project));
            view.extend(json!(profile).as_object().cloned().unwrap_or_default());
            profiles.push(Value::Object(view));
        }
    }
    let pipelines = entries
        .into_iter()
        .map(|entry| {
            let file = entry.address.clone().unwrap_or_else(|| relative(project, &entry.path));
            let section = match &section {
                Ok(section) => section,
                Err(failure) => return ProjectPipeline { view: error_view(key, project, &file, &entry, failure), entry, expanded: None },
            };
            let expanded = expand_pipeline(&ExpandOptions {
                pipeline_path: &entry.path,
                config: &section.config,
                inputs: &display_inputs(Path::new(&entry.path)),
                engine_root: &place.engine_root.to_string_lossy(),
                home: &place.user_home.to_string_lossy(),
                // Пайплайн пакета работает с проектом, в котором его показывают.
                project_root: entry.address.as_ref().map(|_| project),
            });
            let built = expanded.and_then(|expanded| {
                let ctx = ViewContext { expanded: &expanded, config: &section.config, model_file: section.model_file.as_deref(), effort_file: section.effort_file.as_deref(), policy_file: &section.policy_file };
                let view = pipeline_view(key, project, &file, &ctx)?;
                Ok((expanded, view))
            });
            match built {
                Ok((expanded, mut view)) => {
                    if let Some((package, layer)) = &entry.package {
                        view.insert("package".into(), json!(package));
                        view.insert("packageLayer".into(), json!(layer));
                    }
                    ProjectPipeline { view: Value::Object(view), entry, expanded: Some(expanded) }
                }
                Err(fault) => ProjectPipeline { view: error_view(key, project, &file, &entry, &failure_fields(&fault, project)), entry, expanded: None },
            }
        })
        .collect();
    Some((pipelines, profiles))
}

/// Модель экрана пайплайнов. `daemon` — конфигурация каталога, из которого поднят
/// демон; без неё список пуст. `None` — среди проектов есть проект с плагинами.
pub fn build_pipelines(place: &Place, runs_root: &Path, daemon: Option<&Config>, now: &str) -> Option<Value> {
    let Some(daemon) = daemon else { return Some(json!({ "pipelines": [], "generatedAt": now })) };
    let (mut pipelines, mut profiles) = (Vec::new(), Vec::new());
    for (key, path) in shown_projects(runs_root) {
        // Проект, чей путь неизвестен, обходить негде.
        let Some(path) = path.filter(|path| Path::new(path).exists()) else { continue };
        let (found, own) = project_pipelines(place, &key, &path, daemon)?;
        pipelines.extend(found.into_iter().map(|pipeline| pipeline.view));
        profiles.extend(own);
    }
    Some(json!({ "pipelines": pipelines, "projectProfiles": profiles, "generatedAt": now }))
}
