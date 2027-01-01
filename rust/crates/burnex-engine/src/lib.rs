//! Исполнитель прогона (этап Р3): планировщик работ, процессы шагов, проверки,
//! выходы работ, каталог прогона. Порядок событий и состав файлов те же, что у
//! `run/runner.ts` и `run/scheduler.ts`.
//!
//! Чего исполнитель не умеет, он называет до начала прогона (`unsupported`):
//! прогон не начинается наполовину.

mod agent;
mod anchor;
mod backend;
mod context;
mod decision;
mod discuss;
mod job;
mod judge;
mod late;
mod note;
mod panel;
mod prices;
mod process;
pub mod resume;
mod review;
mod scheduler;
mod secrets;
pub mod shadow;
pub use secrets::Refusal as SecretRefusal;
mod slots;
mod step;
mod trees;
mod usage;
mod wait;
mod workspace;

use std::collections::{HashMap, HashSet};
use std::fs;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use burnex_document::config::typed::Config;
use burnex_document::graph::{AllMarker, Graph, JobNode, Needs, build_graph, loop_entry_points, loop_exit};
use burnex_document::lock::{pipeline_lock_hash, serialize_lock};
use burnex_document::model::{Budget, ExpandedPipeline, Job, Loop, Pipeline, Predicate, StepBody};
use burnex_journal::clock::{self, iso, now_ms};
use burnex_journal::progress::render_line;
use burnex_journal::{Event, RunManifest, RunStatus, RunWriter, UsageReport, atomic_write, short_run_id};
use indexmap::IndexMap;
use serde::Deserialize;
use serde_json::{Map, Value, json};

use anchor::Kind;
use scheduler::LoopOutcome;
use trees::{Completed, RunTrees, TreeContext};

/// Что нужно прогону кроме раскрытого пайплайна.
pub struct RunOptions<'a> {
    pub expanded: &'a ExpandedPipeline,
    pub config: &'a Config,
    pub project_root: &'a Path,
    /// Каталог, из которого запущен прогон: рабочее дерево режима `cwd`.
    pub cwd: &'a Path,
    /// Корень поставки движка: пути его ресурсов входят в ключи шагов переносимой формой.
    pub engine_root: &'a str,
    /// План возобновления, если прогон продолжает прошлый.
    pub resume: Option<&'a resume::Plan>,
    /// Встроенные плагины бэкендов, подключённые конфигурацией: записи манифеста прогона.
    pub plugins: Vec<Value>,
    pub runs_root: &'a Path,
    /// Значение `BURNEX_BIN` для шагов: чем шаг зовёт движок.
    pub bin_path: &'a str,
    /// Окружение, от которого строится окружение шагов.
    pub base_env: Vec<(String, String)>,
    /// Лента хода: идентификатор прогона первыми строками и строка на печатаемое событие журнала.
    /// Команда `resume` и `run --quiet` печатают только итог.
    pub feed: bool,
    /// Куда печатать.
    pub progress: Box<dyn FnMut(&str) + Send + 'a>,
    /// Просьба отменить прогон: её поднимает обработчик SIGINT и SIGTERM.
    pub cancel: &'a AtomicBool,
    /// Значения объявленных переменных `env` пайплайна на этот прогон (`--env`).
    pub env_overrides: IndexMap<String, String>,
    /// Профиль или бэкенд агента на этот прогон (`--agent`): конфигурация уже разрешена с ним, здесь — запись манифеста.
    pub agent_override: Option<String>,
    /// Адрес `<пакет>:<имя>`, которым назвали пайплайн пакета.
    pub pipeline_address: Option<String>,
    /// Прогон насухо (`--shadow`): действия шагов с `external: true` записываются, а не совершаются.
    pub shadow: bool,
    /// Запись расписания, по которой начат прогон (`--scheduled`), — для манифеста.
    pub trigger: Option<Value>,
    /// Прогон записан и закончен: исход документом, для события пакетам.
    pub finished: Box<dyn Fn(&Value) + 'a>,
}

fn needs_all(job: &Job) -> bool {
    job.needs.as_str() == Some("all")
}

/// Граф работ пайплайна.
pub(crate) fn graph_of(pipeline: &Pipeline) -> Graph {
    let nodes: Vec<JobNode> = pipeline
        .jobs
        .iter()
        .map(|job| JobNode { id: job.id.clone(), needs: if needs_all(job) { Needs::All(AllMarker::All) } else { Needs::Jobs(job.needs.as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_string).collect()) } })
        .collect();
    build_graph(&nodes).0
}

/// Чего исполнитель ещё не умеет в этом пайплайне, если такое есть.
pub fn unsupported(expanded: &ExpandedPipeline, config: &Config) -> Option<String> {
    let pipeline = &expanded.pipeline;
    // Секреты и учётные данные ведёт провайдер `env-file`; прочих провайдеров (связку ключей, плагины) — движок.
    if let Some(what) = secrets::unsupported(pipeline, config) {
        return Some(what);
    }
    if let Some(what) = burnex_document::uses::foreign_schema(pipeline) {
        return Some(what);
    }
    // Ожидание сброса окна у участников шагов `review` и `discuss` исполнитель не ведёт.
    let limited = |budget: &Option<Budget>| budget.as_ref().is_some_and(|budget| budget.on_exceed == "wait");
    let agents = pipeline.jobs.iter().flat_map(|job| &job.steps).any(|step| matches!(step.body, StepBody::Agent { .. }));
    if agents && let Some(what) = uncollectable(&pipeline.context, false) {
        return Some(format!("{what} (контекст пайплайна)"));
    }
    for job in &pipeline.jobs {
        let at = |what: &str| Some(format!("{what} (работа {})", job.id));
        let agentic = job.steps.iter().any(|step| matches!(step.body, StepBody::Agent { .. }));
        if let Some(what) = uncollectable(&job.context, true).filter(|_| agentic) {
            return at(what);
        }
        let checks = job.until.iter().flat_map(|until| &until.check).map(|predicate| (predicate, format!("работа {}", job.id)));
        let expects = job.steps.iter().flat_map(|step| step.common.expect.iter().map(move |predicate| (predicate, format!("шаг {}/{}", job.id, step.common.id))));
        if let Some((predicate, place)) = checks.chain(expects).find(|(predicate, _)| !step::supported_predicate(predicate)) {
            return Some(format!("предикат {} ({place})", predicate_name(predicate)));
        }
        for step in &job.steps {
            let at = |what: &str| Some(format!("{what} (шаг {}/{})", job.id, step.common.id));
            // Судья — вызов агента: исполнитель зовёт его у бэкенда claude.
            for predicate in &step.common.expect {
                let Predicate::Judge { agent, .. } = predicate else { continue };
                let name = agent.as_deref().unwrap_or(&config.defaults.agent);
                let Some(backend) = config.backends.get(name).filter(|_| name == "claude") else { return at(&format!("судья на бэкенде {name}")) };
                if backend.permissions.as_ref().is_some_and(|permissions| permissions["enforce"] == "strict") {
                    return at(&format!("судья при строгих правах (enforce: strict) у бэкенда {name}"));
                }
            }
            match &step.body {
                StepBody::Run { .. } => {}
                StepBody::Agent { agent, output_schema_path, mcp, profile_context, permissions, effort, .. } => {
                    let Some(backend) = config.backends.get(agent).filter(|_| backend::known(agent)) else { return at(&format!("бэкенд {agent}")) };
                    // Права, изоляцию и тарифы прочих бэкендов движок проверяет и переводит сам.
                    if agent != "claude" {
                        if untranslated_permissions(agent, permissions.as_deref(), backend) {
                            return at(&format!("права (permissions) у бэкенда {agent}"));
                        }
                        if effort.is_some() && !backend::capabilities(agent, backend).effort {
                            return at(&format!("effort у бэкенда {agent}"));
                        }
                        if !backend.user_mcp {
                            return at(&format!("изоляция от MCP пользователя (user_mcp) у бэкенда {agent}"));
                        }
                        if backend.env.contains_key("BURNEX_CODEX_SERVICE_TIER") {
                            return at("тариф codex (BURNEX_CODEX_SERVICE_TIER)");
                        }
                    }
                    if output_schema_path.is_some() && matches!((backend::capabilities(agent, backend).schema, agent.as_str()), (None, _) | (Some("native"), "antigravity")) {
                        return at(&format!("output_schema у бэкенда {agent}"));
                    }
                    // Серверы шага переводят в свои флаги claude и codex; отказ бэкенда, не знающего MCP, печатает движок.
                    if mcp.as_ref().is_some_and(|servers| !servers.is_empty() && !(backend.mcp && matches!(agent.as_str(), "claude" | "codex"))) {
                        return at(&format!("серверы MCP шага агента у бэкенда {agent}"));
                    }
                    if let Some(what) = profile_context.as_deref().and_then(|entries| uncollectable(entries, false)) {
                        return at(what);
                    }
                    if let Some(what) = uncollectable(&step.common.context, true) {
                        return at(what);
                    }
                }
                StepBody::Plugin { name, fields } if name == "decision" => {
                    if let Some(what) = decision::unsupported(fields) {
                        return at(what);
                    }
                    if !step.common.expect.is_empty() || step.common.attempts.max.0 > 1.0 {
                        return at("проверки и повторы у шага decision");
                    }
                }
                StepBody::Script { .. } => {}
                // Участники шагов `review` и `discuss` — вызовы агентов: к ним те же требования.
                StepBody::Review { .. } | StepBody::Discuss { .. } => {
                    if let Some(what) = panel::unsupported(pipeline, job, step, config) {
                        return at(&what);
                    }
                    if let Some(what) = [(&pipeline.context, false), (&job.context, true), (&step.common.context, true)].into_iter().find_map(|(entries, late)| uncollectable(entries, late)) {
                        return at(what);
                    }
                    if limited(&pipeline.budget) || limited(&job.budget) || limited(&step.common.budget) {
                        return at("ожидание сброса окна лимитов (on_exceed: wait)");
                    }
                }
                other => return at(&format!("шаг вида {}", other.kind())),
            }
        }
    }
    None
}

/// Время с момента `since` за вычетом ожиданий решения: они могут перекрываться у параллельных работ.
pub(crate) fn active_ms(waits: &[(Instant, Instant)], since: Instant) -> u64 {
    let mut clipped: Vec<(Instant, Instant)> = waits.iter().map(|(start, end)| ((*start).max(since), *end)).filter(|(start, end)| end > start).collect();
    clipped.sort();
    let mut slept = Duration::ZERO;
    let mut merged: Option<(Instant, Instant)> = None;
    for (start, end) in clipped {
        match &mut merged {
            Some((_, merged_end)) if start <= *merged_end => *merged_end = (*merged_end).max(end),
            _ => {
                slept += merged.map_or(Duration::ZERO, |(start, end)| end - start);
                merged = Some((start, end));
            }
        }
    }
    slept += merged.map_or(Duration::ZERO, |(start, end)| end - start);
    since.elapsed().saturating_sub(slept).as_millis() as u64
}

/// Права, которые исполнитель не переводит бэкенду (не claude). Codex берёт из них режим песочницы,
/// а allow, deny и enforce принимает и не применяет — как движок; незнакомое имя режима движок отклоняет сам.
pub(crate) fn untranslated_permissions(agent: &str, declared: Option<&burnex_document::model::Permissions>, backend: &burnex_document::config::typed::BackendConfig) -> bool {
    let Some(policy) = backend::effective_permissions(declared, backend.permissions.as_ref()) else { return false };
    agent != "codex" || policy.mode.as_deref().is_some_and(|mode| !["read-only", "workspace-write", "danger-full-access"].contains(&mode))
}

/// Задействованный бэкенд, адаптера которого нет среди `adapters`: встроенный идёт всегда,
/// остальные даёт подключённый плагин. Прогон с таким бэкендом отказывает до первой работы.
pub fn missing_adapter(expanded: &ExpandedPipeline, config: &Config, adapters: &[String]) -> Option<String> {
    secrets::backends_in_use(&expanded.pipeline, &config.defaults.agent).into_iter().find(|name| !adapters.contains(name))
}

/// Объявлен ли в бюджете денежный потолок.
pub(crate) fn costly(budget: &Option<Budget>) -> bool {
    budget.as_ref().is_some_and(|budget| budget.cost_micro_usd.is_some())
}

impl Engine<'_> {
    /// Расход попытки окончателен: если под денежным потолком хоть одна попытка осталась без цены,
    /// прогон говорит об этом — один раз.
    pub(crate) fn check_cost_unreported(&self, run: &job::JobRun, step: &burnex_document::model::Step, attempt: u32) -> Result<()> {
        let declared = costly(&step.common.budget) || costly(&run.job.budget) || costly(&self.expanded.pipeline.budget);
        if self.state().usage.take_cost_unreported(declared) {
            self.event(json!({ "kind": "budget.cost_unreported", "job": run.job.id, "step": step.common.id, "attempt": attempt }))?;
        }
        Ok(())
    }
}

/// Путь без отложенных подстановок `${…}`: к сборке контекста работы и шага они уже раскрыты.
fn without_late(path: &str) -> String {
    let mut out = String::new();
    let mut rest = path;
    while let Some(start) = rest.find("${") {
        out.push_str(&rest[..start]);
        rest = rest[start..].find('}').map_or("", |end| &rest[start + end + 1..]);
    }
    out + rest
}

/// Запись контекста, которую исполнитель не собирает: знание и шаблон путей со скобками
/// (перечисление `{a,b}` и класс `[…]`). `late` — уровень работы или шага, где подстановки раскрываются до сборки.
fn uncollectable(entries: &[burnex_document::model::ContextEntry], late: bool) -> Option<&'static str> {
    use burnex_document::model::ContextEntry;
    entries.iter().find_map(|entry| match entry {
        ContextEntry::Text { .. } => None,
        ContextEntry::Path { path, .. } if Some(if late { without_late(path) } else { path.clone() }).is_some_and(|path| context::is_pattern(&path) && path.contains(['[', '{'])) => Some("шаблон контекста со скобками"),
        ContextEntry::Path { .. } => None,
        ContextEntry::Knowledge { .. } | ContextEntry::ItemRefs { .. } => None,
    })
}

fn predicate_name(predicate: &Predicate) -> String {
    serde_json::to_value(predicate).ok().and_then(|value| value.get("kind").and_then(Value::as_str).map(str::to_string)).unwrap_or_default()
}

pub(crate) fn make_dir(dir: &Path) -> Result<()> {
    fs::DirBuilder::new().recursive(true).mode(0o700).create(dir).with_context(|| format!("не создан каталог {}", dir.display()))
}

pub(crate) fn document(value: &Value) -> String {
    format!("{}\n", serde_json::to_string_pretty(value).unwrap_or_default())
}

/// Рабочее дерево пайплайна, как оно записывается в `run.json` и `status.json`.
fn workspace_record(pipeline: &Pipeline) -> Value {
    let workspace = &pipeline.workspace;
    let mut record = json!({ "mode": workspace.mode });
    if let Some(path) = &workspace.path {
        record["path"] = json!(path);
    }
    if let Some(scope) = &workspace.scope {
        record["scope"] = json!(scope);
    }
    if let Some(trees) = &workspace.trees {
        record["trees"] = json!(trees);
    }
    record
}

/// Цикл по группе работ в ходе прогона.
#[derive(Default)]
struct LoopRuntime {
    /// Проходов начато.
    iterations: u32,
    outcome: Option<LoopOutcome>,
    /// Когда цикл начался: от этого момента идёт его бюджет времени.
    started: Option<Instant>,
    /// Каталоги и якоря участников прошлого прохода: из них берётся дерево точки входа.
    previous: IndexMap<String, Completed>,
    /// В цикле исполнялся хотя бы один шаг: перенесённым целиком он уже не считается.
    executed: bool,
}

/// Изменяемое состояние прогона: журнал и записи о работах. Доступ — под замком.
pub(crate) struct State<'a> {
    writer: RunWriter,
    /// Записи работ в порядке объявления: содержимое `status.json`.
    pub records: IndexMap<String, Value>,
    loops: IndexMap<String, LoopRuntime>,
    pub reported_denials: HashSet<String>,
    /// Диалоги, уже получившие контекст пайплайна и работы.
    pub context_sent: HashSet<String>,
    /// Выходы завершившихся работ: работа, путь артефакта, значение.
    pub outputs: Vec<(String, String, Value)>,
    /// Решения, которых прогон сейчас ждёт.
    pub awaiting: Vec<Value>,
    /// Решения, перенесённые из исходного прогона: «работа/шаг» → запись решения и прогон, которому она писалась.
    pub(crate) carried_decisions: HashMap<String, decision::Carried>,
    /// Отрезки ожидания решения и сна до сброса окна лимита: в бюджет времени они не входят.
    pub waits: Vec<(Instant, Instant)>,
    /// Отрезки сна до сброса окна лимита: их объединение ограничено пределом `defaults.max_wait`.
    pub window_waits: Vec<(Instant, Instant)>,
    /// Моменты, до которых прогон сейчас спит в ожидании окна.
    pub wake: Vec<String>,
    /// Заметка о провале прошлого прогона, ещё не отданная шагу агента.
    pub failure_note: Option<String>,
    /// Маскировщик значений секретов: событие уходит в журнал без них.
    masker: secrets::Masker,
    /// Переменные секретов, о вычёркивании которых уже сказано: переменная и адрес шага.
    pub reported_withheld: HashSet<String>,
    /// Сессии агентов прогона.
    pub(crate) sessions: agent::Sessions,
    /// Расход попыток шагов.
    pub(crate) usage: usage::UsageBook,
    /// Первое превышение потолка, остановившее шаг или прогон.
    pub(crate) exceeded: Option<Value>,
    progress: Box<dyn FnMut(&str) + Send + 'a>,
    /// Начало прогона.
    started: Instant,
    /// Лента хода, если она печатается.
    feed: Option<Feed>,
}

/// Что лента хода помнит между событиями.
#[derive(Default)]
struct Feed {
    /// Момент `run.started`, миллисекунды эпохи: от него считается время строки.
    started_ms: f64,
    loop_limits: HashMap<String, f64>,
}

pub(crate) struct Engine<'a> {
    pub pipeline: &'a Pipeline,
    /// Раскрытый пайплайн целиком: происхождения выбора агентов участников.
    pub expanded: &'a ExpandedPipeline,
    pub config: &'a Config,
    pub project_root: &'a Path,
    pub bin_path: &'a str,
    pub base_env: Vec<(String, String)>,
    /// Переопределения верхнеуровневого `env` на этот прогон: ложатся поверх него буквально,
    /// замок и ключи шагов остаются прежними.
    pub env_overrides: IndexMap<String, String>,
    pub shadow: bool,
    cancel: &'a AtomicBool,
    pub graph: Graph,
    started: Instant,
    pub run_id: String,
    pub run_dir: PathBuf,
    pub lock_hash: String,
    /// Каталог, из которого запущен прогон.
    pub cwd: &'a Path,
    pub engine_root: &'a str,
    pub(crate) prices: prices::Prices,
    /// Разрешённые секреты и учётные данные бэкендов.
    pub(crate) vault: secrets::Vault,
    pub resume: Option<&'a resume::Plan>,
    pub anchor_kind: Kind,
    /// Коммиты на момент запуска: `.` у проекта и относительный путь у каждого вложенного репозитория.
    source_commits: IndexMap<String, String>,
    state: Mutex<State<'a>>,
    trees: Mutex<RunTrees>,
    pub(crate) slots: slots::Slots,
}

impl<'a> Engine<'a> {
    pub fn state(&self) -> MutexGuard<'_, State<'a>> {
        self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Деревья прогона под замком; накопленные ими события уходят в журнал при освобождении.
    pub fn with_trees<T>(&self, action: impl FnOnce(&mut RunTrees, &TreeContext) -> T) -> Result<T> {
        let context = TreeContext { pipeline: self.pipeline, graph: &self.graph, cwd: self.cwd, run_dir: &self.run_dir, anchor_kind: self.anchor_kind, nested: self.nested(), source_commits: &self.source_commits, resume: self.resume };
        let (result, events) = {
            let mut trees = self.trees.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let result = action(&mut trees, &context);
            (result, std::mem::take(&mut trees.events))
        };
        for event in events {
            self.event(event)?;
        }
        Ok(result)
    }

    /// Объявленный состав вложенных репозиториев (`project.nested_repos`).
    pub fn nested(&self) -> &'a [String] {
        self.config.project.nested_repos.as_deref().unwrap_or(&[])
    }

    pub fn canceled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    pub fn cancel_flag(&self) -> &AtomicBool {
        self.cancel
    }

    pub fn job(&self, id: &str) -> Option<&'a Job> {
        self.pipeline.jobs.iter().find(|job| job.id == id)
    }

    pub fn job_dir(&self, job: &str) -> PathBuf {
        self.run_dir.join("jobs").join(job)
    }

    pub fn event(&self, fields: Value) -> Result<()> {
        self.state().event(fields)
    }

    /// Источник знания по дереву работы, если практика памяти объявлена.
    pub(crate) fn knowledge_source(&self, root: &Path) -> Result<Option<Box<dyn burnex_knowledge::KnowledgeSource>>> {
        burnex_knowledge::create_knowledge_source(&self.pipeline.knowledge, &root.to_string_lossy(), self.config.project.spec.dir.as_deref(), None).map_err(|fault| anyhow::anyhow!("{}", fault.message))
    }

    /// Записать файл каталога работы или шага: значения секретов маскируются.
    /// Данные (`input.json`, `output.json`) и патч пишутся как есть: правка исказила бы то, что читают скрипты и дерево.
    pub(crate) fn write(&self, path: &Path, content: &str) -> Result<()> {
        let plain = !self.vault.masker.active() || path.file_name().is_some_and(|name| ["input.json", "output.json", "diff.patch"].iter().any(|kept| name == *kept));
        if plain { atomic_write(path, content) } else { atomic_write(path, &self.vault.masker.mask(content)) }
    }

    /// Маскировщик для вывода процессов.
    pub(crate) fn masker(&self) -> Option<&secrets::Masker> {
        Some(&self.vault.masker).filter(|masker| masker.active())
    }

    /// Изменить запись работы.
    pub fn update_record(&self, job: &str, change: impl FnOnce(&mut Value)) {
        if let Some(record) = self.state().records.get_mut(job) {
            change(record);
        }
    }

    /// Дерево, которым точка входа цикла начинает новый проход: каталог последней работы прошлого прохода.
    pub(crate) fn loop_reseed(&self, job: &Job, pass: &scheduler::Pass) -> Option<(String, PathBuf)> {
        let def = self.pipeline.loops.iter().find(|def| def.id == pass.loop_id)?;
        if job.workspace.mode == "cwd" || !loop_entry_points(&self.graph, &def.jobs).contains(&job.id) {
            return None;
        }
        let state = self.state();
        let previous = &state.loops.get(&def.id)?.previous;
        let exit = loop_exit(&self.graph, &def.jobs, |id| previous.contains_key(id))?;
        let dir = previous.get(&exit)?.dir.clone();
        Some((exit, dir))
    }

    /// С какой работы возобновлять прогон, остановленный на этой: цикл возобновляется с точки входа.
    fn resume_target(&self, job: &str) -> String {
        let entry = self.pipeline.loops.iter().find(|item| item.jobs.iter().any(|member| member == job)).and_then(|item| loop_entry_points(&self.graph, &item.jobs).into_iter().next());
        entry.unwrap_or_else(|| job.to_string())
    }

    fn loop_record(def: &Loop, runtime: &LoopRuntime) -> Value {
        let outcome = runtime.outcome.as_ref();
        let mut record = json!({ "id": def.id, "jobs": def.jobs, "iterations": outcome.map_or(runtime.iterations, |outcome| outcome.iterations), "max_iterations": def.max_iterations });
        if let Some(outcome) = outcome {
            record["verdict"] = json!(outcome.verdict);
        }
        record["status"] = json!(outcome.map_or(if runtime.iterations == 0 { "pending" } else { "running" }, |outcome| outcome.status));
        if let Some(reason) = outcome.and_then(|outcome| outcome.reason.as_ref()) {
            record["reason"] = json!(reason);
        }
        if let Some(cause) = outcome.and_then(|outcome| outcome.cause) {
            record["cause"] = json!(cause);
        }
        record
    }

    fn status_document(&self, state: &State, status: &str) -> Value {
        let pipeline = self.pipeline;
        let blocking = |status: Option<&str>| matches!(status, Some("failed" | "budget_exceeded"));
        let used = state.usage.budget(active_ms(&state.waits, self.started));
        let mut budget = json!({ "tokens_used": used["tokens_used"] });
        if let Some(tokens) = pipeline.budget.as_ref().and_then(|limits| limits.tokens) {
            budget["tokens_limit"] = json!(tokens);
        }
        budget["cost_used_usd"] = used["cost_used_usd"].clone();
        if let Some(cost) = pipeline.budget.as_ref().and_then(|limits| limits.cost_micro_usd) {
            budget["cost_limit_usd"] = json!(burnex_base::units::Num(cost.0 / 1_000_000.0));
        }
        for key in ["cost_unreported_attempts", "cost_source", "cost_catalog_as_of", "wallclock_ms"] {
            if let Some(value) = used.get(key) {
                budget[key] = value.clone();
            }
        }
        if let Some(limit) = pipeline.budget.as_ref().and_then(|limits| limits.wallclock_ms) {
            budget["wallclock_limit_ms"] = json!(limit);
        }
        if let Some(exceeded) = &state.exceeded {
            budget["exceeded"] = exceeded.clone();
        }
        let mut document = json!({
            "run_id": self.run_id,
            "pipeline": pipeline.name,
            "lock_hash": self.lock_hash,
            "status": status,
            "workspace": workspace_record(pipeline),
            "resumed_from": self.resume.map(|plan| &plan.source_run_id),
            "inputs": pipeline.inputs,
            "jobs": state.records.values().collect::<Vec<_>>(),
        });
        if self.resume.is_none() {
            document.as_object_mut().map(|fields| fields.shift_remove("resumed_from"));
        }
        if !pipeline.loops.is_empty() {
            document["loops"] = pipeline.loops.iter().filter_map(|def| state.loops.get(&def.id).map(|runtime| Self::loop_record(def, runtime))).collect();
        }
        document["budget"] = budget;
        // Прогон возобновляют с работы, на которой он остановился, а остановленный цикл — с его точки входа.
        let blocked = state.records.values().find(|record| blocking(record["status"].as_str())).and_then(|record| record["id"].as_str().map(str::to_string)).or_else(|| {
            let stuck = pipeline.loops.iter().find(|def| blocking(state.loops.get(&def.id).and_then(|runtime| runtime.outcome.as_ref()).map(|outcome| outcome.status)))?;
            Some(self.resume_target(stuck.jobs.first()?))
        });
        if let Some(blocked) = blocked {
            document["resume"] = json!({ "command": format!("burnex resume {} --from {}", short_run_id(&self.run_id), self.resume_target(&blocked)), "blocked_by": blocked });
        }
        if let Some(earliest) = state.wake.iter().min() {
            document["wake_at"] = json!(earliest);
        }
        if !state.awaiting.is_empty() {
            document["awaiting"] = json!(state.awaiting);
        }
        document["updated_at"] = json!(iso(now_ms()));
        document
    }

    /// Переписать `status.json` по текущим записям.
    pub fn refresh(&self, status: &str) -> Result<()> {
        let state = self.state();
        let mut document = self.status_document(&state, status);
        self.vault.masker.mask_reasons(&mut document);
        let document: RunStatus = serde_json::from_value(document).context("status.json не подходит под схему журнала")?;
        // Сводка — раньше состояния: витрина замечает прогон по `status.json`, и лежащая рядом сводка
        // не должна быть старше. Без неё расход убитого прогона пропал бы из учёта.
        let mut report = state.usage.report(&self.run_id, active_ms(&state.waits, self.started));
        if status == "running" {
            report["partial"] = json!(true);
        }
        let report: UsageReport = serde_json::from_value(report).context("usage.json не подходит под схему журнала")?;
        state.writer.write_usage(&report)?;
        state.writer.write_status(&document)
    }

    // Что планировщик сообщает о циклах.

    pub(crate) fn loop_started(&self, def: &Loop) -> Result<()> {
        self.state().loops.entry(def.id.clone()).or_default().started = Some(Instant::now());
        self.event(json!({ "kind": "loop.started", "loop": def.id, "jobs": def.jobs, "max_iterations": def.max_iterations }))
    }

    pub(crate) fn pass_started(&self, def: &Loop, iteration: u32) -> Result<()> {
        self.state().loops.entry(def.id.clone()).or_default().iterations = iteration;
        if iteration > 1 {
            self.reset_loop_members(def)?;
        }
        self.event(json!({ "kind": "loop.pass.started", "loop": def.id, "iteration": iteration }))?;
        self.refresh("running")
    }

    pub(crate) fn pass_finished(&self, id: &str, iteration: u32, goes_on: bool) -> Result<()> {
        self.event(json!({ "kind": "loop.pass.finished", "loop": id, "iteration": iteration, "continue": goes_on }))?;
        self.refresh("running")
    }

    /// Число проходов цикла, перенесённого из прошлого прогона целиком.
    pub(crate) fn reused_loop(&self, id: &str) -> Option<u32> {
        let iterations = *self.resume?.reused_loops.get(id)?;
        (!self.state().loops.get(id).is_some_and(|state| state.executed)).then_some(iterations)
    }

    pub(crate) fn loop_finished(&self, outcome: &LoopOutcome) -> Result<()> {
        self.state().loops.entry(outcome.id.clone()).or_default().outcome = Some(outcome.clone());
        let mut event = json!({ "kind": "loop.finished", "loop": outcome.id, "iterations": outcome.iterations, "verdict": outcome.verdict, "status": outcome.status });
        if let Some(reason) = &outcome.reason {
            event["reason"] = json!(reason);
        }
        self.event(event)?;
        self.refresh("running")
    }

    /// Перед новым проходом участники цикла начинают с чистого листа: выходы и записи прошлого прохода снимаются.
    fn reset_loop_members(&self, def: &Loop) -> Result<()> {
        let members: Vec<&String> = def.jobs.iter().filter(|id| self.job(id).is_some()).collect();
        let previous = self.with_trees(|trees, _| members.iter().filter_map(|id| trees.completed.shift_remove(*id).map(|done| ((*id).clone(), done))).collect())?;
        self.state().loops.entry(def.id.clone()).or_default().previous = previous;
        for id in members {
            drop(fs::remove_file(self.job_dir(id).join("data.json")));
            let outputs = self.job_dir(id).join("outputs.env");
            if outputs.exists() {
                atomic_write(&outputs, "")?;
            }
            self.update_record(id, |record| {
                if let Some(fields) = record.as_object_mut() {
                    for key in ["data", "outputs", "iterations", "output", "reason", "cause", "skip", "last_check", "finished_at", "attempts"] {
                        fields.shift_remove(key);
                    }
                }
                record["steps"] = json!([]);
            });
        }
        Ok(())
    }
}

impl State<'_> {
    fn event(&mut self, mut fields: Value) -> Result<()> {
        let (ts, seq) = self.writer.stamp();
        let mut stamped = Map::from_iter([("ts".to_string(), json!(ts)), ("seq".to_string(), json!(seq))]);
        stamped.append(fields.as_object_mut().context("событие — объект")?);
        let masked = self.masker.mask_value(Value::Object(stamped));
        let event = Event::deserialize(&masked).context("событие не подходит под схему журнала")?;
        self.writer.event(&event)?;
        self.tell(&masked);
        Ok(())
    }

    /// Строка ленты для события, уже лёгшего в журнал.
    fn tell(&mut self, event: &Value) {
        let Some(feed) = &mut self.feed else { return };
        let at = event["ts"].as_str().and_then(clock::parse_iso).map_or(feed.started_ms, |ms| ms as f64);
        match event["kind"].as_str() {
            Some("run.started") => feed.started_ms = at,
            Some("loop.started") => {
                feed.loop_limits.insert(event["loop"].as_str().unwrap_or_default().to_string(), event["max_iterations"].as_f64().unwrap_or_default());
            }
            _ => {}
        }
        let usage = self.usage.snapshot(active_ms(&self.waits, self.started) as f64);
        if let Some(line) = render_line(event, &usage, at - feed.started_ms, &feed.loop_limits) {
            (self.progress)(&line);
        }
    }
}

/// Провести прогон. Возвращает код выхода команды `run`.
pub fn run_pipeline(options: RunOptions) -> Result<i32> {
    let expanded = options.expanded;
    let pipeline = &expanded.pipeline;
    if let Some(what) = unsupported(expanded, options.config) {
        bail!("исполнитель на Rust пока не умеет: {what}. Запустите прогон без BURNEX_EXECUTOR=rust");
    }
    let graph = graph_of(pipeline);
    let nested = options.config.project.nested_repos.as_deref().unwrap_or(&[]);
    let anchor_kind = Kind::detect(options.cwd, nested);
    if anchor_kind != Kind::Git && pipeline.jobs.iter().any(|job| job.workspace.mode == "worktree") && !anchor::is_git_worktree(options.cwd) {
        return Err(workspace::preflight("Режим worktree требует репозитория git. Вне репозитория доступен режим copy — он работает с незакоммиченными изменениями и без git".to_string(), "workspace.mode", &pipeline.file).into());
    }
    workspace::check_nested(pipeline, options.cwd, nested)?;
    // Репозиторий без первого коммита записи не даёт.
    let source_commits: IndexMap<String, String> = match anchor_kind {
        Kind::Manifest => IndexMap::new(),
        Kind::Git | Kind::Composite => std::iter::once(".").chain(nested.iter().map(String::as_str)).filter_map(|relative| Some((relative.to_string(), anchor::git_in(&options.cwd.join(relative), &["rev-parse", "--verify", "HEAD"], &[]).ok()?.trim().to_string()))).collect(),
    };
    // Секреты разрешаются до каталога прогона: прогон без секрета не начинается и следа не оставляет.
    let vault = secrets::resolve(pipeline, options.config, options.project_root)?;
    let writer = RunWriter::create(options.runs_root, options.project_root)?;
    let run_dir = writer.paths.dir.clone();
    let run_id = run_dir.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let lock_hash = pipeline_lock_hash(pipeline);
    atomic_write(&run_dir.join("pipeline.lock.yml"), &serialize_lock(pipeline))?;
    let mut manifest = json!({
        "run_id": run_id,
        "pipeline": pipeline.name,
        "pipeline_file": pipeline.file,
        "lock_hash": lock_hash,
        "project_root": options.project_root.to_string_lossy(),
        "workspace": workspace_record(pipeline),
        "anchor_kind": anchor_kind.name(),
        "plugins": options.plugins,
        "inputs": pipeline.inputs,
        "git": {},
        "backends": options.config.backends.iter().map(|(name, backend)| (name.clone(), json!({ "command": backend.command }))).collect::<Map<String, Value>>(),
        "started_at": iso(now_ms()),
        "pid": std::process::id(),
    });
    if let Some(declared) = &options.config.project.nested_repos {
        manifest["nested_repos"] = json!(declared);
    }
    if !source_commits.is_empty() {
        manifest["source_commits"] = json!(source_commits);
    }
    if let Some(plan) = options.resume {
        manifest["resumed_from"] = json!(plan.source_run_id);
    }
    if !options.env_overrides.is_empty() {
        manifest["env_overrides"] = json!(options.env_overrides);
    }
    if let Some(agent) = &options.agent_override {
        manifest["agent_override"] = json!(agent);
    }
    if let Some(address) = &options.pipeline_address {
        manifest["pipeline_address"] = json!(address);
    }
    if options.shadow {
        manifest["mode"] = json!("shadow");
    }
    if let Some(trigger) = &options.trigger {
        manifest["trigger"] = trigger.clone();
    }
    let typed: RunManifest = serde_json::from_value(manifest.clone()).context("run.json не подходит под схему журнала")?;
    writer.write_manifest(&typed)?;

    let records = pipeline.jobs.iter().map(|job| (job.id.clone(), if let Some(lane) = &job.lane { json!({ "id": job.id, "status": "pending", "lane": lane, "steps": [] }) } else { json!({ "id": job.id, "status": "pending", "steps": [] }) })).collect();
    let loops = pipeline.loops.iter().map(|def| (def.id.clone(), LoopRuntime::default())).collect();
    let short = short_run_id(&run_id).to_string();
    let journal = run_dir.to_string_lossy().into_owned();
    let mut progress = options.progress;
    if options.feed {
        progress(&format!("прогон {short}"));
        progress(&format!("журнал: {journal}"));
    }
    let started = Instant::now();
    let prices = prices::Prices::load(options.engine_root)?;
    let catalog_as_of = prices.as_of.clone();
    let masker = vault.masker.clone();
    let engine = Engine {
        pipeline,
        expanded,
        config: options.config,
        project_root: options.project_root,
        bin_path: options.bin_path,
        base_env: options.base_env,
        cancel: options.cancel,
        graph,
        started,
        run_id: run_id.clone(),
        run_dir,
        lock_hash,
        cwd: options.cwd,
        engine_root: options.engine_root,
        env_overrides: options.env_overrides,
        shadow: options.shadow,
        prices,
        vault,
        resume: options.resume,
        anchor_kind,
        source_commits,
        state: Mutex::new(State { carried_decisions: HashMap::new(), writer, records, loops, masker, reported_withheld: HashSet::new(), reported_denials: HashSet::new(), context_sent: HashSet::new(), outputs: Vec::new(), awaiting: Vec::new(), window_waits: Vec::new(), wake: Vec::new(), waits: Vec::new(), failure_note: options.resume.and_then(|plan| plan.failure_note.clone()), sessions: agent::Sessions::default(), usage: usage::UsageBook::new(catalog_as_of), exceeded: None, progress, started, feed: options.feed.then(Feed::default) }),
        trees: Mutex::new(RunTrees::default()),
        slots: slots::Slots::default(),
    };
    engine.event(json!({ "kind": "run.started", "pipeline": pipeline.name, "run_id": run_id }))?;
    // Бэкенд без сессий ведёт общий диалог работы как отдельные вызовы: об этом сказано один раз.
    let mut degraded: Vec<&str> = Vec::new();
    for job in pipeline.jobs.iter().filter(|job| job.session == "shared") {
        for step in &job.steps {
            let agents: Vec<&str> = match &step.body {
                StepBody::Agent { agent, .. } => vec![agent],
                _ => panel::members(step).into_iter().map(|(_, who)| who.agent.as_str()).collect(),
            };
            for agent in agents {
                let sessions = options.config.backends.get(agent).is_some_and(|config| backend::capabilities(agent, config).sessions);
                if !sessions && !degraded.contains(&agent) {
                    degraded.push(agent);
                    engine.event(json!({ "kind": "backend.degraded", "backend": agent, "capability": "sessions", "detail": "session: shared исполняется как per_step" }))?;
                }
            }
        }
    }
    // Прогноз до первой траты: какие вызовы модели денежный потолок не увидит —
    // бэкенд цены не сообщает, а модель не названа либо каталог её не знает.
    if costly(&pipeline.budget) || pipeline.jobs.iter().any(|job| costly(&job.budget) || job.steps.iter().any(|step| costly(&step.common.budget))) {
        let mut told: Vec<(String, String, bool, String, Option<String>)> = Vec::new();
        let mut warn = |job: &Job, step: &burnex_document::model::Step, backend: &str, model: Option<&str>, judge: bool| -> Result<()> {
            let key = (job.id.clone(), step.common.id.clone(), judge, backend.to_string(), model.map(str::to_string));
            if backend == "claude" || model.is_some_and(|model| engine.prices.find(backend, model).is_some()) || told.contains(&key) {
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
            engine.event(event)
        };
        for job in &pipeline.jobs {
            for step in &job.steps {
                match &step.body {
                    StepBody::Agent { agent, model, .. } => {
                        for attempt in 1..=step.common.attempts.max.0 as u32 {
                            warn(job, step, agent, agent::plan_attempt(attempt, &step.common.attempts).1.or(model.as_deref()), false)?;
                        }
                    }
                    _ => {
                        for (_, who) in panel::members(step) {
                            warn(job, step, &who.agent, who.model.as_deref(), false)?;
                        }
                    }
                }
            }
        }
        for job in &pipeline.jobs {
            for step in &job.steps {
                for predicate in &step.common.expect {
                    if let Predicate::Judge { agent, model, .. } = predicate {
                        warn(job, step, agent.as_deref().unwrap_or(&options.config.defaults.agent), model.as_deref(), true)?;
                    }
                }
            }
        }
    }
    engine.refresh("running")?;
    engine.with_trees(|trees, context| trees.open_default(context))?;
    // Дерево возвращается к состоянию последнего перенесённого шага: только пути, которые произвели перенесённые шаги.
    if let Some((anchor, paths)) = options.resume.and_then(|plan| plan.restore.as_ref()) {
        engine.bookkeep_run("восстановление дерева по якорю", || {
            anchor::Anchorer::of(options.cwd, &engine.run_dir.join("anchors"), anchor_kind, "resume", options.cwd, nested)?.restore_paths(anchor, paths)?;
            engine.event(json!({ "kind": "tree.restored", "anchor": anchor.id, "path": options.cwd.to_string_lossy() }))
        })?;
    }
    // Каталог прогона — ещё и место, куда шаги кладут своё (`${run.dir}`): всё, чего нет в раскладке журнала,
    // переносится из исходного прогона, иначе шаг ниже перенесённого не нашёл бы файла, который тот оставил.
    if let Some(plan) = options.resume.filter(|plan| plan.steps.iter().any(|step| matches!(step.decision, resume::Decision::Reuse(_)))) {
        const OWN: [&str; 11] = ["run.json", "pipeline.lock.yml", "status.json", "events.ndjson", "usage.json", "artifacts", "jobs", "workspace", "anchors", "engine", "decisions"];
        engine.bookkeep_run("перенос состояния каталога прогона", || {
            for entry in fs::read_dir(&plan.source_dir)?.flatten() {
                let name = entry.file_name();
                if OWN.iter().any(|own| name == *own) {
                    continue;
                }
                burnex_lanes::live::copy_tree(&entry.path(), &engine.run_dir.join(&name))?;
                engine.event(json!({ "kind": "run_dir.carried", "path": name.to_string_lossy(), "source": plan.source_run_id }))?;
            }
            Ok(())
        })?;
    }
    // Неприменённое решение исходного прогона получит шаг `decision` первым же тактом ожидания,
    // вместо второго вопроса тому же человеку. Без переноса прогон спросит заново — хуже, но не неверно.
    if let Some(plan) = options.resume {
        engine.bookkeep_run("перенос неприменённых решений", || {
            for entry in decision::collect_pending(&plan.source_dir, &plan.source_run_id)? {
                let mut event = json!({ "kind": "decision.carried", "wait_id": entry.wait_id, "job": entry.job, "step": entry.step, "source": entry.source, "outcome": entry.record["outcome"] });
                if let Some(key) = &entry.key {
                    event["key"] = json!(key);
                }
                for field in ["reason", "restart_from"] {
                    if let Some(value) = entry.record.get(field) {
                        event[field] = value.clone();
                    }
                }
                engine.state().carried_decisions.insert(format!("{}/{}", entry.job, entry.step), entry);
                engine.event(event)?;
            }
            Ok(())
        })?;
    }

    let scheduled = scheduler::schedule(&engine);
    engine.with_trees(|trees, context| trees.dispose_unused(context))?;
    let status = scheduled?;
    // Перейдённый потолок прогона останавливает его, даже если все начатые работы дошли до конца.
    let status = if engine.state().exceeded.is_some() && status != "canceled" { "budget_exceeded" } else { status };
    // Заметку о прошлом провале получает шаг агента; здесь таких шагов нет.
    if engine.state().failure_note.is_some() {
        let mut event = json!({ "kind": "resume.note_undelivered" });
        event["detail"] = match options.resume.and_then(|plan| plan.failure_note_job.as_ref()) {
            Some(job) => {
                event["job"] = json!(job);
                json!(format!("агентский шаг работы {job} не исполнялся"))
            }
            None => json!("в плане возобновления нет переисполняемых агентских шагов"),
        };
        engine.event(event)?;
    }
    let exit_code = match status {
        "success" | "skipped" => 0,
        "budget_exceeded" => 3,
        "canceled" => 130,
        _ => 1,
    };
    engine.refresh(status)?;
    manifest["finished_at"] = json!(iso(now_ms()));
    manifest["status"] = json!(status);
    manifest["exit_code"] = json!(exit_code);
    let typed: RunManifest = serde_json::from_value(manifest).context("run.json не подходит под схему журнала")?;
    engine.state().writer.write_manifest(&typed)?;
    // Хранилище расхода получает прогон терминальной записью, рядом со сводкой; отказ дозаписи
    // завершившийся прогон не роняет.
    if let (Some(runs_root), Some(key)) = (engine.run_dir.parent().and_then(Path::parent), engine.run_dir.parent().and_then(Path::file_name)) {
        engine.bookkeep_run("дозапись хранилища расхода", || burnex_views::ledger::ensure_usage_record(runs_root, &key.to_string_lossy(), &engine.run_id).map(drop).map_err(anyhow::Error::msg))?;
    }
    engine.event(json!({ "kind": "run.finished", "status": status, "exit_code": exit_code }))?;
    (options.finished)(&json!({ "run_id": run_id, "pipeline": pipeline.name, "status": status, "exit_code": exit_code, "project": options.project_root }));
    let mut state = engine.state();
    (state.progress)(&format!("прогон {short}: {status}"));
    (state.progress)(&format!("журнал: {journal}"));
    // Итог `resume` короче: только исход и журнал.
    if options.resume.is_some() {
        return Ok(exit_code);
    }
    if (costly(&pipeline.budget) || pipeline.jobs.iter().any(|job| costly(&job.budget) || job.steps.iter().any(|step| costly(&step.common.budget)))) && state.usage.cost_never_reported() {
        (state.progress)("предупреждение: денежный потолок объявлен, но ни одна попытка не сообщила цены — потолок не применялся");
    }
    // Отдельные рабочие деревья остаются после прогона: где они и как наложить результат.
    let mut places: IndexMap<String, (String, Vec<String>)> = IndexMap::new();
    for record in state.records.values() {
        let workspace = &record["workspace"];
        let (Some(mode), Some(path), Some(id)) = (workspace["mode"].as_str().filter(|mode| *mode != "cwd"), workspace["path"].as_str(), record["id"].as_str()) else { continue };
        let tree = workspace["tree"].as_str().filter(|tree| *tree != "own").map_or_else(String::new, |tree| format!("дерево {tree}, "));
        places.entry(path.to_string()).or_insert_with(|| (format!("{tree}{mode}"), Vec::new())).1.push(id.to_string());
    }
    if !places.is_empty() {
        (state.progress)("рабочие деревья:");
        for (path, (kind, jobs)) in &places {
            (state.progress)(&format!("  {} ({kind}): {path}", jobs.join(", ")));
        }
        (state.progress)(&format!("наложить результат на текущее дерево: burnex apply {short}"));
    }
    Ok(exit_code)
}
