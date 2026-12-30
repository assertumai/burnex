//! Выбор пользователя для пайплайна или шага (`PUT /api/pipelines/agents`):
//! запись `pipeline_agents` либо `step_agents` в файле пользователя. Правила те
//! же, что в `src/parts/ui/pipelineAgents.ts`.

use serde_json::{Value, json};

use crate::edit::{Stop, read_document, write_document};
use crate::settings::{Change, DEFAULT, change, is_slug, read_settings, settle, trimmed};
use crate::{Place, Refusal};

const FIELDS: [&str; 4] = ["agent", "model", "model_tier", "effort"];

/// Записать выбор. `None` — правку ведёт Node: она не прошла разбор либо файл настроек не в каноническом виде.
pub fn write_pipeline_agent(place: &Place, input: &Value) -> Option<Result<(), Refusal>> {
    let fields = input.as_object()?;
    if !fields.keys().all(|key| ["pipeline", "job", "step", "selection"].contains(&key.as_str())) {
        return None;
    }
    let word = |key: &str| match fields.get(key) {
        None => Some(None),
        Some(value) => value.as_str().filter(|text| !text.is_empty()).map(Some),
    };
    let pipeline = word("pipeline")??;
    let (job, step) = (word("job")?, word("step")?);
    if job.is_some() != step.is_some() {
        return None;
    }
    // `None` — запись удаляется целиком.
    let selection = match fields.get("selection")? {
        Value::Null => None,
        Value::Object(selection) => {
            if !selection.keys().all(|key| FIELDS.contains(&key.as_str())) {
                return None;
            }
            let changes = [
                change(selection, "agent", |value| value.as_str().filter(|text| !text.is_empty()).map(str::to_string))?,
                change(selection, "model", trimmed)?,
                change(selection, "model_tier", |value| value.as_str().filter(|tier| is_slug(tier)).map(str::to_string))?,
                change(selection, "effort", trimmed)?,
            ];
            if matches!((&changes[1], &changes[2]), (Change::Set(_), Change::Set(_))) {
                return None;
            }
            Some(changes)
        }
        _ => return None,
    };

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
        write_document(&file, &document).map_err(|stop| if document.contents.is_none() { Stop::Foreign } else { stop })
    });
    settle(edited)
}
