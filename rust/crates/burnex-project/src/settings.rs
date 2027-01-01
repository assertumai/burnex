//! Настройки агентов (`GET`/`PUT /api/settings`): действующий агент, модель и
//! effort по умолчанию, профили, бэкенды с уровнями моделей — и запись выбора
//! в файл пользователя. Правила те же, что в `src/parts/ui/settings.ts`.
//!
//! `None` — настройки не читаются: конфигурация дома не разрешилась (причину даёт `home_fault`)
//! либо в ней чужие плагины, которые исполняет только движок на Node.

use std::cmp::Ordering;
use std::fs;
use std::sync::LazyLock;

use burnex_base::Fault;
use burnex_document::config::merge::{Source, describe_source, unflatten};
use burnex_document::config::resolve::{ProjectFile, ResolveOptions, Resolved, has_foreign_plugins, resolve_config};
use burnex_document::config::typed::{DEFAULT_PROFILE, SHIPPED, ShippedBackend, check_profile_name};
use burnex_document::schema::{Kind, first_failure, normalized, schema_of};
use indexmap::IndexMap;
use serde_json::{Map, Value, json};

use crate::edit::{Document, Stop, misplaced, read_document, write_document};
use crate::{Place, Refusal};

/// Встроенные уровни моделей, в порядке показа.
pub const MODEL_TIERS: [&str; 5] = ["max", "deep", "balance", "fast", "mini"];

/// Источник значения словами экрана.
pub fn describe_setting_source(source: Option<&Source>) -> String {
    match source {
        None | Some(Source::Builtin) => "built-in default".to_string(),
        Some(Source::Flag { name }) => format!("{name} (flag)"),
        Some(source) => describe_source(source),
    }
}

/// Конфигурация дома: файл пользователя без проектного слоя. `None` — её знает только Node.
pub fn home_config(place: &Place) -> Option<Resolved> {
    let resolved = resolve_home(place).ok()?;
    (!has_foreign_plugins(&resolved, &place.user_home)).then_some(resolved)
}

fn resolve_home(place: &Place) -> Result<Resolved, Fault> {
    resolve_config(&ResolveOptions { cwd: place.user_home.clone(), home: place.user_home.clone(), global_path: Some(place.burnex_home.join("config.yml")), project: ProjectFile::Skip, ..ResolveOptions::default() })
}

/// Почему конфигурация дома не разрешается. Такой отказ экран называет сам, Node для него не нужен.
pub fn home_fault(place: &Place) -> Option<Refusal> {
    resolve_home(place).err().map(|fault| Refusal::internal(fault.message))
}

/// Модули, названные ключом `plugins` файла пользователя.
fn declared_plugins(place: &Place) -> Vec<String> {
    let text = fs::read_to_string(place.burnex_home.join("config.yml")).unwrap_or_default();
    let document: Value = yaml_serde::from_str(&text).unwrap_or(Value::Null);
    document.get("plugins").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(str::to_string).collect()
}

/// Бэкенд поставки, который подключается плагином.
fn shipped_backend(name: &str) -> Option<&'static ShippedBackend> {
    SHIPPED.backends.iter().find(|entry| entry.backends.get(name).is_some())
}

/// Порядок имён уровней как у `localeCompare`: подчёркивание, дефис, цифры, буквы.
pub(crate) fn tier_order(left: &str, right: &str) -> Ordering {
    let weight = |unit: char| match unit {
        '_' => (0, unit),
        '-' => (1, unit),
        '0'..='9' => (2, unit),
        _ => (3, unit),
    };
    left.chars().map(weight).cmp(right.chars().map(weight))
}

/// Модель экрана настроек.
pub fn read_settings(place: &Place) -> Option<Value> {
    let resolved = home_config(place)?;
    let config = &resolved.config;
    let source_of = |path: &str| describe_setting_source(resolved.merged.provenance.get(path));
    let tier_source = |base: &str, leaf: &str| describe_setting_source(resolved.merged.provenance.get(&format!("{base}.{leaf}")).or_else(|| resolved.merged.provenance.get(base)));
    let declared = declared_plugins(place);
    // Встроенный бэкенд и бэкенды подключённых плагинов поставки исполнимы; остальные только названы настройками.
    let available = |name: &str| name == "claude" || shipped_backend(name).is_some_and(|entry| resolved.shipped_plugins.contains(&entry.specifier));
    let offer = |view: &mut Map<String, Value>, entry: &ShippedBackend| {
        if !declared.contains(&entry.specifier) {
            view.insert("plugin".into(), json!(entry.specifier));
        }
    };

    let mut backends: Vec<Value> = Vec::new();
    for (name, backend) in &config.backends {
        let base = |tier: &str| format!("backends.{name}.model_tiers.{tier}");
        let entry = if available(name) { None } else { shipped_backend(name) };
        let fallback = entry.filter(|_| backend.default_model.is_none()).and_then(|entry| entry.backends[name].get("default_model").cloned());
        let mut view = Map::new();
        view.insert("name".into(), json!(name));
        view.insert("command".into(), json!(backend.command));
        view.insert("enabled".into(), json!(backend.enabled));
        view.insert("available".into(), json!(available(name)));
        match (&backend.default_model, &fallback, entry) {
            (None, Some(model), Some(entry)) => {
                view.insert("defaultModel".into(), model.clone());
                view.insert("defaultModelSource".into(), json!(format!("plugin:{}", entry.plugin)));
            }
            (model, ..) => {
                if let Some(model) = model {
                    view.insert("defaultModel".into(), json!(model));
                }
                view.insert("defaultModelSource".into(), json!(source_of(&format!("backends.{name}.default_model"))));
            }
        }
        view.insert("modelTiers".into(), json!(backend.model_tiers));
        view.insert("modelTierSources".into(), Value::Object(backend.model_tiers.keys().map(|tier| (tier.clone(), json!(tier_source(&base(tier), "model")))).collect()));
        view.insert("modelTierEffortSources".into(), Value::Object(backend.model_tiers.iter().filter(|(_, selection)| selection.effort.is_some()).map(|(tier, _)| (tier.clone(), json!(tier_source(&base(tier), "effort")))).collect()));
        if let Some(entry) = entry {
            offer(&mut view, entry);
        }
        backends.push(Value::Object(view));
    }
    // Бэкенды поставки, которых настройки не называют: их можно подключить с экрана.
    for entry in &SHIPPED.backends {
        for (name, defaults) in entry.backends.as_object().into_iter().flatten() {
            if backends.iter().any(|backend| backend["name"] == name.as_str()) {
                continue;
            }
            let mut view = Map::new();
            view.insert("name".into(), json!(name));
            view.insert("command".into(), defaults.get("command").cloned().unwrap_or_else(|| json!(name)));
            view.insert("enabled".into(), json!(true));
            view.insert("available".into(), json!(false));
            offer(&mut view, entry);
            if let Some(model) = defaults.get("default_model") {
                view.insert("defaultModel".into(), model.clone());
            }
            view.insert("defaultModelSource".into(), json!(format!("plugin:{}", entry.plugin)));
            for key in ["modelTiers", "modelTierSources", "modelTierEffortSources"] {
                view.insert(key.into(), json!({}));
            }
            backends.push(Value::Object(view));
        }
    }

    let declared_profiles: IndexMap<String, Value> = resolved.merged.values.iter().filter(|(path, _)| path.starts_with("agents.")).map(|(path, value)| (path.clone(), value.clone())).collect();
    let declared_profiles = unflatten(&declared_profiles);
    let mut names: Vec<&String> = declared_profiles.get("agents").and_then(Value::as_object).into_iter().flat_map(Map::keys).collect();
    names.sort();
    let profiles: Vec<Value> = names.into_iter().map(|name| json!({ "name": name, "profile": declared_profiles["agents"][name], "file": source_of(&format!("agents.{name}.backend")) })).collect();

    let mut custom: Vec<&str> = backends.iter().filter_map(|backend| backend["modelTiers"].as_object()).flat_map(Map::keys).map(String::as_str).filter(|tier| !MODEL_TIERS.contains(tier)).collect();
    custom.sort_by(|left, right| tier_order(left, right));
    custom.dedup();
    let tiers: Vec<&str> = MODEL_TIERS.into_iter().chain(custom).collect();

    let value = |path: &str, value: Option<&String>| {
        let mut view = Map::new();
        if let Some(value) = value {
            view.insert("value".into(), json!(value));
        }
        view.insert("source".into(), json!(source_of(path)));
        Value::Object(view)
    };
    let mut settings = Map::new();
    settings.insert("agent".into(), value("defaults.agent", Some(&config.defaults.agent)));
    settings.insert("profiles".into(), json!(profiles));
    settings.insert("model".into(), value("defaults.model", config.defaults.model.as_ref()));
    settings.insert("effort".into(), value("defaults.effort", config.defaults.effort.as_ref()));
    settings.insert("modelTiers".into(), json!(tiers));
    settings.insert("backends".into(), json!(backends));
    settings.insert("file".into(), json!(place.burnex_home.join("config.yml")));
    Some(Value::Object(settings))
}

/// Имя уровня или профиля: строчная буква, затем строчные буквы, цифры, дефис, подчёркивание.
pub(crate) fn is_slug(name: &str) -> bool {
    name.starts_with(|first: char| first.is_ascii_lowercase()) && name.chars().all(|unit| unit.is_ascii_lowercase() || unit.is_ascii_digit() || unit == '-' || unit == '_')
}

/// Непустая строка; пробелы по краям обрезает разбор.
pub(crate) fn name_schema() -> Value {
    json!({ "type": "string", "x-trim": true, "minLength": 1, "pattern": r"\S" })
}

pub(crate) fn tier_schema() -> Value {
    json!({ "type": "string", "pattern": SLUG, "x-messages": { SLUG: "model tier must start with a lowercase letter and contain only lowercase letters, digits, hyphens, and underscores" } })
}

const SLUG: &str = "^[a-z][a-z0-9_-]*$";

/// Значение, которое можно сбросить записью `null`.
pub(crate) fn nullable(schema: Value) -> Value {
    json!({ "anyOf": [schema, { "type": "null" }] })
}

/// Тело правки, разобранное схемой; `what` начинает текст отказа.
pub(crate) fn parsed(schema: &Value, input: &Value, what: &str) -> Result<Value, Refusal> {
    match first_failure(schema, input) {
        Some(failure) => Err(Refusal::bad(format!("{what} {}: {}", failure.at.unwrap_or_default(), failure.message))),
        None => Ok(normalized(schema, input)),
    }
}

/// Поле правки: отсутствует, сброс (`null`) либо значение.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Change {
    Keep,
    Clear,
    Set(String),
}

/// Поле разобранной правки, которое можно задать или сбросить.
pub(crate) fn change(fields: &Value, key: &str) -> Change {
    match fields.get(key) {
        None => Change::Keep,
        Some(value) => value.as_str().map_or(Change::Clear, |text| Change::Set(text.to_string())),
    }
}

struct TierPatch {
    tier: String,
    /// `None` — уровень снимается.
    model: Option<String>,
    effort: Option<String>,
}

struct BackendPatch {
    name: String,
    default_model: Change,
    tiers: Vec<TierPatch>,
}

/// Разобранная правка настроек.
struct Patch {
    agent: Option<String>,
    model: Change,
    effort: Change,
    backends: Vec<BackendPatch>,
    remove_tiers: Vec<String>,
    /// Профиль; `None` — профиль удаляется.
    profiles: Vec<(String, Option<Value>)>,
    connect: Vec<String>,
}

static PATCH: LazyLock<Value> = LazyLock::new(|| {
    let context = &schema_of(Kind::Config)["properties"]["agents"]["additionalProperties"]["properties"]["context"];
    let profile = json!({
        "type": "object",
        "properties": { "backend": name_schema(), "model": name_schema(), "model_tier": tier_schema(), "effort": name_schema(), "context": context },
        "required": ["backend"],
        "additionalProperties": false,
    });
    let tier = json!({ "type": "object", "properties": { "model": nullable(name_schema()), "effort": nullable(name_schema()) }, "required": ["model"], "additionalProperties": false });
    let backend = json!({
        "type": "object",
        "properties": { "defaultModel": nullable(name_schema()), "modelTiers": { "type": "object", "propertyNames": tier_schema(), "additionalProperties": tier } },
        "additionalProperties": false,
    });
    let profile_name = json!({ "type": "string", "pattern": SLUG, "x-messages": { SLUG: "имя профиля должно начинаться со строчной буквы и состоять из строчных букв, цифр, дефиса и подчёркивания" } });
    json!({
        "type": "object",
        "properties": {
            "agent": name_schema(),
            "model": nullable(json!({ "type": "string", "x-trim": true })),
            "effort": nullable(name_schema()),
            "backends": { "type": "object", "additionalProperties": backend },
            "removeModelTiers": { "type": "array", "items": tier_schema() },
            "profiles": { "type": "object", "propertyNames": profile_name, "additionalProperties": nullable(profile) },
            "connect": { "type": "array", "items": name_schema() },
            "connectCodex": { "const": true },
        },
        "additionalProperties": false,
    })
});

fn parse_patch(input: &Value) -> Result<Patch, Refusal> {
    const WHAT: &str = "Invalid settings patch";
    let fields = parsed(&PATCH, input, WHAT)?;
    let entries = |value: Option<&Value>| value.and_then(Value::as_object).cloned().unwrap_or_default();
    let words = |key: &str| fields[key].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_string).collect::<Vec<_>>();
    let set = |value: &Value| value.as_str().map(str::to_string);
    let backends = entries(fields.get("backends"))
        .into_iter()
        .map(|(name, backend)| BackendPatch {
            name,
            default_model: change(&backend, "defaultModel"),
            tiers: entries(backend.get("modelTiers")).into_iter().map(|(tier, selection)| TierPatch { tier, model: set(&selection["model"]), effort: set(&selection["effort"]) }).collect(),
        })
        .collect();
    let mut profiles = Vec::new();
    for (name, profile) in entries(fields.get("profiles")) {
        if profile.get("model").is_some() && profile.get("model_tier").is_some() {
            return Err(Refusal::bad(format!("{WHAT} profiles.{name}: профиль называет и model, и model_tier: оставьте одно из двух")));
        }
        profiles.push((name, Some(profile).filter(|profile| !profile.is_null())));
    }
    let mut connect = words("connect");
    connect.extend(fields.get("connectCodex").map(|_| "codex".to_string()));
    Ok(Patch {
        agent: set(&fields["agent"]),
        // Модель по умолчанию: пустая строка — тоже сброс.
        model: match change(&fields, "model") {
            Change::Set(text) if text.is_empty() => Change::Clear,
            other => other,
        },
        effort: change(&fields, "effort"),
        backends,
        remove_tiers: words("removeModelTiers"),
        profiles,
        connect,
    })
}

fn apply(document: &mut Document, patch: &Patch, specifiers: &[String], known: &[String]) -> Result<(), Stop> {
    for specifier in specifiers {
        let mut plugins = match document.get_in(&["plugins"]) {
            None | Some(Value::Null) => Vec::new(),
            Some(Value::Array(plugins)) => plugins.clone(),
            Some(_) => return Err(misplaced("plugins")),
        };
        if !plugins.iter().any(|plugin| plugin == specifier.as_str()) {
            plugins.push(json!(specifier));
            document.set_in(&["plugins"], Value::Array(plugins))?;
        }
    }
    if let Some(agent) = &patch.agent {
        document.set_in(&["defaults", "agent"], json!(agent))?;
    }
    for (key, change) in [("model", &patch.model), ("effort", &patch.effort)] {
        match change {
            Change::Keep => {}
            Change::Clear => drop(document.delete_in(&["defaults", key])?),
            Change::Set(value) => document.set_in(&["defaults", key], json!(value))?,
        }
    }
    for backend in &patch.backends {
        let name = backend.name.as_str();
        match &backend.default_model {
            Change::Keep => {}
            Change::Clear => drop(document.delete_in(&["backends", name, "default_model"])?),
            Change::Set(model) => document.set_in(&["backends", name, "default_model"], json!(model))?,
        }
        for tier in &backend.tiers {
            let path = ["backends", name, "model_tiers", tier.tier.as_str()];
            match (&tier.model, &tier.effort) {
                (None, _) => drop(document.delete_in(&path)?),
                (Some(model), None) => document.set_in(&path, json!(model))?,
                (Some(model), Some(effort)) => document.set_in(&path, json!({ "model": model, "effort": effort }))?,
            }
        }
    }
    for (name, profile) in &patch.profiles {
        match profile {
            None if document.has_in(&["agents", name]) => drop(document.delete_in(&["agents", name])?),
            None => {}
            Some(profile) => document.set_in(&["agents", name], profile.clone())?,
        }
    }
    if document.get_in(&["agents"]).and_then(Value::as_object).is_some_and(Map::is_empty) {
        document.delete_in(&["agents"])?;
    }
    let mut names: Vec<String> = document.get_in(&["backends"]).and_then(Value::as_object).into_iter().flat_map(Map::keys).cloned().collect();
    names.extend(known.iter().filter(|name| !names.contains(name)).cloned().collect::<Vec<_>>());
    for tier in &patch.remove_tiers {
        for name in &names {
            if document.has_in(&["backends", name, "model_tiers"]) {
                document.delete_in(&["backends", name, "model_tiers", tier])?;
            }
        }
    }
    Ok(())
}

/// Записать правку настроек в файл пользователя и вернуть настройки после неё.
/// `None` — настройки не читаются, как у `read_settings`.
pub fn write_settings(place: &Place, input: &Value) -> Option<Result<Value, Refusal>> {
    let patch = match parse_patch(input) {
        Ok(patch) => patch,
        Err(refusal) => return Some(Err(refusal)),
    };
    let current = read_settings(place)?;
    let backends = current["backends"].as_array()?;
    let known = |name: &str| backends.iter().find(|backend| backend["name"] == name);
    let refuse = |message: String| Some(Err(Refusal::bad(message)));

    let mut connect: Vec<&String> = Vec::new();
    for name in &patch.connect {
        if !connect.contains(&name) {
            connect.push(name);
        }
    }
    let mut specifiers: Vec<(String, String)> = Vec::new();
    for name in &connect {
        let Some(entry) = shipped_backend(name) else { return refuse(format!("Agent {name} cannot be connected from the dashboard")) };
        specifiers.push(((*name).clone(), entry.specifier.clone()));
    }
    let declared = declared_plugins(place);
    for (name, specifier) in &specifiers {
        if declared.contains(specifier) && known(name).is_none_or(|backend| backend["available"] != true) {
            return refuse(format!("Agent {name} is already declared in plugins ({specifier}) but did not load: fix the reason shown in the bar above the screen"));
        }
    }
    if let Some(backend) = patch.backends.iter().find(|backend| known(&backend.name).is_none()) {
        return refuse(format!("Unknown agent {}", backend.name));
    }
    if let Some(agent) = &patch.agent {
        let Some(backend) = known(agent) else { return refuse(format!("Unknown agent {agent}")) };
        if backend["enabled"] != true {
            return refuse(format!("Agent {agent} is disabled"));
        }
        if backend["available"] != true && !connect.contains(&agent) {
            return refuse(format!("Agent {agent} is not connected: connect its plugin first"));
        }
    }
    if let Some(tier) = patch.remove_tiers.iter().find(|tier| MODEL_TIERS.contains(&tier.as_str())) {
        return refuse(format!("Cannot remove built-in tier {tier}"));
    }
    let names: Vec<String> = backends.iter().filter_map(|backend| backend["name"].as_str()).map(str::to_string).collect();
    for (name, profile) in &patch.profiles {
        if profile.is_some()
            && let Err(fault) = check_profile_name(name, &names, None)
        {
            return refuse(fault.message);
        }
    }

    let file = place.burnex_home.join("config.yml");
    let mut unique: Vec<String> = Vec::new();
    for (_, specifier) in specifiers {
        if !unique.contains(&specifier) {
            unique.push(specifier);
        }
    }
    let edited = read_document(&file).and_then(|mut document| {
        apply(&mut document, &patch, &unique, &names)?;
        write_document(&file, &document)
    });
    match edited {
        Ok(()) => read_settings(place).map(Ok),
        Err(stop) => Some(Err(stop.into())),
    }
}

/// Имя профиля по умолчанию: под ним запись выбора называет агента настроек.
pub(crate) const DEFAULT: &str = DEFAULT_PROFILE;
