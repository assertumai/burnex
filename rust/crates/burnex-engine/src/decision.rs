//! Шаг `decision`: прогон ждёт решения человека — файла `decisions/<wait_id>.json`
//! в каталоге прогона — либо срока с исходом `on_expire`.
//!
//! Исход `continue` пускает работу дальше, `reject` отменяет прогон. Исход `restart`
//! исполнитель не ведёт: пайплайн с ним называет [`unsupported`].

use std::fs;
use std::thread;
use std::time::{Duration, Instant};

use anyhow::Result;
use burnex_base::units::{Amount, parse_duration};
use burnex_journal::atomic_write;
use burnex_journal::clock::{iso, now_ms, parse_iso};
use burnex_journal::decision::Proposed;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::step::{Performed, Place};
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

/// Чего в шаге `decision` исполнитель не умеет.
pub(crate) fn unsupported(fields: &Value) -> Option<&'static str> {
    outcomes_of(fields).values().any(|outcome| outcome["effect"] == "restart").then_some("исход restart у шага decision")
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

/// Предложенное решение, проверенное по перечню ожидания; отказ — текстом для события.
fn validate(outcomes: &Map<String, Value>, outcome: &str, reason: Option<&str>) -> Result<Value, String> {
    burnex_journal::decision::validate(outcomes, Proposed { outcome, reason, restart_from: None }, None).map_err(|refusal| refusal.message)
}

impl Engine<'_> {
    pub(crate) fn perform_decision(&self, place: &Place, fields: &Value) -> Result<Performed> {
        let Place { run, step, dir, started, key, .. } = *place;
        let (job_id, step_id) = (&run.job.id, &step.common.id);
        let started_at = iso(now_ms());
        let outcomes = outcomes_of(fields);

        let since_ms = now_ms();
        let since = iso(since_ms);
        let identity = json!({ "job": job_id, "step": step_id, "attempt": 1, "iteration": run.iteration, "since": since });
        let wait_id: String = Sha256::digest(identity.to_string()).iter().take(8).map(|byte| format!("{byte:02x}")).collect();
        let deadline = match fields["deadline"].as_str() {
            Some(text) => Some(iso(since_ms + parse_duration(Amount::Text(text), None).map_err(|fault| anyhow::anyhow!("срок шага decision: {}", fault.message))? as i64)),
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
        // Решение, перенесённое возобновлением, — первым же тактом и один раз: следующая итерация спрашивает заново.
        let mut carried = self.state().carried_decisions.remove(&format!("{job_id}/{step_id}"));
        let decided: Option<(Value, &str)> = loop {
            if run.canceled() {
                break None;
            }
            if let Some(Carried { record, source, key: answered, .. }) = carried.take() {
                let verdict = if answered.as_deref() == Some(key) { validate(&outcomes, record["outcome"].as_str().unwrap_or_default(), record["reason"].as_str()) } else { Err("шаг, его входы или вопрос изменились с тех пор".to_string()) };
                match verdict {
                    Ok(decision) => break Some((decision, "user")),
                    Err(detail) => refuse(format!("решение, перенесённое из прогона {}, не применено: {detail}", burnex_journal::short_run_id(&source)))?,
                }
            }
            if let Ok(text) = fs::read_to_string(&file)
                && refused.as_deref() != Some(&text)
            {
                let proposed = serde_json::from_str::<Value>(&text).map_err(|error| format!("{name} нечитаем: {error}")).and_then(|raw| {
                    match raw["outcome"].as_str().filter(|_| well_formed(&raw)) {
                        Some(outcome) => validate(&outcomes, outcome, raw["reason"].as_str()),
                        None => Err(format!("{name} не по форме: нужен объект с полем outcome и необязательными reason, restart_from — строками")),
                    }
                });
                match proposed {
                    Ok(decision) => break Some((decision, "user")),
                    Err(detail) => {
                        refuse(detail)?;
                        refused = Some(text);
                    }
                }
            }
            let expired = deadline.as_deref().and_then(parse_iso).is_some_and(|at| now_ms() >= at);
            if let (true, false, Some(on_expire), Some(deadline)) = (expired, expiry_refused, fields["on_expire"].as_str(), deadline.as_deref()) {
                let reason = (outcomes.get(on_expire).map(|spec| &spec["effect"]) == Some(&json!("reject"))).then(|| format!("срок ожидания истёк ({deadline})"));
                match validate(&outcomes, on_expire, reason.as_deref()) {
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

        let plugin_step = ("plugin_step", json!({ "name": "decision", "plugin": "встроенный" }));
        let attempt = |status: &str, reason: Option<&str>| {
            let mut attempt = json!({ "attempt": 1, "status": status });
            if let Some(reason) = reason {
                attempt["reason"] = json!(reason);
            }
            attempt["started_at"] = json!(started_at);
            attempt["finished_at"] = json!(iso(now_ms()));
            vec![attempt]
        };
        let Some((mut decision, by)) = decided else {
            // Отмену прогона движок записывает отказом исполнителя вида шага: попытка failed, шаг canceled.
            let reason = "Исполнитель вида шага decision отказал: прогон отменён";
            atomic_write(&dir.join("expect.json"), &document(&json!({ "attempt": 1, "results": [] })))?;
            return Ok(Performed { status: "canceled", reason: Some(reason.to_string()), cause: "canceled", attempts: attempt("failed", Some(reason)), number: 1, extra: vec![plugin_step], exceeded: None, structured: None });
        };

        let mut applied = json!({ "kind": "decision.applied", "wait_id": wait_id, "job": job_id, "step": step_id, "outcome": decision["outcome"], "effect": decision["effect"], "by": by });
        // Запись решения: исход, эффект, кто решил, причина.
        let reason = decision.get("reason").cloned();
        decision.as_object_mut().map(|fields| fields.shift_remove("reason"));
        decision["by"] = json!(by);
        if let Some(reason) = reason {
            applied["reason"] = reason.clone();
            decision["reason"] = reason;
        }
        self.event(applied)?;
        if by == "deadline" {
            self.event(json!({ "kind": "decision.expired", "wait_id": wait_id, "job": job_id, "step": step_id, "outcome": decision["outcome"] }))?;
        }

        if decision["effect"] == "continue" {
            atomic_write(&dir.join("output.json"), &document(&decision))?;
            atomic_write(&dir.join("expect.json"), &document(&json!({ "attempt": 1, "results": [{ "predicate": "exit_code", "passed": true, "hard": true, "expected": 0, "actual": 0 }] })))?;
            let exceeded = self.exceeded(run, Some((step, started)), None);
            return Ok(Performed { status: "success", reason: None, cause: "", attempts: attempt("success", None), number: 1, extra: vec![plugin_step, ("decision", decision)], exceeded, structured: None });
        }
        // Отклонение останавливает прогон целиком.
        self.cancel_flag().store(true, std::sync::atomic::Ordering::SeqCst);
        let reason = format!("решение пользователя: отклонено — {}", decision["reason"].as_str().unwrap_or_default());
        atomic_write(&dir.join("expect.json"), &document(&json!({ "attempt": 1, "results": [] })))?;
        Ok(Performed { status: "canceled", reason: Some(reason.clone()), cause: "canceled", attempts: attempt("canceled", Some(&reason)), number: 1, extra: vec![plugin_step, ("decision", decision)], exceeded: None, structured: None })
    }
}
