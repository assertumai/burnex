//! Исполнитель прогона. Первая часть этапа Р3: пайплайны из шагов `run` в режиме
//! рабочего дерева `cwd` — планировщик работ, процессы шагов, предикаты
//! `exit_code` и `cmd`, выходы работ, каталог прогона. Порядок событий и состав
//! файлов те же, что у `run/runner.ts` и `run/scheduler.ts`.
//!
//! Чего эта часть не умеет, она называет до начала прогона (`unsupported`):
//! прогон не начинается наполовину.

use std::collections::HashSet;
use std::fs::{self, File};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use burnex_base::units::js_number;
use burnex_document::config::typed::Config;
use burnex_document::expr::{evaluate, parse_expression};
use burnex_document::graph::{AllMarker, Graph, JobNode, Needs, build_graph};
use burnex_document::lint::name_glob_matches;
use burnex_document::lock::{pipeline_lock_hash, serialize_lock};
use burnex_document::model::{ExpandedPipeline, Job, Pipeline, Predicate, Step, StepBody};
use burnex_document::outputs::{OutputPolicy, needs_var_name, parse_job_outputs};
use burnex_journal::clock::{iso, now_ms};
use burnex_journal::{Event, RunManifest, RunStatus, RunWriter, UsageReport, atomic_write, short_run_id};
use indexmap::IndexMap;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

/// Что нужно прогону кроме раскрытого пайплайна.
pub struct RunOptions<'a> {
    pub expanded: &'a ExpandedPipeline,
    pub config: &'a Config,
    pub project_root: &'a Path,
    pub runs_root: &'a Path,
    /// Значение `BURNEX_BIN` для шагов: чем шаг зовёт движок.
    pub bin_path: &'a str,
    /// Окружение, от которого строится окружение шагов.
    pub base_env: Vec<(String, String)>,
    /// Куда печатать ход прогона.
    pub progress: &'a mut dyn FnMut(&str),
}

/// Чего исполнитель ещё не умеет в этом пайплайне, если такое есть.
pub fn unsupported(expanded: &ExpandedPipeline) -> Option<String> {
    let pipeline = &expanded.pipeline;
    if !pipeline.loops.is_empty() {
        return Some("циклы работ (loops)".to_string());
    }
    if !pipeline.secrets.is_empty() {
        return Some("секреты".to_string());
    }
    if expanded.substitutions.values().flatten().any(|item| item.deferred) {
        return Some("подстановки, раскрываемые в ходе прогона (${jobs.…})".to_string());
    }
    for job in &pipeline.jobs {
        let at = |what: &str| Some(format!("{what} (работа {})", job.id));
        if job.workspace.mode != "cwd" {
            return at(&format!("режим рабочего дерева {}", job.workspace.mode));
        }
        if job.until.is_some() {
            return at("цикл until");
        }
        if job.attempts.max.0 > 1.0 {
            return at("повтор работы (attempts)");
        }
        if job.session_group.is_some() || job.lane.is_some() {
            return at("группы сессий и дорожки");
        }
        for step in &job.steps {
            let at = |what: &str| Some(format!("{what} (шаг {}/{})", job.id, step.common.id));
            if !matches!(step.body, StepBody::Run { .. }) {
                return at(&format!("шаг вида {}", step.body.kind()));
            }
            if matches!(&step.body, StepBody::Run { output_schema_path: Some(_), .. }) {
                return at("output_schema командного шага");
            }
            if step.common.budget.is_some() {
                return at("бюджет шага");
            }
            if let Some(predicate) = step.common.expect.iter().find(|predicate| !matches!(predicate, Predicate::ExitCode { .. } | Predicate::Cmd { .. } | Predicate::FileExists { .. })) {
                let name = serde_json::to_value(predicate).ok().and_then(|value| value.get("kind").and_then(Value::as_str).map(str::to_string)).unwrap_or_default();
                return at(&format!("предикат {name}"));
            }
        }
    }
    None
}

#[derive(Clone)]
struct Outcome {
    status: &'static str,
    reason: Option<String>,
    cause: Option<&'static str>,
    skip: Option<&'static str>,
}

impl Outcome {
    fn skipped(reason: impl Into<String>, skip: &'static str) -> Self {
        Self { status: "skipped", reason: Some(reason.into()), cause: None, skip: Some(skip) }
    }
}

struct Engine<'a> {
    options: RunOptions<'a>,
    writer: RunWriter,
    graph: Graph,
    started: Instant,
    run_id: String,
    lock_hash: String,
    /// Записи работ в порядке объявления: содержимое `status.json`.
    records: IndexMap<String, Value>,
    settled: IndexMap<String, Outcome>,
    stopping: bool,
    reported_denials: HashSet<String>,
    anchor_kind: &'static str,
}

fn make_dir(dir: &Path) -> Result<()> {
    fs::DirBuilder::new().recursive(true).mode(0o700).create(dir).with_context(|| format!("не создан каталог {}", dir.display()))
}

fn document(value: &Value) -> String {
    format!("{}\n", serde_json::to_string_pretty(value).unwrap_or_default())
}

fn log_file(path: &Path) -> Result<File> {
    fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(path).with_context(|| format!("не создан {}", path.display()))
}

fn short_hash(parts: &[&str]) -> String {
    let mut hasher = Sha256::new();
    for part in parts {
        hasher.update(part.as_bytes());
        hasher.update([0]);
    }
    hasher.finalize().iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Отпечаток рабочего дерева. Якорем для отката он не служит: возобновление и
/// diff прогонов Rust — этап Р5.
fn tree_fingerprint(root: &Path) -> String {
    let git = |args: &[&str]| Command::new("git").arg("-C").arg(root).args(args).stderr(Stdio::null()).output().ok().filter(|output| output.status.success()).map(|output| String::from_utf8_lossy(&output.stdout).into_owned());
    if let Some(status) = git(&["status", "--porcelain=v1", "-z", "--untracked-files=all"]) {
        let head = git(&["rev-parse", "HEAD"]).unwrap_or_default();
        let diff = git(&["diff", "HEAD"]).unwrap_or_default();
        return short_hash(&[&head, &status, &diff])[..40].to_string();
    }
    fn walk(dir: &Path, root: &Path, hasher: &mut Sha256) {
        let mut entries: Vec<PathBuf> = fs::read_dir(dir).into_iter().flatten().flatten().map(|entry| entry.path()).collect();
        entries.sort();
        for path in entries {
            let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
            if matches!(name.as_str(), ".git" | "node_modules") {
                continue;
            }
            if path.is_dir() && !path.is_symlink() {
                walk(&path, root, hasher);
            } else {
                hasher.update(path.strip_prefix(root).unwrap_or(&path).to_string_lossy().as_bytes());
                hasher.update([0]);
                hasher.update(fs::read(&path).unwrap_or_default());
                hasher.update([0]);
            }
        }
    }
    let mut hasher = Sha256::new();
    walk(root, root, &mut hasher);
    hasher.finalize().iter().map(|byte| format!("{byte:02x}")).collect::<String>()[..40].to_string()
}

fn is_git(root: &Path) -> bool {
    Command::new("git").arg("-C").arg(root).args(["rev-parse", "--is-inside-work-tree"]).stderr(Stdio::null()).output().is_ok_and(|output| output.status.success())
}

/// Строки файла окружения: `ИМЯ=значение`, кавычки вокруг значения снимаются.
fn parse_env_file(path: &Path) -> Vec<(String, String)> {
    let Ok(text) = fs::read_to_string(path) else { return Vec::new() };
    text.split('\n')
        .filter_map(|raw| {
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') {
                return None;
            }
            let (name, value) = line.split_once('=')?;
            let name = name.trim();
            let name = name.strip_prefix("export").filter(|rest| rest.starts_with(char::is_whitespace)).map_or(name, str::trim_start);
            let value = value.trim();
            let quoted = value.len() >= 2 && ((value.starts_with('"') && value.ends_with('"')) || (value.starts_with('\'') && value.ends_with('\'')));
            Some((name.to_string(), if quoted { value[1..value.len() - 1].to_string() } else { value.to_string() }))
        })
        .collect()
}

struct Finished {
    exit_code: Option<i32>,
    timed_out: bool,
    force_killed: bool,
    spawned: bool,
}

/// Исполнить команду шага: строка идёт оболочке, список — как есть. Вывод пишется в файлы.
fn run_process(command: &[String], shell: bool, cwd: &Path, env: &IndexMap<String, String>, timeout: Duration, stdout: &Path, stderr: &Path) -> Result<Finished> {
    let mut process = if shell {
        let mut process = Command::new("/bin/sh");
        process.arg("-c").arg(&command[0]);
        process
    } else {
        let mut process = Command::new(&command[0]);
        process.args(&command[1..]);
        process
    };
    process.current_dir(cwd).env_clear().envs(env).stdin(Stdio::null()).stdout(log_file(stdout)?).stderr(log_file(stderr)?).process_group(0);
    let Ok(mut child) = process.spawn() else { return Ok(Finished { exit_code: None, timed_out: false, force_killed: false, spawned: false }) };
    let group = format!("-{}", child.id());
    let signal = |name: &str| drop(Command::new("kill").arg(name).arg(&group).stderr(Stdio::null()).status());
    let started = Instant::now();
    let mut term_at: Option<Instant> = None;
    let mut force_killed = false;
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(Finished { exit_code: status.code(), timed_out: term_at.is_some(), force_killed, spawned: true });
        }
        match term_at {
            None if started.elapsed() >= timeout => {
                signal("-TERM");
                term_at = Some(Instant::now());
            }
            Some(at) if !force_killed && at.elapsed() >= Duration::from_secs(30) => {
                signal("-KILL");
                force_killed = true;
            }
            _ => {}
        }
        std::thread::sleep(Duration::from_millis(if started.elapsed() < Duration::from_millis(200) { 1 } else { 10 }));
    }
}

/// Переменная, которую шагу даёт сам движок: запреты `env_deny` её не вычёркивают.
fn is_engine_variable(name: &str) -> bool {
    name.starts_with("BURNEX_") || name.starts_with("STEPCAST_")
}

fn needs_all(job: &Job) -> bool {
    job.needs.as_str() == Some("all")
}

impl Engine<'_> {
    fn pipeline(&self) -> &Pipeline {
        &self.options.expanded.pipeline
    }

    fn say(&mut self, text: &str) {
        let elapsed = self.started.elapsed().as_secs();
        (self.options.progress)(&format!("+{}:{:02}:{:02}  {text}", elapsed / 3600, elapsed / 60 % 60, elapsed % 60));
    }

    fn event(&mut self, mut fields: Value) -> Result<()> {
        let (ts, seq) = self.writer.stamp();
        let mut stamped = Map::from_iter([("ts".to_string(), json!(ts)), ("seq".to_string(), json!(seq))]);
        stamped.append(fields.as_object_mut().context("событие — объект")?);
        let event: Event = serde_json::from_value(Value::Object(stamped)).context("событие не подходит под схему журнала")?;
        self.writer.event(&event)
    }

    fn status_document(&self, status: &str) -> Value {
        let pipeline = self.pipeline();
        let mut document = json!({
            "run_id": self.run_id,
            "pipeline": pipeline.name,
            "lock_hash": self.lock_hash,
            "status": status,
            "workspace": { "mode": pipeline.workspace.mode },
            "inputs": pipeline.inputs,
            "jobs": self.records.values().collect::<Vec<_>>(),
            "budget": { "tokens_used": 0, "cost_used_usd": 0, "wallclock_ms": self.started.elapsed().as_millis() as u64 },
        });
        if matches!(status, "failed" | "canceled" | "budget_exceeded")
            && let Some((blocked, _)) = self.settled.iter().find(|(_, outcome)| outcome.status == "failed")
        {
            document["resume"] = json!({ "command": format!("burnex resume {} --from {blocked}", short_run_id(&self.run_id)), "blocked_by": blocked });
        }
        document["updated_at"] = json!(iso(now_ms()));
        document
    }

    fn refresh(&self, status: &str) -> Result<()> {
        let status: RunStatus = serde_json::from_value(self.status_document(status)).context("status.json не подходит под схему журнала")?;
        self.writer.write_status(&status)
    }

    fn settle(&mut self, job: &Job, outcome: Outcome) -> Result<()> {
        let record = self.records.get_mut(&job.id).context("запись работы")?;
        record["status"] = json!(outcome.status);
        for (key, value) in [("reason", outcome.reason.as_deref()), ("cause", outcome.cause), ("skip", outcome.skip)] {
            if let Some(value) = value {
                record[key] = json!(value);
            }
        }
        record["finished_at"] = json!(iso(now_ms()));
        let mut event = json!({ "kind": "job.finished", "job": job.id, "status": outcome.status });
        if let Some(reason) = &outcome.reason {
            event["reason"] = json!(reason);
        }
        self.event(event)?;
        self.say(&format!("{}: работа {}{}", job.id, outcome.status, outcome.reason.as_ref().map_or_else(String::new, |reason| format!(" — {reason}"))));
        if outcome.status == "failed" && self.pipeline().fail_fast {
            self.stopping = true;
        }
        self.settled.insert(job.id.clone(), outcome);
        self.refresh("running")
    }

    fn dependencies(&self, job: &Job) -> Vec<String> {
        self.graph.dependencies.get(&job.id).cloned().unwrap_or_default()
    }

    /// Пропустить ли работу, не начиная её.
    fn decide(&self, job: &Job) -> Result<Option<Outcome>> {
        let outcomes: Vec<&Outcome> = self.dependencies(job).iter().filter_map(|id| self.settled.get(id)).collect();
        let failures = outcomes.iter().filter(|outcome| matches!(outcome.status, "failed" | "budget_exceeded" | "canceled")).count();
        let skipped = outcomes.iter().filter(|outcome| outcome.status == "skipped").count();
        if job.on != "always" && !outcomes.is_empty() && skipped == outcomes.len() {
            return Ok(Some(Outcome::skipped("все зависимости пропущены", "condition")));
        }
        if job.on == "success" && failures > 0 {
            return Ok(Some(Outcome::skipped("on: success, зависимость завершилась отказом", "condition")));
        }
        if job.on == "failure" && failures == 0 {
            return Ok(Some(Outcome::skipped("on: failure, отказов не было", "condition")));
        }
        if let Some(condition) = &job.condition {
            let jobs: Map<String, Value> = self.settled.iter().map(|(id, outcome)| (id.clone(), json!({ "status": outcome.status }))).collect();
            let expression = parse_expression(condition, None).map_err(|fault| anyhow::anyhow!(fault.message))?;
            if !evaluate(&expression, &json!({ "inputs": self.pipeline().inputs, "jobs": jobs })) {
                return Ok(Some(Outcome::skipped(format!("if: {condition}"), "condition")));
            }
        }
        Ok(None)
    }

    /// Окружение шага и переменные, вычеркнутые запретами `env_deny`.
    fn step_env(&self, job: &Job, step: &Step, job_dir: &Path, step_dir: &Path, attempt: u32) -> (IndexMap<String, String>, Vec<(String, String)>) {
        let pipeline = self.pipeline();
        let paths = &self.writer.paths;
        let mut env: IndexMap<String, String> = self.options.base_env.iter().cloned().collect();
        for file in &pipeline.env_files {
            env.extend(parse_env_file(&self.options.project_root.join(file)));
        }
        for layer in [&pipeline.env, &job.env, &step.common.env] {
            env.extend(layer.iter().map(|(name, value)| (name.clone(), value.clone())));
        }
        let text = |path: &Path| path.to_string_lossy().into_owned();
        let mut injected: Vec<(&str, String)> = vec![
            ("RUN_ID", self.run_id.clone()),
            ("RUN_DIR", text(&paths.dir)),
            ("BIN", self.options.bin_path.to_string()),
            ("JOB", job.id.clone()),
            ("JOB_DIR", text(job_dir)),
            ("STEP", step.common.id.clone()),
            ("STEP_DIR", text(step_dir)),
            ("ATTEMPT", attempt.to_string()),
            ("JOB_ATTEMPT", "1".to_string()),
            ("JOB_ATTEMPT_MAX", js_number(job.attempts.max.0)),
            ("WORKSPACE", text(self.options.project_root)),
            ("ARTIFACTS", text(&paths.dir.join("artifacts"))),
            ("SCRATCH", text(&job_dir.join("scratch"))),
        ];
        if let StepBody::Run { skip_exit_code: Some(code), .. } = &step.body {
            injected.push(("SKIP_EXIT_CODE", js_number(code.0)));
        }
        injected.push(("JOB_OUTPUTS", text(&job_dir.join("outputs.env"))));
        // Переменные движка идут под обоими именами: нынешним и прежним.
        for (name, value) in injected {
            env.insert(format!("BURNEX_{name}"), value.clone());
            env.insert(format!("STEPCAST_{name}"), value);
        }
        for dependency in self.dependencies(job) {
            let Some(record) = self.records.get(&dependency).filter(|record| record["status"] == "success") else { continue };
            for (key, value) in record["outputs"].as_object().into_iter().flatten() {
                env.insert(needs_var_name(&dependency, key), value.as_str().unwrap_or_default().to_string());
            }
        }
        let mut denied = Vec::new();
        env.retain(|name, _| {
            if is_engine_variable(name) {
                return true;
            }
            match pipeline.env_deny.iter().find(|pattern| name_glob_matches(pattern, name)) {
                Some(pattern) => {
                    denied.push((name.clone(), pattern.clone()));
                    false
                }
                None => true,
            }
        });
        (env, denied)
    }

    /// Исполнить шаг со всеми его попытками: итог, причина и вид отказа.
    fn run_step(&mut self, job: &Job, step: &Step, job_dir: &Path) -> Result<(&'static str, Option<String>, &'static str)> {
        let StepBody::Run { command, shell, skip_exit_code, .. } = &step.body else { bail!("шаг не командный") };
        let common = &step.common;
        let (job_id, step_id) = (job.id.clone(), common.id.clone());
        let step_dir = job_dir.join("steps").join(format!("{:02}-{step_id}", common.index));
        make_dir(&step_dir)?;
        let root = self.options.project_root.to_path_buf();
        let tree_before = tree_fingerprint(&root);
        self.event(json!({ "kind": "step.started", "job": job_id, "step": step_id, "attempt": 1 }))?;
        self.say(&format!("{job_id}/{step_id}: шаг начат (попытка 1)"));

        let (argv, through_shell): (Vec<String>, bool) = match (command.as_str(), shell.as_ref().filter(|shell| !shell.is_empty())) {
            (Some(text), Some(shell)) => (shell.iter().cloned().chain([text.to_string()]).collect(), false),
            (Some(text), None) => (vec![text.to_string()], true),
            (None, _) => (command.as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_string).collect(), false),
        };
        if argv.first().is_none_or(String::is_empty) {
            bail!("Пустая команда шага");
        }

        // Попытки: отказ любой природы повторяется, пока попытки не кончились; пропуск окончателен.
        let max = (common.attempts.max.0 as u32).max(1);
        let mut attempts: Vec<Value> = Vec::new();
        let (mut status, mut reason, mut cause) = ("failed", None, "expect_failed");
        let mut number = 0;
        while number < max && status == "failed" {
            number += 1;
            let (env, denied) = self.step_env(job, step, job_dir, &step_dir, number);
            for (name, pattern) in denied {
                // О вычеркнутой переменной прогон сообщает однажды.
                if self.reported_denials.insert(format!("{name}|{pattern}")) {
                    self.event(json!({ "kind": "env.denied", "name": name, "pattern": pattern, "scope": format!("jobs.{job_id}.steps.{step_id}") }))?;
                }
            }
            let suffix = if number == 1 { String::new() } else { format!(".{number}") };
            let started_at = iso(now_ms());
            let finished = run_process(
                &argv,
                through_shell,
                &root,
                &env,
                Duration::from_millis(common.timeout_ms.0 as u64),
                &step_dir.join(format!("stdout{suffix}.log")),
                &step_dir.join(format!("stderr{suffix}.log")),
            )?;

            let skip = skip_exit_code.filter(|code| finished.spawned && !finished.timed_out && finished.exit_code.map(f64::from) == Some(code.0));
            let results: Vec<Value> = if let Some(code) = skip {
                vec![json!({ "predicate": "skip_exit_code", "passed": true, "hard": true, "expected": code, "actual": finished.exit_code })]
            } else if finished.timed_out {
                vec![json!({ "predicate": "timeout", "passed": false, "hard": true, "detail": format!("Шаг не завершился за {} мс{}", js_number(common.timeout_ms.0), if finished.force_killed { " и был добит" } else { "" }) })]
            } else if !finished.spawned {
                vec![json!({ "predicate": "spawn_failed", "passed": false, "hard": true, "detail": "Процесс шага не удалось запустить: проверьте команду и её доступность" })]
            } else {
                // Проверки видят окружение первой попытки, как у движка.
                let check_env = if number == 1 { env } else { self.step_env(job, step, job_dir, &step_dir, 1).0 };
                self.evaluate(&common.expect, finished.exit_code, &root, &check_env)
            };
            let failed = results.iter().find(|result| result["passed"] == false && result["hard"] == true);
            reason = match skip {
                Some(code) => Some(format!("шаг объявил пропуск: код {}", js_number(code.0))),
                None => failed.map(|failed| failed["detail"].as_str().or(failed["predicate"].as_str()).unwrap_or_default().to_string()),
            };
            status = if skip.is_some() { "skipped" } else if failed.is_some() { "failed" } else { "success" };
            cause = match failed.and_then(|failed| failed["predicate"].as_str()) {
                Some("timeout") => "timeout",
                Some("spawn_failed") => "spawn_failed",
                _ => "expect_failed",
            };
            if skip.is_none() {
                for result in results.iter().filter(|result| result["passed"] == false && result["hard"] == true) {
                    let detail = result["detail"].as_str().unwrap_or_default().to_string();
                    self.event(json!({ "kind": "expect.failed", "job": job_id, "step": step_id, "attempt": number, "predicate": result["predicate"], "detail": detail }))?;
                    self.say(&format!("{job_id}/{step_id}: предикат {} не прошёл (попытка {number}) — {detail}", result["predicate"].as_str().unwrap_or_default()));
                }
            }
            atomic_write(&step_dir.join("expect.json"), &document(&json!({ "attempt": number, "results": results })))?;

            let mut attempt = json!({ "attempt": number, "status": status });
            if let Some(reason) = &reason {
                attempt["reason"] = json!(reason);
            }
            attempt["started_at"] = json!(started_at);
            attempt["finished_at"] = json!(iso(now_ms()));
            attempt["exit_code"] = json!(finished.exit_code);
            attempts.push(attempt);
        }
        let mut record = json!({
            "id": step_id,
            "index": common.index,
            "kind": "run",
            "key": short_hash(&[&self.lock_hash, &job_id, &step_id, &serde_json::to_string(step).unwrap_or_default()])[..16],
            "status": status,
            "tree_id": tree_fingerprint(&root),
            "anchor_kind": self.anchor_kind,
            "tree_before": tree_before,
            "inputs_fingerprint": tree_before,
            "inputs_origin": "tree",
        });
        if let Some(reason) = &reason {
            record["reason"] = json!(reason);
        }
        if status == "failed" {
            record["cause"] = json!(cause);
        }
        record["attempts"] = Value::Array(attempts);
        // Выходы, которые шаг добавил или сменил, записываются и в его запись.
        let policy = OutputPolicy { env_deny: self.pipeline().env_deny.clone(), secret_envs: Vec::new() };
        let violation = match parse_job_outputs(&job_id, &fs::read_to_string(job_dir.join("outputs.env")).unwrap_or_default(), &policy) {
            Ok(incoming) => {
                let known = self.records[&job_id]["outputs"].as_object().cloned().unwrap_or_default();
                let published: Map<String, Value> = incoming.into_iter().filter(|(key, value)| known.get(key) != Some(value)).collect();
                if !published.is_empty() {
                    let mut outputs = known;
                    outputs.extend(published.clone());
                    self.records[&job_id]["outputs"] = Value::Object(outputs);
                    record["outputs"] = Value::Object(published);
                }
                None
            }
            Err(violation) => Some(violation),
        };
        atomic_write(&step_dir.join("step.json"), &document(&record))?;
        self.records[&job_id]["steps"].as_array_mut().context("шаги работы")?.push(record);

        let mut event = json!({ "kind": "step.finished", "job": job_id, "step": step_id, "attempt": number, "status": status });
        if let Some(reason) = &reason {
            event["reason"] = json!(reason);
        }
        self.event(event)?;
        self.say(&format!("{job_id}/{step_id}: шаг {status} (попытка {number}){} — 0 токенов, —, 0s", reason.as_ref().map_or_else(String::new, |reason| format!(" — {reason}"))));
        self.refresh("running")?;
        if let Some(violation) = violation {
            return Ok(("violation", Some(violation), "expect_failed"));
        }
        Ok((status, reason, cause))
    }

    /// Проверки командного шага по порядку объявления.
    fn evaluate(&self, expect: &[Predicate], exit_code: Option<i32>, cwd: &Path, env: &IndexMap<String, String>) -> Vec<Value> {
        let code = |expected: f64| {
            let passed = exit_code.map(f64::from) == Some(expected);
            let mut result = json!({ "predicate": "exit_code", "passed": passed, "hard": true, "expected": burnex_base::units::Num(expected), "actual": exit_code });
            if !passed {
                result["detail"] = json!(format!("код возврата {} вместо {}", exit_code.map_or_else(|| "нет".to_string(), |code| code.to_string()), js_number(expected)));
            }
            result
        };
        // Без объявленных проверок шаг обязан завершиться кодом 0; объявленные заменяют это правило.
        let mut results = if expect.is_empty() { vec![code(0.0)] } else { Vec::new() };
        for predicate in expect {
            match predicate {
                Predicate::ExitCode { value } => results.push(code(value.0)),
                Predicate::FileExists { path } => {
                    let passed = cwd.join(path).exists();
                    let mut result = json!({ "predicate": "file_exists", "passed": passed, "hard": true, "expected": path });
                    if !passed {
                        result["detail"] = json!(format!("файл не найден: {path}"));
                    }
                    results.push(result);
                }
                Predicate::Cmd { command } => {
                    let output = Command::new("/bin/sh").arg("-c").arg(command).current_dir(cwd).env_clear().envs(env).stdin(Stdio::null()).output();
                    let status = output.as_ref().ok().and_then(|output| output.status.code());
                    let passed = status == Some(0);
                    let mut result = json!({ "predicate": "cmd", "passed": passed, "hard": true, "expected": command, "actual": status });
                    if !passed {
                        let all = output.map(|output| format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr))).unwrap_or_default();
                        result["detail"] = json!(format!("{command}:\n{}", all.trim()));
                    }
                    results.push(result);
                }
                _ => {}
            }
        }
        results
    }

    fn execute(&mut self, job: &Job) -> Result<Outcome> {
        let root = self.options.project_root.to_string_lossy().into_owned();
        let job_dir = self.writer.paths.dir.join("jobs").join(&job.id);
        make_dir(&job_dir)?;
        {
            let record = self.records.get_mut(&job.id).context("запись работы")?;
            record["status"] = json!("running");
            record["started_at"] = json!(iso(now_ms()));
            record["workspace"] = json!({ "mode": "cwd", "path": root });
        }
        self.event(json!({ "kind": "job.started", "job": job.id }))?;
        self.say(&format!("{}: работа начата", job.id));
        atomic_write(&job_dir.join("resolved.json"), &document(&serde_json::to_value(job)?))?;
        atomic_write(&job_dir.join("outputs.env"), "")?;
        self.refresh("running")?;

        for step in &job.steps {
            let (status, reason, cause) = self.run_step(job, step, &job_dir)?;
            let detail = || format!("шаг {}: {}", step.common.id, reason.clone().unwrap_or_default());
            match status {
                "violation" => return Ok(Outcome { status: "failed", reason, cause: None, skip: None }),
                "failed" => return Ok(Outcome { status: "failed", reason: Some(detail()), cause: Some(cause), skip: None }),
                // Шаг объявил пропуск: остальные шаги работы не исполняются.
                "skipped" => return Ok(Outcome::skipped(detail(), "declared")),
                _ => {}
            }
        }
        let published: HashSet<String> = self.records[&job.id]["outputs"].as_object().into_iter().flatten().map(|(key, _)| key.clone()).collect();
        if let Some(missing) = job.outputs.iter().find(|key| !published.contains(*key)) {
            return Ok(Outcome { status: "failed", reason: Some(format!("работа {} не опубликовала объявленный выход «{missing}»", job.id)), cause: Some("expect_failed"), skip: None });
        }
        Ok(Outcome { status: "success", reason: None, cause: None, skip: None })
    }

    fn phase(&mut self, ids: &[String], main: bool) -> Result<()> {
        let jobs: Vec<Job> = self.pipeline().jobs.iter().filter(|job| ids.contains(&job.id)).cloned().collect();
        loop {
            let ready = jobs.iter().find(|job| {
                !self.settled.contains_key(&job.id) && if needs_all(job) { self.graph.main.iter().all(|id| self.settled.contains_key(id)) } else { self.dependencies(job).iter().all(|id| self.settled.contains_key(id)) }
            });
            let Some(job) = ready else { break };
            if let Some(decision) = self.decide(job)? {
                self.settle(job, decision)?;
            } else if self.stopping && main && job.on == "success" {
                self.settle(job, Outcome::skipped("остановлено после отказа (fail_fast)", "halted"))?;
            } else {
                let outcome = self.execute(job)?;
                self.settle(job, outcome)?;
            }
        }
        for job in &jobs {
            if !self.settled.contains_key(&job.id) {
                self.settle(job, Outcome::skipped("зависимости не разрешились", "halted"))?;
            }
        }
        Ok(())
    }
}

/// Провести прогон. Возвращает код выхода команды `run`.
pub fn run_pipeline(options: RunOptions) -> Result<i32> {
    let expanded = options.expanded;
    let pipeline = &expanded.pipeline;
    if let Some(what) = unsupported(expanded) {
        bail!("исполнитель на Rust пока не умеет: {what}. Запустите прогон без BURNEX_EXECUTOR=rust");
    }
    let nodes: Vec<JobNode> = pipeline
        .jobs
        .iter()
        .map(|job| JobNode { id: job.id.clone(), needs: if needs_all(job) { Needs::All(AllMarker::All) } else { Needs::Jobs(job.needs.as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_string).collect()) } })
        .collect();
    let (graph, _) = build_graph(&nodes);
    let writer = RunWriter::create(options.runs_root, options.project_root)?;
    let run_id = writer.paths.dir.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let lock_hash = pipeline_lock_hash(pipeline);
    atomic_write(&writer.paths.dir.join("pipeline.lock.yml"), &serialize_lock(pipeline))?;

    let root = options.project_root.to_string_lossy().into_owned();
    let anchor_kind = if is_git(options.project_root) { "git" } else { "manifest" };
    let mut manifest = json!({
        "run_id": run_id,
        "pipeline": pipeline.name,
        "pipeline_file": pipeline.file,
        "lock_hash": lock_hash,
        "project_root": root,
        "workspace": { "mode": pipeline.workspace.mode },
        "anchor_kind": anchor_kind,
        "plugins": [],
        "inputs": pipeline.inputs,
        "git": {},
        "backends": options.config.backends.iter().map(|(name, backend)| (name.clone(), json!({ "command": backend.command }))).collect::<Map<String, Value>>(),
        "started_at": iso(now_ms()),
        "pid": std::process::id(),
    });
    let write_manifest = |manifest: &Value| -> Result<()> {
        let typed: RunManifest = serde_json::from_value(manifest.clone()).context("run.json не подходит под схему журнала")?;
        writer.write_manifest(&typed)
    };
    write_manifest(&manifest)?;

    let records = pipeline.jobs.iter().map(|job| (job.id.clone(), json!({ "id": job.id, "status": "pending", "steps": [] }))).collect();
    let short = short_run_id(&run_id).to_string();
    let journal = writer.paths.dir.to_string_lossy().into_owned();
    let mut engine = Engine { options, writer, graph, started: Instant::now(), run_id: run_id.clone(), lock_hash, records, settled: IndexMap::new(), stopping: false, reported_denials: HashSet::new(), anchor_kind };
    (engine.options.progress)(&format!("прогон {short}"));
    (engine.options.progress)(&format!("журнал: {journal}"));
    engine.event(json!({ "kind": "run.started", "pipeline": pipeline.name, "run_id": run_id }))?;
    engine.say(&format!("прогон: начат — {}", pipeline.name));
    engine.refresh("running")?;

    let (main, terminal) = (engine.graph.main.clone(), engine.graph.terminal.clone());
    engine.phase(&main, true)?;
    engine.phase(&terminal, false)?;

    let status = if engine.settled.values().any(|outcome| outcome.status == "failed") { "failed" } else { "success" };
    let exit_code = i32::from(status == "failed");
    engine.refresh(status)?;
    let usage: UsageReport = serde_json::from_value(json!({
        "run_id": run_id,
        "total": { "tokens_in": 0, "tokens_out": 0, "cache_read": 0, "cache_write": 0, "billable_tokens": 0, "wallclock_ms": engine.started.elapsed().as_millis() as u64 },
        "unreported": [],
        "jobs": {},
    }))?;
    engine.writer.write_usage(&usage)?;
    manifest["finished_at"] = json!(iso(now_ms()));
    manifest["status"] = json!(status);
    manifest["exit_code"] = json!(exit_code);
    let typed: RunManifest = serde_json::from_value(manifest).context("run.json не подходит под схему журнала")?;
    engine.writer.write_manifest(&typed)?;
    engine.event(json!({ "kind": "run.finished", "status": status, "exit_code": exit_code }))?;
    engine.say(&format!("прогон: {status} (код {exit_code})"));
    (engine.options.progress)(&format!("прогон {short}: {status}"));
    (engine.options.progress)(&format!("журнал: {journal}"));
    Ok(exit_code)
}
