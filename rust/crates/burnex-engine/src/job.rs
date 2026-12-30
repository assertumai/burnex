//! Работа: каталог, итерации `until`, шаги по порядку, исход.

use std::collections::HashSet;
use std::path::PathBuf;

use anyhow::{Context, Result};
use burnex_base::units::js_number;
use burnex_document::model::Job;
use burnex_journal::atomic_write;
use burnex_journal::clock::{iso, now_ms};
use serde_json::{Value, json};

use crate::scheduler::{Outcome, Pass};
use crate::{Engine, document, make_dir};

/// В каких обстоятельствах идут шаги работы.
pub(crate) struct JobRun<'j> {
    pub job: &'j Job,
    pub job_dir: PathBuf,
    /// Рабочая директория работы.
    pub cwd: PathBuf,
    /// Итерация цикла `until`, если работа его объявляет.
    pub iteration: Option<u32>,
    pub pass: Option<&'j Pass>,
}

impl Engine<'_> {
    /// Начало работы: каталог, событие, запись. Зовёт планировщик — в порядке запуска.
    pub(crate) fn begin_job(&self, job: &Job) -> Result<()> {
        make_dir(&self.job_dir(&job.id))?;
        self.event(json!({ "kind": "job.started", "job": job.id }))?;
        self.say(&format!("{}: работа начата", job.id));
        self.update_record(&job.id, |record| {
            record["status"] = json!("running");
            record["started_at"] = json!(iso(now_ms()));
        });
        self.refresh("running")
    }

    /// Исход работы записан: событие, запись, `status.json`.
    pub(crate) fn job_settled(&self, job: &str, outcome: &Outcome) -> Result<()> {
        self.update_record(job, |record| {
            record["status"] = json!(outcome.status);
            for (key, value) in [("reason", outcome.reason.as_deref()), ("cause", outcome.cause), ("skip", outcome.skip)] {
                if let Some(value) = value {
                    record[key] = json!(value);
                }
            }
            if let Some(check) = &outcome.last_check {
                record["last_check"] = json!(check);
            }
            record["finished_at"] = json!(iso(now_ms()));
        });
        let mut event = json!({ "kind": "job.finished", "job": job, "status": outcome.status });
        if let Some(reason) = &outcome.reason {
            event["reason"] = json!(reason);
        }
        self.event(event)?;
        self.say(&format!("{job}: работа {}{}", outcome.status, outcome.reason.as_ref().map_or_else(String::new, |reason| format!(" — {reason}"))));
        self.refresh("running")
    }

    /// Исполнить работу. Ошибка самого исполнителя — отказ работы, а не прогона.
    pub(crate) fn execute(&self, job: &Job, pass: Option<&Pass>) -> Result<Outcome> {
        match self.run_job(job, pass) {
            Ok(outcome) => Ok(outcome),
            Err(error) => {
                let detail = format!("{error:#}");
                self.event(json!({ "kind": "job.errored", "job": job.id, "detail": detail }))?;
                Ok(Outcome::failed(format!("работа прервана ошибкой: {detail}"), "spawn_failed"))
            }
        }
    }

    fn run_job(&self, job: &Job, pass: Option<&Pass>) -> Result<Outcome> {
        let job_dir = self.job_dir(&job.id);
        let cwd = self.project_root.to_path_buf();
        self.update_record(&job.id, |record| record["workspace"] = json!({ "mode": "cwd", "path": cwd.to_string_lossy() }));
        self.refresh("running")?;
        atomic_write(&job_dir.join("resolved.json"), &document(&serde_json::to_value(job)?))?;
        atomic_write(&job_dir.join("outputs.env"), "")?;

        let Some(until) = &job.until else { return self.run_steps(&JobRun { job, job_dir, cwd, iteration: None, pass }) };
        let limit = until.max_iterations.0 as u32;
        let mut previous: Option<Vec<Value>> = None;
        for iteration in 1..=limit {
            self.event(json!({ "kind": "iteration.started", "job": job.id, "iteration": iteration }))?;
            let run = JobRun { job, job_dir: job_dir.clone(), cwd: cwd.clone(), iteration: Some(iteration), pass };
            let outcome = self.run_steps(&run)?;
            if outcome.status != "success" {
                let reason = outcome.reason.clone().unwrap_or_else(|| outcome.status.to_string());
                self.event(json!({ "kind": "iteration.finished", "job": job.id, "iteration": iteration, "passed": false, "reason": reason }))?;
                return Ok(outcome);
            }
            // Проверки цикла видят окружение работы, без шага.
            let (env, _) = self.step_env(&run, None, None, 1);
            let results = self.evaluate(&until.check, Some(0), &run.cwd, &env);
            let passed = results.iter().all(|result| result["passed"] == true || result["hard"] == false);
            self.event(json!({ "kind": "iteration.finished", "job": job.id, "iteration": iteration, "passed": passed }))?;
            self.update_record(&job.id, |record| record["iterations"] = json!(iteration));
            if passed {
                return Ok(self.unpublished_outputs(job).unwrap_or(outcome));
            }
            previous = Some(results);
        }
        Ok(Outcome { last_check: previous, ..Outcome::failed(format!("предикаты until не прошли за {} итераций", js_number(until.max_iterations.0)), "until_not_met") })
    }

    /// Шаги работы по порядку; первый непрошедший останавливает работу.
    fn run_steps(&self, run: &JobRun) -> Result<Outcome> {
        let job = run.job;
        let mut steps: Vec<Value> = Vec::new();
        for step in &job.steps {
            let done = self.run_step(run, step, &mut steps)?;
            let detail = || format!("шаг {}: {}", step.common.id, done.reason.clone().unwrap_or_default());
            match done.status {
                "violation" => return Ok(Outcome { status: "failed", reason: done.reason, ..Outcome::default() }),
                "failed" => return Ok(Outcome::failed(detail(), done.cause)),
                "canceled" => return Ok(Outcome::canceled(detail())),
                // Шаг объявил пропуск: остальные шаги работы не исполняются.
                "skipped" => return Ok(Outcome::skipped(detail(), "declared")),
                _ => {}
            }
        }
        if job.until.is_some() {
            return Ok(Outcome::success());
        }
        Ok(self.unpublished_outputs(job).unwrap_or_else(Outcome::success))
    }

    /// Отказ работы, не опубликовавшей объявленный выход.
    fn unpublished_outputs(&self, job: &Job) -> Option<Outcome> {
        let state = self.state();
        let published: HashSet<&String> = state.records.get(&job.id).and_then(|record| record["outputs"].as_object()).into_iter().flatten().map(|(key, _)| key).collect();
        let missing = job.outputs.iter().find(|key| !published.contains(key))?;
        Some(Outcome::failed(format!("работа {} не опубликовала объявленный выход «{missing}»", job.id), "expect_failed"))
    }

    /// Добавить запись шага к записи работы.
    pub(crate) fn record_steps(&self, job: &str, steps: &[Value]) -> Result<()> {
        let mut state = self.state();
        let record = state.records.get_mut(job).context("запись работы")?;
        record["steps"] = json!(steps);
        Ok(())
    }
}
