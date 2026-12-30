//! Отчёт `burnex config --pipeline`: агент, модель и effort каждого агентского
//! шага с источником и записи выбора без действия. Правила те же, что в
//! `src/parts/pipeline/commands/configAgents.ts`. Таблицу конфигурации перед
//! отчётом печатает команда `config`.

use std::path::Path;

use burnex_base::units::format_columns;
use burnex_document::config::merge::describe_source;
use burnex_document::config::resolve::Resolved;
use burnex_document::expand::{ExpandOptions, expand_pipeline};
use burnex_document::model::{AgentEntryReason, ChoiceOrigin, ExpandedPipeline, Participant, StepBody, UnusedAgentEntry};
use serde_json::Value;

use crate::Place;
use crate::pipelines::display_inputs;

fn layer_title(layer: &str) -> &str {
    match layer {
        "step" => "шаг",
        "job" => "работа",
        "pipeline" => "пайплайн",
        "config" => "defaults",
        other => other,
    }
}

fn via_profile(text: String, profile: Option<&String>) -> String {
    match profile {
        Some(profile) => format!("{text} через профиль {profile}"),
        None => text,
    }
}

fn config_file(resolved: &Resolved, key: &str) -> String {
    resolved.merged.provenance.get(key).map_or_else(|| "встроенное умолчание".to_string(), describe_source)
}

fn entry_layer(layer: &str) -> bool {
    layer == "pipeline_agents" || layer == "step_agents"
}

/// Источник модели либо effort: `key` — `model` или `effort`.
fn describe_choice(origin: Option<&ChoiceOrigin>, key: &str, resolved: &Resolved) -> String {
    let Some(origin) = origin.filter(|origin| origin.layer != "none") else { return "—".to_string() };
    let file = origin.file.as_deref().unwrap_or_default();
    match origin.layer.as_str() {
        layer if entry_layer(layer) => format!("{layer} ({file})"),
        "config" => format!("defaults.{key} ({})", config_file(resolved, &format!("defaults.{key}"))),
        "backend" if key == "model" => format!("default_model бэкенда {}", origin.backend.as_deref().unwrap_or_default()),
        "tier" => {
            let tier_layer = origin.tier_layer.as_deref().unwrap_or_default();
            let via = if entry_layer(tier_layer) { format!("{tier_layer} ({file})") } else { layer_title(tier_layer).to_string() };
            let unassigned = if key == "model" && origin.fallback { ", у агента не назначен" } else { "" };
            format!("tier {} ({via}){unassigned}", origin.tier.as_deref().unwrap_or_default())
        }
        layer => layer_title(layer).to_string(),
    }
}

fn describe_reason(entry: &UnusedAgentEntry) -> String {
    match &entry.reason {
        AgentEntryReason::Lost { to, policy } => {
            let to = match to.as_str() {
                "step" => "шагу",
                "job" => "работе",
                "pipeline" => "корню документа",
                "config" => "defaults",
                "pipeline_agents" => "записи pipeline_agents",
                "step_agents" => "записи step_agents",
                other => other,
            };
            format!("проиграла {to} (политика {})", serde_json::to_value(policy).ok().and_then(|policy| policy.as_str().map(str::to_string)).unwrap_or_default())
        }
        AgentEntryReason::NoJob => format!("шага нет в пайплайне (работы {} нет)", entry.key.split('.').nth(2).unwrap_or("?")),
        AgentEntryReason::NoStep => "шага нет в пайплайне".to_string(),
        AgentEntryReason::NotAgent => "шаг не агентский".to_string(),
        AgentEntryReason::NotReview => "шаг не вида review — ревьюеров у него нет".to_string(),
        AgentEntryReason::NoReviewer => "ревьюера нет в стратегии".to_string(),
        AgentEntryReason::NoAgentSteps => "в пайплайне нет агентских шагов".to_string(),
    }
}

/// Бэкенды, которым модель принадлежит: по настройкам и по каталогу цен поставки.
fn model_owners(model: &str, resolved: &Resolved, engine_root: &Path) -> Vec<String> {
    let catalog: Value = std::fs::read_to_string(engine_root.join("src/builtin/prices/model-prices.json")).ok().and_then(|text| serde_json::from_str(&text).ok()).unwrap_or(Value::Null);
    let mut owners: Vec<String> = Vec::new();
    let mut add = |name: &str| {
        if !owners.iter().any(|owner| owner == name) {
            owners.push(name.to_string());
        }
    };
    for entry in catalog["models"].as_array().into_iter().flatten() {
        if entry["model"] == model || entry["aliases"].as_array().is_some_and(|aliases| aliases.iter().any(|alias| alias == model)) {
            add(entry["backend"].as_str().unwrap_or_default());
        }
    }
    for (name, backend) in &resolved.config.backends {
        if backend.default_model.as_deref() == Some(model) || backend.model_tiers.values().any(|selection| selection.model == model) {
            add(name);
        }
    }
    owners.sort();
    owners
}

/// Строки отчёта об агентах пайплайна.
pub fn render_agents_report(resolved: &Resolved, expanded: &ExpandedPipeline, engine_root: &Path) -> Vec<String> {
    let policy = serde_json::to_value(resolved.config.agent_policy).ok().and_then(|policy| policy.as_str().map(str::to_string)).unwrap_or_default();
    let mut lines = vec![String::new(), format!("Политика выбора агента: {policy} ({})", config_file(resolved, "agent_policy"))];
    let mut rows: Vec<Vec<String>> = Vec::new();
    for job in &expanded.pipeline.jobs {
        for step in &job.steps {
            let base = format!("{}/{}", job.id, step.common.id);
            let of = |participant: &Participant| (format!("{base}/{}", participant.id), participant.agent.clone(), participant.model.clone(), participant.effort.clone());
            // Агентские вызовы шага: сам шаг, участники ревью (ревьюеры, агрегатор, свежий защитник), участники обсуждения.
            let calls: Vec<(String, String, Option<String>, Option<String>)> = match &step.body {
                StepBody::Agent { agent, model, effort, .. } => vec![(base.clone(), agent.clone(), model.clone(), effort.clone())],
                StepBody::Review { reviewers, aggregator: Some(aggregator), defender, mode, .. } => reviewers.iter().chain([aggregator]).chain(defender.iter().filter(|_| mode == "defend")).map(of).collect(),
                StepBody::Discuss { participants, author: Some(author), aggregator: Some(aggregator), .. } => participants.iter().chain([author, aggregator]).map(of).collect(),
                _ => Vec::new(),
            };
            for (id, agent, model, effort) in calls {
                let (agent_origin, model_origin, effort_origin) = (expanded.agent_origins.get(&id), expanded.model_origins.get(&id), expanded.effort_origins.get(&id));
                let agent_source = match agent_origin {
                    None => "—".to_string(),
                    Some(origin) if entry_layer(&origin.layer) => format!("{} ({})", origin.layer, origin.file.as_deref().unwrap_or_default()),
                    Some(origin) if origin.layer == "config" => format!("defaults.agent ({})", config_file(resolved, "defaults.agent")),
                    Some(origin) => layer_title(&origin.layer).to_string(),
                };
                rows.push(vec![
                    id,
                    agent,
                    via_profile(agent_source, agent_origin.and_then(|origin| origin.profile.as_ref())),
                    model.unwrap_or_else(|| "—".to_string()),
                    via_profile(describe_choice(model_origin, "model", resolved), model_origin.and_then(|origin| origin.profile.as_ref())),
                    effort.unwrap_or_else(|| "—".to_string()),
                    via_profile(describe_choice(effort_origin, "effort", resolved), effort_origin.and_then(|origin| origin.profile.as_ref())),
                ]);
                if let Some(dropped) = model_origin.and_then(|origin| origin.dropped.as_ref()) {
                    let owners = model_owners(&dropped.model, resolved, engine_root);
                    rows.push(vec![String::new(), String::new(), String::new(), format!("↳ отброшена {} ({}): модель бэкенда {}", dropped.model, dropped.layer, owners.join(", ")), String::new(), String::new(), String::new()]);
                }
            }
        }
    }
    lines.push(String::new());
    if rows.is_empty() {
        lines.push("Агентских шагов в пайплайне нет".to_string());
    } else {
        let header = ["шаг", "агент", "источник", "модель", "источник", "effort", "источник"].map(str::to_string).to_vec();
        lines.extend(format_columns(&[vec![header], rows].concat()));
    }
    if !expanded.unused_agent_entries.is_empty() {
        lines.extend([String::new(), "Записи без действия:".to_string()]);
        let entries: Vec<Vec<String>> = expanded.unused_agent_entries.iter().map(|entry| vec![format!("  {}", entry.key), format!("— {}", describe_reason(entry)), if entry.files.is_empty() { String::new() } else { format!("({})", entry.files.join(", ")) }]).collect();
        lines.extend(format_columns(&entries));
    }
    lines
}

/// Отчёт для пайплайна по пути от каталога вызова. `Err` — пайплайн не раскрылся.
pub fn agents_report(place: &Place, resolved: &Resolved, cwd: &Path, target: &str) -> Result<Vec<String>, burnex_base::Fault> {
    let path = burnex_document::paths::resolve(&cwd.to_string_lossy(), target);
    let expanded = expand_pipeline(&ExpandOptions { pipeline_path: &path, config: &resolved.config, inputs: &display_inputs(Path::new(&path)), engine_root: &place.engine_root.to_string_lossy(), home: &place.user_home.to_string_lossy(), project_root: None })?;
    Ok(render_agents_report(resolved, &expanded, &place.engine_root))
}
