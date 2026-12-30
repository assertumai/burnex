//! Типизированная конфигурация: то, чем пользуются раскрытие и исполнение.
//! Собирается из слитых плоских ключей теми же правилами, что `Config` в
//! `src/parts/pipeline/config/resolve.ts`.

use std::sync::LazyLock;

use burnex_base::Fault;
use burnex_base::units::Num;
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::merge::{MergeResult, Source, describe_source, unflatten};
use crate::paths;

pub const DEFAULT_PROFILE: &str = "default";
pub const PACKAGE_ADDRESS_PREFIX: &str = "burnex:";
const LEGACY_ADDRESS_PREFIX: &str = "stepcast:";

/// Имя после `burnex:` (или прежнего `stepcast:`).
pub fn packaged_address_name(value: &str) -> Option<&str> {
    value.strip_prefix(PACKAGE_ADDRESS_PREFIX).or_else(|| value.strip_prefix(LEGACY_ADDRESS_PREFIX))
}

/// Что знает о поставке генератор векторов: обёртки и поставляемые бэкенды.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Shipped {
    /// Имена обёрток `burnex:<имя>` и их путь от корня поставки.
    pub wrappers: IndexMap<String, String>,
    /// Бэкенды, поставляемые отдельными модулями: модуль, имя плагина, умолчания.
    pub backends: Vec<ShippedBackend>,
}

#[derive(Debug, Deserialize)]
pub struct ShippedBackend {
    pub specifier: String,
    pub plugin: String,
    /// Объект `backends.<имя>` — слой умолчаний.
    pub backends: Value,
}

pub static SHIPPED: LazyLock<Shipped> =
    LazyLock::new(|| serde_json::from_str(include_str!("../../schemas/config.shipped.json")).unwrap_or(Shipped { wrappers: IndexMap::new(), backends: Vec::new() }));

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AgentPolicy {
    Force,
    Fallback,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelTierSelection {
    pub model: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct BackendCredential {
    pub provider: String,
    pub params: Map<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BackendConfig {
    pub command: String,
    pub enabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_model: Option<String>,
    pub model_tiers: IndexMap<String, ModelTierSelection>,
    pub concurrency: Num,
    pub cache_read_weight: Num,
    pub sessions: bool,
    pub structured_output: bool,
    pub strict_permissions: bool,
    pub mcp: bool,
    pub user_mcp: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub permissions: Option<Value>,
    pub env: IndexMap<String, String>,
    pub credentials: IndexMap<String, BackendCredential>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RunnerConfig {
    pub command: Vec<String>,
    pub extensions: Vec<String>,
    /// `burnex:<имя>` либо путь, ещё не разрешённый: слои скриптов известны раскрытию.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wrapper: Option<String>,
    /// Файл, объявивший `wrapper` путём.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wrapper_file: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentProfile {
    pub name: String,
    pub backend: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model_tier: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// Записи контекста как в документе, пути уже развёрнуты.
    pub context: Vec<Value>,
    pub file: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SelectionField {
    pub value: String,
    pub file: String,
}

/// Запись выбора пользователя: у каждого поля свой файл.
#[derive(Debug, Clone, PartialEq, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentSelection {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent: Option<SelectionField>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<SelectionField>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model_tier: Option<SelectionField>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effort: Option<SelectionField>,
}

pub type StepAgents = IndexMap<String, IndexMap<String, IndexMap<String, AgentSelection>>>;

#[derive(Debug, Clone, PartialEq, Default, Serialize)]
pub struct SpecPractice {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dir: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rules: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub check: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct NestedRepoDeclaration {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub check: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tools: Option<Vec<String>>,
    pub spec: SpecPractice,
}

/// Практика памяти: пайплайн поверх конфигурации.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Knowledge {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dir: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rules: Option<String>,
    pub index_max_tokens: Num,
    pub spec_index_max_tokens: Num,
    pub unit_max_tokens: Num,
    pub stale_after_ms: Num,
    pub timeout_ms: Num,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Project {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub check: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tools: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub edit_paths: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub nested_repos: Option<Vec<String>>,
    pub proposals: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub nested_repo_declarations: Option<IndexMap<String, NestedRepoDeclaration>>,
    pub spec: SpecPractice,
    pub knowledge: Knowledge,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceDefault {
    pub mode: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Defaults {
    pub agent: String,
    /// `defaults.agent` объявлена файлом или флагом: только это — выбор пользователя.
    pub agent_from_user: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    pub workspace: WorkspaceDefault,
    pub session: String,
    pub concurrency: Num,
    pub fail_fast: bool,
    pub step_timeout_ms: Num,
    pub stall_timeout_ms: Num,
    pub max_wait_ms: Num,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Limits {
    pub tokens: Num,
    pub cost_micro_usd: Num,
    pub wallclock_ms: Num,
    pub concurrency: Num,
    pub attempts: Num,
    pub iterations: Num,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ContextLimits {
    pub inline_threshold: Num,
    pub max_tokens: Num,
    pub note_max_tokens: Num,
    pub deny: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Runs {
    pub root: String,
    pub keep_ms: Num,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Ui {
    pub port: Num,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Config {
    pub global_config_dir: String,
    pub global_config_file: String,
    pub runs: Runs,
    pub defaults: Defaults,
    pub limits: Limits,
    pub env_deny: Vec<String>,
    pub context: ContextLimits,
    pub backends: IndexMap<String, BackendConfig>,
    pub runners: IndexMap<String, RunnerConfig>,
    /// «Расширение → раннер»: ближний слой побеждает, спор внутри слоя — отказ.
    pub runners_by_extension: IndexMap<String, String>,
    pub ui: Ui,
    pub agent_policy: AgentPolicy,
    pub pipeline_agents: IndexMap<String, AgentSelection>,
    pub step_agents: StepAgents,
    pub agents: IndexMap<String, AgentProfile>,
    pub project: Project,
}

fn text(values: &IndexMap<String, Value>, key: &str) -> Option<String> {
    values.get(key).and_then(Value::as_str).map(str::to_string)
}

fn number(values: &IndexMap<String, Value>, key: &str) -> Result<Num, Fault> {
    values.get(key).and_then(Value::as_f64).map(Num).ok_or_else(|| Fault::new(format!("Внутренняя ошибка: значение {key} не разрешилось в число")))
}

fn strings(value: Option<&Value>) -> Option<Vec<String>> {
    value?.as_array()?.iter().map(|item| item.as_str().map(str::to_string)).collect()
}

fn text_of(value: Option<&Value>) -> Option<String> {
    value.and_then(Value::as_str).map(str::to_string)
}

fn file_of(source: &Source) -> String {
    match source {
        Source::File { path } => path.clone(),
        other => describe_source(other),
    }
}

fn build_backends(tree: &Value, home: &str) -> Result<IndexMap<String, BackendConfig>, Fault> {
    let mut out = IndexMap::new();
    let Some(backends) = tree.get("backends").and_then(Value::as_object) else { return Ok(out) };
    for (name, raw) in backends {
        let env: IndexMap<String, String> =
            raw.get("env").and_then(Value::as_object).map(|env| env.iter().filter_map(|(key, value)| Some((key.clone(), value.as_str()?.to_string()))).collect()).unwrap_or_default();
        let mut credentials = IndexMap::new();
        if let Some(declared) = raw.get("credentials").and_then(Value::as_object) {
            for (variable, entry) in declared {
                if env.contains_key(variable) {
                    return Err(Fault::new(format!("Переменная {variable} объявлена и в backends.{name}.env, и в backends.{name}.credentials"))
                        .at(Some(&format!("backends.{name}.credentials.{variable}")))
                        .hint("Оставьте одно объявление: значение из провайдера (credentials) или литерал (env)"));
                }
                let mut params = entry.as_object().cloned().unwrap_or_default();
                let provider = params.shift_remove("provider").and_then(|value| value.as_str().map(str::to_string)).unwrap_or_default();
                credentials.insert(variable.clone(), BackendCredential { provider, params });
            }
        }
        let model_tiers = raw
            .get("model_tiers")
            .and_then(Value::as_object)
            .map(|tiers| {
                tiers
                    .iter()
                    .map(|(tier, value)| {
                        let selection = match value {
                            Value::String(model) => ModelTierSelection { model: model.clone(), effort: None },
                            other => ModelTierSelection { model: text_of(other.get("model")).unwrap_or_default(), effort: text_of(other.get("effort")) },
                        };
                        (tier.clone(), selection)
                    })
                    .collect()
            })
            .unwrap_or_default();
        out.insert(
            name.clone(),
            BackendConfig {
                command: text_of(raw.get("command")).map(|command| paths::expand_home(&command, home)).unwrap_or_else(|| name.clone()),
                enabled: raw.get("enabled") != Some(&Value::Bool(false)),
                default_model: text_of(raw.get("default_model")),
                model_tiers,
                concurrency: Num(raw.get("concurrency").and_then(Value::as_f64).unwrap_or(1.0)),
                cache_read_weight: Num(raw.get("cache_read_weight").and_then(Value::as_f64).unwrap_or(1.0)),
                sessions: raw.get("sessions") == Some(&Value::Bool(true)),
                structured_output: raw.get("structured_output") == Some(&Value::Bool(true)),
                strict_permissions: raw.get("strict_permissions") == Some(&Value::Bool(true)),
                mcp: raw.get("mcp") == Some(&Value::Bool(true)),
                user_mcp: raw.get("user_mcp") != Some(&Value::Bool(false)),
                permissions: raw.get("permissions").filter(|value| !value.is_null()).cloned(),
                env,
                credentials,
            },
        );
    }
    Ok(out)
}

fn build_runners(tree: &Value, merged: &MergeResult) -> Result<IndexMap<String, RunnerConfig>, Fault> {
    let mut out = IndexMap::new();
    let Some(runners) = tree.get("runners").and_then(Value::as_object) else { return Ok(out) };
    for (name, raw) in runners {
        let command = strings(raw.get("command")).unwrap_or_default();
        if command.is_empty() {
            return Err(Fault::new(format!("Раннер {name} объявлен без команды"))
                .at(Some(&format!("runners.{name}.command")))
                .hint("Назовите command списком argv — например, command: [uv, run, --script]"));
        }
        let wrapper = match text_of(raw.get("wrapper")) {
            None => None,
            Some(value) if value == "none" => None,
            Some(value) => match packaged_address_name(&value) {
                Some(wrapper) if SHIPPED.wrappers.contains_key(wrapper) => Some(format!("{PACKAGE_ADDRESS_PREFIX}{wrapper}")),
                Some(wrapper) => {
                    let mut known: Vec<&str> = SHIPPED.wrappers.keys().map(String::as_str).collect();
                    known.sort_unstable();
                    return Err(Fault::new(format!("Обёртка burnex:{wrapper} не поставляется пакетом burnex"))
                        .at(Some(&format!("runners.{name}.wrapper")))
                        .hint(format!("Пакет поставляет: {}", known.join(", "))));
                }
                None => Some(value),
            },
        };
        let wrapper_file = match (&wrapper, merged.provenance.get(&format!("runners.{name}.wrapper"))) {
            (Some(value), Some(Source::File { path })) if packaged_address_name(value).is_none() => Some(path.clone()),
            _ => None,
        };
        out.insert(name.clone(), RunnerConfig { command, extensions: strings(raw.get("extensions")).unwrap_or_default(), wrapper, wrapper_file });
    }
    Ok(out)
}

fn build_runners_by_extension(runners: &IndexMap<String, RunnerConfig>, merged: &MergeResult) -> Result<IndexMap<String, String>, Fault> {
    let mut claims: IndexMap<&str, Vec<(&str, i64)>> = IndexMap::new();
    for (name, runner) in runners {
        let rank = merged.layer_of.get(&format!("runners.{name}.extensions")).map_or(-1, |index| *index as i64);
        for extension in &runner.extensions {
            claims.entry(extension).or_default().push((name, rank));
        }
    }
    let mut index = IndexMap::new();
    for (extension, contenders) in claims {
        let nearest_rank = contenders.iter().map(|(_, rank)| *rank).max().unwrap_or(-1);
        let nearest: Vec<&str> = contenders.iter().filter(|(_, rank)| *rank == nearest_rank).map(|(name, _)| *name).collect();
        if nearest.len() > 1 {
            let mut names = nearest.clone();
            names.sort_unstable();
            names.dedup();
            return Err(Fault::new(format!("Расширение {extension} закреплено за несколькими раннерами одного слоя конфигурации: {}", names.join(", ")))
                .at(Some("runners"))
                .hint("Оставьте расширение ровно за одним раннером в этом слое — либо назовите runner на самом шаге"));
        }
        index.insert(extension.to_string(), nearest[0].to_string());
    }
    Ok(index)
}

/// Имя профиля не вправе совпасть со встроенным `default` и с именем бэкенда.
pub fn check_profile_name(name: &str, backend_names: &[String], file: Option<&str>) -> Result<(), Fault> {
    if name == DEFAULT_PROFILE {
        return Err(Fault::new("Профиль default встроен и не объявляется в agents")
            .file(file)
            .at(Some("agents.default"))
            .hint("Агента, модель и effort по умолчанию задают ключи defaults.agent, defaults.model и defaults.effort"));
    }
    if backend_names.iter().any(|backend| backend == name) {
        return Err(Fault::new(format!("Профиль {name} назван именем бэкенда"))
            .file(file)
            .at(Some(&format!("agents.{name}")))
            .hint(format!("Имя бэкенда {name} уже является неявным профилем {{ backend: {name} }} — назовите профиль иначе")));
    }
    Ok(())
}

fn expand_profile_path(path: &str, base: Option<&str>, home: &str) -> String {
    if path == "~" {
        return home.to_string();
    }
    if let Some(rest) = path.strip_prefix("~/") {
        return paths::join(&[home, rest]);
    }
    match base {
        Some(base) if !paths::is_absolute(path) => paths::join(&[base, path]),
        _ => path.to_string(),
    }
}

/// Запись контекста профиля с развёрнутым путём.
pub fn resolve_profile_entry(entry: &Value, base: Option<&str>, home: &str) -> Value {
    match entry {
        Value::String(path) => Value::String(expand_profile_path(path, base, home)),
        Value::Object(fields) => {
            let mut fields = fields.clone();
            for key in ["path", "item_refs"] {
                if let Some(Value::String(path)) = fields.get(key) {
                    let expanded = expand_profile_path(path, base, home);
                    fields.insert(key.to_string(), Value::String(expanded));
                    break;
                }
            }
            Value::Object(fields)
        }
        other => other.clone(),
    }
}

fn build_agent_profiles(tree: &Value, merged: &MergeResult, home: &str, global_path: &str, backend_names: &[String]) -> Result<IndexMap<String, AgentProfile>, Fault> {
    let mut out = IndexMap::new();
    let Some(agents) = tree.get("agents").and_then(Value::as_object) else { return Ok(out) };
    for (name, profile) in agents {
        let source = merged.provenance.get(&format!("agents.{name}.backend"));
        let file = source.map(file_of);
        check_profile_name(name, backend_names, file.as_deref())?;
        let global_dir = paths::dirname(global_path);
        let base = matches!(source, Some(Source::File { path }) if path == global_path).then_some(global_dir.as_str());
        out.insert(
            name.clone(),
            AgentProfile {
                name: name.clone(),
                backend: text_of(profile.get("backend")).unwrap_or_default(),
                model: text_of(profile.get("model")),
                model_tier: text_of(profile.get("model_tier")),
                effort: text_of(profile.get("effort")),
                context: profile.get("context").and_then(Value::as_array).map(|entries| entries.iter().map(|entry| resolve_profile_entry(entry, base, home)).collect()).unwrap_or_default(),
                file: file.unwrap_or_else(|| "встроенное умолчание".to_string()),
            },
        );
    }
    Ok(out)
}

/// Собрать запись выбора из листьев: `model` и `model_tier` — один выбор,
/// остаётся объявленный более поздним слоем.
/// Листья одной записи: поле → значение, номер слоя, источник.
type Leaves<'a> = IndexMap<&'a str, (String, usize, &'a Source)>;

fn collapse(leaves: &Leaves) -> AgentSelection {
    let (model, tier) = (leaves.get("model"), leaves.get("model_tier"));
    let drop_model = matches!((model, tier), (Some(model), Some(tier)) if tier.1 > model.1);
    let drop_tier = model.is_some() && tier.is_some() && !drop_model;
    let field = |name: &str| leaves.get(name).map(|(value, _, source)| SelectionField { value: value.clone(), file: file_of(source) });
    AgentSelection {
        agent: field("agent"),
        model: if drop_model { None } else { field("model") },
        model_tier: if drop_tier { None } else { field("model_tier") },
        effort: field("effort"),
    }
}

fn build_agent_selections(merged: &MergeResult) -> (IndexMap<String, AgentSelection>, StepAgents) {
    const FIELDS: [&str; 4] = ["agent", "model", "model_tier", "effort"];
    let mut pipeline_leaves: IndexMap<&str, Leaves> = IndexMap::new();
    let mut step_leaves: IndexMap<String, ([&str; 3], Leaves)> = IndexMap::new();
    for (path, value) in &merged.values {
        let segments: Vec<&str> = path.split('.').collect();
        let (Some(value), Some(source), Some(field)) = (value.as_str(), merged.provenance.get(path), segments.last().copied()) else { continue };
        if !FIELDS.contains(&field) {
            continue;
        }
        let leaf = (value.to_string(), merged.layer_of.get(path).copied().unwrap_or(0), source);
        match (segments[0], segments.len()) {
            ("pipeline_agents", 3) => {
                pipeline_leaves.entry(segments[1]).or_default().insert(field, leaf);
            }
            ("step_agents", 5) => {
                step_leaves.entry(segments[1..4].join(".")).or_insert_with(|| ([segments[1], segments[2], segments[3]], IndexMap::new())).1.insert(field, leaf);
            }
            _ => {}
        }
    }
    let pipeline_agents = pipeline_leaves.iter().map(|(name, leaves)| (name.to_string(), collapse(leaves))).collect();
    let mut step_agents = StepAgents::new();
    for ([pipeline, job, step], leaves) in step_leaves.values() {
        step_agents.entry(pipeline.to_string()).or_default().entry(job.to_string()).or_default().insert(step.to_string(), collapse(leaves));
    }
    (pipeline_agents, step_agents)
}

struct NestedRepos {
    dirs: Vec<String>,
    declarations: IndexMap<String, NestedRepoDeclaration>,
}

fn canonicalize_nested_repos(value: Option<&Value>) -> Result<Option<NestedRepos>, Fault> {
    let Some(items) = value.and_then(Value::as_array) else { return Ok(None) };
    let mut dirs: Vec<String> = Vec::new();
    let mut declarations = IndexMap::new();
    for item in items {
        let (raw_dir, declaration) = match item {
            Value::String(dir) => (dir.as_str(), None),
            Value::Object(raw) => {
                let Some(dir) = raw.get("dir").and_then(Value::as_str) else { return Ok(None) };
                let spec = raw.get("spec");
                let of = |key: &str| spec.and_then(|spec| text_of(spec.get(key)));
                (
                    dir,
                    Some(NestedRepoDeclaration {
                        check: text_of(raw.get("check")),
                        tools: strings(raw.get("tools")),
                        spec: SpecPractice { dir: of("dir"), rules: of("rules"), tool: of("tool"), check: of("check") },
                    }),
                )
            }
            _ => return Ok(None),
        };
        let dir = raw_dir.trim_end_matches('/').to_string();
        if dirs.contains(&dir) {
            return Err(Fault::new(format!("Каталог {dir} назван в project.nested_repos дважды")).at(Some("project.nested_repos")));
        }
        if let Some(declaration) = declaration {
            declarations.insert(dir.clone(), declaration);
        }
        dirs.push(dir);
    }
    dirs.sort();
    Ok(Some(NestedRepos { dirs, declarations }))
}

/// Собрать типизированную конфигурацию из слитых значений.
pub fn build_config(merged: &MergeResult, cwd: &str, home: &str, global_path: &str) -> Result<Config, Fault> {
    let values = &merged.values;
    let tree = unflatten(values);
    let runs_root = paths::expand_home(&text(values, "runs.root").ok_or_else(|| Fault::new("Внутренняя ошибка: значение runs.root не разрешилось в строку"))?, home);
    let runners = build_runners(&tree, merged)?;
    let runners_by_extension = build_runners_by_extension(&runners, merged)?;
    let knowledge_provider = values.get("project.knowledge.provider").and_then(Value::as_str);
    let knowledge_command = text(values, "project.knowledge.command");
    let knowledge_dir = text(values, "project.knowledge.dir");
    if knowledge_provider == Some("cmd") && knowledge_command.is_none() {
        return Err(Fault::new("Источник знания cmd объявлен без команды").at(Some("project.knowledge.command")).hint("Назовите команду источника или объявите provider: fs"));
    }
    if knowledge_provider == Some("fs") && knowledge_dir.is_none() {
        return Err(Fault::new("Встроенный источник знания объявлен без каталога").at(Some("project.knowledge.dir")).hint("Назовите каталог знания — например, dir: knowledge"));
    }
    let backends = build_backends(&tree, home)?;
    let mut backend_names: Vec<String> = backends.keys().cloned().collect();
    for shipped in &SHIPPED.backends {
        backend_names.extend(shipped.backends.as_object().into_iter().flat_map(|backends| backends.keys().cloned()));
    }
    let agents = build_agent_profiles(&tree, merged, home, global_path, &backend_names)?;
    let nested = canonicalize_nested_repos(values.get("project.nested_repos"))?;
    let (nested_repos, nested_repo_declarations) = match nested {
        Some(nested) => (Some(nested.dirs), Some(nested.declarations)),
        None => (None, None),
    };
    let (pipeline_agents, step_agents) = build_agent_selections(merged);
    let agent_from_user = matches!(merged.provenance.get("defaults.agent"), Some(Source::File { .. } | Source::Flag { .. }));
    Ok(Config {
        global_config_dir: paths::dirname(global_path),
        global_config_file: global_path.to_string(),
        runs: Runs { root: paths::resolve(cwd, &runs_root), keep_ms: number(values, "runs.keep")? },
        defaults: Defaults {
            agent: text(values, "defaults.agent").ok_or_else(|| Fault::new("Внутренняя ошибка: значение defaults.agent не разрешилось в строку"))?,
            agent_from_user,
            model: text(values, "defaults.model"),
            effort: text(values, "defaults.effort"),
            workspace: WorkspaceDefault { mode: text(values, "defaults.workspace.mode").unwrap_or_else(|| "cwd".to_string()), path: text(values, "defaults.workspace.path") },
            session: text(values, "defaults.session").unwrap_or_else(|| "shared".to_string()),
            concurrency: number(values, "defaults.concurrency")?,
            fail_fast: values.get("defaults.fail_fast") != Some(&Value::Bool(false)),
            step_timeout_ms: number(values, "defaults.step_timeout")?,
            stall_timeout_ms: number(values, "defaults.stall_timeout")?,
            max_wait_ms: number(values, "defaults.max_wait")?,
        },
        limits: Limits {
            tokens: number(values, "limits.tokens")?,
            cost_micro_usd: number(values, "limits.cost")?,
            wallclock_ms: number(values, "limits.wallclock")?,
            concurrency: number(values, "limits.concurrency")?,
            attempts: number(values, "limits.attempts")?,
            iterations: number(values, "limits.iterations")?,
        },
        env_deny: strings(values.get("env_deny")).unwrap_or_default(),
        context: ContextLimits {
            inline_threshold: number(values, "context.inline_threshold")?,
            max_tokens: number(values, "context.max_tokens")?,
            note_max_tokens: number(values, "context.note_max_tokens")?,
            deny: strings(values.get("context.deny")).unwrap_or_default(),
        },
        backends,
        runners,
        runners_by_extension,
        ui: Ui { port: number(values, "ui.port")? },
        agent_policy: if values.get("agent_policy").and_then(Value::as_str) == Some("fallback") { AgentPolicy::Fallback } else { AgentPolicy::Force },
        pipeline_agents,
        step_agents,
        agents,
        project: Project {
            check: text(values, "project.check"),
            tools: strings(values.get("project.tools")),
            edit_paths: strings(values.get("project.edit_paths")),
            nested_repos,
            proposals: text(values, "project.proposals").unwrap_or_else(|| "queue".to_string()),
            nested_repo_declarations,
            spec: SpecPractice { dir: text(values, "project.spec.dir"), rules: text(values, "project.spec.rules"), tool: text(values, "project.spec.tool"), check: text(values, "project.spec.check") },
            knowledge: Knowledge {
                provider: knowledge_provider.filter(|provider| matches!(*provider, "fs" | "cmd")).map(str::to_string),
                command: knowledge_command,
                dir: knowledge_dir,
                rules: text(values, "project.knowledge.rules"),
                index_max_tokens: number(values, "project.knowledge.index_max_tokens")?,
                spec_index_max_tokens: number(values, "project.knowledge.spec_index_max_tokens")?,
                unit_max_tokens: number(values, "project.knowledge.unit_max_tokens")?,
                stale_after_ms: number(values, "project.knowledge.stale_after")?,
                timeout_ms: number(values, "project.knowledge.timeout")?,
            },
        },
    })
}

/// Известные агенты словами: профили и бэкенды.
pub fn describe_known_agents<'a>(profiles: &IndexMap<String, AgentProfile>, backends: impl IntoIterator<Item = &'a String>) -> String {
    let mut names: Vec<&str> = profiles.keys().map(String::as_str).collect();
    names.sort_unstable();
    names.insert(0, DEFAULT_PROFILE);
    let mut backends: Vec<&str> = backends.into_iter().map(String::as_str).collect();
    backends.sort_unstable();
    backends.dedup();
    format!("Профили: {}. Бэкенды: {}", names.join(", "), backends.join(", "))
}
