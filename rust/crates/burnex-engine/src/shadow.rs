//! Прогон насухо (`run --shadow`): шаг с `external: true` не исполняется, его действие
//! записывается в `action-<n>.json` каталога шага.

use std::collections::BTreeSet;

use anyhow::Result;
use burnex_base::Fault;
use burnex_document::model::{Pipeline, ScriptOutcome, StepBody};
use burnex_journal::clock::{iso, now_ms};
use serde_json::{Value, json};

use crate::step::{Performed, Place, script_records};
use crate::{Engine, document};

/// Каждый шаг `agent`, `run`, `script` и `uses` обязан сказать, действует ли он вовне:
/// иначе необъявленное действие совершилось бы молча.
pub fn check_declarations(pipeline: &Pipeline) -> Result<(), Fault> {
    let undeclared: Vec<String> = pipeline
        .jobs
        .iter()
        .flat_map(|job| job.steps.iter().map(move |step| (job, step)))
        .filter(|(_, step)| matches!(step.body, StepBody::Agent { .. } | StepBody::Run { .. } | StepBody::Script { .. }) && step.common.external.is_none())
        .map(|(job, step)| format!("{}.{}", job.id, step.common.id))
        .collect();
    if undeclared.is_empty() {
        return Ok(());
    }
    Err(Fault::new(format!("Shadow-режим требует объявить external у каждого шага agent, run, script и uses; не объявлено: {}", undeclared.join(", "))).hint("Поставьте external: true шагу, который действует вовне рабочего дерева, и external: false — локальному"))
}

impl Engine<'_> {
    /// Записать действие шага вместо исполнения. Проверок нет: проверять нечего.
    pub(crate) fn perform_shadow(&self, place: &Place) -> Result<Performed> {
        let Place { run, step, dir, .. } = *place;
        let started = iso(now_ms());
        // Только имена объявленных переменных: окружение оператора и значения в журнал не уходят.
        let names: BTreeSet<&String> = [&self.pipeline.env, &self.env_overrides, &run.job.env, &step.common.env].into_iter().flat_map(|layer| layer.keys()).collect();
        let mut action = json!({ "kind": step.body.kind(), "cwd": run.cwd.to_string_lossy(), "env_names": names, "secrets": step.common.secrets.as_deref().unwrap_or_default() });
        let extra = match &step.body {
            StepBody::Run { command, shell, .. } => {
                action["command"] = command.clone();
                if let (Value::String(_), Some(shell)) = (command, shell) {
                    action["shell"] = json!(shell);
                }
                Vec::new()
            }
            StepBody::Script { path, args, input, outcome, uses, .. } => {
                let (path, argv) = match outcome {
                    ScriptOutcome::Resolved(resolved) => (&resolved.absolute_path, resolved.argv.clone()),
                    ScriptOutcome::Unresolved(_) => (path, std::iter::once(path).chain(args).cloned().collect()),
                };
                action["path"] = json!(path);
                action["argv"] = json!(argv);
                action["input"] = input.clone().unwrap_or_else(|| json!({}));
                if let Some(uses) = uses {
                    action["uses"] = json!(uses.name);
                }
                script_records(&step.body)
            }
            StepBody::Agent { agent, model, session, prompt, .. } => {
                action["agent"] = json!(agent);
                if let Some(model) = model {
                    action["model"] = json!(model);
                }
                action["session"] = json!(session);
                action["prompt"] = json!(prompt);
                Vec::new()
            }
            other => anyhow::bail!("шаг вида {} действия вовне не объявляет", other.kind()),
        };
        let path = dir.join("action-1.json");
        self.write(&path, &document(&action))?;
        self.event(json!({ "kind": "step.action", "job": run.job.id, "step": step.common.id, "attempt": 1, "n": 1, "path": path.to_string_lossy() }))?;
        let attempt = json!({ "attempt": 1, "status": "success", "reason": "shadow", "started_at": started, "finished_at": iso(now_ms()) });
        Ok(Performed { status: "success", reason: Some("shadow".to_string()), cause: "expect_failed", attempts: vec![attempt], number: 1, extra, exceeded: None, structured: None })
    }
}
