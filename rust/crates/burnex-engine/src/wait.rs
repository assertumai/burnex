//! Ожидание сброса окна лимита подписки: `on_exceed: wait` у перейдённой доли окна и у отказа бэкенда.
//! Перенос `waitForReset`, `waitForBackendRateLimit` и `resolveBackendRefusal` из `runner.ts`.

use std::time::{Duration, Instant};

use anyhow::Result;
use burnex_base::units::{Num, format_duration};
use burnex_document::model::Step;
use burnex_journal::clock::{iso, now_ms};
use serde_json::json;

use crate::backend::Refusal;
use crate::job::JobRun;
use crate::{Engine, active_ms};

/// Как часто сон сверяется с отменой прогона.
const POLL: Duration = Duration::from_millis(20);

/// Чем кончилось ожидание сброса окна.
pub(crate) enum Waited {
    Resumed,
    Canceled,
    /// Ждать нечего: момент сброса не сообщён либо предел ожидания исчерпан. Текст — почему.
    Stopped(String),
}

/// Что делать с шагом, упёршимся в отказ бэкенда.
pub(crate) enum Refused {
    /// Окно переждали: шаг исполняется заново.
    Retry,
    /// Исход шага: статус, причина словами, причина остановки.
    Final(&'static str, Option<String>, &'static str),
}

impl Engine<'_> {
    /// Проспать до сброса окна. `threshold` — потолок доли окна, если превышение измерил сам прогон.
    /// Сон в бюджет времени не входит, прерывается отменой и ограничен пределом `defaults.max_wait` на весь прогон.
    pub(crate) fn await_window(&self, resets_at: Option<f64>, (job, step): (&str, &str), scope: &str, threshold: Option<f64>) -> Result<Waited> {
        let Some(resets_at) = resets_at else { return Ok(Waited::Stopped("бэкенд не сообщил момент сброса окна лимита".to_string())) };
        let wait_ms = resets_at - now_ms() as f64;
        // Момент сброса в прошлом сном не считается: следующая попытка упрётся снова либо пройдёт.
        if wait_ms <= 0.0 {
            return Ok(Waited::Resumed);
        }
        let max_wait = self.config.defaults.max_wait_ms.0;
        let wake_at = iso(resets_at as i64);
        {
            let mut state = self.state();
            // Проспанное считается объединением отрезков: параллельные работы спят одно и то же время.
            let slept = self.started.elapsed().as_millis() as f64 - active_ms(&state.window_waits, self.started) as f64;
            if slept + wait_ms > max_wait {
                return Ok(Waited::Stopped(format!("предел ожидания {} исчерпан; сброс сообщён на {wake_at}", format_duration(max_wait))));
            }
            state.wake.push(wake_at.clone());
        }
        self.refresh("running")?;
        let mut event = json!({ "kind": "budget.waiting", "scope": scope, "job": job, "step": step, "dimension": "rate_limit" });
        if let Some(threshold) = threshold {
            event["threshold"] = json!(Num(threshold));
        }
        event["resets_at"] = json!(Num(resets_at));
        event["wait_ms"] = json!(Num(wait_ms));
        self.event(event)?;
        self.say(&format!("{job}/{step}: бюджет: сон до сброса окна ({})", format_duration(wait_ms)));

        let started = Instant::now();
        let until = started + Duration::from_millis(wait_ms as u64);
        while !self.canceled() && Instant::now() < until {
            std::thread::sleep(POLL.min(until.saturating_duration_since(Instant::now())));
        }
        let ended = Instant::now();
        {
            let mut state = self.state();
            state.waits.push((started, ended));
            state.window_waits.push((started, ended));
            if let Some(index) = state.wake.iter().position(|known| *known == wake_at) {
                state.wake.remove(index);
            }
        }
        self.refresh("running")?;
        if self.canceled() {
            return Ok(Waited::Canceled);
        }
        let actual_ms = (ended - started).as_millis() as f64;
        self.event(json!({ "kind": "budget.resumed", "job": job, "step": step, "actual_ms": Num(actual_ms) }))?;
        self.say(&format!("{job}/{step}: бюджет: пробуждение ({})", format_duration(actual_ms)));
        Ok(Waited::Resumed)
    }

    /// Неустранимый отказ бэкенда — шага или судьи внутри него: событие журнала и решение об исходе.
    /// Режим отказа по лимиту берётся у ближайшей объявившей его области: шаг, работа, пайплайн.
    pub(crate) fn backend_refused(&self, run: &JobRun, step: &Step, attempt: u32, refusal: &Refusal) -> Result<Refused> {
        let (job_id, step_id) = (&run.job.id, &step.common.id);
        let mut event = json!({ "kind": "backend.refused", "job": job_id, "step": step_id, "attempt": attempt, "class": refusal.class });
        if let Some(code) = refusal.status_code {
            event["status_code"] = json!(code);
        }
        event["message"] = json!(refusal.message);
        if let Some(at) = refusal.reset_at {
            event["resets_at"] = json!(at);
        }
        self.event(event)?;
        if refusal.class == "unauthenticated" {
            return Ok(Refused::Final("failed", Some(refusal.describe()), "backend_unauthenticated"));
        }
        let scope = format!("{job_id}/{step_id}");
        let declared = |budget: &Option<burnex_document::model::Budget>| budget.as_ref().and_then(|budget| budget.declared_on_exceed.clone());
        let mode = declared(&step.common.budget).or_else(|| declared(&run.job.budget)).or_else(|| declared(&self.pipeline.budget));
        let stopped = |why: &str| Refused::Final("budget_exceeded", Some(format!("{scope}: {why} — {}", refusal.message)), "backend_rate_limited");
        if mode.as_deref() != Some("wait") {
            return Ok(stopped("упор в окно лимита подписки бэкенда"));
        }
        Ok(match self.await_window(refusal.reset_at.map(|at| at as f64), (job_id, step_id), &scope, None)? {
            Waited::Resumed => {
                // Расход оборванной попытки остаётся учтённым: новая ляжет под тем же номером.
                self.state().usage.seal(job_id, step_id);
                Refused::Retry
            }
            Waited::Canceled => Refused::Final("canceled", None, "canceled"),
            Waited::Stopped(why) => stopped(&why),
        })
    }
}
