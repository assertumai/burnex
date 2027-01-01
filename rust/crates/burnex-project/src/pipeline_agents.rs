//! Выбор пользователя для пайплайна или шага (`PUT /api/pipelines/agents`):
//! запись `pipeline_agents` либо `step_agents` в файле пользователя. Правила те
//! же, что в `src/parts/ui/pipelineAgents.ts`.

use std::sync::LazyLock;

use serde_json::{Value, json};

use crate::edit::{read_document, write_document};
use crate::settings::{Change, DEFAULT, change, name_schema, nullable, parsed, read_settings, tier_schema};
use crate::{Place, Refusal};

const FIELDS: [&str; 4] = ["agent", "model", "model_tier", "effort"];

static PATCH: LazyLock<Value> = LazyLock::new(|| {
    let word = json!({ "type": "string", "minLength": 1 });
    let selection = json!({
        "type": "object",
        "properties": { "agent": nullable(word.clone()), "model": nullable(name_schema()), "model_tier": nullable(tier_schema()), "effort": nullable(name_schema()) },
        "additionalProperties": false,
    });
    json!({
        "type": "object",
        "properties": { "pipeline": word, "job": word, "step": word, "selection": nullable(selection) },
        "required": ["pipeline", "selection"],
        "additionalProperties": false,
    })
});

/// Записать выбор. `None` — настройки не читаются, как у `read_settings`.
pub fn write_pipeline_agent(place: &Place, input: &Value) -> Option<Result<(), Refusal>> {
    const WHAT: &str = "Invalid pipeline agent selection";
    let fields = match parsed(&PATCH, input, WHAT) {
        Ok(fields) => fields,
        Err(refusal) => return Some(Err(refusal)),
    };
    let refuse = |message: &str| Some(Err(Refusal::bad(format!("{WHAT} : {message}"))));
    let (pipeline, job, step) = (fields["pipeline"].as_str()?, fields["job"].as_str(), fields["step"].as_str());
    if job.is_some() != step.is_some() {
        return refuse("job и step называются вместе: запись шага адресуется работой и шагом");
    }
    // `None` — запись удаляется целиком.
    let selection = Some(&fields["selection"]).filter(|selection| !selection.is_null()).map(|selection| FIELDS.map(|field| change(selection, field)));
    if let Some([_, Change::Set(_), Change::Set(_), _]) = &selection {
        return refuse("model и model_tier в одной правке задать нельзя: выбор модели слоем целиком");
    }

    if let Some([Change::Set(agent), ..]) = &selection {
        let settings = read_settings(place)?;
        let profile = settings["profiles"].as_array().into_iter().flatten().find(|profile| profile["name"] == agent.as_str());
        let name = if agent == DEFAULT { settings["agent"]["value"].as_str() } else { Some(profile.and_then(|profile| profile["profile"]["backend"].as_str()).unwrap_or(agent)) };
        let backend = settings["backends"].as_array().into_iter().flatten().find(|backend| name.is_some_and(|name| backend["name"] == name));
        let refusal = match backend {
            None => Some(format!("Unknown agent {agent}")),
            Some(backend) if backend["enabled"] != true => Some(format!("Agent {agent} is disabled")),
            Some(backend) if backend["available"] != true => Some(format!("Agent {agent} is not connected: connect its plugin first")),
            Some(_) => None,
        };
        if let Some(message) = refusal {
            return Some(Err(Refusal::bad(message)));
        }
    }

    let path: Vec<&str> = match (job, step) {
        (Some(job), Some(step)) => vec!["step_agents", pipeline, job, step],
        _ => vec!["pipeline_agents", pipeline],
    };
    let file = place.burnex_home.join("config.yml");
    let edited = read_document(&file).and_then(|mut document| {
        match &selection {
            None => drop(document.delete_in(&path)?),
            Some(changes) => {
                for (field, change) in FIELDS.iter().zip(changes) {
                    let at: Vec<&str> = path.iter().copied().chain([*field]).collect();
                    match change {
                        Change::Keep => {}
                        Change::Clear => drop(document.delete_in(&at)?),
                        Change::Set(value) => document.set_in(&at, json!(value))?,
                    }
                }
                // Модель и уровень — один выбор: новое значение одного снимает другое.
                for (set, other) in [(1, "model_tier"), (2, "model")] {
                    if matches!(changes[set], Change::Set(_)) {
                        let at: Vec<&str> = path.iter().copied().chain([other]).collect();
                        document.delete_in(&at)?;
                    }
                }
            }
        }
        document.prune_empty(&path)?;
        write_document(&file, &document)
    });
    Some(edited.map_err(Refusal::from))
}
