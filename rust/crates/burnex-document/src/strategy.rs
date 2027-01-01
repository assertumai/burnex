//! Стратегии ревью и обсуждения: поиск по слоям, разбор документа, отпечаток.
//! Правила те же, что в `strategyDocument.ts`, `reviewStrategy.ts` и
//! `discussionStrategy.ts`. Негодная стратегия — не отказ раскрытия: шаг
//! получает причину, а диагностику даёт `lint`.

use std::collections::BTreeSet;
use std::fs;

use indexmap::IndexMap;
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::config::typed::{AgentProfile, check_profile_name, resolve_profile_entry};
use crate::model::{AGGREGATOR_ID, AUTHOR_ID, DEFAULT_DEFEND_ROUNDS, DEFAULT_DISCUSS_ROUNDS, DEFENDER_ID, StrategyOrigin, StrategyUnresolved};
use crate::packages::home_cabinet;
use crate::paths::{dirname, glob_files, has_wildcard, is_absolute, join, relative, resolve};
use crate::schema::{Kind, explain, normalized, schema_of};

pub const REVIEW_MODES: [&str; 2] = ["independent", "defend"];
const BOTH_MODEL_FIELDS: &str = "участник называет и model, и model_tier: оставьте одно из двух";
const ROUNDS_RANGE: &str = "rounds — целое число от 1 до 5";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StrategyKind {
    Review,
    Discussion,
}

impl StrategyKind {
    fn subdir(self) -> &'static str {
        match self {
            Self::Review => "review-strategies",
            Self::Discussion => "discussion-strategies",
        }
    }

    fn schema(self) -> &'static Value {
        schema_of(if self == Self::Review { Kind::ReviewStrategy } else { Kind::DiscussionStrategy })
    }

    /// Ключ списка участников.
    fn members(self) -> &'static str {
        if self == Self::Review { "reviewers" } else { "participants" }
    }
}

/// Что участник стратегии называет сам.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Member {
    pub id: String,
    pub agent: Option<String>,
    pub model: Option<String>,
    pub tier: Option<String>,
    pub effort: Option<String>,
    pub focus: Option<String>,
    pub prompt: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Strategy {
    pub origin: StrategyOrigin,
    /// Режим ревью; у обсуждения пусто.
    pub mode: String,
    pub rounds: Option<f64>,
    pub members: Vec<Member>,
    pub aggregator: Member,
    pub defender: Option<Member>,
    pub author: Option<Member>,
    /// Профили, объявленные самой стратегией.
    pub profiles: IndexMap<String, AgentProfile>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum StrategyLoad {
    Strategy(Box<Strategy>),
    Unresolved { origin: StrategyOrigin, unresolved: StrategyUnresolved },
}

/// Отказ разбора стратегии: причина и место в документе.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StrategyError {
    pub message: String,
    pub at: Option<String>,
}

fn refuse(message: impl Into<String>, at: Option<&str>) -> StrategyError {
    StrategyError { message: message.into(), at: at.map(str::to_string) }
}

/// Значение — имя из слоёв или путь к файлу.
pub fn is_strategy_path(reference: &str) -> bool {
    reference.starts_with("./") || reference.starts_with("../") || is_absolute(reference)
}

/// Каталоги стратегий по слоям: проект, затем дом.
pub fn layer_dirs(kind: StrategyKind, project: &str, home: &str) -> [(&'static str, String); 2] {
    [("project", join(&[project, ".burnex", kind.subdir()])), ("home", join(&[&home_cabinet(home), kind.subdir()]))]
}

fn read_text(path: &str, at: Option<&str>) -> Result<String, StrategyError> {
    crate::paths::read_text(path).map_err(|error| refuse(format!("не удалось прочитать файл {path}: {error}"), at))
}

/// Проверки, которые схема стратегии делает кодом: самая глубокая побеждает.
fn code_rules(kind: StrategyKind, document: &Value) -> Option<StrategyError> {
    let mut issues: Vec<(Vec<String>, String)> = Vec::new();
    let both = |entry: Option<&Value>| entry.is_some_and(|entry| entry.get("model").is_some() && entry.get("model_tier").is_some());
    let members: Vec<&Value> = document.get(kind.members()).and_then(Value::as_array).into_iter().flatten().collect();
    for (index, _) in members.iter().enumerate().filter(|(_, member)| both(Some(member))) {
        issues.push((vec![kind.members().to_string(), index.to_string()], BOTH_MODEL_FIELDS.to_string()));
    }
    let roles: &[&str] = if kind == StrategyKind::Review { &["aggregator", "defender"] } else { &["author", "aggregator"] };
    for role in roles.iter().filter(|role| both(document.get(**role))) {
        issues.push((vec![role.to_string()], BOTH_MODEL_FIELDS.to_string()));
    }
    let mode = document.get("mode").and_then(Value::as_str).unwrap_or("independent");
    if kind == StrategyKind::Review && mode != "defend" {
        for key in ["defend", "defender"].into_iter().filter(|key| document.get(key).is_some()) {
            issues.push((vec![key.to_string()], format!("блок {key} действует только при mode: defend, а режим — {mode}")));
        }
    }
    let mut seen: Vec<&str> = Vec::new();
    for (index, member) in members.iter().enumerate() {
        let id = member.get("id").and_then(Value::as_str).unwrap_or_default();
        let path = vec![kind.members().to_string(), index.to_string(), "id".to_string()];
        let reserved = match (kind, id) {
            (StrategyKind::Review, AGGREGATOR_ID) => Some(format!("id {AGGREGATOR_ID} занят агрегатором: каталог журнала и адрес step_agents у них общие")),
            (StrategyKind::Review, DEFENDER_ID) => Some(format!("id {DEFENDER_ID} занят защитником: каталог журнала, адрес step_agents и учёт расхода у них общие")),
            (StrategyKind::Discussion, AUTHOR_ID | AGGREGATOR_ID) => Some(format!("id {id} занят ролью {id}: каталог журнала и адрес step_agents у них общие")),
            _ => None,
        };
        if let Some(message) = reserved {
            issues.push((path.clone(), message));
        }
        if seen.contains(&id) {
            let noun = if kind == StrategyKind::Review { "ревьюера" } else { "участника" };
            issues.push((path, format!("повторный id {noun} {id}")));
        }
        seen.push(id);
    }
    let mut best: Option<&(Vec<String>, String)> = None;
    for issue in &issues {
        if best.is_none_or(|current| issue.0.len() > current.0.len()) {
            best = Some(issue);
        }
    }
    best.map(|(path, message)| refuse(message.clone(), Some(&path.join("."))))
}

/// Разобрать текст стратегии: YAML, схема, проверки кодом, имена профилей.
pub fn parse_strategy_text(kind: StrategyKind, text: &str, backend_names: &[String]) -> Result<Value, StrategyError> {
    let document: Value = yaml_serde::from_str(text).map_err(|error| refuse(format!("документ не разбирается как YAML: {error}"), None))?;
    if let Some(failure) = explain(kind.schema(), &document) {
        if kind == StrategyKind::Review && document.get("mode").is_some_and(|mode| !mode.as_str().is_some_and(|mode| REVIEW_MODES.contains(&mode))) {
            let known = REVIEW_MODES.join(", ");
            let note = if document.get("mode").and_then(Value::as_str) == Some("discussion") { " (discussion заменён режимом defend)" } else { "" };
            return Err(refuse(format!("неизвестный режим: известны {known}{note}"), Some("mode")));
        }
        // Свои тексты отказа у границ, которые схема называет общими словами.
        let numeric = |path: &str| path.split('.').try_fold(&document, |node, key| node.get(key)).is_some_and(Value::is_number);
        let message = match failure.at.as_deref() {
            Some("reviewers") if failure.message.starts_with("Too small") => "стратегия объявляет хотя бы одного ревьюера".to_string(),
            Some("participants") if failure.message.starts_with("Too small") => "стратегия объявляет хотя бы одного участника".to_string(),
            Some(at @ ("defend.rounds" | "rounds")) if numeric(at) => ROUNDS_RANGE.to_string(),
            _ => failure.message,
        };
        return Err(StrategyError { message, at: failure.at });
    }
    if let Some(failure) = code_rules(kind, &document) {
        return Err(failure);
    }
    let document = normalized(kind.schema(), &document);
    for name in document.get("profiles").and_then(Value::as_object).into_iter().flatten().map(|(name, _)| name) {
        check_profile_name(name, backend_names, None).map_err(|fault| refuse(fault.message, Some(&format!("profiles.{name}"))))?;
    }
    Ok(document)
}

/// Чтение файлов, на которые ссылается стратегия, и её отпечаток.
struct Reader<'a> {
    text: &'a str,
    base: String,
    home: &'a str,
    referenced: BTreeSet<String>,
}

impl Reader<'_> {
    fn expand(&self, path: &str) -> String {
        crate::config::typed::resolve_profile_entry(&Value::String(path.to_string()), Some(&self.base), self.home).as_str().unwrap_or(path).to_string()
    }

    /// Значение поля: текст как есть либо содержимое файла `file:<путь>`.
    fn read(&mut self, value: Option<&Value>, at: &str) -> Result<Option<String>, StrategyError> {
        let Some(value) = value.and_then(Value::as_str) else { return Ok(None) };
        let Some(path) = value.strip_prefix("file:") else { return Ok(Some(value.to_string())) };
        let path = self.expand(path);
        self.referenced.insert(path.clone());
        read_text(&path, Some(at)).map(Some)
    }

    fn profiles(&mut self, raw: Option<&Value>, file: &str) -> IndexMap<String, AgentProfile> {
        let mut profiles = IndexMap::new();
        for (name, profile) in raw.and_then(Value::as_object).into_iter().flatten() {
            let context: Vec<Value> = profile.get("context").and_then(Value::as_array).into_iter().flatten().map(|entry| resolve_profile_entry(entry, Some(&self.base), self.home)).collect();
            for entry in &context {
                let path = match entry {
                    Value::String(path) => Some(path.as_str()),
                    other => other.get("path").or_else(|| other.get("item_refs")).and_then(Value::as_str),
                };
                let Some(path) = path else { continue };
                if has_wildcard(path) {
                    self.referenced.extend(glob_files(path, "/"));
                } else {
                    self.referenced.insert(path.to_string());
                }
            }
            let field = |key: &str| profile.get(key).and_then(Value::as_str).map(str::to_string);
            profiles.insert(
                name.clone(),
                AgentProfile { name: name.clone(), backend: field("backend").unwrap_or_default(), model: field("model"), model_tier: field("model_tier"), effort: field("effort"), context, file: file.to_string() },
            );
        }
        profiles
    }

    fn fingerprint(&self) -> String {
        let mut hash = Sha256::new();
        hash.update(self.text.as_bytes());
        hash.update([0]);
        for path in &self.referenced {
            hash.update(relative(&self.base, path).as_bytes());
            hash.update([0]);
            match fs::read(path) {
                Ok(content) => hash.update(content),
                Err(_) => hash.update(b"missing"),
            }
            hash.update([0]);
        }
        format!("sha256:{}", hex(&hash.finalize()))
    }
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn member(reader: &mut Reader, entry: Option<&Value>, at: &str, text_key: &str) -> Result<Member, StrategyError> {
    let field = |key: &str| entry.and_then(|entry| entry.get(key)).and_then(Value::as_str).map(str::to_string);
    let text = reader.read(entry.and_then(|entry| entry.get(text_key)), &format!("{at}.{text_key}"))?;
    Ok(Member {
        id: field("id").unwrap_or_default(),
        agent: field("agent"),
        model: field("model"),
        tier: field("model_tier"),
        effort: field("effort"),
        focus: if text_key == "focus" { text.clone() } else { None },
        prompt: if text_key == "prompt" { text } else { None },
    })
}

fn build(kind: StrategyKind, raw: &Value, text: &str, origin: StrategyOrigin, home: &str) -> Result<Strategy, StrategyError> {
    let path = origin.path.clone().unwrap_or_default();
    let mut reader = Reader { text, base: dirname(&path), home, referenced: BTreeSet::new() };
    let profiles = reader.profiles(raw.get("profiles"), &path);
    let mut members = Vec::new();
    for (index, entry) in raw.get(kind.members()).and_then(Value::as_array).into_iter().flatten().enumerate() {
        members.push(member(&mut reader, Some(entry), &format!("{}.{index}", kind.members()), "focus")?);
    }
    let mut fingerprint = None;
    let strategy = match kind {
        StrategyKind::Review => {
            let aggregator = member(&mut reader, raw.get("aggregator"), "aggregator", "prompt")?;
            let defender = member(&mut reader, raw.get("defender"), "defender", "prompt")?;
            let mode = raw.get("mode").and_then(Value::as_str).unwrap_or("independent").to_string();
            let defend = mode == "defend";
            let rounds = defend.then(|| raw.get("defend").and_then(|defend| defend.get("rounds")).and_then(Value::as_f64).unwrap_or(DEFAULT_DEFEND_ROUNDS));
            Strategy { origin, mode, rounds, members, aggregator, defender: defend.then_some(defender), author: None, profiles }
        }
        StrategyKind::Discussion => {
            // Прежний движок снимает отпечаток до чтения промптов автора и
            // агрегатора; замок прогона сверяет отпечатки, поэтому порядок тот же.
            fingerprint = Some(reader.fingerprint());
            let author = member(&mut reader, raw.get("author"), "author", "prompt")?;
            let aggregator = member(&mut reader, raw.get("aggregator"), "aggregator", "prompt")?;
            let rounds = raw.get("rounds").and_then(Value::as_f64).unwrap_or(DEFAULT_DISCUSS_ROUNDS);
            Strategy { origin, mode: String::new(), rounds: Some(rounds), members, aggregator, defender: None, author: Some(author), profiles }
        }
    };
    let fingerprint = fingerprint.unwrap_or_else(|| reader.fingerprint());
    Ok(Strategy { origin: StrategyOrigin { fingerprint: Some(fingerprint), ..strategy.origin }, ..strategy })
}

/// Прочитать стратегию из найденного файла.
pub fn load_strategy(kind: StrategyKind, reference: &str, path: &str, layer: &str, backend_names: &[String], home: &str) -> StrategyLoad {
    let located = StrategyOrigin { reference: reference.to_string(), layer: Some(layer.to_string()), path: Some(path.to_string()), ..StrategyOrigin::default() };
    let attempt = (|| {
        let text = read_text(path, None)?;
        let raw = parse_strategy_text(kind, &text, backend_names)?;
        let name = raw.get("name").and_then(Value::as_str).unwrap_or_default().to_string();
        if layer != "explicit" && name != reference {
            return Ok(StrategyLoad::Unresolved {
                origin: StrategyOrigin { name: Some(name.clone()), ..located.clone() },
                unresolved: StrategyUnresolved::NameMismatch { name: reference.to_string(), declared: name, path: path.to_string() },
            });
        }
        build(kind, &raw, &text, StrategyOrigin { name: Some(name), ..located.clone() }, home).map(|strategy| StrategyLoad::Strategy(Box::new(strategy)))
    })();
    attempt.unwrap_or_else(|error: StrategyError| StrategyLoad::Unresolved { origin: located, unresolved: StrategyUnresolved::Invalid { path: path.to_string(), at: error.at, detail: error.message } })
}

/// Найти и прочитать стратегию по значению ключа шага: путь либо имя из слоёв.
pub fn resolve_strategy(kind: StrategyKind, reference: &str, declaring_file: &str, project: &str, home: &str, backend_names: &[String]) -> StrategyLoad {
    let bare = StrategyOrigin { reference: reference.to_string(), ..StrategyOrigin::default() };
    let missing = |searched: Vec<String>| StrategyLoad::Unresolved { origin: bare.clone(), unresolved: StrategyUnresolved::NotFound { name: reference.to_string(), searched } };
    if is_strategy_path(reference) {
        let path = resolve(&dirname(declaring_file), reference);
        return if fs::exists(&path).unwrap_or(false) { load_strategy(kind, reference, &path, "explicit", backend_names, home) } else { missing(vec![path]) };
    }
    let mut searched = Vec::new();
    for (layer, dir) in layer_dirs(kind, project, home) {
        let path = join(&[&dir, &format!("{reference}.yml")]);
        searched.push(path.clone());
        if fs::exists(&path).unwrap_or(false) {
            return load_strategy(kind, reference, &path, layer, backend_names, home);
        }
    }
    missing(searched)
}

/// Что не так со стратегией — словами для человека.
pub fn describe_strategy_unresolved(unresolved: &StrategyUnresolved, what: &str) -> String {
    match unresolved {
        StrategyUnresolved::NotFound { name, searched } => format!("{what} {name} не найдена; искали: {}", searched.join(", ")),
        StrategyUnresolved::Invalid { path, at, detail } => format!("{what} {path}{}: {detail}", at.as_ref().map_or_else(String::new, |at| format!(" ({at})"))),
        StrategyUnresolved::NameMismatch { name, declared, path } => format!("стратегия {path} объявляет name: {declared}, а ищется по имени {name}"),
    }
}
