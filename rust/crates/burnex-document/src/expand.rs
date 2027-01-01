//! Раскрытие пайплайна: документ и файлы работ превращаются в модель, с которой
//! работает прогон. Подстановки, умолчания, выбор агента, разрешение скриптов,
//! шагов `uses` и стратегий. Правила те же, что в `document/expand.ts`.

use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::sync::{Arc, LazyLock};

use burnex_base::Fault;
use burnex_base::units::{Amount, Num, js_number, js_trim, parse_count, parse_duration, parse_exit_code, parse_money, parse_percent, parse_tokens};
use indexmap::IndexMap;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::agent_choice::{AgentChoice, ChoiceInput, DocumentChoice, EntryOutcome, FieldOutcome, Layer, LayerDeclaration, apply_profile, lookup_profile, resolve_agent_choice};
use crate::ajv;
use crate::config::resolve::cabinet_dir;
use crate::config::typed::{AgentProfile, AgentSelection, Config, DEFAULT_PROFILE, Knowledge, describe_known_agents};
use crate::graph::{AllMarker, JobNode, Needs, build_graph};
use crate::interpolate::{Explain, Scope, Substitution, TreeResult, interpolate_tree, interpolate_typed_tree};
use crate::load::{check_job_document, check_pipeline_document, read_yaml_document};
use crate::model::*;
use crate::packages::{Roots, build_package_index, home_cabinet};
use crate::params::{ParamContext, resolve_params};
use crate::paths::{dirname, glob_files, has_wildcard, is_absolute, join, normalize, read_text, resolve};
use crate::schema::pattern_matches;
use crate::strategy::{Member, StrategyKind, StrategyLoad, hex, resolve_strategy};
use crate::uses::{ScriptEnv, deferred_namespaces, resolve_declared_path, resolve_check, resolve_schema_path, resolve_script, resolve_uses_step};

const PROJECT_NAMES: [&str; 10] = ["check", "tools", "edit_paths", "spec.dir", "spec.rules", "spec.tool", "spec.check", "knowledge.dir", "knowledge.rules", "knowledge.provider"];
const STEP_COMMON_KEYS: [&str; 11] = ["id", "env", "context", "context_inherit", "context_exclude", "context_max_tokens", "timeout", "budget", "expect", "attempts", "secrets"];
const WIRING_KEYS: [&str; 7] = ["needs", "on", "if", "lane", "display", "session_group", "budget_exempt"];
const NATIVE_STEP_KINDS: [&str; 6] = ["run", "uses", "script", "agent", "review", "discuss"];

/// Вид шага, внесённый вкладом встроенного состава.
struct StepKind {
    name: String,
    keys: Vec<String>,
    fields: Value,
    owner: String,
}

static STEP_KINDS: LazyLock<Vec<StepKind>> = LazyLock::new(|| {
    let kinds: Value = serde_json::from_str(include_str!("../schemas/step-kinds.json")).unwrap_or(Value::Null);
    let text = |kind: &Value, key: &str| kind.get(key).and_then(Value::as_str).unwrap_or_default().to_string();
    kinds
        .as_array()
        .into_iter()
        .flatten()
        .map(|kind| StepKind { name: text(kind, "name"), keys: strings(kind.get("keys")).unwrap_or_default(), fields: kind.get("fields").cloned().unwrap_or(Value::Null), owner: text(kind, "owner") })
        .collect()
});

/// Что нужно раскрытию.
pub struct ExpandOptions<'a> {
    /// Абсолютный путь документа пайплайна.
    pub pipeline_path: &'a str,
    pub config: &'a Config,
    pub inputs: &'a Map<String, Value>,
    /// Корень поставки движка: `schema/`, встроенные скрипты и шаги, каталог цен.
    pub engine_root: &'a str,
    /// Дом пользователя.
    pub home: &'a str,
    /// Корень проекта; без него ищется вверх от каталога пайплайна.
    pub project_root: Option<&'a str>,
}

/// Корень проекта: ближайший каталог с `.git` либо с конфигурацией кабинета.
pub fn find_project_root(from: &str) -> String {
    let real = |path: &Path| fs::canonicalize(path).map_or_else(|_| path.to_string_lossy().into_owned(), |path| path.to_string_lossy().into_owned());
    let start = real(Path::new(from));
    let mut current = start.clone();
    loop {
        let git = join(&[&current, ".git"]);
        if let Ok(meta) = fs::metadata(&git) {
            if meta.is_dir() {
                return current;
            }
            // Связанное рабочее дерево: файл .git ведёт в главный репозиторий.
            let main = fs::read_to_string(&git).ok().and_then(|text| {
                let gitdir = resolve(&current, js_trim(text.strip_prefix("gitdir:")?));
                let index = gitdir.find("/.git/worktrees/")?;
                Some(gitdir[..index].to_string())
            });
            return main.filter(|main| Path::new(main).exists()).map_or(current, |main| real(Path::new(&main)));
        }
        if cabinet_dir(Path::new(&current)).join("config.yml").exists() {
            return current;
        }
        let parent = dirname(&current);
        if parent == current || parent == "/" {
            return start;
        }
        current = parent;
    }
}

fn strings(value: Option<&Value>) -> Option<Vec<String>> {
    value?.as_array().map(|items| items.iter().filter_map(Value::as_str).map(str::to_string).collect())
}

fn text(value: &Value, key: &str) -> Option<String> {
    value.get(key).and_then(Value::as_str).map(str::to_string)
}

/// Значение строкой, как его печатает JavaScript.
fn shown(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Number(number) => js_number(number.as_f64().unwrap_or(f64::NAN)),
        other => other.to_string(),
    }
}

fn env_of(value: Option<&Value>) -> IndexMap<String, String> {
    value.and_then(Value::as_object).into_iter().flatten().map(|(key, value)| (key.clone(), shown(value))).collect()
}

fn amount<'a>(value: &'a Value, at: &str) -> Result<Amount<'a>, Fault> {
    Amount::of(value).ok_or_else(|| Fault::new("Величина — число либо строка").at(Some(at)))
}

type Subs = IndexMap<String, Vec<Substitution>>;

fn collect(substitutions: &mut Subs, result: &TreeResult) {
    for (path, list) in &result.substitutions {
        substitutions.insert(path.clone(), list.clone());
    }
}

type Parse = fn(Amount, Option<&str>, Option<&str>) -> Result<f64, Fault>;

/// Числовое поле: раскрывается при разборе, поэтому отложенная ссылка — отказ.
fn to_count(raw: &Value, path: &str, substitutions: &Subs, parse: Parse, at: &str) -> Result<f64, Fault> {
    let source = substitutions.get(path).and_then(|list| list.first()).map(|first| format!("${{{}}}", first.expression));
    if let Some(deferred) = raw.as_str().map(deferred_namespaces).filter(|deferred| !deferred.is_empty()) {
        let origin = source.as_ref().map_or_else(String::new, |source| format!(". Значение получено из {source}"));
        return Err(Fault::new(format!("Числовое поле ссылается на отложенное пространство {}", deferred.join(", ")))
            .at(Some(at))
            .hint(format!("Пространства jobs, run и env известны только в прогоне — числовое поле раскрывается при разборе пайплайна{origin}")));
    }
    parse(amount(raw, at)?, Some(at), source.as_deref())
}

fn to_budget(raw: &Value, substitutions: &Subs, at: &str) -> Result<Budget, Fault> {
    let field = |key: &str, parse: fn(Amount, Option<&str>) -> Result<f64, Fault>| -> Result<Option<Num>, Fault> {
        raw.get(key).map(|value| parse(amount(value, &format!("{at}.{key}"))?, Some(&format!("{at}.{key}"))).map(Num)).transpose()
    };
    let declared = text(raw, "on_exceed");
    Ok(Budget {
        tokens: field("tokens", parse_tokens)?,
        cost_micro_usd: field("cost", parse_money)?,
        wallclock_ms: field("wallclock", parse_duration)?,
        rate_limit_pct: raw.get("rate_limit_pct").map(|value| to_count(value, &format!("{at}.rate_limit_pct"), substitutions, parse_percent, &format!("{at}.rate_limit_pct")).map(Num)).transpose()?,
        on_exceed: declared.clone().unwrap_or_else(|| "stop".to_string()),
        declared_on_exceed: declared,
    })
}

fn to_context(raw: Option<&Value>, at: &str) -> Result<Vec<ContextEntry>, Fault> {
    let mode = |entry: &Value| text(entry, "mode").unwrap_or_else(|| "auto".to_string());
    let list = |value: &Value| value.as_str().map_or_else(|| strings(Some(value)).unwrap_or_default(), |one| vec![one.to_string()]);
    let mut out = Vec::new();
    for (index, entry) in raw.and_then(Value::as_array).into_iter().flatten().enumerate() {
        out.push(if let Some(path) = entry.as_str() {
            ContextEntry::Path { path: path.to_string(), mode: "auto".to_string(), required: None }
        } else if let Some(body) = entry.get("text") {
            ContextEntry::Text { text: shown(body) }
        } else if let Some(declared) = entry.get("knowledge") {
            let at = format!("{at}[{index}]");
            if declared.as_str() == Some("index") {
                ContextEntry::Knowledge { selector: KnowledgeSelector::Index, budget: None }
            } else {
                let (scope, id) = (declared.get("scope"), declared.get("id"));
                if scope.is_some() == id.is_some() {
                    let message = if scope.is_some() { "Запись контекста knowledge объявляет и scope, и id" } else { "Запись контекста knowledge не объявляет ни scope, ни id" };
                    return Err(Fault::new(message).at(Some(&at)).hint("Допустимы три формы: knowledge: index, { scope: … }, { id: … }"));
                }
                let budget = declared.get("budget").map(|value| parse_tokens(amount(value, &format!("{at}.budget"))?, Some(&format!("{at}.budget"))).map(Num)).transpose()?;
                let selector = match (scope, id) {
                    (Some(scope), _) => KnowledgeSelector::Scope { scope: list(scope) },
                    (_, Some(id)) => KnowledgeSelector::Id { id: list(id) },
                    _ => KnowledgeSelector::Index,
                };
                ContextEntry::Knowledge { selector, budget }
            }
        } else if let Some(path) = entry.get("item_refs") {
            ContextEntry::ItemRefs { path: shown(path), mode: mode(entry) }
        } else {
            ContextEntry::Path { path: text(entry, "path").unwrap_or_default(), mode: mode(entry), required: entry.get("required").and_then(Value::as_bool) }
        });
    }
    Ok(out)
}

fn to_permissions(raw: &Value) -> Permissions {
    Permissions { mode: text(raw, "mode"), allow: strings(raw.get("allow")), deny: strings(raw.get("deny")), enforce: text(raw, "enforce") }
}

fn to_mcp(raw: &Value) -> McpServers {
    let mut servers = IndexMap::new();
    for (name, server) in raw.as_object().into_iter().flatten() {
        let (main, extra) = if server.get("command").is_some() { ("command", "env") } else { ("url", "headers") };
        let mut shaped = Map::new();
        shaped.insert(main.to_string(), server.get(main).cloned().unwrap_or(Value::Null));
        if let Some(value) = server.get(extra) {
            shaped.insert(extra.to_string(), value.clone());
        }
        servers.insert(name.clone(), Value::Object(shaped));
    }
    servers
}

fn check_attempts_limit(max: f64, config: &Config, path: &str) -> Result<(), Fault> {
    if max > config.limits.attempts.0 {
        return Err(Fault::new(format!("attempts.max = {} превышает потолок limits.attempts = {}", js_number(max), js_number(config.limits.attempts.0)))
            .at(Some(path))
            .hint("Поднимите потолок в конфигурации или уменьшите число попыток"));
    }
    Ok(())
}

fn to_skip_exit_code(raw: &Value, substitutions: &Subs, at: &str) -> Result<f64, Fault> {
    let code = to_count(raw, at, substitutions, parse_exit_code, at)?;
    if !(1.0..=255.0).contains(&code) {
        return Err(Fault::new(format!("skip_exit_code = {} вне диапазона 1..255", js_number(code))).at(Some(at)).hint("0 — код успеха, а процесс не вернёт больше 255. Годится редкий код, например 78"));
    }
    Ok(code)
}

fn parse_model_tier(value: Option<&Value>, file: &str, at: &str) -> Result<Option<String>, Fault> {
    let Some(value) = value else { return Ok(None) };
    match value.as_str().filter(|tier| pattern_matches("^[a-z][a-z0-9_-]*$", tier) == Some(true)) {
        Some(tier) => Ok(Some(tier.to_string())),
        None => Err(Fault::new(format!("Недопустимый model_tier: {}", shown(value))).file(Some(file)).at(Some(at)).hint("Ожидается имя tier: строчные буквы, цифры, `_` или `-`")),
    }
}

fn parse_effort(value: Option<&Value>, file: &str, at: &str) -> Result<Option<String>, Fault> {
    let Some(value) = value else { return Ok(None) };
    match value.as_str().map(js_trim).filter(|effort| !effort.is_empty()) {
        Some(effort) => Ok(Some(effort.to_string())),
        None => Err(Fault::new(format!("Недопустимый effort: {}", shown(value))).file(Some(file)).at(Some(at)).hint("Ожидается непустая строка")),
    }
}

/// Учёт записей выбора пользователя: какие повлияли на шаг и кому уступили.
#[derive(Default)]
struct EntryUsage {
    influenced: HashSet<String>,
    lost_to: HashMap<String, Layer>,
}

/// Умолчания работы для её шагов.
struct StepDefaults<'a> {
    document: DocumentChoice,
    pipeline_entry: Option<&'a AgentSelection>,
    step_entries: Option<&'a IndexMap<String, AgentSelection>>,
    pipeline_key: String,
    step_prefix: String,
    timeout_ms: f64,
    session_mode: String,
    permissions: Option<Arc<Permissions>>,
    mcp: Option<Arc<McpServers>>,
    skip_exit_code: Option<f64>,
    shell: Option<Vec<String>>,
}

/// Происхождение агента, модели и effort одного вызова.
struct Origins {
    key: String,
    agent: AgentOrigin,
    model: ChoiceOrigin,
    effort: ChoiceOrigin,
}

/// Общее состояние раскрытия.
struct Expansion<'a> {
    config: &'a Config,
    env: ScriptEnv<'a>,
    home: &'a str,
    substitutions: Subs,
    usage: EntryUsage,
    /// Каталог цен: модель → бэкенды; читается при первой надобности.
    catalog: RefCell<Option<HashMap<String, BTreeSet<String>>>>,
}

impl Expansion<'_> {
    fn catalog_owners(&self, model: &str) -> Result<BTreeSet<String>, Fault> {
        let mut catalog = self.catalog.borrow_mut();
        if catalog.is_none() {
            let path = join(&[self.env.engine_root, "src", "builtin", "prices", "model-prices.json"]);
            let raw: Value = fs::read_to_string(&path).map_err(|error| error.to_string()).and_then(|text| serde_json::from_str(&text).map_err(|error| error.to_string())).map_err(|error| Fault::new(format!("Каталог цен {path} не читается: {error}")))?;
            let mut index: HashMap<String, BTreeSet<String>> = HashMap::new();
            for entry in raw.get("models").and_then(Value::as_array).into_iter().flatten() {
                let Some(backend) = entry.get("backend").and_then(Value::as_str) else { continue };
                let names = entry.get("model").and_then(Value::as_str).into_iter().chain(entry.get("aliases").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str));
                for name in names {
                    index.entry(name.to_string()).or_default().insert(backend.to_string());
                }
            }
            *catalog = Some(index);
        }
        Ok(catalog.as_ref().and_then(|index| index.get(model)).cloned().unwrap_or_default())
    }

    fn schema_path(&self, value: &str, declaring_file: &str, at: &str) -> Result<String, Fault> {
        resolve_schema_path(value, declaring_file, at, self.env.engine_root)
    }

    fn to_predicate(&self, raw: &Value, declaring_file: &str, at: &str) -> Result<Predicate, Fault> {
        let value = |key: &str| raw.get(key);
        let string = |key: &str| value(key).map(shown).unwrap_or_default();
        Ok(if let Some(code) = value("exit_code") {
            Predicate::ExitCode { value: Num(to_count(code, &format!("{at}.exit_code"), &self.substitutions, parse_exit_code, &format!("{at}.exit_code"))?) }
        } else if value("file_exists").is_some() {
            Predicate::FileExists { path: string("file_exists") }
        } else if value("schema").is_some() {
            Predicate::Schema { path: self.schema_path(&string("schema"), declaring_file, &format!("{at}.schema"))? }
        } else if value("matches").is_some() {
            Predicate::Matches { pattern: string("matches") }
        } else if value("not_matches").is_some() {
            Predicate::NotMatches { pattern: string("not_matches") }
        } else if let Some(globs) = value("changed_only") {
            Predicate::ChangedOnly { globs: strings(Some(globs)).unwrap_or_default() }
        } else if let Some(flag) = value("knowledge_valid") {
            if flag != &Value::Bool(true) {
                return Err(Fault::new("Предикат knowledge_valid принимает только true").at(Some(&format!("{at}.knowledge_valid"))).hint("Уберите предикат, если проверять память не нужно"));
            }
            Predicate::KnowledgeValid
        } else if value("cmd").is_some() {
            Predicate::Cmd { command: string("cmd") }
        } else if value("script").is_some() {
            let path = string("script");
            Predicate::Script { outcome: resolve_script(&path, &[], None, declaring_file, &self.env, &format!("{at}.script"))?, path }
        } else if value("check").is_some() {
            let path = string("check");
            Predicate::Script { outcome: resolve_check(&path, value("with"), &self.env, at)?, path }
        } else if value("judge").is_some() {
            Predicate::Judge { claim: string("judge"), hard: value("hard").and_then(Value::as_bool).unwrap_or(false), agent: text(raw, "agent"), model: text(raw, "model") }
        } else {
            let name = raw.as_object().and_then(|fields| fields.keys().next()).map_or("(без ключа)", String::as_str);
            return Err(Fault::new(format!("Неизвестный предикат {name}")).at(Some(at)).hint("Доступны: changed_only, check, cmd, exit_code, file_exists, judge, knowledge_valid, matches, not_matches, schema, script"));
        })
    }

    /// Прочитать промпт: текст как есть либо файл `file:<путь>` с подстановками.
    fn read_prompt(&mut self, value: &str, declaring_file: &str, scope: &Scope, at: &str) -> Result<(String, Option<String>), Fault> {
        let Some(path) = value.strip_prefix("file:") else { return Ok((value.to_string(), None)) };
        let path = resolve_declared_path(path, declaring_file);
        let raw = read_text(&path).map_err(|error| Fault::new(format!("Не удалось прочитать файл промпта: {error}")).file(Some(declaring_file)).at(Some(at)))?;
        let result = interpolate_tree(&Value::String(raw), &Scope { origin: Some(path.clone()), ..scope.clone() }, at)?;
        let extra: Vec<Substitution> = result.substitutions.into_iter().filter(|(key, _)| key == at).flat_map(|(_, list)| list).collect();
        if !extra.is_empty() {
            self.substitutions.entry(at.to_string()).or_default().extend(extra);
        }
        Ok((shown(&result.value), Some(path)))
    }

    fn on_fail(&mut self, raw: &Value, declaring_file: &str, scope: &Scope, at: &str) -> Result<Option<OnFail>, Fault> {
        let Some(declared) = raw.get("on_fail") else { return Ok(None) };
        let (prompt, _) = self.read_prompt(&text(declared, "prompt").unwrap_or_default(), declaring_file, scope, &format!("{at}.on_fail.prompt"))?;
        Ok(Some(OnFail { analyze: text(declared, "analyze").unwrap_or_default(), prompt }))
    }

    fn skip_exit_code(&self, raw: &Value, defaults: &StepDefaults, at: &str) -> Result<Option<Num>, Fault> {
        let code = match raw.get("skip_exit_code") {
            Some(declared) => Some(to_skip_exit_code(declared, &self.substitutions, &format!("{at}.skip_exit_code"))?),
            None => defaults.skip_exit_code,
        };
        Ok(code.map(Num))
    }

    fn step_common(&self, raw: &Value, index: usize, declaring_file: &str, defaults: &StepDefaults, at: &str) -> Result<StepCommon, Fault> {
        let mut expect = Vec::new();
        let context = to_context(raw.get("context"), "context")?;
        let context_max_tokens = raw.get("context_max_tokens").map(|value| parse_tokens(amount(value, &format!("{at}.context_max_tokens"))?, Some(&format!("{at}.context_max_tokens"))).map(Num)).transpose()?;
        let timeout_ms = match raw.get("timeout") {
            Some(value) => parse_duration(amount(value, &format!("{at}.timeout"))?, Some(&format!("{at}.timeout")))?,
            None => defaults.timeout_ms,
        };
        let budget = raw.get("budget").map(|budget| to_budget(budget, &self.substitutions, &format!("{at}.budget"))).transpose()?;
        for (position, entry) in raw.get("expect").and_then(Value::as_array).into_iter().flatten().enumerate() {
            expect.push(self.to_predicate(entry, declaring_file, &format!("{at}.expect.{position}"))?);
        }
        let attempts = raw.get("attempts");
        let max_path = format!("{at}.attempts.max");
        let max = match attempts.and_then(|attempts| attempts.get("max")) {
            Some(max) => to_count(max, &max_path, &self.substitutions, parse_count, &max_path)?,
            None => 1.0,
        };
        check_attempts_limit(max, self.config, &max_path)?;
        let escalation = attempts
            .and_then(|attempts| attempts.get("escalation"))
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .map(|item| EscalationStep { include_failure: item.get("include_failure").and_then(Value::as_bool).unwrap_or(false), model: text(item, "model") })
            .collect();
        let secrets = strings(raw.get("secrets")).filter(|names| !names.is_empty()).map(|names| names.into_iter().collect::<BTreeSet<_>>().into_iter().collect());
        Ok(StepCommon {
            id: text(raw, "id").unwrap_or_default(),
            index: index + 1,
            env: env_of(raw.get("env")),
            context,
            context_inherit: raw.get("context_inherit").and_then(Value::as_bool).unwrap_or(true),
            context_exclude: strings(raw.get("context_exclude")).unwrap_or_default(),
            context_max_tokens,
            timeout_ms: Num(timeout_ms),
            budget,
            expect,
            attempts: Attempts { max: Num(max), escalation },
            secrets,
            external: raw.get("external").and_then(Value::as_bool),
        })
    }

    fn record_usage(&mut self, defaults: &StepDefaults, step_key: Option<String>, choice: &AgentChoice) {
        let policy = self.config.agent_policy;
        let mut record = |key: Option<String>, outcome: &EntryOutcome| {
            let Some(key) = key else { return };
            for field in outcome.iter().flatten() {
                match field {
                    FieldOutcome::Won => {
                        self.usage.influenced.insert(key.clone());
                    }
                    FieldOutcome::LostTo(layer) => {
                        if self.usage.lost_to.get(&key).is_none_or(|seen| layer.rank(policy) > seen.rank(policy)) {
                            self.usage.lost_to.insert(key.clone(), *layer);
                        }
                    }
                }
            }
        };
        record(defaults.pipeline_entry.map(|_| defaults.pipeline_key.clone()), &choice.pipeline_outcome);
        record(step_key, &choice.step_outcome);
    }

    fn choose(&mut self, config: &Config, defaults: &StepDefaults, entry_key: &str, step: LayerDeclaration) -> Result<AgentChoice, Fault> {
        let step_entry = defaults.step_entries.and_then(|entries| entries.get(entry_key));
        let choice = resolve_agent_choice(ChoiceInput { config, step, doc: &defaults.document, pipeline_entry: defaults.pipeline_entry, step_entry, catalog_owners: &|model| self.catalog_owners(model) })?;
        self.record_usage(defaults, step_entry.map(|_| format!("{}.{entry_key}", defaults.step_prefix)), &choice);
        Ok(choice)
    }

    fn permissions(raw: &Value, defaults: &StepDefaults) -> Option<Arc<Permissions>> {
        raw.get("permissions").map(to_permissions).map(Arc::new).or_else(|| defaults.permissions.clone())
    }

    /// Участник стратегии: выбор агента с профилями стратегии поверх настроек.
    #[allow(clippy::too_many_arguments)]
    fn participant(&mut self, defaults: &StepDefaults, profiles: &IndexMap<String, AgentProfile>, member: &Member, id: &str, entry_key: &str, origins: &mut Vec<Origins>, step_key: &str) -> Result<Participant, Fault> {
        let mut strategy_config = self.config.clone();
        strategy_config.agents.extend(profiles.iter().map(|(name, profile)| (name.clone(), profile.clone())));
        let declared = LayerDeclaration { agent: Some(member.agent.clone().unwrap_or_else(|| DEFAULT_PROFILE.to_string())), model: member.model.clone(), tier: member.tier.clone(), effort: member.effort.clone() };
        let choice = self.choose(&strategy_config, defaults, entry_key, declared)?;
        origins.push(Origins { key: format!("{step_key}/{id}"), agent: choice.agent_origin.clone(), model: choice.model_origin.clone(), effort: choice.effort_origin.clone() });
        let local = choice.profile.as_ref().is_some_and(|profile| profiles.contains_key(&profile.name));
        let context = match &choice.profile {
            Some(profile) => to_context(Some(&Value::Array(profile.context.clone())), &format!("{}.{}.context", if local { "profiles" } else { "agents" }, profile.name))?,
            None => Vec::new(),
        };
        let fingerprint = profile_context_fingerprint(&context);
        Ok(Participant {
            id: id.to_string(),
            agent: choice.agent,
            model: choice.model,
            effort: choice.effort,
            profile: choice.profile.map(|profile| profile.name),
            local_profile: local,
            profile_context_fingerprint: if context.is_empty() { None } else { fingerprint },
            profile_context: (!context.is_empty()).then_some(context),
            focus: member.focus.clone(),
            prompt: member.prompt.clone(),
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn build_step(&mut self, raw: &Value, index: usize, declaring_file: &str, scope: &Scope, defaults: &StepDefaults, at: &str, job: &str, origins: &mut Vec<Origins>) -> Result<Step, Fault> {
        let common = self.step_common(raw, index, declaring_file, defaults, at)?;
        let id = common.id.clone();
        let step_key = format!("{job}/{id}");
        let has = |key: &str| raw.get(key).is_some();
        let output_schema = |this: &Self| raw.get("output_schema").and_then(Value::as_str).map(|value| this.schema_path(value, declaring_file, &format!("{at}.output_schema"))).transpose();
        let body = if has("run") {
            let on_fail = self.on_fail(raw, declaring_file, scope, at)?;
            StepBody::Run {
                command: raw.get("run").cloned().unwrap_or(Value::Null),
                skip_exit_code: self.skip_exit_code(raw, defaults, at)?,
                shell: strings(raw.get("shell")).or_else(|| defaults.shell.clone()),
                on_fail,
                output_schema_path: output_schema(self)?,
            }
        } else if has("uses") {
            let on_fail = self.on_fail(raw, declaring_file, scope, at)?;
            let with = interpolate_typed_tree(raw.get("with").unwrap_or(&json!({})), scope, &format!("{at}.with"))?;
            collect(&mut self.substitutions, &with);
            let name = text(raw, "uses").unwrap_or_default();
            let build = resolve_uses_step(&name, with.value.as_object().unwrap_or(&Map::new()), &self.env)?;
            let path = match &build.outcome {
                ScriptOutcome::Resolved(resolved) => resolved.absolute_path.clone(),
                ScriptOutcome::Unresolved(_) => name,
            };
            StepBody::Script {
                path,
                args: Vec::new(),
                runner: None,
                skip_exit_code: self.skip_exit_code(raw, defaults, at)?,
                on_fail,
                input: Some(build.uses.params.clone().map_or(with.value, Value::Object)),
                output_schema_path: build.output_schema_path,
                outcome: build.outcome,
                uses: Some(build.uses),
            }
        } else if has("script") {
            let on_fail = self.on_fail(raw, declaring_file, scope, at)?;
            let args = strings(raw.get("args")).unwrap_or_default();
            let path = text(raw, "script").unwrap_or_default();
            let runner = text(raw, "runner");
            let outcome = resolve_script(&path, &args, runner.as_deref(), declaring_file, &self.env, &format!("{at}.script"))?;
            let input = raw.get("input").map(|input| interpolate_typed_tree(input, scope, &format!("{at}.input"))).transpose()?;
            if let Some(input) = &input {
                collect(&mut self.substitutions, input);
            }
            StepBody::Script {
                path,
                args,
                runner,
                skip_exit_code: self.skip_exit_code(raw, defaults, at)?,
                on_fail,
                input: input.map(|input| input.value),
                output_schema_path: output_schema(self)?,
                outcome,
                uses: None,
            }
        } else if has("review") || has("discuss") {
            let review = has("review");
            let (prompt, prompt_source) = self.read_prompt(&text(raw, "prompt").unwrap_or_default(), declaring_file, scope, &format!("{at}.prompt"))?;
            let schema_at = format!("{at}.output_schema");
            let output_schema_path = self.schema_path(&text(raw, "output_schema").unwrap_or_default(), declaring_file, &schema_at)?;
            if !review {
                let declared: Value = fs::read_to_string(&output_schema_path)
                    .map_err(|error| error.to_string())
                    .and_then(|text| serde_json::from_str(&text).map_err(|error| error.to_string()))
                    .map_err(|error| Fault::new(format!("output_schema шага discuss не читается как JSON: {error}")).file(Some(declaring_file)).at(Some(&schema_at)))?;
                if let Some(conflict) = engine_fields_conflict(&declared) {
                    return Err(Fault::new(conflict).file(Some(declaring_file)).at(Some(&schema_at)).hint("Поля agreed, unresolved и changed_by_aggregator шаг discuss добавляет к итогу сам: уберите их из схемы"));
                }
            }
            let permissions = Self::permissions(raw, defaults);
            let kind = if review { StrategyKind::Review } else { StrategyKind::Discussion };
            let reference = text(raw, if review { "review" } else { "discuss" }).unwrap_or_default();
            let backend_names: Vec<String> = self.config.backends.keys().cloned().collect();
            match resolve_strategy(kind, &reference, declaring_file, &self.env.step_roots.project, self.home, &backend_names) {
                StrategyLoad::Unresolved { origin, unresolved } if review => StepBody::Review {
                    prompt,
                    prompt_source,
                    output_schema_path,
                    permissions,
                    strategy: origin,
                    mode: "independent".to_string(),
                    rounds: None,
                    reviewers: Vec::new(),
                    aggregator: None,
                    defender: None,
                    implementer: None,
                    unresolved: Some(unresolved),
                },
                StrategyLoad::Unresolved { origin, unresolved } => StepBody::Discuss {
                    prompt,
                    prompt_source,
                    output_schema_path,
                    permissions,
                    strategy: origin,
                    rounds: Num(DEFAULT_DISCUSS_ROUNDS),
                    participants: Vec::new(),
                    author: None,
                    aggregator: None,
                    unresolved: Some(unresolved),
                },
                StrategyLoad::Strategy(strategy) => {
                    let mut members = Vec::new();
                    for member in &strategy.members {
                        members.push(self.participant(defaults, &strategy.profiles, member, &member.id, &format!("{id}/{}", member.id), origins, &step_key)?);
                    }
                    if review {
                        let aggregator = self.participant(defaults, &strategy.profiles, &strategy.aggregator, AGGREGATOR_ID, &id, origins, &step_key)?;
                        let defender = match &strategy.defender {
                            Some(defender) => Some(self.participant(defaults, &strategy.profiles, defender, DEFENDER_ID, &format!("{id}/{DEFENDER_ID}"), origins, &step_key)?),
                            None => None,
                        };
                        StepBody::Review {
                            prompt,
                            prompt_source,
                            output_schema_path,
                            permissions,
                            strategy: strategy.origin.clone(),
                            mode: strategy.mode.clone(),
                            rounds: strategy.rounds.map(Num),
                            reviewers: members,
                            aggregator: Some(aggregator),
                            defender,
                            implementer: None,
                            unresolved: None,
                        }
                    } else {
                        let author = strategy.author.clone().unwrap_or_default();
                        let author = self.participant(defaults, &strategy.profiles, &author, AUTHOR_ID, &format!("{id}/{AUTHOR_ID}"), origins, &step_key)?;
                        let aggregator = self.participant(defaults, &strategy.profiles, &strategy.aggregator, AGGREGATOR_ID, &id, origins, &step_key)?;
                        StepBody::Discuss {
                            prompt,
                            prompt_source,
                            output_schema_path,
                            permissions,
                            strategy: strategy.origin.clone(),
                            rounds: Num(strategy.rounds.unwrap_or(DEFAULT_DISCUSS_ROUNDS)),
                            participants: members,
                            author: Some(author),
                            aggregator: Some(aggregator),
                            unresolved: None,
                        }
                    }
                }
            }
        } else if has("prompt") {
            let (prompt, prompt_source) = self.read_prompt(&text(raw, "prompt").unwrap_or_default(), declaring_file, scope, &format!("{at}.prompt"))?;
            let declared = LayerDeclaration {
                agent: text(raw, "agent"),
                model: text(raw, "model"),
                tier: parse_model_tier(raw.get("model_tier"), declaring_file, &format!("{at}.model_tier"))?,
                effort: parse_effort(raw.get("effort"), declaring_file, &format!("{at}.effort"))?,
            };
            let config = self.config;
            let choice = self.choose(config, defaults, &id, declared)?;
            origins.push(Origins { key: step_key, agent: choice.agent_origin.clone(), model: choice.model_origin.clone(), effort: choice.effort_origin.clone() });
            let context = match &choice.profile {
                Some(profile) => to_context(Some(&Value::Array(profile.context.clone())), &format!("agents.{}.context", profile.name))?,
                None => Vec::new(),
            };
            let fingerprint = profile_context_fingerprint(&context);
            StepBody::Agent {
                agent: choice.agent,
                model: choice.model,
                effort: choice.effort,
                session: text(raw, "session").unwrap_or_else(|| if defaults.session_mode == "shared" { "default".to_string() } else { id.clone() }),
                prompt,
                prompt_source,
                output_schema_path: output_schema(self)?,
                permissions: Self::permissions(raw, defaults),
                mcp: raw.get("mcp").map(to_mcp).map(Arc::new).or_else(|| defaults.mcp.clone()),
                profile: choice.profile.map(|profile| profile.name),
                profile_context_fingerprint: if context.is_empty() { None } else { fingerprint },
                profile_context: (!context.is_empty()).then_some(context),
            }
        } else if let Some(kind) = STEP_KINDS.iter().find(|kind| has(&kind.name)) {
            let key_at = format!("{at}.{}", kind.name);
            let fields = interpolate_typed_tree(raw.get(&kind.name).unwrap_or(&Value::Null), scope, &key_at)?;
            collect(&mut self.substitutions, &fields);
            let deferred = fields.substitutions.iter().any(|(_, list)| list.iter().any(|substitution| substitution.deferred));
            if !deferred {
                let remarks = ajv::validate(&kind.fields, &fields.value);
                if !remarks.is_empty() {
                    let detail: Vec<String> = remarks.iter().map(|remark| format!("{} {}", if remark.path.is_empty() { "значение" } else { &remark.path }, remark.message).trim().to_string()).collect();
                    return Err(Fault::new(format!("Поля вида шага {} не соответствуют его схеме: {}", kind.name, detail.join("; ")))
                        .at(Some(&key_at))
                        .hint(format!("Схему объявляет плагин {}, внёсший вид шага {}", kind.owner, kind.name)));
                }
            }
            StepBody::Plugin { name: kind.name.clone(), fields: fields.value }
        } else {
            return Err(Fault::new("Шаг не называет ни один известный вид").at(Some(at)).hint(format!("Доступны: {}", step_kind_names().join(", "))));
        };
        Ok(Step { common, body })
    }
}

/// Почему схему шага discuss нельзя дополнить полями движка.
fn engine_fields_conflict(schema: &Value) -> Option<String> {
    let Some(record) = schema.as_object() else { return Some("корень output_schema — не JSON-объект".to_string()) };
    if record.get("type").is_some_and(|kind| kind.as_str() != Some("object")) {
        return Some("корень output_schema шага discuss обязан описывать объект (type: object)".to_string());
    }
    let properties = record.get("properties");
    if properties.is_some_and(|properties| !properties.is_object() && !properties.is_array()) {
        return Some("properties корня output_schema — не объект".to_string());
    }
    ["agreed", "unresolved", "changed_by_aggregator"]
        .into_iter()
        .find(|field| properties.is_some_and(|properties| properties.get(field).is_some()))
        .map(|field| format!("output_schema сама объявляет поле {field}, которое шаг discuss добавляет к итогу сам"))
}

/// Отпечаток файлов контекста профиля: путь и содержимое каждого.
fn profile_context_fingerprint(entries: &[ContextEntry]) -> Option<String> {
    let mut hash = Sha256::new();
    let mut any = false;
    for entry in entries {
        let (ContextEntry::Path { path, .. } | ContextEntry::ItemRefs { path, .. }) = entry else { continue };
        if !is_absolute(path) {
            continue;
        }
        for path in if has_wildcard(path) { glob_files(path, "/") } else { vec![path.clone()] } {
            any = true;
            hash.update(path.as_bytes());
            hash.update([0]);
            match fs::read(&path) {
                Ok(content) => hash.update(content),
                Err(_) => hash.update(b"missing"),
            }
            hash.update([0]);
        }
    }
    any.then(|| format!("sha256:{}", hex(&hash.finalize())))
}

fn step_kind_names() -> Vec<String> {
    let mut names: Vec<String> = NATIVE_STEP_KINDS.iter().map(|name| name.to_string()).chain(STEP_KINDS.iter().map(|kind| kind.name.clone())).collect();
    names.sort();
    names
}

fn is_known_step(record: &Map<String, Value>) -> bool {
    ["run", "uses", "script", "prompt", "review", "discuss"].iter().any(|key| record.contains_key(*key)) || STEP_KINDS.iter().any(|kind| record.contains_key(&kind.name))
}

/// Отказ на шаге, вид которого составу неизвестен: до схемы и точнее неё.
fn reject_unknown_step_kinds(document: &Value, file: &str) -> Result<(), Fault> {
    let check = |steps: Option<&Value>, at: &str| -> Result<(), Fault> {
        for (index, raw) in steps.and_then(Value::as_array).into_iter().flatten().enumerate() {
            let Some(record) = raw.as_object().filter(|record| !is_known_step(record)) else { continue };
            let candidates: Vec<&str> = record.keys().map(String::as_str).filter(|key| !STEP_COMMON_KEYS.contains(key)).collect();
            let message = if candidates.is_empty() { "Шаг не называет ни один известный вид шага".to_string() } else { format!("Вид шага {} неизвестен: такого вклада в реестре нет", candidates.join(", ")) };
            return Err(Fault::new(message).file(Some(file)).at(Some(&format!("{at}.{index}"))).hint(format!("Доступны: {}", step_kind_names().join(", "))));
        }
        Ok(())
    };
    check(document.get("steps"), "steps")?;
    for (id, entry) in document.get("jobs").and_then(Value::as_object).into_iter().flatten() {
        check(entry.get("steps"), &format!("jobs.{id}.steps"))?;
    }
    Ok(())
}

/// Ключи шага, которые раскрываются с сохранением вида значений отдельным проходом.
fn typed_step_keys() -> Vec<&'static str> {
    ["input", "with"].into_iter().chain(STEP_KINDS.iter().flat_map(|kind| kind.keys.iter().map(String::as_str))).collect()
}

fn omit_step_inputs(steps: Option<&Value>) -> Option<Value> {
    let typed = typed_step_keys();
    Some(match steps? {
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|step| match step {
                    Value::Object(fields) => Value::Object(fields.iter().filter(|(key, _)| !typed.contains(&key.as_str())).map(|(key, value)| (key.clone(), value.clone())).collect()),
                    other => other.clone(),
                })
                .collect(),
        ),
        other => other.clone(),
    })
}

fn restore_step_inputs(interpolated: &mut Value, raw: Option<&Value>) {
    let typed = typed_step_keys();
    let (Some(steps), Some(originals)) = (interpolated.as_array_mut(), raw.and_then(Value::as_array)) else { return };
    for (step, original) in steps.iter_mut().zip(originals) {
        let (Some(step), Some(original)) = (step.as_object_mut(), original.as_object()) else { continue };
        for key in &typed {
            if let Some(value) = original.get(*key) {
                step.insert(key.to_string(), value.clone());
            }
        }
    }
}

/// Тело работы после подстановки; шаги — без ключей типизированного прохода.
fn interpolate_body(rest: &Map<String, Value>, scope: &Scope, at: &str, substitutions: &mut Subs) -> Result<Map<String, Value>, Fault> {
    let mut tree = rest.clone();
    if let Some(steps) = omit_step_inputs(rest.get("steps")) {
        tree.insert("steps".to_string(), steps);
    }
    let result = interpolate_tree(&Value::Object(tree), scope, at)?;
    collect(substitutions, &result);
    let Value::Object(mut body) = result.value else { return Ok(Map::new()) };
    if let Some(steps) = body.get_mut("steps") {
        restore_step_inputs(steps, rest.get("steps"));
    }
    Ok(body)
}

fn resolve_project_values(document: &Value, config: &Config) -> Value {
    let declared = document.get("project");
    let own = |path: &[&str]| path.iter().try_fold(declared?, |node, key| node.get(key)).cloned();
    let mut values = Map::new();
    let put = |target: &mut Map<String, Value>, key: &str, value: Option<Value>| {
        if let Some(value) = value {
            target.insert(key.to_string(), value);
        }
    };
    let list = |items: &Option<Vec<String>>| items.as_ref().map(|items| json!(items));
    let word = |item: &Option<String>| item.as_ref().map(|item| json!(item));
    put(&mut values, "check", own(&["check"]).or_else(|| word(&config.project.check)));
    put(&mut values, "tools", own(&["tools"]).or_else(|| list(&config.project.tools)));
    put(&mut values, "edit_paths", own(&["edit_paths"]).or_else(|| list(&config.project.edit_paths)));
    let mut spec = Map::new();
    put(&mut spec, "dir", own(&["spec", "dir"]).or_else(|| word(&config.project.spec.dir)));
    put(&mut spec, "rules", own(&["spec", "rules"]).or_else(|| word(&config.project.spec.rules)));
    put(&mut spec, "tool", own(&["spec", "tool"]).or_else(|| word(&config.project.spec.tool)));
    put(&mut spec, "check", own(&["spec", "check"]).or_else(|| word(&config.project.spec.check)));
    values.insert("spec".to_string(), Value::Object(spec));
    let mut knowledge = Map::new();
    put(&mut knowledge, "dir", own(&["knowledge", "dir"]).or_else(|| word(&config.project.knowledge.dir)));
    put(&mut knowledge, "rules", own(&["knowledge", "rules"]).or_else(|| word(&config.project.knowledge.rules)));
    put(&mut knowledge, "provider", own(&["knowledge", "provider"]).or_else(|| word(&config.project.knowledge.provider)));
    values.insert("knowledge".to_string(), Value::Object(knowledge));
    Value::Object(values)
}

fn resolve_knowledge(document: &Value, config: &Config, pipeline_path: &str) -> Result<Knowledge, Fault> {
    let declared = document.get("project").and_then(|project| project.get("knowledge"));
    let base = &config.project.knowledge;
    let word = |key: &str, fallback: &Option<String>| declared.and_then(|declared| text(declared, key)).or_else(|| fallback.clone());
    let provider = word("provider", &base.provider);
    let command = word("command", &base.command);
    let dir = word("dir", &base.dir);
    if provider.as_deref() == Some("cmd") && command.is_none() {
        return Err(Fault::new("Источник знания cmd объявлен без команды").file(Some(pipeline_path)).at(Some("project.knowledge.command")).hint("Назовите команду источника или объявите provider: fs"));
    }
    if provider.as_deref() == Some("fs") && dir.is_none() {
        return Err(Fault::new("Встроенный источник знания объявлен без каталога").file(Some(pipeline_path)).at(Some("project.knowledge.dir")).hint("Назовите каталог знания — например, dir: knowledge"));
    }
    let size = |key: &str, fallback: Num, parse: fn(Amount, Option<&str>) -> Result<f64, Fault>| -> Result<Num, Fault> {
        let at = format!("project.knowledge.{key}");
        declared.and_then(|declared| declared.get(key)).map_or(Ok(fallback), |value| parse(amount(value, &at)?, Some(&at)).map(Num))
    };
    Ok(Knowledge {
        provider,
        command,
        dir,
        rules: word("rules", &base.rules),
        index_max_tokens: size("index_max_tokens", base.index_max_tokens, parse_tokens)?,
        spec_index_max_tokens: size("spec_index_max_tokens", base.spec_index_max_tokens, parse_tokens)?,
        unit_max_tokens: size("unit_max_tokens", base.unit_max_tokens, parse_tokens)?,
        stale_after_ms: size("stale_after", base.stale_after_ms, parse_duration)?,
        timeout_ms: size("timeout", base.timeout_ms, parse_duration)?,
    })
}

fn check_pipeline_trees(workspace: &Workspace, file: &str) -> Result<(), Fault> {
    let refuse = |message: String, at: &str| Fault::new(message).file(Some(file)).at(Some(at));
    if workspace.mode == "cwd" {
        let key = if workspace.scope.is_some() { Some("scope") } else { workspace.trees.as_ref().map(|_| "trees") };
        return match key {
            Some(key) => Err(refuse(format!("workspace.{key} объявлен при режиме cwd"), &format!("workspace.{key}"))
                .hint("В режиме cwd каталог работ — checkout пользователя: делить его на деревья нечем. Объявите mode: worktree или copy")),
            None => Ok(()),
        };
    }
    let Some(trees) = &workspace.trees else { return Ok(()) };
    if workspace.scope.as_deref() == Some("job") {
        return Err(refuse("workspace.trees объявлен при scope: job".to_string(), "workspace.trees").hint("При scope: job у каждой работы и так своё дерево — уберите trees или объявите scope: run"));
    }
    if trees.iter().any(|tree| tree == OWN_TREE) {
        return Err(refuse(format!("Имя дерева {OWN_TREE} зарезервировано"), "workspace.trees")
            .hint(format!("{OWN_TREE} означает личное дерево работы и объявляется на работе: workspace: {{ tree: {OWN_TREE} }}")));
    }
    match trees.iter().enumerate().find(|(index, tree)| trees[..*index].contains(tree)) {
        Some((_, duplicate)) => Err(refuse(format!("Дерево {duplicate} объявлено дважды"), "workspace.trees")),
        None => Ok(()),
    }
}

fn resolve_job_tree(id: &str, mode: &str, declared: Option<&str>, pipeline: &Workspace, trees: &[String], file: &str, at: &str) -> Result<Option<String>, Fault> {
    let overridden = mode != pipeline.mode;
    let refuse = |message: String, hint: String| Fault::new(message).file(Some(file)).at(Some(at)).hint(hint);
    let Some(declared) = declared else {
        return Ok(if mode == "cwd" {
            None
        } else if overridden || pipeline.scope.as_deref() == Some("job") {
            Some(OWN_TREE.to_string())
        } else {
            trees.first().cloned()
        });
    };
    if mode == "cwd" {
        return Err(refuse(format!("Работа {id} объявляет workspace.tree при режиме cwd"), "В режиме cwd каталог работы — checkout пользователя, а не дерево прогона".to_string()));
    }
    if overridden {
        return Err(refuse(
            format!("Работа {id} переопределяет режим и объявляет workspace.tree"),
            format!("Работа в режиме, отличном от режима пайплайна ({}), всегда идёт в личном дереве: уберите tree", pipeline.mode),
        ));
    }
    if pipeline.scope.as_deref() == Some("job") {
        return Err(refuse(format!("Работа {id} объявляет workspace.tree при scope: job"), "При scope: job у каждой работы своё дерево — уберите tree или объявите scope: run".to_string()));
    }
    if declared != OWN_TREE && !trees.iter().any(|tree| tree == declared) {
        return Err(refuse(
            format!("Работа {id} называет необъявленное дерево {declared}"),
            format!("Объявлены: {}; личное дерево — {OWN_TREE}. Новое дерево объявляется в workspace.trees пайплайна", trees.join(", ")),
        ));
    }
    Ok(Some(declared.to_string()))
}

fn find_job_entry_key<T>(entries: &IndexMap<String, T>, job_id: &str, lane: Option<&str>) -> Option<String> {
    if entries.contains_key(job_id) {
        return Some(job_id.to_string());
    }
    let base = job_id.strip_suffix(&format!("-{}", lane.filter(|lane| !lane.is_empty())?))?;
    entries.contains_key(base).then(|| base.to_string())
}

fn entry_files(entry: &AgentSelection) -> Vec<String> {
    let mut files: Vec<String> = Vec::new();
    for field in [&entry.agent, &entry.model, &entry.model_tier, &entry.effort].into_iter().flatten() {
        if !files.contains(&field.file) {
            files.push(field.file.clone());
        }
    }
    files
}

struct PendingImplementer {
    job: String,
    index: usize,
    declared: String,
    file: String,
    at: String,
}

fn apply_implementers(jobs: &mut [Job], pending: &[PendingImplementer]) -> Result<(), Fault> {
    if pending.is_empty() {
        return Ok(());
    }
    let nodes: Vec<JobNode> = jobs
        .iter()
        .map(|job| JobNode { id: job.id.clone(), needs: if job.needs.as_str() == Some("all") { Needs::All(AllMarker::All) } else { Needs::Jobs(strings(Some(&job.needs)).unwrap_or_default()) } })
        .collect();
    let (graph, _) = build_graph(&nodes);
    let mut resolved: Vec<(usize, usize, ImplementerRef)> = Vec::new();
    for entry in pending {
        let Some(own_at) = jobs.iter().position(|job| job.id == entry.job) else { continue };
        let own = &jobs[own_at];
        let Some(review) = own.steps.get(entry.index) else { continue };
        let subject = format!("Шаг {}/{} называет имплементатором {}", entry.job, review.common.id, entry.declared);
        let refuse = |message: String, hint: String| Fault::new(message).file(Some(&entry.file)).at(Some(&entry.at)).hint(hint);
        let reference = match entry.declared.split_once('.') {
            Some((job, step)) if !own.steps.iter().any(|step| step.common.id == entry.declared) => ImplementerRef { job: job.to_string(), step: step.to_string() },
            _ => ImplementerRef { job: entry.job.clone(), step: entry.declared.clone() },
        };
        let target = jobs.iter().find(|job| job.id == reference.job).and_then(|job| job.steps.iter().find(|step| step.common.id == reference.step));
        let Some(target) = target else {
            return Err(refuse(format!("{subject}, а такого шага нет"), "Укажите id агентского шага своей работы либо <работа>.<шаг> работы, от которой эта зависит".to_string()));
        };
        if target.body.kind() != "agent" {
            return Err(refuse(
                format!("{subject}, а это шаг {}: имплементатор — агентский шаг", target.body.kind()),
                "Защитник — форк сессии имплементатора, а сессия есть только у агентского шага (prompt:)".to_string(),
            ));
        }
        if reference.job == entry.job {
            if target.common.index >= review.common.index {
                return Err(refuse(format!("{subject}, а он объявлен не раньше шага review"), "Имплементатор своей работы исполняется до ревью: перенесите его выше шага review".to_string()));
            }
        } else if !graph.upstream.get(&entry.job).is_some_and(|upstream| upstream.contains(&reference.job)) {
            return Err(refuse(
                format!("{subject}, а работа {} не зависит от работы {}", entry.job, reference.job),
                format!("Добавьте {} в needs работы {} (прямо или через другие работы)", reference.job, entry.job),
            ));
        }
        resolved.push((own_at, entry.index, reference));
    }
    for (job, index, reference) in resolved {
        if let StepBody::Review { implementer, .. } = &mut jobs[job].steps[index].body {
            *implementer = Some(reference);
        }
    }
    Ok(())
}

/// Раскрыть пайплайн.
pub fn expand_pipeline(options: &ExpandOptions) -> Result<ExpandedPipeline, Fault> {
    let config = options.config;
    let pipeline_path = options.pipeline_path;
    let project = match options.project_root {
        Some(root) => root.to_string(),
        None => find_project_root(&dirname(pipeline_path)),
    };
    let packages = build_package_index(Some(&project), &join(&[&home_cabinet(options.home), "config.yml"]));
    let script_roots = Roots { project: project.clone(), home: options.home.to_string(), builtin: join(&[options.engine_root, "src", "builtin", "scripts"]), packages: packages.clone() };
    let step_roots = Roots { project, home: options.home.to_string(), builtin: join(&[options.engine_root, "src", "builtin", "steps"]), packages };
    let mut expansion = Expansion {
        config,
        env: ScriptEnv { config, script_roots: &script_roots, step_roots: &step_roots, engine_root: options.engine_root },
        home: options.home,
        substitutions: Subs::new(),
        usage: EntryUsage::default(),
        catalog: RefCell::new(None),
    };

    let raw_pipeline = read_yaml_document(Path::new(pipeline_path))?;
    reject_unknown_step_kinds(&raw_pipeline, pipeline_path)?;
    let document = check_pipeline_document(&raw_pipeline, pipeline_path)?;
    let empty = Map::new();
    let inputs = resolve_params(document.get("inputs").and_then(Value::as_object).unwrap_or(&empty), options.inputs, ParamContext { file: pipeline_path, what: "inputs", owner: None })?;
    let project_values = resolve_project_values(&document, config);
    let deferred: BTreeSet<String> = crate::uses::DEFERRED_NAMESPACES.iter().map(|name| name.to_string()).collect();

    let explain_project = |_: &str, namespace: &str, path: &str| -> Option<String> {
        if namespace != "project" {
            return None;
        }
        Some(if PROJECT_NAMES.contains(&path) {
            format!("Объявите project.{path} верхним ключом пайплайна ({pipeline_path}) либо в .burnex/config.yml")
        } else {
            format!("Пространство project содержит только {}", PROJECT_NAMES.join(", "))
        })
    };
    let explain_project: Explain = &explain_project;
    let pipeline_scope = Scope {
        values: json!({ "inputs": inputs, "project": project_values }),
        deferred: deferred.clone(),
        file: Some(pipeline_path.to_string()),
        explain: Some(explain_project),
        ..Scope::default()
    };

    let rest: Map<String, Value> =
        document.as_object().into_iter().flatten().filter(|(key, _)| !["version", "kind", "inputs", "jobs", "project", "secrets"].contains(&key.as_str())).map(|(key, value)| (key.clone(), value.clone())).collect();
    let interpolated = interpolate_tree(&Value::Object(rest), &pipeline_scope, "")?;
    collect(&mut expansion.substitutions, &interpolated);
    let doc = interpolated.value;
    let declared_workspace = doc.get("workspace");
    let workspace_field = |key: &str| declared_workspace.and_then(|workspace| workspace.get(key));

    let mut live_files: Vec<LiveFile> = Vec::new();
    for entry in workspace_field("live_files").and_then(Value::as_array).into_iter().flatten() {
        let path = text(entry, "path").unwrap_or_default();
        let normalized = normalize(&path.replace('\\', "/"));
        if is_absolute(&path) || normalized == ".." || normalized.starts_with("../") {
            return Err(Fault::new(format!("Путь живого файла выходит за корень проекта: {path}")).file(Some(pipeline_path)).at(Some("workspace.live_files")));
        }
        live_files.push(LiveFile {
            path: normalized.strip_prefix("./").unwrap_or(&normalized).to_string(),
            writeback: text(entry, "writeback").unwrap_or_default(),
            commit_on_success: entry.get("commit_on_success").and_then(Value::as_bool).unwrap_or(false),
        });
    }
    if let Some((_, duplicate)) = live_files.iter().enumerate().find(|(index, entry)| live_files[..*index].iter().any(|earlier| earlier.path == entry.path)) {
        return Err(Fault::new(format!("Живой файл объявлен дважды: {}", duplicate.path)).file(Some(pipeline_path)).at(Some("workspace.live_files")));
    }

    let pipeline_workspace = Arc::new(Workspace {
        mode: workspace_field("mode").and_then(Value::as_str).map_or_else(|| config.defaults.workspace.mode.clone(), str::to_string),
        path: workspace_field("path").and_then(Value::as_str).map(str::to_string),
        inherit: None,
        scope: workspace_field("scope").and_then(Value::as_str).map(str::to_string),
        trees: strings(workspace_field("trees")),
        tree: None,
    });
    check_pipeline_trees(&pipeline_workspace, pipeline_path)?;
    let declared_trees = pipeline_workspace.trees.clone().unwrap_or_else(|| vec![DEFAULT_TREE.to_string()]);
    let publication = (workspace_field("source").is_some() || workspace_field("preserve_local_changes").is_some() || workspace_field("live_files").is_some()).then(|| Publication {
        source: workspace_field("source").and_then(Value::as_str).unwrap_or("commit").to_string(),
        preserve_local_changes: workspace_field("preserve_local_changes").and_then(Value::as_bool).unwrap_or(false),
        live_files,
    });

    let defaults_block = doc.get("defaults");
    let root_field = |key: &str| doc.get(key).or_else(|| defaults_block.and_then(|defaults| defaults.get(key)));
    let root_at = |key: &str| if doc.get(key).is_some() { key.to_string() } else { format!("defaults.{key}") };
    let default_session = defaults_block.and_then(|defaults| text(defaults, "session")).unwrap_or_else(|| config.defaults.session.clone());
    let (root, root_use) = apply_profile(
        config,
        &LayerDeclaration {
            agent: root_field("agent").and_then(Value::as_str).map(str::to_string),
            model: root_field("model").and_then(Value::as_str).map(str::to_string),
            tier: parse_model_tier(root_field("model_tier"), pipeline_path, &root_at("model_tier"))?,
            effort: parse_effort(root_field("effort"), pipeline_path, &root_at("effort"))?,
        },
    );

    let pipeline_key = text(&doc, "name");
    let pipeline_entry = pipeline_key.as_ref().and_then(|key| config.pipeline_agents.get(key));
    let job_entries = pipeline_key.as_ref().and_then(|key| config.step_agents.get(key));
    if let Some(name) = &pipeline_key {
        let check = |entry: Option<&AgentSelection>, at: String| -> Result<(), Fault> {
            let Some(agent) = entry.and_then(|entry| entry.agent.as_ref()) else { return Ok(()) };
            if lookup_profile(config, &agent.value).is_some() || config.backends.contains_key(&agent.value) {
                return Ok(());
            }
            Err(Fault::new(format!("Запись выбора называет агента {}, которого нет ни среди профилей, ни среди бэкендов", agent.value))
                .file(Some(&agent.file))
                .at(Some(&format!("{at}.agent")))
                .hint(describe_known_agents(&config.agents, config.backends.keys())))
        };
        check(pipeline_entry, format!("pipeline_agents.{name}"))?;
        for (job, steps) in job_entries.into_iter().flatten() {
            for (step, entry) in steps {
                check(Some(entry), format!("step_agents.{name}.{job}.{step}"))?;
            }
        }
    }
    let mut jobs_by_entry_key: IndexMap<String, Vec<String>> = IndexMap::new();
    let pipeline_mcp = doc.get("mcp").map(to_mcp).map(Arc::new);
    // Тождество объекта сохраняется, как в прежнем движке: замок печатает общий объект якорем.
    let pipeline_context_upstream = Arc::new(doc.get("context_upstream").cloned().unwrap_or_else(|| json!("all")));

    let mut jobs: Vec<Job> = Vec::new();
    let mut pending: Vec<PendingImplementer> = Vec::new();
    let mut origins: Vec<Origins> = Vec::new();

    for (id, entry) in document.get("jobs").and_then(Value::as_object).into_iter().flatten() {
        let at = format!("jobs.{id}");
        let wiring_tree: Map<String, Value> = entry.as_object().into_iter().flatten().filter(|(key, _)| WIRING_KEYS.contains(&key.as_str())).map(|(key, value)| (key.clone(), value.clone())).collect();
        let wiring = interpolate_tree(&Value::Object(wiring_tree), &pipeline_scope, &at)?;
        collect(&mut expansion.substitutions, &wiring);
        let wiring = wiring.value;
        let lane = text(&wiring, "lane");
        let job_values = lane.as_ref().map_or_else(|| json!({}), |lane| json!({ "lane": lane }));

        let explain_body = |expression: &str, namespace: &str, path: &str| -> Option<String> {
            if namespace == "job" {
                return Some(format!("Работа {id} не объявляет lane на месте подключения — ${{{expression}}} не может раскрыться в пустую строку"));
            }
            explain_project(expression, namespace, path)
        };
        let explain_body: Explain = &explain_body;
        let with_job = |scope: &Scope| {
            let mut values = scope.values.clone();
            if let Some(fields) = values.as_object_mut() {
                fields.insert("job".to_string(), job_values.clone());
            }
            values
        };

        let uses = entry.get("uses").and_then(Value::as_str);
        let (mut body, declaring_file, body_scope) = if let Some(uses) = uses {
            let uses_path = resolve_declared_path(&shown(&interpolate_tree(&Value::String(uses.to_string()), &pipeline_scope, &format!("{at}.uses"))?.value), pipeline_path);
            let raw_document = read_yaml_document(Path::new(&uses_path))?;
            let job_document = check_job_document(&raw_document, &uses_path, &|document| reject_unknown_step_kinds(document, &uses_path))?;
            let with = interpolate_tree(entry.get("with").unwrap_or(&json!({})), &pipeline_scope, &format!("{at}.with"))?;
            collect(&mut expansion.substitutions, &with);
            let params = resolve_params(
                job_document.get("params").and_then(Value::as_object).unwrap_or(&empty),
                with.value.as_object().unwrap_or(&empty),
                ParamContext { file: pipeline_path, what: "with", owner: Some(&at) },
            )?;
            let mut hints = Map::new();
            hints.insert("inputs".to_string(), json!("Работе недоступны inputs пайплайна — передайте значение через with и объявите его в params"));
            let body_scope = Scope {
                values: json!({ "params": params, "project": project_values, "job": job_values }),
                deferred: deferred.clone(),
                file: Some(uses_path.clone()),
                hints,
                explain: Some(explain_body),
                ..Scope::default()
            };
            let rest: Map<String, Value> = job_document.as_object().into_iter().flatten().filter(|(key, _)| !["params", "kind", "version"].contains(&key.as_str())).map(|(key, value)| (key.clone(), value.clone())).collect();
            let mut body = interpolate_body(&rest, &body_scope, &at, &mut expansion.substitutions)?;

            let override_scope = Scope { values: with_job(&pipeline_scope), explain: Some(explain_body), ..pipeline_scope.clone() };
            let mut overrides = Map::new();
            for key in ["agent", "model", "effort", "model_tier", "description", "session", "workspace", "env", "context", "context_upstream", "budget", "skip_exit_code", "shell"] {
                let Some(value) = entry.get(key) else { continue };
                let value = match (key, body.get("env").and_then(Value::as_object), value.as_object()) {
                    ("env", Some(own), Some(extra)) => Value::Object(own.iter().chain(extra).map(|(name, value)| (name.clone(), value.clone())).collect()),
                    _ => value.clone(),
                };
                overrides.insert(key.to_string(), value);
            }
            let overrides = interpolate_tree(&Value::Object(overrides), &override_scope, &at)?;
            collect(&mut expansion.substitutions, &overrides);
            for (key, value) in overrides.value.as_object().into_iter().flatten() {
                body.insert(key.clone(), value.clone());
            }
            (body, uses_path, body_scope)
        } else {
            let body_scope = Scope { values: with_job(&pipeline_scope), explain: Some(explain_body), ..pipeline_scope.clone() };
            let rest: Map<String, Value> = entry.as_object().into_iter().flatten().filter(|(key, _)| !WIRING_KEYS.contains(&key.as_str())).map(|(key, value)| (key.clone(), value.clone())).collect();
            let body = interpolate_body(&rest, &body_scope, &at, &mut expansion.substitutions)?;
            (body, pipeline_path.to_string(), body_scope)
        };
        let body_value = Value::Object(std::mem::take(&mut body));
        let body = &body_value;

        let choice_file = |key: &str| if uses.is_some() && entry.get(key).is_some() { pipeline_path } else { declaring_file.as_str() };
        let (job_layer, job_use) = apply_profile(
            config,
            &LayerDeclaration {
                agent: text(body, "agent"),
                model: text(body, "model"),
                tier: parse_model_tier(body.get("model_tier"), choice_file("model_tier"), &format!("{at}.model_tier"))?,
                effort: parse_effort(body.get("effort"), choice_file("effort"), &format!("{at}.effort"))?,
            },
        );
        let job_entry_key = job_entries.and_then(|entries| find_job_entry_key(entries, id, lane.as_deref()));
        if let Some(key) = &job_entry_key {
            jobs_by_entry_key.entry(key.clone()).or_default().push(id.clone());
        }
        let session_mode = text(body, "session").unwrap_or_else(|| default_session.clone());

        let raw_workspace = body.get("workspace");
        let mode = raw_workspace.and_then(|workspace| text(workspace, "mode")).unwrap_or_else(|| pipeline_workspace.mode.clone());
        let tree = resolve_job_tree(id, &mode, raw_workspace.and_then(|workspace| workspace.get("tree")).and_then(Value::as_str), &pipeline_workspace, &declared_trees, &declaring_file, &format!("{at}.workspace.tree"))?;
        let workspace = if raw_workspace.is_none() && tree.is_none() {
            pipeline_workspace.clone()
        } else {
            let inherited = if mode == pipeline_workspace.mode { pipeline_workspace.path.clone() } else { None };
            Arc::new(Workspace {
                path: raw_workspace.and_then(|workspace| text(workspace, "path")).or(inherited),
                inherit: raw_workspace.and_then(|workspace| text(workspace, "inherit")),
                mode,
                scope: None,
                trees: None,
                tree,
            })
        };

        let raw_steps: Vec<&Value> = body.get("steps").and_then(Value::as_array).into_iter().flatten().collect();
        for (index, step) in raw_steps.iter().enumerate() {
            if let (true, Some(declared)) = (step.get("review").is_some(), text(step, "implementer")) {
                pending.push(PendingImplementer { job: id.clone(), index, declared, file: declaring_file.clone(), at: format!("{at}.steps.{index}.implementer") });
            }
        }

        let until = body.get("until");
        let in_file = |fault: Fault| fault.file(Some(&declaring_file));
        if until.is_some_and(|until| until.get("max_iterations").is_none()) {
            return Err(in_file(Fault::new("Цикл until объявлен без max_iterations")).at(Some(&format!("{at}.until.max_iterations"))).hint("Без предела итераций худший случай работы неограничен"));
        }
        let until_checks: Vec<&Value> = until.and_then(|until| until.get("check")).and_then(Value::as_array).into_iter().flatten().collect();
        if until.is_some() && until_checks.is_empty() {
            return Err(in_file(Fault::new("Цикл until объявлен с пустым check")).at(Some(&format!("{at}.until.check"))).hint("Условие выхода из цикла должно быть хотя бы одно"));
        }

        let job_permissions = body.get("permissions").map(to_permissions).map(Arc::new);
        let job_mcp = body.get("mcp").map(to_mcp).map(Arc::new);
        let job_skip_exit_code = match (body.get("skip_exit_code"), doc.get("skip_exit_code")) {
            (Some(own), _) => Some(to_skip_exit_code(own, &expansion.substitutions, &format!("{at}.skip_exit_code"))?),
            (None, Some(shared)) => Some(to_skip_exit_code(shared, &expansion.substitutions, "skip_exit_code")?),
            _ => None,
        };
        let job_shell = strings(body.get("shell")).or_else(|| strings(doc.get("shell")));

        let output = body.get("output");
        if output.is_some_and(|output| output.get("from").is_none()) {
            let capable = |step: &&Value| step.get("script").is_some() || step.get("run").is_none() || step.get("output_schema").is_some();
            if !raw_steps.iter().any(capable) {
                return Err(in_file(Fault::new("Работа объявляет output без from и не содержит шагов, способных дать выход"))
                    .at(Some(&format!("{at}.output")))
                    .hint("Укажите output.from или добавьте агентский шаг, script либо run с output_schema"));
            }
        }

        let context = to_context(body.get("context"), "context")?;
        let data = strings(body.get("data")).unwrap_or_default();
        if let Some(name) = data.iter().find(|name| name.is_empty() || !name.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')) {
            return Err(in_file(Fault::new(format!("Работа объявляет данные с недопустимым именем «{name}»")))
                .at(Some(&format!("{at}.data")))
                .hint("Ключ — латинские буквы, цифры, подчёркивание и дефис; точка сделала бы ${jobs.<работа>.data.<ключ>} двусмысленным"));
        }
        let outputs = strings(body.get("outputs")).unwrap_or_default();
        let output_name = |name: &str| name.len() <= 64 && name.bytes().next().is_some_and(|first| first.is_ascii_alphabetic() || first == b'_') && name.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'_');
        if let Some(name) = outputs.iter().find(|name| !output_name(name)) {
            return Err(in_file(Fault::new(format!("Работа {id} объявляет выход с недопустимым именем «{name}»")))
                .at(Some(&format!("{at}.outputs")))
                .hint("Имя выхода подходит под ^[A-Za-z_][A-Za-z0-9_]{0,63}$: оно становится частью переменной NEEDS_<РАБОТА>_<КЛЮЧ>"));
        }
        let attempts = match body.get("attempts").and_then(|attempts| attempts.get("max")) {
            None => JobAttempts { max: Num(1.0) },
            Some(max) => {
                let path = format!("{at}.attempts.max");
                let max = to_count(max, &path, &expansion.substitutions, parse_count, &path)?;
                check_attempts_limit(max, config, &path)?;
                JobAttempts { max: Num(max) }
            }
        };
        let until = match until {
            None => None,
            Some(until) => {
                let path = format!("{at}.until.max_iterations");
                let max_iterations = to_count(until.get("max_iterations").unwrap_or(&Value::Null), &path, &expansion.substitutions, parse_count, &path)?;
                let mut check = Vec::new();
                for (index, entry) in until_checks.iter().enumerate() {
                    check.push(expansion.to_predicate(entry, &declaring_file, &format!("{at}.until.check.{index}"))?);
                }
                Some(Until { max_iterations: Num(max_iterations), check })
            }
        };
        let output = match output {
            None => None,
            Some(output) => Some(JobOutput {
                from: text(output, "from"),
                schema_path: output.get("schema").and_then(Value::as_str).map(|schema| expansion.schema_path(schema, &declaring_file, &format!("{at}.output.schema"))).transpose()?,
            }),
        };
        let budget = body.get("budget").map(|budget| to_budget(budget, &expansion.substitutions, &format!("{at}.budget"))).transpose()?;

        let layer_of = |own: bool, shared: bool| if own { Some(Layer::Job) } else if shared { Some(Layer::Pipeline) } else { None };
        let defaults = StepDefaults {
            document: DocumentChoice {
                agent: job_layer.agent.clone().or_else(|| root.agent.clone()),
                agent_layer: layer_of(job_layer.agent.is_some(), root.agent.is_some()),
                model: job_layer.model.clone().or_else(|| root.model.clone()),
                model_layer: layer_of(job_layer.model.is_some(), root.model.is_some()),
                effort: job_layer.effort.clone().or_else(|| root.effort.clone()),
                effort_layer: layer_of(job_layer.effort.is_some(), root.effort.is_some()),
                tier: job_layer.tier.clone().or_else(|| root.tier.clone()),
                tier_layer: Some(if job_layer.tier.is_some() { Layer::Job } else { Layer::Pipeline }),
                job_declares_model: job_layer.model.is_some() || job_layer.tier.is_some(),
                job_profile: job_use,
                pipeline_profile: root_use.clone(),
            },
            pipeline_entry,
            step_entries: job_entry_key.as_ref().and_then(|key| job_entries.and_then(|entries| entries.get(key))),
            pipeline_key: format!("pipeline_agents.{}", pipeline_key.clone().unwrap_or_default()),
            step_prefix: format!("step_agents.{}.{}", pipeline_key.clone().unwrap_or_default(), job_entry_key.clone().unwrap_or_else(|| id.clone())),
            timeout_ms: config.defaults.step_timeout_ms.0,
            session_mode: session_mode.clone(),
            permissions: job_permissions.clone(),
            mcp: job_mcp.clone().or_else(|| pipeline_mcp.clone()),
            skip_exit_code: job_skip_exit_code,
            shell: job_shell,
        };
        let mut steps = Vec::new();
        for (index, step) in raw_steps.iter().enumerate() {
            steps.push(expansion.build_step(step, index, &declaring_file, &body_scope, &defaults, &format!("{at}.steps.{index}"), id, &mut origins)?);
        }

        jobs.push(Job {
            id: id.clone(),
            description: text(body, "description"),
            source: declaring_file.clone(),
            needs: wiring.get("needs").cloned().unwrap_or_else(|| json!([])),
            on: text(&wiring, "on").unwrap_or_else(|| "success".to_string()),
            condition: text(&wiring, "if"),
            lane,
            session_group: text(&wiring, "session_group"),
            budget_exempt: wiring.get("budget_exempt").and_then(Value::as_bool),
            display: wiring.get("display").and_then(Value::as_object).cloned(),
            session: session_mode,
            workspace,
            env: env_of(body.get("env")),
            context,
            context_upstream: body.get("context_upstream").cloned().map_or_else(|| pipeline_context_upstream.clone(), Arc::new),
            inputs: strings(body.get("inputs")).unwrap_or_default(),
            data,
            outputs,
            attempts,
            until,
            output,
            budget,
            permissions: job_permissions,
            mcp: job_mcp,
            steps,
        });
    }

    if let Some(publication) = &publication {
        if pipeline_workspace.mode != "worktree" {
            return Err(Fault::new("Политика source: commit требует workspace.mode: worktree").file(Some(pipeline_path)).at(Some("workspace.mode")));
        }
        if let Some(job) = jobs.iter().find(|job| job.workspace.mode != "worktree") {
            return Err(Fault::new(format!("Работа {} меняет commit-backed workspace на {}", job.id, job.workspace.mode))
                .file(Some(&job.source))
                .at(Some(&format!("jobs.{}.workspace.mode", job.id)))
                .hint("При source: commit все работы исполняются в worktree; используйте workspace.inherit для выбора дерева"));
        }
        if !publication.live_files.is_empty() && !publication.preserve_local_changes {
            return Err(Fault::new("Живые файлы требуют preserve_local_changes: true").file(Some(pipeline_path)).at(Some("workspace.preserve_local_changes")));
        }
    }

    let triggers = doc.get("triggers").map(|triggers| Triggers {
        schedule: triggers.get("schedule").and_then(Value::as_array).into_iter().flatten().map(|entry| ScheduleTrigger { cron: text(entry, "cron"), timezone: text(entry, "timezone") }).collect(),
    });
    let secrets: Vec<SecretDeclaration> = document
        .get("secrets")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .map(|(name, entry)| SecretDeclaration {
            name: name.clone(),
            provider: text(entry, "provider").unwrap_or_default(),
            env: text(entry, "env").unwrap_or_else(|| name.to_uppercase().replace('-', "_")),
            params: entry.as_object().into_iter().flatten().filter(|(key, _)| !["provider", "env"].contains(&key.as_str())).map(|(key, value)| (key.clone(), value.clone())).collect(),
        })
        .collect();
    for job in &jobs {
        for (index, step) in job.steps.iter().enumerate() {
            let Some(undeclared) = step.common.secrets.iter().flatten().find(|name| !secrets.iter().any(|secret| &secret.name == *name)) else { continue };
            let hint = if secrets.is_empty() {
                "Секреты объявляются верхним ключом secrets: документа пайплайна".to_string()
            } else {
                format!("Объявлены: {}", secrets.iter().map(|secret| secret.name.as_str()).collect::<Vec<_>>().join(", "))
            };
            return Err(Fault::new(format!("Шаг {} называет секрет {undeclared}, которого пайплайн не объявляет", step.common.id))
                .file(Some(&job.source))
                .at(Some(&format!("jobs.{}.steps.{index}.secrets", job.id)))
                .hint(hint));
        }
    }

    let knowledge = resolve_knowledge(&document, config, pipeline_path)?;
    let context = to_context(doc.get("context"), "context")?;
    let budget = doc.get("budget").map(|budget| to_budget(budget, &expansion.substitutions, "budget")).transpose()?;
    let concurrency = match doc.get("concurrency") {
        Some(declared) => Num(to_count(declared, "concurrency", &expansion.substitutions, parse_count, "concurrency")?),
        None => config.defaults.concurrency,
    };
    let mut loops = Vec::new();
    for (id, declared) in doc.get("loops").and_then(Value::as_object).into_iter().flatten() {
        let at = format!("loops.{id}");
        let path = format!("{at}.max_iterations");
        let Some(max) = declared.get("max_iterations") else {
            return Err(Fault::new("Цикл loops объявлен без max_iterations").at(Some(&path)).hint("Цикл без предела проходов неограничен по расходу — укажите число проходов"));
        };
        let max_iterations = to_count(max, &path, &expansion.substitutions, parse_count, &path)?;
        if max_iterations > config.limits.iterations.0 {
            return Err(Fault::new(format!("max_iterations = {} превышает потолок limits.iterations = {}", js_number(max_iterations), js_number(config.limits.iterations.0)))
                .at(Some(&path))
                .hint("Поднимите потолок в конфигурации или уменьшите число проходов"));
        }
        let mut limits = Map::new();
        for key in ["cost", "wallclock"] {
            if let Some(value) = declared.get(key) {
                limits.insert(key.to_string(), value.clone());
            }
        }
        let budget = to_budget(&Value::Object(limits), &expansion.substitutions, &at)?;
        loops.push(Loop { id: id.clone(), jobs: strings(declared.get("jobs")).unwrap_or_default(), condition: text(declared, "while"), max_iterations: Num(max_iterations), cost_micro_usd: budget.cost_micro_usd, wallclock_ms: budget.wallclock_ms });
    }
    apply_implementers(&mut jobs, &pending)?;

    let mut unused = Vec::new();
    if let Some(name) = &pipeline_key {
        let usage = &expansion.usage;
        let lost = |key: &str| match usage.lost_to.get(key) {
            Some(to) => AgentEntryReason::Lost { to: to.name().to_string(), policy: config.agent_policy },
            None => AgentEntryReason::NoAgentSteps,
        };
        if let Some(entry) = pipeline_entry {
            let key = format!("pipeline_agents.{name}");
            if !usage.influenced.contains(&key) {
                unused.push(UnusedAgentEntry { reason: lost(&key), key, kind: "pipeline_agents".to_string(), files: entry_files(entry) });
            }
        }
        for (job_key, steps) in job_entries.into_iter().flatten() {
            let matched: Vec<&Job> = jobs_by_entry_key.get(job_key).into_iter().flatten().flat_map(|id| jobs.iter().filter(move |job| &job.id == id)).collect();
            for (step_key, entry) in steps {
                let key = format!("step_agents.{name}.{job_key}.{step_key}");
                if usage.influenced.contains(&key) {
                    continue;
                }
                let mut parts = step_key.split('/');
                let step_id = parts.next().unwrap_or(step_key);
                let reviewer = parts.next();
                let found: Vec<&Step> = matched.iter().flat_map(|job| job.steps.iter().filter(|step| step.common.id == step_id)).collect();
                let has_member = |step: &&Step, reviewer: &str| match &step.body {
                    StepBody::Review { reviewers, defender, .. } => reviewers.iter().any(|entry| entry.id == reviewer) || (reviewer == DEFENDER_ID && defender.is_some()),
                    StepBody::Discuss { participants, .. } => participants.iter().any(|entry| entry.id == reviewer) || reviewer == AUTHOR_ID,
                    _ => false,
                };
                let staged = |step: &&Step| matches!(step.body.kind(), "review" | "discuss");
                let reason = if matched.is_empty() {
                    AgentEntryReason::NoJob
                } else if found.is_empty() {
                    AgentEntryReason::NoStep
                } else if reviewer.is_some() && !found.iter().any(staged) {
                    AgentEntryReason::NotReview
                } else if reviewer.is_some_and(|reviewer| !found.iter().any(|step| has_member(step, reviewer))) {
                    AgentEntryReason::NoReviewer
                } else if !found.iter().any(|step| staged(step) || step.body.kind() == "agent") {
                    AgentEntryReason::NotAgent
                } else {
                    lost(&key)
                };
                unused.push(UnusedAgentEntry { key, kind: "step_agents".to_string(), files: entry_files(entry), reason });
            }
        }
    }

    let mut model_origins = IndexMap::new();
    let mut effort_origins = IndexMap::new();
    let mut agent_origins = IndexMap::new();
    for entry in origins {
        agent_origins.insert(entry.key.clone(), entry.agent);
        model_origins.insert(entry.key.clone(), entry.model);
        effort_origins.insert(entry.key, entry.effort);
    }
    Ok(ExpandedPipeline {
        pipeline: Pipeline {
            name: pipeline_key.clone().unwrap_or_else(|| "pipeline".to_string()),
            file: pipeline_path.to_string(),
            knowledge,
            inputs,
            workspace: pipeline_workspace,
            publication,
            env: env_of(doc.get("env")),
            env_files: strings(doc.get("env_files")).unwrap_or_default(),
            env_deny: config.env_deny.iter().cloned().chain(strings(doc.get("env_deny")).unwrap_or_default()).collect(),
            secrets,
            context,
            context_upstream: pipeline_context_upstream,
            budget,
            mcp: pipeline_mcp,
            concurrency,
            fail_fast: doc.get("fail_fast").and_then(Value::as_bool).unwrap_or(config.defaults.fail_fast),
            triggers,
            jobs,
            loops,
        },
        substitutions: expansion.substitutions,
        model_origins,
        effort_origins,
        agent_origins,
        unused_agent_entries: unused,
        agent_entry_name: pipeline_key,
    })
}
