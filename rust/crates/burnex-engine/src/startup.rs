//! Предстартовые проверки: умеет ли бэкенд то, что у него просит пайплайн. Идут после `run.started` и до
//! первой работы; отказ — словами движка, прогон при этом остаётся в журнале без `status.json`.
//! Перенос проверок `require*` и `warnAbout*` из `run/runner.ts`.

use anyhow::Result;
use burnex_base::Fault;
use burnex_document::model::{ChoiceOrigin, Job, Permissions, Predicate, Step, StepBody};
use serde_json::json;

use crate::backend::{self, Caps};
use crate::{Engine, agent, costly, panel, secrets};

/// Агентский вызов пайплайна: шаг агента либо участник шага `review` или `discuss`.
struct Call<'p> {
    job: &'p Job,
    step: &'p Step,
    /// `<работа>/<шаг>`, у участника — `<работа>/<шаг>/<участник>`.
    address: String,
    agent: &'p str,
    model: Option<&'p str>,
    effort: Option<&'p str>,
    permissions: Option<&'p Permissions>,
    /// Ждёт ли вызов ответ по схеме.
    schema: bool,
}

/// Вызовы одного шага. У шага без разрешённой стратегии их нет.
fn calls_of<'p>(job: &'p Job, step: &'p Step) -> Vec<Call<'p>> {
    let place = format!("{}/{}", job.id, step.common.id);
    let shared = match &step.body {
        StepBody::Agent { agent, model, effort, permissions, output_schema_path, .. } => {
            return vec![Call { job, step, address: place, agent, model: model.as_deref(), effort: effort.as_deref(), permissions: permissions.as_deref(), schema: output_schema_path.is_some() }];
        }
        StepBody::Review { permissions, .. } | StepBody::Discuss { permissions, .. } => permissions.as_deref(),
        _ => None,
    };
    panel::members(step).into_iter().map(|(id, who)| Call { job, step, address: format!("{place}/{id}"), agent: &who.agent, model: who.model.as_deref(), effort: who.effort.as_deref(), permissions: shared, schema: true }).collect()
}

/// Источник effort в настройках пользователя; `None` — effort написал документ.
fn settings_source(origin: &ChoiceOrigin) -> Option<String> {
    match origin.layer.as_str() {
        "config" => Some("defaults.effort".to_string()),
        "pipeline_agents" | "step_agents" => Some(origin.layer.clone()),
        // Даже tier, названный документом, приносит effort из `model_tiers` конфигурации.
        "tier" => Some(format!("model_tiers (tier {})", origin.tier.as_deref().unwrap_or("undefined"))),
        _ => None,
    }
}

impl Engine<'_> {
    fn caps(&self, name: &str) -> Option<Caps> {
        self.config.backends.get(name).map(|config| backend::capabilities(name, config))
    }

    /// Проверить бэкенды прогона. `adapters` — те, у которых есть адаптер: встроенные, подключённые и агенты пакетов.
    pub(crate) fn require_backends(&self, adapters: &[String]) -> Result<()> {
        let pipeline = self.pipeline;
        let default_agent = self.config.defaults.agent.as_str();
        for name in secrets::backends_in_use(pipeline, default_agent) {
            let Some(config) = self.config.backends.get(&name) else {
                let mut known: Vec<&str> = self.config.backends.keys().map(String::as_str).collect();
                known.sort_unstable();
                return Err(Fault::new(format!("Неизвестный бэкенд {name}")).hint(format!("Настроены: {}", known.join(", "))).into());
            };
            if !config.enabled {
                return Err(Fault::new(format!("Бэкенд {name} выключен в конфигурации")).into());
            }
            if !adapters.contains(&name) {
                let mut known: Vec<&str> = adapters.iter().map(String::as_str).collect();
                known.sort_unstable();
                return Err(Fault::new(format!("Адаптер бэкенда {name} не предоставлен ни встроенно, ни плагином")).hint(format!("Доступны: {}. Плагин, дающий адаптер, объявляется ключом plugins (docs/plugins.md)", known.join(", "))).into());
            }
            backend::service_tier(&name, config)?;
        }

        let calls: Vec<Call> = pipeline.jobs.iter().flat_map(|job| job.steps.iter().flat_map(move |step| calls_of(job, step))).collect();
        let judges: Vec<(&Job, &Step, &str, Option<&str>)> = pipeline
            .jobs
            .iter()
            .flat_map(|job| job.steps.iter().flat_map(move |step| step.common.expect.iter().map(move |predicate| (job, step, predicate))))
            .filter_map(|(job, step, predicate)| if let Predicate::Judge { agent, model, .. } = predicate { Some((job, step, agent.as_deref().unwrap_or(default_agent), model.as_deref())) } else { None })
            .collect();

        // Бэкенд без сессий ведёт общий диалог работы как отдельные вызовы: об этом сказано один раз.
        let mut told: Vec<&str> = Vec::new();
        for call in calls.iter().filter(|call| call.job.session == "shared") {
            if !told.contains(&call.agent) && !self.caps(call.agent).is_some_and(|caps| caps.sessions) {
                told.push(call.agent);
                self.event(json!({ "kind": "backend.degraded", "backend": call.agent, "capability": "sessions", "detail": "session: shared исполняется как per_step" }))?;
            }
        }
        self.warn_unpriced(&calls, &judges)?;

        for call in &calls {
            let agent = call.agent;
            let strict = backend::effective_permissions(call.permissions, self.config.backends.get(agent).and_then(|config| config.permissions.as_ref())).is_some_and(|policy| policy.enforce.as_deref() == Some("strict"));
            // Codex allow, deny и enforce принимает, но не применяет: переносимый пайплайн выбирает его конфигурацией.
            if strict && agent != "codex" && !self.caps(agent).is_some_and(|caps| caps.strict) {
                return Err(Fault::new(format!("Бэкенд {agent} не умеет применять enforce: strict, объявленный у шага {}", call.address)).file(Some(&call.job.source)).hint(backend::STRICT_HINT).into());
            }
        }
        for call in &calls {
            let StepBody::Agent { agent, mcp: Some(servers), .. } = &call.step.body else { continue };
            // Пустое объявление снимает унаследованное: серверов у шага не будет при любом бэкенде.
            if !servers.is_empty() && !self.caps(agent).is_some_and(|caps| caps.mcp) {
                return Err(Fault::new(format!("Бэкенд {agent} не объявляет возможность работать с MCP-серверами, объявленными у шага {}", call.address)).file(Some(&call.job.source)).hint(format!("Включите backends.{agent}.mcp в конфигурации либо снимите объявление mcp")).into());
            }
        }
        for call in calls.iter().filter(|call| call.schema) {
            let agent = call.agent;
            if self.caps(agent).is_none_or(|caps| caps.schema.is_none()) {
                return Err(Fault::new(format!("Бэкенд {agent} не поддерживает структурированный вывод, нужный для output_schema шага {}", call.address)).file(Some(&call.job.source)).hint(format!("Включите backends.{agent}.structured_output в конфигурации, если бэкенд это умеет, либо назначьте шагу бэкенд со структурированным выводом")).into());
            }
        }
        for (job, step, backend, _) in &judges {
            if self.caps(backend).is_none_or(|caps| caps.schema.is_none()) {
                return Err(Fault::new(format!("Бэкенд судьи {backend} не поддерживает структурированный вывод, нужный для вердикта у шага {}/{}", job.id, step.common.id)).file(Some(&job.source)).hint("Вердикт судьи принимается только структурой { pass, reason } — назначьте судье бэкенд со структурированным выводом").into());
            }
        }
        // `user_mcp: false` — просьба об изоляции: бэкенд, который её не исполняет, дал бы ложное чувство границы.
        for (backend, job) in calls.iter().map(|call| (call.agent, call.job)).chain(judges.iter().map(|(job, _, backend, _)| (*backend, *job))) {
            if backend != "claude" && self.config.backends.get(backend).is_some_and(|config| !config.user_mcp) {
                return Err(Fault::new(format!("Бэкенд {backend} не умеет запускать агента без MCP-серверов пользователя, а конфигурация задаёт backends.{backend}.user_mcp: false")).file(Some(&job.source)).hint(format!("Снимите backends.{backend}.user_mcp либо назначьте шагам бэкенд, который умеет изоляцию")).into());
            }
        }
        // Effort документа терять молча нельзя, а общая установка пользователя отбрасывается с записью в журнал.
        for call in &calls {
            let (agent, Some(effort)) = (call.agent, call.effort) else { continue };
            if self.caps(agent).is_some_and(|caps| caps.effort) {
                continue;
            }
            let Some(source) = self.expanded.effort_origins.get(&call.address).and_then(settings_source) else {
                return Err(Fault::new(format!("Бэкенд {agent} не умеет применять effort, объявленный у шага {}", call.address)).file(Some(&call.job.source)).hint("Снимите effort либо переведите шаг на бэкенд, объявляющий эту возможность").into());
            };
            self.event(json!({ "kind": "backend.degraded", "backend": agent, "capability": "effort", "detail": format!("{}: effort {effort} из {source} не передаётся", call.address) }))?;
        }
        Ok(())
    }

    /// Прогноз до первой траты: какие вызовы модели денежный потолок не увидит —
    /// бэкенд цены не сообщает, а модель не названа либо каталог её не знает.
    fn warn_unpriced(&self, calls: &[Call], judges: &[(&Job, &Step, &str, Option<&str>)]) -> Result<()> {
        let pipeline = self.pipeline;
        if !costly(&pipeline.budget) && !pipeline.jobs.iter().any(|job| costly(&job.budget) || job.steps.iter().any(|step| costly(&step.common.budget))) {
            return Ok(());
        }
        let mut told: Vec<(String, String, bool, String, Option<String>)> = Vec::new();
        let mut warn = |job: &Job, step: &Step, backend: &str, model: Option<&str>, judge: bool| -> Result<()> {
            let key = (job.id.clone(), step.common.id.clone(), judge, backend.to_string(), model.map(str::to_string));
            if backend == "claude" || model.is_some_and(|model| self.prices.find(backend, model).is_some()) || told.contains(&key) {
                return Ok(());
            }
            told.push(key);
            let mut event = json!({ "kind": "budget.cost_unpriced", "job": job.id, "step": step.common.id, "backend": backend });
            if let Some(model) = model {
                event["model"] = json!(model);
            }
            if judge {
                event["judge"] = json!(true);
            }
            self.event(event)
        };
        for call in calls {
            let attempts = &call.step.common.attempts;
            let agentic = matches!(call.step.body, StepBody::Agent { .. });
            for attempt in 1..=if agentic { attempts.max.0 as u32 } else { 1 } {
                let planned = if agentic { agent::plan_attempt(attempt, attempts).1 } else { None };
                warn(call.job, call.step, call.agent, planned.or(call.model), false)?;
            }
        }
        for (job, step, backend, model) in judges {
            warn(job, step, backend, *model, true)?;
        }
        Ok(())
    }
}
