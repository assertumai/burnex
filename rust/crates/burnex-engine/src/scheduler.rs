//! Планировщик работ: тот же порядок решений, что у `run/scheduler.ts`.
//!
//! Готовые работы берутся по порядку объявления, одновременно идёт не больше
//! `concurrency`; в общем именованном дереве — одна работа. Работы исполняются
//! в потоках, все решения и записи об исходе принимает поток планировщика.

use std::collections::{HashMap, HashSet};
use std::sync::mpsc;

use anyhow::{Result, anyhow};
use burnex_base::units::js_number;
use burnex_document::expr::{evaluate, parse_expression};
use burnex_document::graph::loop_members_in_order;
use burnex_document::model::{Job, Loop};
use indexmap::IndexMap;
use serde_json::{Map, Value, json};

use crate::Engine;
use crate::trees::shared_tree_of;

/// Чем кончилась работа.
#[derive(Debug, Clone, Default)]
pub(crate) struct Outcome {
    pub status: &'static str,
    pub reason: Option<String>,
    pub cause: Option<&'static str>,
    pub skip: Option<&'static str>,
    /// Проверки `until` последней итерации, если цикл работы не сошёлся.
    pub last_check: Option<Vec<Value>>,
    /// Отказ, который повтор работы не исправит.
    pub terminal: bool,
    /// Выход работы, опубликованный её `output`.
    pub output: Option<Value>,
}

impl Outcome {
    pub fn success() -> Self {
        Self { status: "success", ..Self::default() }
    }

    pub fn skipped(reason: impl Into<String>, skip: &'static str) -> Self {
        Self { status: "skipped", reason: Some(reason.into()), skip: Some(skip), ..Self::default() }
    }

    pub fn failed(reason: impl Into<String>, cause: &'static str) -> Self {
        Self { status: "failed", reason: Some(reason.into()), cause: Some(cause), ..Self::default() }
    }

    pub fn canceled(reason: impl Into<String>) -> Self {
        Self { status: "canceled", reason: Some(reason.into()), cause: Some("canceled"), ..Self::default() }
    }
}

pub(crate) fn is_failure(status: &str) -> bool {
    matches!(status, "failed" | "budget_exceeded" | "canceled")
}

/// Причина, по которой работу нечем исполнить: прогон останавливается и без `fail_fast`.
fn is_unrunnable(cause: Option<&str>) -> bool {
    matches!(cause, Some("backend_rate_limited" | "backend_unauthenticated"))
}

/// Проход цикла, в котором исполняется работа.
#[derive(Debug, Clone)]
pub(crate) struct Pass {
    pub loop_id: String,
    pub iteration: u32,
    pub max_iterations: f64,
}

/// Итог цикла по группе работ.
#[derive(Debug, Clone)]
pub(crate) struct LoopOutcome {
    pub id: String,
    pub iterations: u32,
    pub verdict: &'static str,
    pub status: &'static str,
    pub reason: Option<String>,
    pub cause: Option<&'static str>,
}

struct LoopState<'a> {
    def: &'a Loop,
    members: Vec<String>,
    iteration: u32,
    started: bool,
    finished: bool,
    pass_outcomes: IndexMap<String, Outcome>,
}

struct Scheduler<'e, 'a> {
    engine: &'e Engine<'a>,
    /// Исходы работ в порядке, в котором они состоялись.
    settled: IndexMap<String, Outcome>,
    claimed: HashSet<String>,
    stopping: bool,
    loops: Vec<LoopState<'a>>,
    /// Номер цикла, в который входит работа.
    loop_of: HashMap<String, usize>,
    loop_outcomes: IndexMap<String, LoopOutcome>,
}

/// Чем закрывается проход: цикл идёт дальше либо завершается.
struct Verdict {
    verdict: &'static str,
    status: &'static str,
    reason: Option<String>,
    cause: Option<&'static str>,
    /// Число проходов перенесённого цикла — из прошлого прогона, а не из этого.
    iterations: Option<u32>,
}

impl<'a> Scheduler<'_, 'a> {
    fn active_loop(&self, job: &str) -> Option<usize> {
        self.loop_of.get(job).copied().filter(|index| !self.loops[*index].finished)
    }

    fn settle_plain(&mut self, job: &str, outcome: Outcome) -> Result<()> {
        self.engine.job_settled(job, &outcome)?;
        if is_failure(outcome.status) && (self.engine.pipeline.fail_fast || is_unrunnable(outcome.cause)) {
            self.stopping = true;
        }
        self.settled.insert(job.to_string(), outcome);
        Ok(())
    }

    fn settle(&mut self, job: &str, outcome: Outcome) -> Result<()> {
        let Some(index) = self.active_loop(job) else { return self.settle_plain(job, outcome) };
        self.engine.job_settled(job, &outcome)?;
        let state = &mut self.loops[index];
        state.pass_outcomes.insert(job.to_string(), outcome);
        if state.members.iter().all(|member| state.pass_outcomes.contains_key(member)) {
            self.close_pass(index)?;
        }
        Ok(())
    }

    fn outcome_of(&self, job: &str) -> Option<&Outcome> {
        match self.active_loop(job) {
            Some(index) => self.loops[index].pass_outcomes.get(job),
            None => self.settled.get(job),
        }
    }

    fn dependencies(&self, job: &str) -> &[String] {
        self.engine.graph.dependencies.get(job).map_or(&[], Vec::as_slice)
    }

    fn is_ready(&self, job: &str) -> bool {
        let own = self.active_loop(job);
        self.dependencies(job).iter().all(|id| match own {
            Some(index) if self.loop_of.get(id) == Some(&index) => self.loops[index].pass_outcomes.contains_key(id),
            _ => self.settled.contains_key(id),
        })
    }

    fn job_entry(&self, id: &str, outcome: &Outcome) -> Value {
        let mut entry = json!({ "status": outcome.status });
        if let Some(output) = outcome.output.as_ref().filter(|_| outcome.status == "success") {
            entry["output"] = output.clone();
        }
        // Данные публикуются по ходу работы и переживают её отказ.
        if let Some(data) = self.engine.state().records.get(id).and_then(|record| record.get("data")).filter(|data| data.as_object().is_some_and(|data| !data.is_empty())) {
            entry["data"] = data.clone();
        }
        entry
    }

    fn condition_scope(&self, job: Option<&str>) -> Value {
        let mut jobs: Map<String, Value> = self.settled.iter().map(|(id, outcome)| (id.clone(), self.job_entry(id, outcome))).collect();
        if let Some(index) = job.and_then(|job| self.active_loop(job)) {
            jobs.extend(self.loops[index].pass_outcomes.iter().map(|(id, outcome)| (id.clone(), self.job_entry(id, outcome))));
        }
        json!({ "inputs": self.engine.pipeline.inputs, "jobs": jobs, "run": { "id": self.engine.run_id, "dir": self.engine.run_dir.to_string_lossy() }, "env": {} })
    }

    fn holds(source: &str, scope: &Value) -> Result<bool> {
        let expression = parse_expression(source, None).map_err(|fault| anyhow!(fault.message))?;
        Ok(evaluate(&expression, scope))
    }

    /// Пропустить ли работу, не начиная её.
    fn decide(&self, job: &Job) -> Result<Option<Outcome>> {
        let dependencies = self.dependencies(&job.id);
        let outcomes: Vec<&Outcome> = dependencies.iter().filter_map(|id| self.outcome_of(id)).collect();
        let failed = outcomes.iter().filter(|outcome| is_failure(outcome.status)).count();
        let skipped = outcomes.iter().filter(|outcome| outcome.status == "skipped").count();
        let own = self.loop_of.get(&job.id);
        // Отказ цикла целиком — тоже отказ зависимости, даже когда сам участник в последнем проходе прошёл.
        let failed_loops: HashSet<&str> = dependencies
            .iter()
            .filter_map(|id| self.loop_of.get(id).filter(|index| Some(*index) != own))
            .filter_map(|index| self.loop_outcomes.get(&self.loops[*index].def.id))
            .filter(|outcome| is_failure(outcome.status))
            .map(|outcome| outcome.id.as_str())
            .collect();
        let failures = failed + failed_loops.len();

        if job.on != "always" && !outcomes.is_empty() && skipped == outcomes.len() && failed_loops.is_empty() {
            return Ok(Some(Outcome::skipped("все зависимости пропущены", "condition")));
        }
        if job.on == "success" && failures > 0 {
            return Ok(Some(Outcome::skipped("on: success, зависимость завершилась отказом", "condition")));
        }
        if job.on == "failure" && failures == 0 {
            return Ok(Some(Outcome::skipped("on: failure, отказов не было", "condition")));
        }
        if let Some(condition) = &job.condition
            && !Self::holds(condition, &self.condition_scope(Some(&job.id)))?
        {
            return Ok(Some(Outcome::skipped(format!("if: {condition}"), "condition")));
        }
        Ok(None)
    }

    /// Нужен ли циклу ещё проход: по `while`, а без него — пока хоть один участник отказал.
    fn keeps_going(&self, index: usize) -> Result<bool> {
        let state = &self.loops[index];
        let Some(condition) = &state.def.condition else { return Ok(state.pass_outcomes.values().any(|outcome| outcome.status == "failed")) };
        let jobs: Map<String, Value> = state.pass_outcomes.iter().map(|(id, outcome)| (id.clone(), self.job_entry(id, outcome))).collect();
        Self::holds(condition, &json!({ "jobs": jobs, "loop": { "id": state.def.id, "iteration": state.iteration, "max_iterations": state.def.max_iterations } }))
    }

    /// `None` — цикл идёт на следующий проход.
    fn verdict_of(&self, index: usize) -> Result<Option<Verdict>> {
        let state = &self.loops[index];
        let outcomes: Vec<&Outcome> = state.pass_outcomes.values().collect();
        let verdict = |verdict, status, reason: Option<String>, cause| Ok(Some(Verdict { verdict, status, reason, cause, iterations: None }));
        if self.engine.canceled() || outcomes.iter().any(|outcome| outcome.status == "canceled") {
            return verdict("canceled", "canceled", Some("прогон отменён".to_string()), Some("canceled"));
        }
        if outcomes.iter().any(|outcome| outcome.status == "budget_exceeded") || self.engine.loop_exhausted(state.def) {
            return verdict("exhausted", "budget_exceeded", Some("исчерпан бюджет цикла или участника".to_string()), Some("budget_exceeded"));
        }
        if let Some(unrunnable) = outcomes.iter().find(|outcome| is_unrunnable(outcome.cause)) {
            return verdict("exhausted", "failed", unrunnable.reason.clone(), unrunnable.cause);
        }
        if let Some(iterations) = self.engine.reused_loop(&state.def.id) {
            return Ok(Some(Verdict { verdict: "done", status: "success", reason: Some("цикл переиспользован из прошлого прогона".to_string()), cause: None, iterations: Some(iterations) }));
        }
        if self.stopping && (outcomes.iter().any(|outcome| outcome.skip == Some("halted")) || self.keeps_going(index)?) {
            return verdict("exhausted", "failed", Some("прогон остановлен после отказа (fail_fast)".to_string()), None);
        }
        if !self.keeps_going(index)? {
            return verdict("done", "success", Some("условие продолжения ложно".to_string()), None);
        }
        if f64::from(state.iteration) < state.def.max_iterations.0 {
            return Ok(None);
        }
        let limit = js_number(state.def.max_iterations.0);
        verdict("exhausted", "failed", Some(format!("предел проходов исчерпан ({limit}), а условие продолжения всё ещё истинно")), Some("loop_exhausted"))
    }

    fn close_pass(&mut self, index: usize) -> Result<()> {
        let verdict = self.verdict_of(index)?;
        let engine = self.engine;
        let state = &mut self.loops[index];
        engine.pass_finished(&state.def.id, state.iteration, verdict.is_none())?;
        let Some(verdict) = verdict else {
            state.pass_outcomes.clear();
            state.iteration += 1;
            for member in &state.members {
                self.claimed.remove(member);
            }
            return engine.pass_started(state.def, state.iteration);
        };

        state.finished = true;
        let last = std::mem::take(&mut state.pass_outcomes);
        let outcome = LoopOutcome { id: state.def.id.clone(), iterations: verdict.iterations.unwrap_or(state.iteration), verdict: verdict.verdict, status: verdict.status, reason: verdict.reason, cause: verdict.cause };
        engine.loop_finished(&outcome)?;
        let fail_fast = engine.pipeline.fail_fast;
        let stops = |status: &str, cause: Option<&str>| is_failure(status) && (fail_fast || is_unrunnable(cause));
        if last.values().any(|item| stops(item.status, item.cause)) || stops(outcome.status, outcome.cause) {
            self.stopping = true;
        }
        self.settled.extend(last);
        self.loop_outcomes.insert(outcome.id.clone(), outcome);
        Ok(())
    }

    fn ensure_started(&mut self, index: usize) -> Result<()> {
        let state = &mut self.loops[index];
        if state.started {
            return Ok(());
        }
        state.started = true;
        self.engine.loop_started(state.def)?;
        self.engine.pass_started(state.def, 1)
    }

    fn run_phase(&mut self, jobs: &[&'a Job], main: bool) -> Result<()> {
        let engine = self.engine;
        let limit = (engine.pipeline.concurrency.0.min(engine.config.limits.concurrency.0).floor() as usize).max(1);
        let mut failure: Option<anyhow::Error> = None;
        std::thread::scope(|scope| -> Result<()> {
            let (sender, receiver) = mpsc::channel::<(&Job, Result<Outcome>)>();
            // Идущие работы и общее дерево, которое каждая занимает.
            let mut running: HashMap<&str, Option<&str>> = HashMap::new();
            loop {
                while running.len() < limit {
                    let free = |job: &Job| shared_tree_of(job).is_none_or(|tree| !running.values().any(|busy| *busy == Some(tree)));
                    let Some(job) = jobs.iter().copied().find(|job| !self.claimed.contains(&job.id) && self.is_ready(&job.id) && free(job)) else { break };
                    self.claimed.insert(job.id.clone());
                    let index = self.loop_of.get(&job.id).copied();
                    if let Some(index) = index {
                        self.ensure_started(index)?;
                    }
                    let pass = index.map(|index| &self.loops[index]).map(|state| Pass { loop_id: state.def.id.clone(), iteration: state.iteration, max_iterations: state.def.max_iterations.0 });

                    if engine.canceled() && main {
                        self.settle(&job.id, Outcome::canceled("прогон отменён"))?;
                        continue;
                    }
                    if let Some(decision) = self.decide(job)? {
                        self.settle(&job.id, decision)?;
                        continue;
                    }
                    if self.stopping && main && job.on == "success" {
                        self.settle(&job.id, Outcome::skipped("остановлено после отказа (fail_fast)", "halted"))?;
                        continue;
                    }

                    // Начало работы записывает планировщик: порядок записей следует порядку запуска.
                    engine.begin_job(job)?;
                    running.insert(&job.id, shared_tree_of(job));
                    let sender = sender.clone();
                    let jobs = self.condition_scope(Some(&job.id))["jobs"].take();
                    scope.spawn(move || drop(sender.send((job, engine.execute(job, pass.as_ref(), &jobs)))));
                }
                if running.is_empty() {
                    break;
                }
                let (job, outcome) = receiver.recv()?;
                running.remove(job.id.as_str());
                match outcome {
                    Ok(outcome) => self.settle(&job.id, outcome)?,
                    Err(error) => {
                        failure.get_or_insert(error);
                        self.stopping = true;
                    }
                }
            }
            Ok(())
        })?;
        if let Some(failure) = failure {
            return Err(failure);
        }

        for job in jobs {
            if self.settled.contains_key(&job.id) {
                continue;
            }
            if let Some(index) = self.active_loop(&job.id) {
                let state = &mut self.loops[index];
                state.finished = true;
                let last = std::mem::take(&mut state.pass_outcomes);
                self.settled.extend(last);
            }
            if !self.settled.contains_key(&job.id) {
                self.settle_plain(&job.id, Outcome::skipped("зависимости не разрешились", "halted"))?;
            }
        }
        Ok(())
    }
}

/// Итог прогона по исходам работ и циклов.
fn overall_status<'s>(statuses: impl Iterator<Item = &'s str> + Clone) -> &'static str {
    ["canceled", "budget_exceeded", "failed"].into_iter().find(|status| statuses.clone().any(|item| item == *status)).unwrap_or("success")
}

/// Провести все работы прогона; возвращает его итог.
pub(crate) fn schedule(engine: &Engine) -> Result<&'static str> {
    let pipeline = engine.pipeline;
    let phase = |ids: &[String]| -> Vec<&Job> { pipeline.jobs.iter().filter(|job| ids.contains(&job.id)).collect() };
    let (main, terminal) = (phase(&engine.graph.main), phase(&engine.graph.terminal));

    let mut scheduler = Scheduler { engine, settled: IndexMap::new(), claimed: HashSet::new(), stopping: false, loops: Vec::new(), loop_of: HashMap::new(), loop_outcomes: IndexMap::new() };
    for def in &pipeline.loops {
        let members: Vec<String> = loop_members_in_order(&engine.graph, &def.jobs).into_iter().filter(|id| engine.graph.main.contains(id) && !scheduler.loop_of.contains_key(id)).collect();
        if members.is_empty() {
            continue;
        }
        for member in &members {
            scheduler.loop_of.insert(member.clone(), scheduler.loops.len());
        }
        scheduler.loops.push(LoopState { def, members, iteration: 1, started: false, finished: false, pass_outcomes: IndexMap::new() });
    }

    scheduler.run_phase(&main, true)?;
    scheduler.run_phase(&terminal, false)?;
    let status = overall_status(scheduler.settled.values().map(|outcome| outcome.status).chain(scheduler.loop_outcomes.values().map(|outcome| outcome.status)));
    Ok(status)
}
