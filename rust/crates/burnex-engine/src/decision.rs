//! Шаг `decision`: прогон ждёт решения человека — файла `decisions/<wait_id>.json`
//! в каталоге прогона — либо срока с исходом `on_expire`.
//!
//! Исход `continue` пускает работу дальше, `reject` отменяет прогон, `restart` отменяет его и просит
//! возобновить с названного шага: новый прогон заводит команда. Попытка у шага одна: повтор — второй
//! вопрос тому же человеку, и проверка пайплайна его не пускает.

use std::fs;
use std::thread;
use std::time::{Duration, Instant};

use anyhow::Result;
use burnex_base::units::{Amount, parse_duration};
use burnex_document::model::Predicate;
use burnex_journal::atomic_write;
use burnex_journal::clock::{iso, now_ms, parse_iso};
use burnex_journal::decision::Proposed;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::step::{Check, Performed, Place};
use crate::{Engine, document};

/// Как часто ожидание перечитывает файл решения.
const POLL: Duration = Duration::from_millis(100);

/// Исходы шага: имя → `{ effect, label? }`; короткая запись — один эффект.
fn outcomes_of(fields: &Value) -> Map<String, Value> {
    let normal = |raw: &Value| match raw {
        Value::String(effect) => json!({ "effect": effect }),
        full => full.clone(),
    };
    fields["outcomes"].as_object().into_iter().flatten().map(|(name, raw)| (name.clone(), normal(raw))).collect()
}

/// Запись решения по форме: объект с `outcome` и необязательными `reason`, `restart_from` — строками.
fn well_formed(raw: &Value) -> bool {
    raw.as_object().is_some_and(|fields| fields.get("outcome").is_some_and(Value::is_string) && fields.keys().all(|key| matches!(key.as_str(), "outcome" | "reason" | "restart_from")) && fields.values().all(Value::is_string))
}

/// Решение исходного прогона, ждущее применения в новом: человек ответил прогону, чей процесс уже не жил.
pub(crate) struct Carried {
    pub job: String,
    pub step: String,
    /// Прогон, которому решение было записано.
    pub source: String,
    pub wait_id: String,
    /// Ключ шага, на который человек отвечал; прежние журналы его не знают.
    pub key: Option<String>,
    pub record: Value,
}

/// Неприменённые решения исходного прогона: записи на диске и решения, перенесённые в него самого, —
/// иначе цепочка из двух возобновлений теряла бы решение на втором звене.
pub(crate) fn collect_pending(source_dir: &std::path::Path, source_run_id: &str) -> Result<Vec<Carried>> {
    let mut awaiting: indexmap::IndexMap<String, (String, String, Option<String>)> = indexmap::IndexMap::new();
    let mut pending: indexmap::IndexMap<String, Carried> = indexmap::IndexMap::new();
    let text = |event: &Value, key: &str| event[key].as_str().unwrap_or_default().to_string();
    let step_key = |event: &Value| event["key"].as_str().map(str::to_string);
    for event in fs::read_to_string(source_dir.join("events.ndjson"))?.lines().filter_map(|line| serde_json::from_str::<Value>(line).ok()) {
        let key = format!("{}/{}", text(&event, "job"), text(&event, "step"));
        match event["kind"].as_str() {
            Some("decision.awaiting") => drop(awaiting.insert(text(&event, "wait_id"), (text(&event, "job"), text(&event, "step"), step_key(&event)))),
            Some("decision.carried") => {
                let record: Map<String, Value> = ["outcome", "reason", "restart_from"].into_iter().filter_map(|field| Some((field.to_string(), event.get(field)?.clone()))).collect();
                pending.insert(key, Carried { job: text(&event, "job"), step: text(&event, "step"), source: text(&event, "source"), wait_id: text(&event, "wait_id"), key: step_key(&event), record: Value::Object(record) });
            }
            Some("decision.applied") => {
                awaiting.shift_remove(&text(&event, "wait_id"));
                pending.shift_remove(&key);
            }
            _ => {}
        }
    }
    // Запись на диске сильнее перенесённой: она свежее и адресована ожиданию самого исходного прогона.
    for (wait_id, (job, step, key)) in awaiting {
        let record = fs::read_to_string(source_dir.join("decisions").join(format!("{wait_id}.json"))).ok().and_then(|text| serde_json::from_str::<Value>(&text).ok()).filter(well_formed);
        if let Some(record) = record {
            pending.insert(format!("{job}/{step}"), Carried { job, step, source: source_run_id.to_string(), wait_id, key, record });
        }
    }
    Ok(pending.into_values().collect())
}

/// Чем кончилось ожидание.
enum Answer {
    /// Запись решения.
    Decided(Value),
    /// Исполнитель вида шага отказал: прогон отменён либо срок не разобран.
    Broken(String),
}

impl Engine<'_> {
    /// Предложенное решение, проверенное по перечню ожидания и шагам прогона; отказ — текстом для события.
    fn proposed(&self, outcomes: &Map<String, Value>, record: &Value) -> Result<Value, String> {
        let known = self.pipeline.jobs.iter().flat_map(|job| std::iter::once(job.id.clone()).chain(job.steps.iter().map(|step| format!("{}/{}", job.id, step.common.id)))).collect();
        let proposed = Proposed { outcome: record["outcome"].as_str().unwrap_or_default(), reason: record["reason"].as_str(), restart_from: record["restart_from"].as_str() };
        burnex_journal::decision::validate(outcomes, proposed, Some(&known)).map_err(|refusal| refusal.message)
    }

    /// Дождаться решения.
    fn await_decision(&self, place: &Place, fields: &Value) -> Result<Answer> {
        let Place { run, step, key, .. } = *place;
        let (job_id, step_id) = (&run.job.id, &step.common.id);
        let outcomes = outcomes_of(fields);

        let since_ms = now_ms();
        let since = iso(since_ms);
        let identity = json!({ "job": job_id, "step": step_id, "attempt": 1, "iteration": run.iteration, "since": since });
        let wait_id: String = Sha256::digest(identity.to_string()).iter().take(8).map(|byte| format!("{byte:02x}")).collect();
        let deadline = match fields["deadline"].as_str() {
            Some(text) => match parse_duration(Amount::Text(text), None) {
                Ok(length) => Some(iso(since_ms + length as i64)),
                Err(fault) => return Ok(Answer::Broken(fault.message)),
            },
            None => None,
        };
        let mut awaiting = json!({ "wait_id": wait_id, "job": job_id, "step": step_id, "outcomes": outcomes });
        let mut event = json!({ "kind": "decision.awaiting", "wait_id": wait_id, "job": job_id, "step": step_id, "key": key, "outcomes": outcomes });
        for (field, value) in [("prompt", fields["prompt"].as_str()), ("since", Some(since.as_str())), ("deadline", deadline.as_deref()), ("on_expire", fields["on_expire"].as_str())] {
            if let Some(value) = value {
                awaiting[field] = json!(value);
                if field != "since" {
                    event[field] = json!(value);
                }
            }
        }
        self.state().awaiting.push(awaiting);
        self.refresh("running")?;
        self.event(event)?;

        let wait_started = Instant::now();
        let refuse = |detail: String| self.event(json!({ "kind": "decision.refused", "wait_id": wait_id, "job": job_id, "step": step_id, "detail": detail }));
        let file = self.run_dir.join("decisions").join(format!("{wait_id}.json"));
        let name = format!("decisions/{wait_id}.json");
        // Отказанное содержимое файла не разбирается повторно, пока его не сменят.
        let mut refused: Option<String> = None;
        let mut expiry_refused = false;
        let decided: Option<(Value, &str)> = loop {
            // Завершающая работа отменённого прогона идёт до конца, но человека уже не ждёт.
            if self.canceled() {
                break None;
            }
            if let Ok(text) = fs::read_to_string(&file)
                && refused.as_deref() != Some(&text)
            {
                let proposed = serde_json::from_str::<Value>(&text).map_err(|error| format!("{name} нечитаем: {error}")).and_then(|raw| {
                    if well_formed(&raw) { self.proposed(&outcomes, &raw) } else { Err(format!("{name} не по форме: нужен объект с полем outcome и необязательными reason, restart_from — строками")) }
                });
                match proposed {
                    Ok(decision) => break Some((decision, "user")),
                    Err(detail) => {
                        refuse(detail)?;
                        refused = Some(text);
                    }
                }
            }
            // Решение, перенесённое возобновлением, — первым же тактом и один раз: следующая итерация спрашивает заново.
            let carried = self.state().carried_decisions.remove(&format!("{job_id}/{step_id}"));
            if let Some(Carried { record, source, key: answered, .. }) = carried {
                let verdict = if answered.as_deref() == Some(key) { self.proposed(&outcomes, &record) } else { Err("шаг, его входы или вопрос изменились с тех пор".to_string()) };
                match verdict {
                    Ok(decision) => break Some((decision, "user")),
                    Err(detail) => refuse(format!("решение, перенесённое из прогона {}, не применено: {detail}", burnex_journal::short_run_id(&source)))?,
                }
            }
            let expired = deadline.as_deref().and_then(parse_iso).is_some_and(|at| now_ms() >= at);
            if let (true, false, Some(on_expire), Some(deadline)) = (expired, expiry_refused, fields["on_expire"].as_str(), deadline.as_deref()) {
                let mut expiry = json!({ "outcome": on_expire });
                if outcomes.get(on_expire).is_some_and(|spec| spec["effect"] == "reject") {
                    expiry["reason"] = json!(format!("срок ожидания истёк ({deadline})"));
                }
                match self.proposed(&outcomes, &expiry) {
                    Ok(decision) => break Some((decision, "deadline")),
                    Err(detail) => {
                        expiry_refused = true;
                        refuse(format!("исход по истечении срока {on_expire} не применён: {detail}"))?;
                    }
                }
            }
            thread::sleep(POLL);
        };

        {
            // Ожидание решения в бюджет времени не входит.
            let mut state = self.state();
            state.awaiting.retain(|item| item["wait_id"] != wait_id.as_str());
            state.waits.push((wait_started, Instant::now()));
        }
        self.refresh("running")?;

        let Some((decision, by)) = decided else { return Ok(Answer::Broken("прогон отменён".to_string())) };
        // Запись решения: исход, эффект, кто решил, причина и шаг перезапуска.
        let mut record = json!({ "outcome": decision["outcome"], "effect": decision["effect"], "by": by });
        for field in ["reason", "restart_from"] {
            if let Some(value) = decision.get(field) {
                record[field] = value.clone();
            }
        }
        let mut applied = json!({ "kind": "decision.applied", "wait_id": wait_id, "job": job_id, "step": step_id });
        applied.as_object_mut().into_iter().for_each(|fields| fields.extend(record.as_object().cloned().unwrap_or_default()));
        self.event(applied)?;
        if by == "deadline" {
            self.event(json!({ "kind": "decision.expired", "wait_id": wait_id, "job": job_id, "step": step_id, "outcome": decision["outcome"] }))?;
        }
        Ok(Answer::Decided(record))
    }

    pub(crate) fn perform_decision(&self, place: &Place, fields: &Value) -> Result<Performed> {
        let Place { run, step, dir, tree_before, trail, started, .. } = *place;
        let common = &step.common;
        let (job_id, step_id) = (&run.job.id, &common.id);
        let timeout = Duration::from_millis(common.timeout_ms.0 as u64);
        let started_at = iso(now_ms());
        let mut extra = vec![("plugin_step", json!({ "name": "decision", "plugin": "встроенный" }))];
        let mut exceeded = None;
        let report = |status: &str, reason: Option<&str>, results: &[Value], usage: Option<Value>| -> Result<Vec<Value>> {
            atomic_write(&dir.join("expect.json"), &document(&json!({ "attempt": 1, "results": results })))?;
            let mut attempt = json!({ "attempt": 1, "status": status });
            if let Some(reason) = reason {
                attempt["reason"] = json!(reason);
            }
            attempt["started_at"] = json!(started_at);
            attempt["finished_at"] = json!(iso(now_ms()));
            if let Some(usage) = usage {
                attempt["usage"] = usage;
            }
            Ok(vec![attempt])
        };
        let decision = match self.await_decision(place, fields)? {
            Answer::Decided(decision) => decision,
            Answer::Broken(what) => {
                let reason = format!("Исполнитель вида шага decision отказал: {what}");
                let attempts = report("failed", Some(&reason), &[], None)?;
                let (status, cause) = if run.canceled() { ("canceled", "canceled") } else { ("failed", "expect_failed") };
                return Ok(Performed { status, reason: Some(reason), cause, attempts, number: 1, extra, exceeded, structured: None });
            }
        };
        extra.push(("decision", decision.clone()));

        if decision["effect"] != "continue" {
            // Отклонение и перезапуск останавливают прогон целиком; действует решение, остановившее его первым.
            let first = !self.cancel_flag().swap(true, std::sync::atomic::Ordering::SeqCst);
            let reason = match decision["restart_from"].as_str().filter(|_| decision["effect"] == "restart") {
                Some(from) => {
                    if first {
                        self.state().restart_from = Some(from.to_string());
                    }
                    format!("решение пользователя: перезапуск с {from}")
                }
                None => format!("решение пользователя: отклонено — {}", decision["reason"].as_str().unwrap_or_default()),
            };
            let attempts = report("canceled", Some(&reason), &[], None)?;
            return Ok(Performed { status: "canceled", reason: Some(reason), cause: "canceled", attempts, number: 1, extra, exceeded, structured: None });
        }

        let env = self.attempt_env(run, step, dir, 1)?;
        let bounded = common.expect.iter().any(|predicate| matches!(predicate, Predicate::ChangedOnly { .. }));
        let changed = tree_before.filter(|_| bounded).and_then(|before| trail.changed_since(before));
        let check = Check { exit_code: Some(0), text: "", cwd: &run.cwd, env: &env, changed, dir, attempt: 1, timeout, calls: &mut 0, structured: Some(&decision), cancel: run.cancel };
        let results = self.evaluate_step(&common.expect, check)?;
        // Сам шаг расхода не несёт: расход попытки — расход её судей.
        let mut usage = None;
        let trial = crate::judge::Trial { run, step, started, dir, task: crate::judge::describe_task(step), text: "", structured: Some(decision.clone()), attempt: 1, timeout, env: &env };
        let (results, _) = self.judge_pass(&trial, &common.expect, results, &mut 0, &mut usage, &mut exceeded)?;
        let failed: Vec<&Value> = results.iter().filter(|result| result["passed"] == false && result["hard"] == true).collect();
        for result in &failed {
            self.event(json!({ "kind": "expect.failed", "job": job_id, "step": step_id, "attempt": 1, "predicate": result["predicate"], "detail": result["detail"] }))?;
        }
        let reason = failed.first().map(|failed| failed["detail"].as_str().or(failed["predicate"].as_str()).unwrap_or_default().to_string());
        let attempts = report(if reason.is_some() { "failed" } else { "success" }, reason.as_deref(), &results, usage)?;
        let exceeded = exceeded.or_else(|| self.exceeded(run, Some((step, started)), None));
        if run.canceled() {
            return Ok(Performed { status: "canceled", reason, cause: "canceled", attempts, number: 1, extra, exceeded, structured: None });
        }
        if reason.is_none() {
            atomic_write(&dir.join("output.json"), &document(&decision))?;
        }
        Ok(Performed { status: if reason.is_some() { "failed" } else { "success" }, reason, cause: "expect_failed", attempts, number: 1, extra, exceeded, structured: None })
    }
}
