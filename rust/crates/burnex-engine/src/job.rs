//! Работа: каталог, рабочее дерево, попытки, итерации `until`, шаги по порядку, исход.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Context, Result};
use burnex_base::units::js_number;
use burnex_document::model::Job;
use burnex_journal::atomic_write;
use burnex_journal::clock::{iso, now_ms};
use serde_json::{Value, json};

use crate::anchor::{Anchor, Anchorer};
use crate::scheduler::{Outcome, Pass};
use crate::step::Check;
use crate::trees::Completed;
use crate::{Engine, document, make_dir};

/// В каких обстоятельствах идут шаги работы.
pub(crate) struct JobRun<'j> {
    pub job: &'j Job,
    /// Определение работы до позднего раскрытия: на нём держится ключ шага.
    pub declared: &'j Job,
    pub job_dir: PathBuf,
    /// Рабочая директория работы.
    pub cwd: PathBuf,
    /// Итерация цикла `until`, если работа его объявляет.
    pub iteration: Option<u32>,
    /// Проверки `until` прошлой итерации: агент следующей получает о них выдержку.
    pub previous_check: Option<Vec<Value>>,
    /// Попытка работы, если она объявляет повторы.
    pub attempt: Option<u32>,
    pub pass: Option<&'j Pass>,
    /// Когда работа началась: от этого момента идёт её бюджет времени.
    pub started: std::time::Instant,
    /// Просьба об отмене, которую слушает работа.
    pub cancel: &'j AtomicBool,
}

impl JobRun<'_> {
    pub fn canceled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }
}

/// Просьба, которой никогда не бывает: завершающая работа `needs: all`, начатая после
/// отмены, идёт до конца — ей и убирать за отменённым прогоном.
static NEVER: AtomicBool = AtomicBool::new(false);

/// Состояния дерева по ходу работы.
#[derive(Default)]
pub(crate) struct Trail {
    anchorer: Option<Anchorer>,
    /// Состояние перед первым шагом: к нему дерево откатывается перед повтором работы.
    start: Option<Anchor>,
    /// Последнее снятое состояние.
    pub last: Option<Anchor>,
    /// Структурированный выход последнего шага, который его дал: шаг и значение.
    pub structured: Option<(String, Value)>,
    /// Выход шага, названного `output.from` работы.
    pub structured_from: Option<Value>,
    /// Шаг `output.from` перенесён из исходного прогона, а файла его выхода там нет.
    pub output_missing: bool,
}

impl Trail {
    /// Снять состояние дерева; `None` — снять не удалось.
    pub fn capture(&mut self) -> Option<Anchor> {
        let anchor = self.anchorer.as_ref()?.capture().ok()?;
        self.last = Some(anchor.clone());
        Some(anchor)
    }

    /// Пути, изменённые с названного состояния; `None` — сравнить не удалось.
    pub fn changed_since(&self, before: &Anchor) -> Option<Vec<String>> {
        let anchorer = self.anchorer.as_ref()?;
        anchorer.changed_paths(before, &anchorer.capture().ok()?).ok()
    }

    /// Патч между состояниями, если якорь его умеет.
    pub fn diff(&self, from: &Anchor, to: &Anchor) -> Option<String> {
        self.anchorer.as_ref()?.diff(from, to).ok()?
    }
}

/// Слова отказа для журнала: у диагностики — одно сообщение, место и подсказку печатает команда.
fn worded(error: &anyhow::Error) -> String {
    error.downcast_ref::<burnex_base::Fault>().map_or_else(|| format!("{error:#}"), |fault| fault.message.clone())
}

/// Паника внутри работы — такой же её отказ, как ошибка: планировщик ждёт исхода каждой нити.
fn contained<T>(action: impl FnOnce() -> Result<T>) -> Result<T> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(action)).unwrap_or_else(|panic| {
        let text = panic.downcast_ref::<String>().map(String::as_str).or_else(|| panic.downcast_ref::<&str>().copied());
        anyhow::bail!("внутренняя ошибка исполнителя: {}", text.unwrap_or("причина не названа"))
    })
}

/// Причины отказа, при которых повтор работы имеет смысл.
const RETRYABLE: &[&str] = &["expect_failed", "timeout", "spawn_failed", "until_not_met"];

impl Engine<'_> {
    /// Начало работы: каталог, событие, запись. Зовёт планировщик — в порядке запуска.
    pub(crate) fn begin_job(&self, job: &Job) -> Result<()> {
        make_dir(&self.job_dir(&job.id).join("scratch"))?;
        self.event(json!({ "kind": "job.started", "job": job.id }))?;
        self.update_record(&job.id, |record| {
            record["status"] = json!("running");
            record["started_at"] = json!(iso(now_ms()));
        });
        self.refresh("running")?;
        self.with_trees(|trees, _| trees.begin(&job.id))
    }

    /// Исход работы записан: событие, запись, `status.json`.
    pub(crate) fn job_settled(&self, job: &str, outcome: &Outcome) -> Result<()> {
        self.with_trees(|trees, context| trees.settled_without_run(context, job))?;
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
        self.refresh("running")
    }

    /// Исполнить работу. Ошибка самого исполнителя — отказ работы, а не прогона.
    pub(crate) fn execute(&self, job: &Job, pass: Option<&Pass>, jobs: &Value) -> Result<Outcome> {
        let outcome = contained(|| self.run_job(job, pass, jobs));
        self.with_trees(|trees, _| trees.end(&job.id))?;
        // Каталог черновиков без черновиков в журнале не остаётся; непустой `remove_dir` не тронет.
        drop(std::fs::remove_dir(self.job_dir(&job.id).join("scratch")));
        match outcome {
            Ok(outcome) => Ok(outcome),
            Err(error) => self.errored(&job.id, &error),
        }
    }

    /// Ошибка внутри работы — её отказ, а не крушение прогона. Повторять её незачем: она повторилась бы.
    fn errored(&self, job: &str, error: &anyhow::Error) -> Result<Outcome> {
        let detail = worded(error);
        self.event(json!({ "kind": "job.errored", "job": job, "detail": detail }))?;
        Ok(Outcome { terminal: true, ..Outcome::failed(format!("работа прервана ошибкой: {detail}"), "spawn_failed") })
    }

    fn run_job(&self, declared: &Job, pass: Option<&Pass>, jobs: &Value) -> Result<Outcome> {
        let job = declared;
        let job_dir = self.job_dir(&job.id);
        let reseed = pass.filter(|pass| pass.iteration > 1).and_then(|pass| self.loop_reseed(job, pass));
        let placed = self.with_trees(|trees, context| trees.place(context, job, reseed.as_ref().map(|(source, dir)| (source.as_str(), dir.as_path()))))?;
        let placement = match placed {
            Ok(placement) => placement,
            Err(error) => return Ok(Outcome::failed(format!("рабочую директорию в режиме {} подготовить не удалось: {error:#}", job.workspace.mode), "spawn_failed")),
        };
        let cwd = placement.dir;
        self.update_record(&job.id, |record| record["workspace"] = placement.record);
        self.refresh("running")?;
        // Отложенные подстановки раскрываются после подготовки дерева: его путь входит в область как `run.workspace`.
        let text = |path: &std::path::Path| path.to_string_lossy().into_owned();
        let scope = json!({ "id": self.run_id, "dir": text(&self.run_dir), "workspace": text(&cwd), "scratch": text(&job_dir.join("scratch")) });
        // Подстановка `${env.*}` видит объявленное окружение без переменных секретов и без переменных, чьё значение несёт секрет.
        let mut withheld: crate::late::Withheld = self.pipeline.secrets.iter().map(|secret| (secret.env.clone(), (secret.name.clone(), true))).collect();
        let mut late_env = serde_json::Map::new();
        for (name, value) in &declared.env {
            if withheld.contains_key(name) {
                continue;
            }
            match self.vault.holders().find(|(_, secret)| value.contains(secret)) {
                Some((holder, _)) => drop(withheld.insert(name.clone(), (holder, false))),
                None => drop(late_env.insert(name.clone(), json!(value))),
            }
        }
        let resolved = match crate::late::resolve_late(declared, jobs, scope, &Value::Object(late_env), &withheld) {
            Ok(resolved) => resolved,
            Err(detail) => return Ok(Outcome::failed(format!("подстановку раскрыть не удалось: {detail}"), "spawn_failed")),
        };
        let job = &resolved;
        self.write(&job_dir.join("resolved.json"), &document(&serde_json::to_value(job)?))?;
        // Данные перенесённых шагов переносятся до первого шага: работа ниже по графу читает их подстановкой.
        if pass.is_none_or(|pass| pass.iteration == 1) {
            self.transfer_job_data(job, &job_dir)?;
        }
        atomic_write(&job_dir.join("outputs.env"), "")?;

        let mut trail = Trail { anchorer: self.bookkeep(&job.id, None, "создание якоря", || Anchorer::of(&cwd, &self.run_dir.join("anchors"), self.anchor_kind, &job.id, self.cwd, self.nested()))?, ..Trail::default() };
        // Живые файлы публикации кладутся поверх дерева работы и возвращаются в каталог запуска, если работа их сменила.
        let live = self.pipeline.publication.as_ref().map_or(&[][..], |publication| &publication.live_files[..]);
        let snapshot = match burnex_lanes::live::sync_live_files(self.cwd, &cwd, live) {
            Ok(snapshot) => snapshot,
            Err(error) => return Ok(Outcome::failed(format!("живые файлы в рабочую директорию перенести не удалось: {}", worded(&error)), "spawn_failed")),
        };
        let outcome = self.run_attempts(job, declared, &job_dir, &cwd, pass, &mut trail);
        self.with_trees(|trees, context| {
            trees.completed.insert(job.id.clone(), Completed { dir: cwd.clone(), anchor: trail.last.clone() });
            trees.job_completed(context, job);
        })?;
        let outcome = outcome?;
        if let Err(error) = burnex_lanes::live::writeback_live_files(self.cwd, &cwd, &live.iter().collect::<Vec<_>>(), &snapshot) {
            let detail = worded(&error);
            self.event(json!({ "kind": "job.errored", "job": job.id, "detail": detail }))?;
            return Ok(Outcome::failed(format!("живые файлы вернуть в исходное дерево не удалось: {detail}"), "spawn_failed"));
        }
        Ok(outcome)
    }

    /// Служебное действие прогона вне работ: отказ записывается событием и прогон не останавливает.
    pub(crate) fn bookkeep_run(&self, operation: &str, action: impl FnOnce() -> Result<()>) -> Result<()> {
        match action() {
            Ok(()) => Ok(()),
            Err(error) => self.event(json!({ "kind": "bookkeeping.failed", "operation": operation, "detail": format!("{error:#}") })),
        }
    }

    /// Служебное действие: его отказ записывается событием и работу не останавливает.
    pub(crate) fn bookkeep<T>(&self, job: &str, step: Option<&str>, operation: &str, action: impl FnOnce() -> Result<T>) -> Result<Option<T>> {
        match action() {
            Ok(value) => Ok(Some(value)),
            Err(error) => {
                let mut event = json!({ "kind": "bookkeeping.failed", "operation": operation, "job": job });
                if let Some(step) = step {
                    event["step"] = json!(step);
                }
                event["detail"] = json!(error.to_string());
                self.event(event)?;
                Ok(None)
            }
        }
    }

    /// Попытки работы: отказ повторяется с дерева, каким оно было до первого шага.
    fn run_attempts(&self, job: &Job, declared: &Job, job_dir: &std::path::Path, cwd: &std::path::Path, pass: Option<&Pass>, trail: &mut Trail) -> Result<Outcome> {
        let limit = job.attempts.max.0 as u32;
        let started = std::time::Instant::now();
        let cancel = if self.canceled() && self.graph.terminal.contains(&job.id) { &NEVER } else { self.cancel_flag() };
        let run = |attempt| JobRun { job, declared, job_dir: job_dir.to_path_buf(), cwd: cwd.to_path_buf(), iteration: None, previous_check: None, attempt, pass, started, cancel };
        let perform = |attempt, trail: &mut Trail| contained(|| self.run_iterations(run(attempt), trail)).or_else(|error| self.errored(&job.id, &error));
        if limit <= 1 {
            return perform(None, trail);
        }
        let finish = |outcome: Outcome, used: u32| {
            self.update_record(&job.id, |record| record["attempts"] = json!(used));
            Ok(outcome)
        };
        let mut last: Option<Outcome> = None;
        for attempt in 1..=limit {
            if let Some(previous) = last.take() {
                if self.exceeded(&run(None), None, None).is_some() {
                    let outcome = Outcome { status: "budget_exceeded", reason: Some(format!("попытки прекращены: бюджет работы {} исчерпан", job.id)), cause: Some("budget_exceeded"), ..Outcome::default() };
                    return finish(outcome, attempt - 1);
                }
                if !self.prepare_job_retry(job, job_dir, cwd, trail)? {
                    return finish(previous, attempt - 1);
                }
            }
            self.event(json!({ "kind": "job.attempt.started", "job": job.id, "attempt": attempt }))?;
            let outcome = perform(Some(attempt), trail)?;
            let mut event = json!({ "kind": "job.attempt.finished", "job": job.id, "attempt": attempt, "status": outcome.status });
            if let Some(reason) = &outcome.reason {
                event["reason"] = json!(reason);
            }
            self.event(event)?;
            let retryable = outcome.status == "failed" && !outcome.terminal && outcome.cause.is_some_and(|cause| RETRYABLE.contains(&cause));
            if !retryable || attempt == limit || run(None).canceled() {
                return finish(outcome, attempt);
            }
            last = Some(outcome);
        }
        unreachable!("цикл попыток возвращает исход на последней попытке")
    }

    /// Вернуть дерево и записи работы к началу перед новой попыткой. `false` — откатить не удалось, повтора не будет.
    fn prepare_job_retry(&self, job: &Job, job_dir: &std::path::Path, cwd: &std::path::Path, trail: &mut Trail) -> Result<bool> {
        let restored = self.bookkeep(&job.id, None, "откат дерева перед попыткой работы", || {
            let (Some(anchorer), Some(start)) = (&trail.anchorer, &trail.start) else { anyhow::bail!("якорь начала работы не снят") };
            let paths = anchorer.changed_paths(start, &anchorer.capture()?).map_err(anyhow::Error::msg)?;
            anchorer.restore_paths(start, &paths)?;
            Ok(start.id.clone())
        })?;
        let Some(anchor) = restored else { return Ok(false) };
        self.event(json!({ "kind": "tree.restored", "anchor": anchor, "path": cwd.to_string_lossy() }))?;
        atomic_write(&job_dir.join("outputs.env"), "")?;
        // Данные упавшей попытки до потребителей не доходят.
        drop(std::fs::remove_file(job_dir.join("data.json")));
        self.update_record(&job.id, |record| {
            if let Some(fields) = record.as_object_mut() {
                for key in ["data", "outputs", "iterations"] {
                    fields.shift_remove(key);
                }
            }
            record["steps"] = json!([]);
        });
        self.refresh("running")?;
        Ok(true)
    }

    /// Итерации цикла `until`; без цикла — один проход шагов.
    fn run_iterations(&self, mut run: JobRun, trail: &mut Trail) -> Result<Outcome> {
        let job = run.job;
        let Some(until) = &job.until else { return self.run_steps(&run, trail) };
        let limit = until.max_iterations.0 as u32;
        let mut previous: Option<Vec<Value>> = None;
        // Вызовы предиката `script` нумеруются сквозь итерации.
        let mut script_calls = 0;
        for iteration in 1..=limit {
            self.event(json!({ "kind": "iteration.started", "job": job.id, "iteration": iteration }))?;
            if iteration > 1 {
                self.state().usage.begin_iteration(&job.id);
            }
            run.iteration = Some(iteration);
            run.previous_check.clone_from(&previous);
            let outcome = self.run_steps(&run, trail)?;
            if outcome.status != "success" {
                let reason = outcome.reason.clone().unwrap_or_else(|| outcome.status.to_string());
                self.event(json!({ "kind": "iteration.finished", "job": job.id, "iteration": iteration, "passed": false, "reason": reason }))?;
                return Ok(outcome);
            }
            // Проверки цикла видят окружение работы, без шага.
            let (env, _) = self.step_env(&run, None, None, 1);
            let timeout = std::time::Duration::from_millis(self.config.defaults.step_timeout_ms.0 as u64);
            let check = Check { exit_code: Some(0), text: "", cwd: &run.cwd, env: &env, changed: None, dir: &run.job_dir, attempt: 1, timeout, calls: &mut script_calls, structured: None, cancel: run.cancel };
            let results = self.evaluate(&until.check, check)?;
            let passed = results.iter().all(|result| result["passed"] == true || result["hard"] == false);
            self.event(json!({ "kind": "iteration.finished", "job": job.id, "iteration": iteration, "passed": passed }))?;
            self.update_record(&job.id, |record| record["iterations"] = json!(iteration));
            if passed {
                return Ok(self.unpublished_outputs(job).unwrap_or(outcome));
            }
            if run.canceled() {
                return Ok(Outcome::canceled("прогон отменён"));
            }
            previous = Some(results);
            if self.exceeded(&run, None, None).is_some() {
                return Ok(Outcome { status: "budget_exceeded", reason: Some(format!("цикл прекращён: бюджет работы {} исчерпан", job.id)), cause: Some("budget_exceeded"), ..Outcome::default() });
            }
        }
        Ok(Outcome { last_check: previous, ..Outcome::failed(format!("предикаты until не прошли за {} итераций", js_number(until.max_iterations.0)), "until_not_met") })
    }

    /// Шаги работы по порядку; первый непрошедший останавливает работу.
    fn run_steps(&self, run: &JobRun, trail: &mut Trail) -> Result<Outcome> {
        let job = run.job;
        let start = self.bookkeep(&job.id, None, "снятие якоря", || trail.anchorer.as_ref().context("якорь не создан")?.capture())?;
        trail.last = start.clone().or(trail.last.take());
        if trail.start.is_none() {
            trail.start = start;
        }
        let mut steps: Vec<Value> = Vec::new();
        (trail.structured, trail.structured_from, trail.output_missing) = (None, None, false);
        for step in &job.steps {
            let done = self.run_step(run, step, &mut steps, trail)?;
            if let Some((from, value)) = &trail.structured
                && job.output.as_ref().is_some_and(|output| output.from.as_ref() == Some(from))
                && from == &step.common.id
            {
                trail.structured_from = Some(value.clone());
            }
            let detail = || format!("шаг {}: {}", step.common.id, done.reason.clone().unwrap_or_default());
            match done.status {
                "unstarted" => return Ok(Outcome::canceled("прогон отменён")),
                "violation" => return Ok(Outcome { status: "failed", reason: done.reason, terminal: true, ..Outcome::default() }),
                "failed" => return Ok(Outcome::failed(detail(), done.cause)),
                "budget_exceeded" => return Ok(Outcome { status: "budget_exceeded", reason: Some(detail()), cause: Some(done.cause), ..Outcome::default() }),
                // Шаг, отменённый посреди сна до сброса окна, причины не несёт — не несёт её и работа.
                "canceled" => return Ok(Outcome { reason: done.reason.as_ref().map(|_| detail()), ..Outcome::canceled("") }),
                // Шаг объявил пропуск: остальные шаги работы не исполняются.
                "skipped" => return Ok(Outcome::skipped(detail(), "declared")),
                _ => {}
            }
        }
        if job.until.is_none()
            && let Some(unpublished) = self.unpublished_outputs(job)
        {
            return Ok(unpublished);
        }
        if let (true, Some(output)) = (trail.output_missing, &job.output) {
            return Ok(Outcome { status: "failed", reason: Some(format!("выход шага {} не перенесён из исходного прогона: файла нет или он не разбирается", output.from.as_deref().unwrap_or_default())), ..Outcome::default() });
        }
        // Выход работы: результат названного шага либо последний структурированный выход.
        let published = job.output.as_ref().and_then(|_| trail.structured_from.clone().or_else(|| trail.structured.as_ref().map(|(_, value)| value.clone())));
        let Some(published) = published else { return Ok(Outcome::success()) };
        let path = self.run_dir.join("artifacts").join(format!("{}.json", job.id));
        atomic_write(&path, &document(&published))?;
        let path = path.to_string_lossy().into_owned();
        {
            let mut state = self.state();
            state.outputs.retain(|(owner, ..)| owner != &job.id);
            state.outputs.push((job.id.clone(), path.clone(), published.clone()));
        }
        self.update_record(&job.id, |record| record["output"] = json!(path));
        Ok(Outcome { output: Some(published), ..Outcome::success() })
    }

    /// Перенести данные работы из исходного прогона — только когда переносится хотя бы один её шаг:
    /// работа, исполняемая с начала, начинает с чистого листа. Переносятся ключи, объявленные сегодня.
    fn transfer_job_data(&self, job: &Job, job_dir: &std::path::Path) -> Result<()> {
        let Some(plan) = self.resume else { return Ok(()) };
        let target = job_dir.join("data.json");
        if target.exists() || !plan.steps.iter().any(|step| step.job == job.id && matches!(step.decision, crate::resume::Decision::Reuse(_))) {
            return Ok(());
        }
        let carried: serde_json::Map<String, Value> = std::fs::read_to_string(plan.source_dir.join("jobs").join(&job.id).join("data.json")).ok().and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default();
        let allowed: serde_json::Map<String, Value> = carried.into_iter().filter(|(key, value)| value.is_string() && job.data.contains(key)).collect();
        if allowed.is_empty() {
            return Ok(());
        }
        self.bookkeep(&job.id, None, "перенос данных работы", || atomic_write(&target, &document(&Value::Object(allowed))))?;
        Ok(())
    }

    /// Отказ работы, не опубликовавшей объявленный выход.
    fn unpublished_outputs(&self, job: &Job) -> Option<Outcome> {
        let state = self.state();
        // Действие шага записано, а не совершено: его выхода не могло появиться.
        if state.records.get(&job.id).and_then(|record| record["steps"].as_array()).into_iter().flatten().any(|step| step["reason"] == "shadow") {
            return None;
        }
        let published: HashSet<&String> = state.records.get(&job.id).and_then(|record| record["outputs"].as_object()).into_iter().flatten().map(|(key, _)| key).collect();
        let missing: Vec<&str> = job.outputs.iter().filter(|key| !published.contains(key)).map(String::as_str).collect();
        // Причины у отказа нет: недостача — свойство скриптов работы, а не сбой, и повтор её не исправит.
        (!missing.is_empty()).then(|| Outcome { status: "failed", reason: Some(format!("работа {} объявила выходы, но не опубликовала: {}", job.id, missing.join(", "))), ..Outcome::default() })
    }

    /// Записать шаги работы в её запись.
    pub(crate) fn record_steps(&self, job: &str, steps: &[Value]) -> Result<()> {
        let mut state = self.state();
        let record = state.records.get_mut(job).context("запись работы")?;
        record["steps"] = json!(steps);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_panic_inside_a_job_is_its_failure() {
        let outcome = super::contained::<()>(|| panic!("сломалось: {}", 1));
        assert_eq!(outcome.unwrap_err().to_string(), "внутренняя ошибка исполнителя: сломалось: 1");
        assert_eq!(super::contained(|| Ok(2)).unwrap(), 2);
    }
}
