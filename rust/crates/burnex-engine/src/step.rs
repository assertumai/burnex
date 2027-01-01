//! Шаг `run`: окружение, попытки, проверки, запись шага.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use burnex_base::units::{Num, js_number};
use burnex_document::lint::{describe_script_unresolved, name_glob_matches};
use burnex_document::lock::{job_lock_hash, step_key_with};
use burnex_document::model::{Predicate, ScriptOutcome, Step, StepBody};
use burnex_document::outputs::{OutputPolicy, needs_var_name, parse_job_outputs};
use burnex_document::uses::SANDBOX_RUNNER;
use burnex_journal::atomic_write;
use burnex_journal::clock::{iso, now_ms};
use indexmap::IndexMap;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::anchor::{Anchor, Kind};
use crate::resume::Decision;
use crate::usage::Exceeded;
use crate::job::{JobRun, Trail};
use crate::process::{Ended, GRACE, Spawn, CAPTURE_LIMIT, captured, captured_log, run_process, watch_process};
use crate::{Engine, document, make_dir};

/// Чем кончился шаг со всеми его попытками.
pub(crate) struct StepDone {
    /// `success`, `failed`, `skipped`, `canceled` либо `violation` — шаг нарушил правила выходов работы.
    pub status: &'static str,
    pub reason: Option<String>,
    pub cause: &'static str,
}

/// Файл `burnex`, который ведёт прогон: он же зовёт части пакетов.
pub(crate) fn own_binary() -> String {
    std::env::current_exe().map_or_else(|_| "burnex".to_string(), |path| path.to_string_lossy().into_owned())
}

/// Есть ли в тексте совпадение с выражением ECMAScript: `/тело/флаги` либо голое тело. Негодное выражение — отказ словами V8.
fn found_in(pattern: &str, text: &str) -> Result<bool> {
    let (body, flags) = match pattern.strip_prefix('/').and_then(|rest| rest.rsplit_once('/')) {
        Some((body, flags)) if flags.chars().all(|flag| flag.is_ascii_lowercase()) => (body, flags),
        _ => (pattern, ""),
    };
    let strange = flags.char_indices().any(|(index, flag)| !"dgimsuvy".contains(flag) || flags[..index].contains(flag));
    if strange || flags.contains('u') && flags.contains('v') {
        bail!("Invalid flags supplied to RegExp constructor '{flags}'");
    }
    if let Some(defect) = burnex_document::ajv::pattern_defect(body, flags) {
        bail!("{defect}");
    }
    let found = regress::Regex::with_flags(body, flags).context("выражение предиката не разобрано")?.find(text);
    // `y` ищет совпадение только с начала; `g` и `d` на первую проверку не влияют.
    Ok(found.is_some_and(|found| !flags.contains('y') || found.start() == 0))
}

/// Подходит ли путь под глоб границ: `**` — любая глубина, `*` и `?` — внутри одного имени.
fn glob_matches(glob: &str, path: &str) -> bool {
    fn step(glob: &[char], path: &[char]) -> bool {
        match glob {
            [] => path.is_empty(),
            ['*', '*', rest @ ..] => {
                let rest = rest.strip_prefix(&['/']).unwrap_or(rest);
                (0..=path.len()).any(|skip| step(rest, &path[skip..]))
            }
            ['*', rest @ ..] => (0..=path.len()).take_while(|skip| *skip == 0 || path[skip - 1] != '/').any(|skip| step(rest, &path[skip..])),
            ['?', rest @ ..] => path.first().is_some_and(|char| *char != '/') && step(rest, &path[1..]),
            [char, rest @ ..] => path.first() == Some(char) && step(rest, &path[1..]),
        }
    }
    step(&glob.chars().collect::<Vec<_>>(), &path.chars().collect::<Vec<_>>())
}

/// Разобрать JSON; отказ звучит как у `JSON.parse` движка V8 — в объёме частых случаев:
/// пустой текст и неожиданный знак. Остальные отказы называют знак по месту, где встал разбор.
pub(crate) fn parse_json(text: &str) -> std::result::Result<Value, String> {
    let error = match serde_json::from_str::<Value>(text) {
        Ok(value) => return Ok(value),
        Err(error) => error,
    };
    let units: Vec<u16> = text.encode_utf16().collect();
    // Место отказа: строка и столбец разбора, пересчитанные в знаки.
    let line_start: usize = text.split_inclusive('\n').take(error.line().saturating_sub(1)).map(|line| line.encode_utf16().count()).sum();
    let before = text.split_inclusive('\n').nth(error.line().saturating_sub(1)).unwrap_or_default();
    let column = before.char_indices().take_while(|(offset, _)| *offset < error.column().saturating_sub(1)).map(|(_, char)| char.len_utf16()).sum::<usize>();
    let position = line_start + column;
    if error.is_eof() || position >= units.len() {
        return Err("Unexpected end of JSON input".to_string());
    }
    let token = char::decode_utf16(units[position..].iter().copied()).next().and_then(|unit| unit.ok()).unwrap_or('\u{fffd}');
    const AROUND: usize = 10;
    let shown = if units.len() <= AROUND * 2 {
        format!("\"{text}\"")
    } else {
        let (from, to) = (position.saturating_sub(AROUND), (position + AROUND).min(units.len()));
        format!("{}\"{}\"{}", if from > 0 { "..." } else { "" }, String::from_utf16_lossy(&units[from..to]), if to < units.len() { "..." } else { "" })
    };
    Err(format!("Unexpected token '{token}', {shown} is not valid JSON"))
}

/// Замечания схемы из файла к значению, как их пишет движок; `None` — значение проходит.
/// Нечитаемая либо негодная схема — отказ, а не замечание.
pub(crate) fn schema_remarks(path: &Path, value: &Value) -> Result<Option<String>> {
    let shown = path.to_string_lossy();
    let refusal = |message: String| burnex_base::Fault::new(message).file(Some(&shown));
    let schema = burnex_document::paths::read_text(&shown).and_then(|text| parse_json(&text)).map_err(|error| refusal(format!("Не удалось прочитать схему {shown}: {error}")))?;
    if let Some(defect) = burnex_document::ajv::defect(&schema) {
        return Err(refusal(format!("Схема {shown} некорректна: {defect}")).into());
    }
    Ok(remarks_text(&schema, value))
}

/// Замечания годной схемы к значению строками `место: текст`.
fn remarks_text(schema: &Value, value: &Value) -> Option<String> {
    let remarks = burnex_document::ajv::validate(schema, value);
    (!remarks.is_empty()).then(|| remarks.iter().map(|remark| format!("{}: {}", if remark.path.is_empty() { "/" } else { &remark.path }, remark.message)).collect::<Vec<_>>().join("\n"))
}

/// Чем кончились попытки шага.
pub(crate) struct Performed {
    pub status: &'static str,
    pub reason: Option<String>,
    pub cause: &'static str,
    pub attempts: Vec<Value>,
    /// Номер последней попытки.
    pub number: u32,
    /// Поля записи шага, которые добавляет его вид.
    pub extra: Vec<(&'static str, Value)>,
    /// Потолок, перейдённый по ходу шага.
    pub exceeded: Option<Exceeded>,
    /// Структурированный выход шага: разобранный stdout либо файл выхода скрипта.
    pub structured: Option<Value>,
}

/// Записи шага `script`: чем он исполняется и откуда взят.
pub(crate) fn script_records(body: &StepBody) -> Vec<(&'static str, Value)> {
    let StepBody::Script { path, outcome, uses, .. } = body else { return Vec::new() };
    let mut extra = Vec::new();
    if let ScriptOutcome::Resolved(resolved) = outcome {
        let mut record = json!({ "path": path, "layer": resolved.layer });
        if let Some(package) = &resolved.package {
            record["package"] = json!(package);
        }
        record["absolute_path"] = json!(resolved.absolute_path);
        record["runner"] = json!(resolved.runner);
        record["argv"] = json!(resolved.argv);
        extra.push(("script", record));
    }
    if let Some(uses) = uses {
        let mut record = json!({ "name": uses.name });
        for (key, value) in [("layer", &uses.layer), ("package", &uses.package), ("manifest_path", &uses.manifest_path)] {
            if let Some(value) = value {
                record[key] = json!(value);
            }
        }
        extra.push(("uses", record));
    }
    extra
}

/// Где исполняется шаг.
#[derive(Clone, Copy)]
pub(crate) struct Place<'p> {
    pub run: &'p JobRun<'p>,
    pub step: &'p Step,
    pub dir: &'p Path,
    pub tree_before: Option<&'p Anchor>,
    pub trail: &'p Trail,
    /// Когда шаг начался: от этого момента идёт его бюджет времени.
    pub started: std::time::Instant,
    /// Ключ шага.
    pub key: &'p str,
}

/// Что видят проверки: исход процесса, его вывод и место вызова.
pub(crate) struct Check<'c> {
    pub exit_code: Option<i32>,
    /// Стандартный вывод процесса.
    pub text: &'c str,
    pub cwd: &'c Path,
    pub env: &'c IndexMap<String, String>,
    /// Пути, изменённые за шаг; `None` — состояние дерева снять не удалось.
    pub changed: Option<Vec<String>>,
    /// Каталог шага либо работы: в нём ложатся подкаталоги `script-N`.
    pub dir: &'c Path,
    pub attempt: u32,
    pub timeout: Duration,
    /// Сквозной счётчик вызовов предиката `script`.
    pub calls: &'c mut u32,
    /// Структурированный выход шага, если он есть.
    pub structured: Option<&'c Value>,
    /// Просьба об отмене, которую слушает работа.
    pub cancel: &'c AtomicBool,
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Отпечаток объявленных входов работы: пути и содержимое файлов.
fn hash_paths(dir: &Path, paths: &[String]) -> String {
    let mut sorted: Vec<&String> = paths.iter().collect();
    sorted.sort_by_cached_key(|path| path.encode_utf16().collect::<Vec<u16>>());
    let mut hash = Sha256::new();
    for relative in sorted {
        let full = dir.join(relative);
        hash.update(relative.as_bytes());
        hash.update([0]);
        if !full.exists() {
            hash.update("отсутствует".as_bytes());
        } else if full.is_dir() {
            hash.update("каталог".as_bytes());
        } else {
            hash.update(hex(&Sha256::digest(fs::read(&full).unwrap_or_default())).as_bytes());
        }
        hash.update(b"\n");
    }
    hex(&hash.finalize())[..40].to_string()
}

/// Переменная, которую шагу даёт сам движок: запреты `env_deny` её не вычёркивают.
fn is_engine_variable(name: &str) -> bool {
    name.starts_with("BURNEX_") || name.starts_with("STEPCAST_")
}

use crate::secrets::parse_env_file;

/// Пары имён: вычеркнутая переменная и шаблон запрета либо секрет.
type Pairs = Vec<(String, String)>;

impl Engine<'_> {
    /// Каталог шага: проход цикла, итерация `until`, затем сам шаг.
    fn step_dir(run: &JobRun, step: &Step) -> PathBuf {
        let mut dir = run.job_dir.join("steps");
        if let Some(pass) = run.pass {
            dir.push(format!("pass-{}", pass.iteration));
        }
        if let Some(attempt) = run.attempt {
            dir.push(format!("attempt-{attempt}"));
        }
        if let Some(iteration) = run.iteration {
            dir.push(format!("iter-{iteration}"));
        }
        dir.join(format!("{:02}-{}", step.common.index, step.common.id))
    }

    /// Окружение проверок шага (либо работы, когда шага нет) и переменные, вычеркнутые запретами `env_deny`.
    /// Значений секретов в нём нет: проверки и судья процессом шага не являются.
    pub(crate) fn step_env(&self, run: &JobRun, step: Option<&Step>, step_dir: Option<&Path>, attempt: u32) -> (IndexMap<String, String>, Vec<(String, String)>) {
        let (env, denied, _) = self.build_env(run, step, step_dir, attempt, false);
        (env, denied)
    }

    /// Окружение шага, вычеркнутое запретами `env_deny` и вычеркнутые переменные секретов (переменная и секрет).
    /// `grant` — окружение самого процесса шага: названные им секреты приходят значениями.
    fn build_env(&self, run: &JobRun, step: Option<&Step>, step_dir: Option<&Path>, attempt: u32, grant: bool) -> (IndexMap<String, String>, Pairs, Pairs) {
        let pipeline = self.pipeline;
        let job = run.job;
        let mut env: IndexMap<String, String> = self.base_env.iter().cloned().collect();
        for file in &pipeline.env_files {
            env.extend(parse_env_file(&self.project_root.join(file)));
        }
        let no_env = IndexMap::new();
        for layer in [&pipeline.env, &self.env_overrides, &job.env, step.map_or(&no_env, |step| &step.common.env)] {
            env.extend(layer.iter().map(|(name, value)| (name.clone(), value.clone())));
        }
        let text = |path: &Path| path.to_string_lossy().into_owned();
        let mut injected: Vec<(&str, String)> = vec![("RUN_ID", self.run_id.clone()), ("RUN_DIR", text(&self.run_dir)), ("BIN", self.bin_path.to_string()), ("JOB", job.id.clone()), ("JOB_DIR", text(&run.job_dir))];
        if let (Some(step), Some(step_dir)) = (step, step_dir) {
            injected.push(("STEP", step.common.id.clone()));
            injected.push(("STEP_DIR", text(step_dir)));
        }
        injected.push(("ATTEMPT", attempt.to_string()));
        injected.push(("JOB_ATTEMPT", run.attempt.unwrap_or(1).to_string()));
        injected.push(("JOB_ATTEMPT_MAX", js_number(job.attempts.max.0)));
        if let Some(pass) = run.pass {
            injected.push(("LOOP", pass.loop_id.clone()));
            injected.push(("LOOP_ITERATION", pass.iteration.to_string()));
            injected.push(("LOOP_ITERATION_MAX", js_number(pass.max_iterations)));
        }
        injected.push(("WORKSPACE", text(&run.cwd)));
        injected.push(("ARTIFACTS", text(&self.run_dir.join("artifacts"))));
        injected.push(("SCRATCH", text(&run.job_dir.join("scratch"))));
        match (step, step_dir) {
            (Some(Step { body: StepBody::Run { skip_exit_code, .. }, .. }), _) => {
                if let Some(code) = skip_exit_code {
                    injected.push(("SKIP_EXIT_CODE", js_number(code.0)));
                }
                injected.push(("JOB_OUTPUTS", text(&run.job_dir.join("outputs.env"))));
            }
            // Шаг `script` публикует через свой контракт: файлы входа и выхода.
            (Some(Step { body: StepBody::Script { skip_exit_code, .. }, .. }), Some(step_dir)) => {
                injected.push(("INPUT", text(&step_dir.join("input.json"))));
                injected.push(("OUTPUT", text(&step_dir.join("output.json"))));
                if let Some(code) = skip_exit_code {
                    injected.push(("SKIP_EXIT_CODE", js_number(code.0)));
                }
            }
            _ => {}
        }
        // Переменные движка идут под обоими именами: нынешним и прежним.
        for (name, value) in injected {
            env.insert(format!("BURNEX_{name}"), value.clone());
            env.insert(format!("STEPCAST_{name}"), value);
        }
        {
            let state = self.state();
            for dependency in self.graph.dependencies.get(&job.id).into_iter().flatten() {
                let Some(record) = state.records.get(dependency).filter(|record| record["status"] == "success") else { continue };
                for (key, value) in record["outputs"].as_object().into_iter().flatten() {
                    env.insert(needs_var_name(dependency, key), value.as_str().unwrap_or_default().to_string());
                }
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
        // Переменные объявленных секретов вычёркиваются; секреты, названные шагом, накладываются последними.
        let named: &[String] = step.filter(|_| grant).and_then(|step| step.common.secrets.as_deref()).unwrap_or_default();
        let mut withheld = Vec::new();
        let mut granted = Vec::new();
        for secret in &pipeline.secrets {
            match self.vault.secrets.get(&secret.name).filter(|_| named.contains(&secret.name)) {
                Some(value) => granted.push((secret.env.clone(), value.clone())),
                None => env.retain(|name, _| {
                    let hit = name_glob_matches(&secret.env, name);
                    if hit {
                        withheld.push((name.clone(), secret.name.clone()));
                    }
                    !hit
                }),
            }
        }
        env.extend(granted);
        (env, denied, withheld)
    }

    /// Исполнить шаг со всеми его попытками и дописать его запись к `steps`.
    pub(crate) fn run_step(&self, run: &JobRun, step: &Step, steps: &mut Vec<Value>, trail: &mut Trail) -> Result<StepDone> {
        let common = &step.common;
        let (job_id, step_id) = (&run.job.id, &common.id);
        let step_dir = Self::step_dir(run, step);
        make_dir(&step_dir)?;
        // Возобновление: план решает о шаге в первой попытке работы и в первом проходе цикла.
        let planned = self.resume.filter(|_| run.attempt.is_none_or(|attempt| attempt <= 1) && run.pass.is_none_or(|pass| pass.iteration == 1)).and_then(|plan| plan.decision(job_id, step_id));
        match planned {
            Some(Decision::Reuse(previous)) => return self.reuse_step(run, step, &step_dir, previous, steps, trail),
            Some(Decision::Skip(_)) => {
                let reason = format!("план возобновления считал работу {job_id} пропущенной условием, как в прошлом прогоне, а условие выполнилось — возобновите без переноса пропуска: burnex resume --from {job_id}");
                return Ok(StepDone { status: "violation", reason: Some(reason), cause: "expect_failed" });
            }
            _ => {}
        }
        // Отмена между шагами: перенесённый шаг ничего не исполняет, остальные не начинаются.
        if run.canceled() {
            return Ok(StepDone { status: "unstarted", reason: None, cause: "canceled" });
        }
        let continuing = match planned {
            Some(Decision::Continue(previous)) => Some(previous),
            _ => None,
        };
        let source = self.resume.map(|plan| plan.source_run_id.as_str()).unwrap_or_default();
        if let (Some(previous), StepBody::Agent { agent, session, .. }) = (continuing, &step.body) {
            self.continue_session(run, step_id, (agent, session), previous, source)?;
        }
        let root = &run.cwd;
        let tree_before = trail.last.clone();
        // Отпечаток входов: объявленные входы работы, иначе файлы, прочитанные шагом в прошлом прогоне, иначе всё дерево.
        let observed = self.resume.and_then(|plan| plan.observed(job_id, step_id));
        let fingerprint = match (&run.job.inputs[..], observed, &tree_before) {
            ([], None, None) => None,
            ([], None, Some(anchor)) => Some((anchor.id.clone(), "tree")),
            ([], Some(observed), _) => Some((hash_paths(root, observed), "observed")),
            (declared, ..) => Some((hash_paths(root, declared), "declared")),
        };
        if let Some(pass) = run.pass {
            self.state().loops.entry(pass.loop_id.clone()).or_default().executed = true;
        }
        self.event(json!({ "kind": "step.started", "job": job_id, "step": step_id, "attempt": 1 }))?;
        let started = std::time::Instant::now();

        // Ключ шага: по нему возобновление узнаёт, что шаг и его входы те же.
        // Оба входа ключа нераскрытые: раскрытие подставляет величины пространства `run`, свои у каждого прогона.
        let declared_step = run.declared.steps.iter().find(|declared| declared.common.id == *step_id).unwrap_or(step);
        let key = step_key_with(&job_lock_hash(self.pipeline, run.declared, self.engine_root), job_id, declared_step, fingerprint.as_ref().map(|(value, _)| value.as_str()), &|agent| self.config.backends.get(agent).map(|backend| backend.command.clone()), &self.upstream_for_key(job_id), self.engine_root);

        let place = Place { run, step, dir: &step_dir, tree_before: tree_before.as_ref(), trail, started, key: &key };
        // Шаг, перед которым потолок уже перейдён, не запускается.
        let Performed { status, reason, cause, attempts, number, extra, exceeded, structured } = match (self.exceeded(run, Some((step, started)), None), &step.body) {
            (Some(found), _) => Performed { status: "budget_exceeded", reason: Some(found.describe()), cause: "budget_exceeded", attempts: Vec::new(), number: 1, extra: Vec::new(), exceeded: Some(found), structured: None },
            (None, StepBody::Run { .. } | StepBody::Script { .. } | StepBody::Agent { .. }) if self.shadow && common.external == Some(true) => self.perform_shadow(&place)?,
            (None, StepBody::Run { .. } | StepBody::Script { .. }) => self.perform_run(&place)?,
            (None, StepBody::Agent { .. }) => self.perform_agent(&place)?,
            (None, StepBody::Plugin { name, fields }) if name == "decision" => self.perform_decision(&place, fields)?,
            (None, StepBody::Review { .. }) => self.perform_review(&place)?,
            (None, StepBody::Discuss { .. }) => self.perform_discuss(&place)?,
            (None, other) => bail!("шаг вида {} исполнитель не ведёт", other.kind()),
        };
        if let Some(found) = exceeded.as_ref().filter(|found| status == "budget_exceeded" || found.run) {
            self.state().exceeded.get_or_insert_with(|| json!({ "scope": found.scope, "dimension": found.dimension, "used": Num(found.used), "limit": Num(found.limit), "at": iso(now_ms()), "job": job_id, "step": step_id }));
        }

        let tree_after = self.bookkeep(job_id, Some(step_id), "снятие якоря", || trail.capture().ok_or_else(|| anyhow::anyhow!("состояние дерева снять не удалось")))?;
        if let (Some(before), Some(after)) = (&tree_before, &tree_after)
            && let Some(patch) = trail.diff(before, after)
        {
            atomic_write(&step_dir.join("diff.patch"), &patch)?;
        }
        let mut record = json!({ "id": step_id, "index": common.index, "kind": step.body.kind(), "key": key, "status": status });
        match &tree_after {
            Some(anchor) => {
                record["tree_id"] = json!(anchor.id);
                record["anchor_kind"] = json!(anchor.kind.name());
            }
            None => record["anchor_missing"] = json!("якорь состояния дерева снять не удалось"),
        }
        if let Some(before) = &tree_before {
            record["tree_before"] = json!(before.id);
        }
        if let Some((value, origin)) = &fingerprint {
            record["inputs_fingerprint"] = json!(value);
            record["inputs_origin"] = json!(origin);
        }
        if let Some(reason) = &reason {
            record["reason"] = json!(reason);
        }
        if matches!(status, "failed" | "canceled" | "budget_exceeded") {
            record["cause"] = json!(cause);
        }
        // Поля вида шага: сессия агента идёт перед попытками, остальное — после.
        for (key, value) in extra.iter().filter(|(key, _)| *key == "session") {
            record[*key] = value.clone();
        }
        // Оборванная попытка исходного прогона — первая в записи продолжившего шага.
        let carried = continuing.and_then(|previous| previous["attempts"].as_array()?.last().cloned()).map(|mut attempt| {
            attempt["carried_from"] = json!(source);
            attempt
        });
        record["attempts"] = carried.into_iter().chain(attempts).collect();
        for (key, value) in extra.iter().filter(|(key, _)| *key != "session") {
            record[*key] = value.clone();
        }
        if continuing.is_some() {
            record["continued_from"] = json!(source);
        }
        // Выходы, которые шаг добавил или сменил, записываются и в его запись.
        let policy = OutputPolicy { env_deny: self.pipeline.env_deny.clone(), secret_envs: self.pipeline.secrets.iter().map(|secret| secret.env.clone()).collect() };
        let violation = match parse_job_outputs(job_id, &fs::read_to_string(run.job_dir.join("outputs.env")).unwrap_or_default(), &policy) {
            Ok(incoming) => {
                let mut state = self.state();
                let known = state.records.get(job_id).and_then(|record| record["outputs"].as_object()).cloned().unwrap_or_default();
                let published: Map<String, Value> = incoming.into_iter().filter(|(key, value)| known.get(key) != Some(value)).collect();
                if !published.is_empty() {
                    let mut outputs = known;
                    outputs.extend(published.clone());
                    if let Some(job_record) = state.records.get_mut(job_id) {
                        job_record["outputs"] = Value::Object(outputs);
                    }
                    record["outputs"] = Value::Object(published);
                }
                None
            }
            Err(violation) => Some(violation),
        };
        // Данные работы пишет её шаг (`burnex data`), в запись работы их складывает исполнитель — только объявленные ключи.
        let violation = [self.fold_job_data(run), violation].into_iter().flatten().reduce(|left, right| format!("{left}; {right}"));
        self.write(&step_dir.join("step.json"), &document(&record))?;
        steps.push(record);
        // Файл выхода скрипт пишет сам; остальным видам его пишет исполнитель.
        if let Some(value) = structured {
            if !matches!(step.body, StepBody::Script { .. } | StepBody::Plugin { .. }) {
                atomic_write(&step_dir.join("output.json"), &document(&value))?;
            }
            trail.structured = Some((step_id.clone(), value));
        }
        self.record_steps(job_id, steps)?;

        let mut event = json!({ "kind": "step.finished", "job": job_id, "step": step_id, "attempt": number, "status": status });
        if let Some(reason) = &reason {
            event["reason"] = json!(reason);
        }
        self.event(event)?;
        self.refresh("running")?;
        if let Some(violation) = violation {
            return Ok(StepDone { status: "violation", reason: Some(violation), cause: "expect_failed" });
        }
        Ok(StepDone { status, reason, cause })
    }

    /// Выходы работ выше по графу, как они входят в ключ шага: по порядку имён.
    pub(crate) fn upstream_for_key(&self, job: &str) -> Value {
        let mut above: Vec<Value> = self.upstream_outputs(job).into_iter().map(|(job, _, value)| json!({ "job": job, "value": value })).collect();
        above.sort_by(|left, right| left["job"].as_str().cmp(&right["job"].as_str()));
        Value::Array(above)
    }

    /// Выходы работ выше по графу, в порядке их публикации.
    pub(crate) fn upstream_outputs(&self, job: &str) -> Vec<(String, String, Value)> {
        let Some(above) = self.graph.upstream.get(job) else { return Vec::new() };
        self.state().outputs.iter().filter(|(owner, ..)| above.contains(owner)).cloned().collect()
    }

    /// Перенести шаг прошлого прогона: его запись, выходы и состояние дерева после него.
    fn reuse_step(&self, run: &JobRun, step: &Step, step_dir: &Path, previous: &Value, steps: &mut Vec<Value>, trail: &mut Trail) -> Result<StepDone> {
        let job_id = &run.job.id;
        let source = self.resume.map(|plan| plan.source_run_id.as_str()).unwrap_or_default();
        let mut record = previous.clone();
        record["reused_from"] = json!(source);
        self.write(&step_dir.join("step.json"), &document(&record))?;
        self.event(json!({ "kind": "step.reused", "job": job_id, "step": record["id"], "source": source }))?;
        if let Some(outputs) = record["outputs"].as_object() {
            self.update_record(job_id, |job| {
                let mut known = job["outputs"].as_object().cloned().unwrap_or_default();
                known.extend(outputs.clone());
                job["outputs"] = Value::Object(known);
            });
        }
        if let Some(id) = record["tree_id"].as_str() {
            let kind = Kind::parse(record["anchor_kind"].as_str());
            trail.last = Some(Anchor { kind, id: id.to_string() });
        }
        let succeeded = record["status"] == "success";
        steps.push(record);
        self.record_steps(job_id, steps)?;
        // Данные работы, перенесённые из исходного прогона, складываются в её запись так же, как после исполненного шага.
        let violation = self.fold_job_data(run);
        self.refresh("running")?;
        if let Some(violation) = violation {
            return Ok(StepDone { status: "violation", reason: Some(violation), cause: "expect_failed" });
        }
        // Перенесённый шаг не исполнялся, структурированного выхода у него в этом прогоне нет: файл выхода
        // переносится из исходного прогона — единственный источник `output.from`, когда работа перенесена не целиком.
        let structural = match &step.body {
            StepBody::Run { output_schema_path, .. } => output_schema_path.is_some(),
            _ => true,
        };
        if let (true, true, Some(plan)) = (structural, succeeded, self.resume) {
            let step_id = &step.common.id;
            let transferred = crate::review::find_step_dir(&plan.source_dir.join("jobs").join(job_id), step_id).and_then(|dir| fs::read_to_string(dir.join("output.json")).ok()).and_then(|raw| {
                self.write(&step_dir.join("output.json"), &raw).ok()?;
                serde_json::from_str::<Value>(&raw).ok()
            });
            match (&transferred, plan.outputs.get(job_id)) {
                (Some(value), _) => trail.structured = Some((step_id.clone(), value.clone())),
                // Выход работы, перенесённой целиком, шагу не принадлежит: имени шага у него нет.
                (None, Some(value)) => trail.structured = Some((String::new(), value.clone())),
                (None, None) => {}
            }
            // Перенос названного шага мог не удаться: иначе работа опубликовала бы выходом результат другого шага.
            if run.job.output.as_ref().is_some_and(|output| output.from.as_ref() == Some(step_id)) {
                trail.output_missing = transferred.is_none();
                trail.structured_from = transferred;
            }
        }
        Ok(StepDone { status: "success", reason: None, cause: "" })
    }

    /// Окружение попытки шага; о вычеркнутой переменной прогон сообщает однажды.
    pub(crate) fn attempt_env(&self, run: &JobRun, step: &Step, step_dir: &Path, number: u32) -> Result<IndexMap<String, String>> {
        let (env, denied, withheld) = self.build_env(run, Some(step), Some(step_dir), number, true);
        let scope = format!("jobs.{}.steps.{}", run.job.id, step.common.id);
        for (name, pattern) in denied {
            if self.state().reported_denials.insert(format!("{name}|{pattern}")) {
                self.event(json!({ "kind": "env.denied", "name": name, "pattern": pattern, "scope": scope }))?;
            }
        }
        // О вычеркнутой переменной секрета, которого шаг не называл, сказано однажды на шаг.
        for (name, secret) in withheld {
            if self.state().reported_withheld.insert(format!("{name}|{scope}")) {
                self.event(json!({ "kind": "env.withheld", "name": name, "secret": secret, "scope": scope }))?;
            }
        }
        Ok(env)
    }

    /// Попытки командного шага.
    /// Сложить `data.json` работы в её запись. Необъявленный ключ — файл написан в обход команды: причина отказа работы.
    fn fold_job_data(&self, run: &JobRun) -> Option<String> {
        let job = run.job;
        let raw: Map<String, Value> = fs::read_to_string(run.job_dir.join("data.json")).ok().and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default();
        let key_fits = |key: &str| !key.is_empty() && key.chars().all(|sign| sign.is_ascii_alphanumeric() || sign == '_' || sign == '-');
        let (data, rejected): (Vec<_>, Vec<_>) = raw.into_iter().filter(|(key, value)| value.is_string() && key_fits(key)).partition(|(key, _)| job.data.contains(key));
        if !data.is_empty()
            && let Some(record) = self.state().records.get_mut(&job.id)
        {
            record["data"] = Value::Object(data.into_iter().collect());
        }
        let (key, _) = rejected.first()?;
        let declared = if job.data.is_empty() { "объявленный состав пуст".to_string() } else { format!("объявлены {}", job.data.join(", ")) };
        Some(format!("работа {} не объявляла ключ данных «{key}»: {declared}", job.id))
    }

    fn perform_run(&self, place: &Place) -> Result<Performed> {
        let Place { run, step, dir: step_dir, tree_before, trail, started, .. } = *place;
        let common = &step.common;
        let (job_id, step_id) = (&run.job.id, &common.id);
        let root = &run.cwd;
        let output_path = step_dir.join("output.json");
        let mut extra: Vec<(&'static str, Value)> = Vec::new();
        // Отказ до запуска процесса: одна окончательная попытка, повтор значения не исправит.
        let refused = |predicate: &str, reason: String, extra: Vec<(&'static str, Value)>| -> Result<Performed> {
            let now = iso(now_ms());
            let results = json!([{ "predicate": predicate, "passed": false, "hard": true, "detail": reason }]);
            self.write(&step_dir.join("expect.json"), &document(&json!({ "attempt": 1, "results": results })))?;
            let attempt = json!({ "attempt": 1, "status": "failed", "reason": reason, "started_at": now, "finished_at": iso(now_ms()), "exit_code": null });
            Ok(Performed { status: "failed", reason: Some(reason), cause: "spawn_failed", attempts: vec![attempt], number: 1, extra, exceeded: None, structured: None })
        };
        let (argv, through_shell, skip_exit_code, schema_path, script): (Vec<String>, bool, _, _, Option<&burnex_document::model::ResolvedScript>) = match &step.body {
            StepBody::Run { command, shell, skip_exit_code, output_schema_path, .. } => {
                let (argv, through_shell) = match (command.as_str(), shell.as_ref().filter(|shell| !shell.is_empty())) {
                    (Some(text), Some(shell)) => (shell.iter().cloned().chain([text.to_string()]).collect(), false),
                    (Some(text), None) => (vec![text.to_string()], true),
                    (None, _) => (command.as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_string).collect(), false),
                };
                (argv, through_shell, skip_exit_code, output_schema_path, None)
            }
            StepBody::Script { skip_exit_code, input, output_schema_path, outcome, uses, .. } => {
                extra = script_records(&step.body);
                let resolved = match outcome {
                    ScriptOutcome::Unresolved(unresolved) => return refused("spawn_failed", describe_script_unresolved(unresolved, uses.as_ref()), extra),
                    ScriptOutcome::Resolved(resolved) => resolved,
                };
                let input = input.clone().unwrap_or_else(|| json!({}));
                // Параметры `uses` проверяются по окончательным значениям.
                if let Some(uses) = uses
                    && let Some(schema) = &uses.params_schema
                    && let Some(detail) = remarks_text(schema, &input)
                {
                    let unresolved = burnex_document::model::ScriptUnresolved::ParamsInvalid { name: uses.name.clone(), manifest_path: uses.manifest_path.clone().unwrap_or_default(), detail };
                    return refused("params_schema", describe_script_unresolved(&unresolved, None), extra);
                }
                atomic_write(&step_dir.join("input.json"), &document(&input))?;
                let mut argv = resolved.argv.clone();
                // В журнале и ключе шага — имя, а исполняет тот же файл, что ведёт прогон.
                if resolved.runner == SANDBOX_RUNNER {
                    argv[0] = own_binary();
                }
                (argv, false, skip_exit_code, output_schema_path, Some(resolved))
            }
            _ => bail!("шаг не командный"),
        };
        let mut structured: Option<Value> = None;
        if argv.first().is_none_or(String::is_empty) {
            bail!("Пустая команда шага");
        }

        // Попытки: отказ любой природы повторяется, пока попытки не кончились; пропуск и отмена окончательны.
        // Исполнение повторяется целиком, если судья упёрся в окно лимита и его сброс переждали.
        let max = (common.attempts.max.0 as u32).max(1);
        loop {
        let mut attempts: Vec<Value> = Vec::new();
        let (mut status, mut reason, mut cause) = ("failed", None, "expect_failed");
        let mut number = 0;
        let mut script_calls = 0;
        let mut judge_calls = 0;
        // Отказ бэкенда добирается до командного шага только через судью.
        let mut refused: Option<crate::backend::Refusal> = None;
        let mut exceeded: Option<Exceeded> = None;
        while number < max && status == "failed" && refused.is_none() && (number == 0 || !run.canceled()) {
            number += 1;
            let env = self.attempt_env(run, step, step_dir, number)?;
            let suffix = if number == 1 { String::new() } else { format!(".{number}") };
            let started_at = iso(now_ms());
            // Выход прошлой попытки не должен выдаться за результат нынешней.
            structured = None;
            if script.is_some() {
                let _ = fs::remove_file(&output_path);
            }
            let ended = run_process(
                &Spawn {
                    argv: &argv,
                    shell: through_shell,
                    cwd: root,
                    env: &env,
                    timeout: Duration::from_millis(common.timeout_ms.0 as u64),
                    stdout: &step_dir.join(format!("stdout{suffix}.log")),
                    stderr: &step_dir.join(format!("stderr{suffix}.log")),
                    stdin: None,
                    mask: self.masker(),
                    grace: GRACE,
                    stall: Some((Duration::from_millis(self.config.defaults.stall_timeout_ms.0 as u64), &|silent| self.stalled(run, step, silent))),
                },
                run.cancel,
            )?;
            let exit_code = match ended {
                Ended::Exited(code) => code,
                _ => None,
            };

            let skip = skip_exit_code.filter(|code| matches!(ended, Ended::Exited(Some(exit)) if f64::from(exit) == code.0));
            let outcome = |predicate: &str, detail: String| vec![json!({ "predicate": predicate, "passed": false, "hard": true, "detail": detail })];
            let results: Vec<Value> = match ended {
                _ if skip.is_some() => vec![json!({ "predicate": "skip_exit_code", "passed": true, "hard": true, "expected": skip, "actual": exit_code })],
                Ended::Timeout { force_killed } => outcome("timeout", format!("Шаг не завершился за {} мс{}", js_number(common.timeout_ms.0), if force_killed { " и был добит" } else { "" })),
                Ended::Canceled | Ended::Aborted(_) => outcome("canceled", "Прогон отменён".to_string()),
                Ended::SpawnFailed => outcome(
                    "spawn_failed",
                    match script {
                        Some(script) => format!("Раннер {runner} не удалось запустить: команда «{}» недоступна. Установите {runner} либо объявите runners.{runner}.command", script.argv.first().unwrap_or(&script.runner), runner = script.runner),
                        None => "Процесс шага не удалось запустить: проверьте команду и её доступность".to_string(),
                    },
                ),
                Ended::Exited(_) => {
                    // Проверки видят окружение первой попытки, как у движка.
                    // Проверки идут с окружением первой попытки и без значений секретов, названных шагом.
                    let check_env = if number == 1 && step.common.secrets.as_ref().is_none_or(Vec::is_empty) { env } else { self.step_env(run, Some(step), Some(step_dir), 1).0 };
                    let text = captured_log(&step_dir.join(format!("stdout{suffix}.log")));
                    // Изменённые пути нужны только проверке границ.
                    let bounded = common.expect.iter().any(|predicate| matches!(predicate, Predicate::ChangedOnly { .. }));
                    let changed = tree_before.filter(|_| bounded).and_then(|before| trail.changed_since(before));
                    let failure = |detail: String| json!({ "predicate": "output_schema", "passed": false, "hard": true, "detail": detail });
                    // Промах контракта скрипта дописывается к проверкам последним: причиной остаётся настоящий отказ.
                    let mut contract = None;
                    let mut unparsed = None;
                    match (script, schema_path) {
                        (None, Some(_)) => match parse_json(text.trim()) {
                            Ok(value) => structured = Some(value),
                            Err(error) => unparsed = Some(failure(format!("шаг {step_id} объявляет output_schema, но stdout не разбирается как JSON: {error}"))),
                        },
                        (Some(_), _) => match (fs::read_to_string(&output_path), schema_path) {
                            (Err(_), None) => {}
                            (Err(_), Some(_)) => contract = Some(failure(format!("шаг {step_id} объявляет output_schema, но файл выхода не записан"))),
                            (Ok(written), _) => match parse_json(&written) {
                                Err(error) => contract = Some(failure(format!("шаг {step_id} записал файл выхода, не разбираемый как JSON: {error}"))),
                                Ok(value) => match schema_path.as_ref().map_or(Ok(None), |path| schema_remarks(Path::new(path), &value))? {
                                    Some(detail) => contract = Some(failure(format!("шаг {step_id} записал выход не по output_schema:\n{detail}"))),
                                    None => structured = Some(value),
                                },
                            },
                        },
                        (None, None) => {}
                    }
                    match unparsed {
                        Some(unparsed) => vec![unparsed],
                        None => {
                            let check = Check { exit_code, text: &text, cwd: root, env: &check_env, changed, dir: step_dir, attempt: number, timeout: Duration::from_millis(common.timeout_ms.0 as u64), calls: &mut script_calls, structured: structured.as_ref(), cancel: run.cancel };
                            let mut results = self.evaluate_step(&common.expect, check)?;
                            match contract {
                                // Судьи по промаху контракта не зовутся: отказ попытки уже решён.
                                Some(contract) => results.push(contract),
                                None if common.expect.iter().any(|predicate| matches!(predicate, Predicate::Judge { .. })) => {
                                    // Командный шаг сам расхода не несёт: расход попытки — расход её судей.
                                    let judge_env = self.step_env(run, Some(step), Some(step_dir), number).0;
                                    let trial = crate::judge::Trial { run, step, started, dir: step_dir, task: crate::judge::describe_task(step), text: &text, structured: structured.clone().or_else(|| Some(Value::String(text.clone()))), attempt: number, timeout: Duration::from_millis(common.timeout_ms.0 as u64), env: &judge_env };
                                    (results, refused) = self.judge_pass(&trial, &common.expect, results, &mut judge_calls, &mut None, &mut exceeded)?;
                                    self.check_cost_unreported(run, step, number)?;
                                }
                                None => {}
                            }
                            results
                        }
                    }
                }
            };
            let failed = results.iter().find(|result| result["passed"] == false && result["hard"] == true);
            reason = match skip {
                Some(code) => Some(format!("шаг объявил пропуск: код {}", js_number(code.0))),
                None => failed.map(|failed| failed["detail"].as_str().or(failed["predicate"].as_str()).unwrap_or_default().to_string()),
            };
            status = match (skip, ended, failed) {
                (Some(_), ..) => "skipped",
                (_, Ended::Canceled, _) => "canceled",
                // Проверку оборвала отмена: отказ говорит о ней, а не о шаге.
                (.., Some(_)) if run.canceled() => "canceled",
                (.., Some(_)) => "failed",
                _ => "success",
            };
            cause = match failed.and_then(|failed| failed["predicate"].as_str()) {
                Some("timeout") => "timeout",
                Some("spawn_failed") => "spawn_failed",
                Some("canceled") => "canceled",
                _ if status == "canceled" => "canceled",
                _ => "expect_failed",
            };
            if skip.is_none() {
                for result in results.iter().filter(|result| result["passed"] == false && result["hard"] == true) {
                    let detail = result["detail"].as_str().unwrap_or_default().to_string();
                    self.event(json!({ "kind": "expect.failed", "job": job_id, "step": step_id, "attempt": number, "predicate": result["predicate"], "detail": detail }))?;
                }
            }
            self.write(&step_dir.join("expect.json"), &document(&json!({ "attempt": number, "results": results })))?;

            let mut attempt = json!({ "attempt": number, "status": status });
            if let Some(reason) = &reason {
                attempt["reason"] = json!(reason);
            }
            attempt["started_at"] = json!(started_at);
            attempt["finished_at"] = json!(iso(now_ms()));
            attempt["exit_code"] = json!(exit_code);
            attempts.push(attempt);
        }
        // Командный шаг сам расхода не несёт: потолок мог перейти его судья либо время.
        let exceeded = exceeded.or_else(|| self.exceeded(run, Some((step, started)), None));
        if let Some(refusal) = &refused {
            match self.backend_refused(run, step, number, refusal)? {
                crate::wait::Refused::Retry => continue,
                crate::wait::Refused::Final(outcome, why, halt) => (status, reason, cause) = (outcome, why, halt),
            }
        }
        return Ok(Performed { status, reason, cause, attempts, number, extra, exceeded, structured: structured.filter(|_| status == "success" || status == "failed") });
        }
    }

    /// Шаг молчит дольше объявленного: записать и ждать дальше.
    pub(crate) fn stalled(&self, run: &JobRun, step: &Step, silent: Duration) {
        // Отказ записи журнала покажет следующее же событие шага.
        drop(self.event(json!({ "kind": "step.stalled", "job": run.job.id, "step": step.common.id, "silent_ms": silent.as_millis() as u64 })));
    }

    /// Проверки командного шага: без объявленных шаг обязан завершиться кодом 0, объявленные заменяют это правило.
    pub(crate) fn evaluate_step(&self, expect: &[Predicate], check: Check) -> Result<Vec<Value>> {
        if expect.is_empty() {
            return self.evaluate(&[Predicate::ExitCode { value: Num(0.0) }], check);
        }
        self.evaluate(expect, check)
    }

    /// Проверки по порядку объявления.
    pub(crate) fn evaluate(&self, expect: &[Predicate], check: Check) -> Result<Vec<Value>> {
        let Check { exit_code, cwd, env, .. } = check;
        let mut results = Vec::new();
        // Результат проверки: подробность пишется только у непрошедшей.
        let verdict = |name: &str, passed: bool, expected: Value, detail: &dyn Fn() -> String| {
            let mut result = json!({ "predicate": name, "passed": passed, "hard": true, "expected": expected });
            if !passed {
                result["detail"] = json!(detail());
            }
            result
        };
        for predicate in expect {
            results.push(match predicate {
                Predicate::ExitCode { value } => {
                    let passed = exit_code.map(f64::from) == Some(value.0);
                    let mut result = json!({ "predicate": "exit_code", "passed": passed, "hard": true, "expected": value, "actual": exit_code });
                    if !passed {
                        result["detail"] = json!(format!("код возврата {} вместо {}", exit_code.map_or_else(|| "нет".to_string(), |code| code.to_string()), js_number(value.0)));
                    }
                    result
                }
                Predicate::FileExists { path } => verdict("file_exists", cwd.join(path).exists(), json!(path), &|| format!("файл не найден: {path}")),
                // Структурированного вывода у командного шага без `output_schema` нет.
                Predicate::Schema { path } => match check.structured {
                    None => verdict("schema", false, json!(path), &|| "шаг не произвёл структурированного вывода".to_string()),
                    Some(value) => {
                        let remarks = schema_remarks(&cwd.join(path), value)?;
                        verdict("schema", remarks.is_none(), json!(path), &|| remarks.clone().unwrap_or_default())
                    }
                },
                Predicate::Matches { pattern } => {
                    let found = found_in(pattern, check.text)?;
                    verdict("matches", found, json!(pattern), &|| format!("в выводе нет совпадения с {pattern}"))
                }
                Predicate::NotMatches { pattern } => {
                    let found = found_in(pattern, check.text)?;
                    verdict("not_matches", !found, json!(pattern), &|| format!("в выводе найдено запрещённое совпадение с {pattern}"))
                }
                Predicate::ChangedOnly { globs } => match &check.changed {
                    None => json!({ "predicate": "changed_only", "passed": true, "hard": false, "detail": "не вычислен: состояние рабочего дерева снять не удалось", "expected": globs }),
                    Some(changed) => {
                        let outside: Vec<&String> = changed.iter().filter(|path| !globs.iter().any(|glob| glob_matches(glob, path))).collect();
                        let mut result = json!({ "predicate": "changed_only", "passed": outside.is_empty(), "hard": true, "expected": globs });
                        if !outside.is_empty() {
                            result["actual"] = json!(outside);
                            result["detail"] = json!(format!("за объявленные границы вышли: {}", outside.iter().map(|path| path.as_str()).collect::<Vec<_>>().join(", ")));
                        }
                        result
                    }
                },
                Predicate::Cmd { command } => {
                    // Оба потока — одним, в порядке появления; в каталоге шага вывод проверки не остаётся.
                    let mut output = String::new();
                    let mut on_line = |line: &str| {
                        // Подробность несёт только начало вывода: остальное незачем и копить.
                        if output.len() <= CAPTURE_LIMIT * 3 {
                            output.push_str(line);
                            output.push('\n');
                        }
                        false
                    };
                    let sink = Path::new("/dev/null");
                    let argv = [format!("exec 2>&1; {command}")];
                    let ended = watch_process(&Spawn { argv: &argv, shell: true, cwd, env, timeout: check.timeout, stdout: sink, stderr: sink, stdin: None, mask: self.masker(), grace: GRACE, stall: None }, check.cancel, Some(&mut on_line))?;
                    let code = match ended {
                        Ended::Exited(code) => code,
                        _ => None,
                    };
                    let mut result = json!({ "predicate": "cmd", "passed": code == Some(0), "hard": true, "expected": command, "actual": code });
                    if code != Some(0) {
                        let stopped = match ended {
                            Ended::Timeout { .. } => format!("проверка не завершилась за {} мс\n", check.timeout.as_millis()),
                            Ended::Canceled => "прогон отменён\n".to_string(),
                            _ => String::new(),
                        };
                        result["detail"] = json!(format!("{command}:\n{stopped}{}", captured(output).trim()));
                    }
                    result
                }
                Predicate::Script { path, outcome } => match outcome {
                    ScriptOutcome::Unresolved(unresolved) => verdict(if matches!(unresolved, burnex_document::model::ScriptUnresolved::CheckUnavailable { .. }) { "check" } else { "script" }, false, json!(path), &|| describe_script_unresolved(unresolved, None)),
                    ScriptOutcome::Resolved(script) => {
                        let packaged = script.runner == SANDBOX_RUNNER;
                        *check.calls += 1;
                        let dir = check.dir.join(format!("script-{}", check.calls));
                        make_dir(&dir)?;
                        let suffix = if check.attempt == 1 { String::new() } else { format!(".{}", check.attempt) };
                        let (input, output) = (dir.join("input.json"), dir.join("output.json"));
                        let mut told = json!({ "exit_code": exit_code, "stdout": check.dir.join(format!("stdout{suffix}.log")), "stderr": check.dir.join(format!("stderr{suffix}.log")) });
                        if let Some(structured) = check.structured {
                            told["structured"] = structured.clone();
                        }
                        let mut argv = script.argv.clone();
                        // Проверка пакета файлов шага не видит: вывод приходит ей во входе.
                        if packaged {
                            told["text"] = json!(check.text);
                            argv[0] = own_binary();
                        }
                        atomic_write(&input, &document(&told))?;
                        let mut script_env = env.clone();
                        for (name, value) in [("INPUT", &input), ("OUTPUT", &output)] {
                            for prefix in ["BURNEX_", "STEPCAST_"] {
                                script_env.insert(format!("{prefix}{name}"), value.to_string_lossy().into_owned());
                            }
                        }
                        let ended = run_process(&Spawn { argv: &argv, shell: false, cwd, env: &script_env, timeout: check.timeout, stdout: &dir.join("stdout.log"), stderr: &dir.join("stderr.log"), stdin: None, mask: self.masker(), grace: GRACE, stall: None }, check.cancel)?;
                        let code = match ended {
                            Ended::Exited(code) => code,
                            _ => None,
                        };
                        // Причину отказа скрипт называет сам в `output.json`.
                        let told = || fs::read_to_string(&output).ok().and_then(|text| serde_json::from_str::<Value>(&text).ok()).and_then(|value| value["reason"].as_str().map(str::to_string));
                        verdict(if packaged { "check" } else { "script" }, code == Some(0), json!(path), &|| told().unwrap_or_else(|| format!("код возврата {}", code.map_or_else(|| "нет".to_string(), |code| code.to_string()))))
                    }
                },
                // Целостность памяти: шаг валит только красное нарушение, жёлтое видно в подробности.
                Predicate::KnowledgeValid => match self.knowledge_source(cwd)? {
                    None => json!({ "predicate": "knowledge_valid", "passed": true, "hard": false, "detail": "не вычислен: практика памяти не объявлена" }),
                    Some(source) => {
                        let verdict = source.check(false)?;
                        let describe = |level: burnex_knowledge::Level| {
                            let found: Vec<String> = verdict.problems.iter().filter(|problem| problem.level == level).map(|problem| format!("{}: {}", problem.id.as_ref().map_or_else(|| problem.kind.clone(), |id| format!("{id} ({})", problem.kind)), problem.detail)).collect();
                            (found.len(), found.join("; "))
                        };
                        let ((red, red_detail), (yellow, yellow_detail)) = (describe(burnex_knowledge::Level::Red), describe(burnex_knowledge::Level::Yellow));
                        let mut result = json!({ "predicate": "knowledge_valid", "passed": red == 0, "hard": true, "expected": "память без красных нарушений" });
                        if red > 0 {
                            result["actual"] = json!(red);
                            result["detail"] = json!(red_detail);
                        } else if yellow > 0 {
                            result["detail"] = json!(format!("устаревает: {yellow_detail}"));
                        }
                        result
                    }
                },
                // Судью зовёт второй проход попытки; у проверки цикла его нет.
                Predicate::Judge { claim, .. } => crate::judge::placeholder(claim),
            });
        }
        Ok(results)
    }
}
