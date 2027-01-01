//! Экран секретов (`/api/secrets`), та часть, что читается из файлов: какие
//! секреты объявляют пайплайны проектов и какие учётные данные — бэкенды, где
//! они используются. Правила те же, что в `src/parts/ui/secrets.ts`.
//!
//! Значений секретов и связку ключей этот модуль не читает: исхода проверки
//! (`status`, `reason`, `reasonAt`, `reasonHint`) у записей нет, перечня
//! провайдеров (`providers`) у проекта тоже — их добавляет тот, кто опрашивает
//! провайдеров.

use std::path::Path;

use burnex_document::config::typed::Config;
use burnex_document::expand::{ExpandOptions, expand_pipeline};
use burnex_document::model::{Pipeline, Predicate, StepBody};
use burnex_document::paths::relative;
use serde_json::{Map, Value, json};

use crate::Place;
use crate::pipelines::{display_inputs, failure_fields, list_pipeline_entries, project_section};
use crate::projects::shown_projects;

/// Бэкенды, которые пайплайн вызывает: агентские вызовы шагов и судьи проверок.
fn backends_in_use(pipeline: &Pipeline, default_agent: &str, used: &mut Vec<String>) {
    let mut add = |agent: &str| {
        if !used.iter().any(|known| known == agent) {
            used.push(agent.to_string());
        }
    };
    let judges = |checks: &[Predicate], add: &mut dyn FnMut(&str)| {
        for check in checks {
            if let Predicate::Judge { agent, .. } = check {
                add(agent.as_deref().unwrap_or(default_agent));
            }
        }
    };
    for job in &pipeline.jobs {
        for step in &job.steps {
            match &step.body {
                StepBody::Agent { agent, .. } => add(agent),
                StepBody::Review { reviewers, aggregator: Some(aggregator), defender, mode, .. } => reviewers.iter().chain([aggregator]).chain(defender.iter().filter(|_| mode == "defend")).for_each(|participant| add(&participant.agent)),
                StepBody::Discuss { participants, author: Some(author), aggregator: Some(aggregator), .. } => participants.iter().chain([author, aggregator]).for_each(|participant| add(&participant.agent)),
                _ => {}
            }
            judges(&step.common.expect, &mut add);
        }
        if let Some(until) = &job.until {
            judges(&until.check, &mut add);
        }
    }
}

fn project_view(place: &Place, key: &str, project: &str, daemon: &Config) -> Option<Value> {
    let mut view = Map::new();
    view.insert("projectKey".into(), json!(key));
    view.insert("projectPath".into(), json!(project));
    let section = match project_section(place, Path::new(project), daemon) {
        Ok(section) => section?,
        Err(fault) => {
            view.extend(failure_fields(&fault, project));
            view.extend(json!({ "secrets": [], "credentials": [], "pipelineErrors": [] }).as_object().cloned().unwrap_or_default());
            return Some(Value::Object(view));
        }
    };
    // Одно объявление — одна запись: имя, провайдер, переменная и параметры совпадают.
    let mut declared: Vec<(Value, Vec<Value>)> = Vec::new();
    let (mut errors, mut used) = (Vec::new(), Vec::new());
    for entry in list_pipeline_entries(Path::new(project), &place.burnex_home.join("config.yml")) {
        let address = entry.address.clone().unwrap_or_else(|| relative(project, &entry.path));
        let expanded = expand_pipeline(&ExpandOptions {
            pipeline_path: &entry.path,
            config: &section.config,
            inputs: &display_inputs(Path::new(&entry.path)),
            engine_root: &place.engine_root.to_string_lossy(),
            home: &place.user_home.to_string_lossy(),
            project_root: entry.address.as_ref().map(|_| project),
        });
        let pipeline = match expanded {
            Ok(expanded) => expanded.pipeline,
            Err(fault) => {
                let mut failure = Map::new();
                failure.insert("pipeline".into(), json!(address));
                failure.extend(failure_fields(&fault, project));
                errors.push(Value::Object(failure));
                continue;
            }
        };
        backends_in_use(&pipeline, &section.config.defaults.agent, &mut used);
        for secret in &pipeline.secrets {
            let steps: Vec<String> = pipeline.jobs.iter().flat_map(|job| job.steps.iter().filter(|step| step.common.secrets.as_ref().is_some_and(|names| names.contains(&secret.name))).map(|step| format!("{}/{}", job.id, step.common.id))).collect();
            let declaration = json!({ "name": secret.name, "env": secret.env, "provider": secret.provider, "params": secret.params });
            let index = declared.iter().position(|(known, _)| *known == declaration).unwrap_or_else(|| {
                declared.push((declaration, Vec::new()));
                declared.len() - 1
            });
            if !steps.is_empty() {
                declared[index].1.push(json!({ "pipeline": address, "steps": steps }));
            }
        }
    }
    let secrets: Vec<Value> = declared
        .into_iter()
        .map(|(mut declaration, used_by)| {
            declaration["unused"] = json!(used_by.is_empty());
            declaration["usedBy"] = json!(used_by);
            json!({ "name": declaration["name"], "env": declaration["env"], "provider": declaration["provider"], "params": declaration["params"], "usedBy": declaration["usedBy"], "unused": declaration["unused"] })
        })
        .collect();
    let credentials: Vec<Value> = section
        .config
        .backends
        .iter()
        .flat_map(|(backend, settings)| settings.credentials.iter().map(move |(variable, credential)| (backend, variable, credential)))
        .map(|(backend, variable, credential)| json!({ "backend": backend, "variable": variable, "provider": credential.provider, "params": credential.params, "at": format!("backends.{backend}.credentials.{variable}"), "inUse": used.contains(backend) }))
        .collect();
    view.insert("secrets".into(), json!(secrets));
    view.insert("credentials".into(), json!(credentials));
    view.insert("pipelineErrors".into(), json!(errors));
    Some(Value::Object(view))
}

/// Объявленные секреты и учётные данные по проектам списка. `None` — среди проектов есть проект с плагинами.
pub fn declared_secrets(place: &Place, runs_root: &Path, daemon: &Config, now: &str) -> Option<Value> {
    let mut projects = Vec::new();
    for (key, path) in shown_projects(runs_root) {
        let Some(path) = path.filter(|path| Path::new(path).exists()) else { continue };
        projects.push(project_view(place, &key, &path, daemon)?);
    }
    Some(json!({ "projects": projects, "generatedAt": now }))
}
