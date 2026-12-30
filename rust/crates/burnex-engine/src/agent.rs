//! Шаг агента: запуск бэкенда `claude`, разбор его потока, сессии и расход попытки.
//! Перенос `run/exec/agentStep.ts`, участка `runAgentStep` и адаптера `backends/claude`.

use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use burnex_base::units::{Num, js_number};
use burnex_document::config::typed::BackendConfig;
use burnex_document::model::{Attempts, Permissions, StepBody};
use burnex_journal::atomic_write;
use burnex_journal::clock::{iso, now_ms};
use serde_json::{Map, Value, json};

use crate::process::{Ended, Spawn, watch_process};
use crate::step::Place;
use crate::usage::Exceeded;
use crate::step::{Check, Performed};
use crate::{Engine, document};

/// Бэкенды, чей поток исполнитель умеет разбирать.
pub(crate) const BACKENDS: &[&str] = &["claude"];

/// Разрешение, без которого агент в строгом режиме не опубликует данные работы.
const DATA_COMMAND_PERMISSION: &str = "Bash(burnex data *)";
/// Инструменты, чтение которыми считается наблюдённым входом шага.
const READING_TOOLS: &[&str] = &["Read", "Grep", "Glob", "NotebookRead"];

/// Сессии прогона: какой диалог продолжает шаг и сколько он уже стоил.
#[derive(Default)]
pub(crate) struct Sessions {
    started: HashMap<String, String>,
    costs: HashMap<String, f64>,
}

impl Sessions {
    /// Сессия псевдонима: начатая продолжается, иначе заводится новая.
    fn acquire(&mut self, alias: &str) -> (String, bool) {
        if let Some(id) = self.started.get(alias) {
            return (id.clone(), true);
        }
        let id = uuid();
        self.started.insert(alias.to_string(), id.clone());
        (id, false)
    }
}

/// Случайный идентификатор сессии (UUID версии 4).
fn uuid() -> String {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).expect("источник случайности");
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    format!("{}-{}-{}-{}-{}", &hex[..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..])
}

/// Расход попытки, как он пишется в запись шага.
#[derive(Clone, Default)]
struct Usage {
    backend: String,
    model: Option<String>,
    tokens: [Option<f64>; 4],
    wallclock_ms: f64,
    rate_limits: Option<Value>,
    reported_cost_usd: Option<f64>,
    session_cost_usd: Option<f64>,
    peak_prefix_tokens: Option<f64>,
}

const TOKEN_FIELDS: [&str; 4] = ["tokens_in", "tokens_out", "cache_read", "cache_write"];

impl Usage {
    /// Значения, пришедшие от бэкенда, заменяют прежние.
    fn merge(&mut self, patch: &Map<String, Value>) {
        for (index, field) in TOKEN_FIELDS.iter().enumerate() {
            if let Some(value) = patch.get(*field).and_then(Value::as_f64) {
                self.tokens[index] = Some(value);
            }
        }
    }

    /// Расход одного сообщения прибавляется: итог придёт последней записью.
    fn add(&mut self, patch: &Map<String, Value>) {
        let read = |field: &str| patch.get(field).and_then(Value::as_f64);
        for (index, field) in TOKEN_FIELDS.iter().enumerate() {
            if let Some(value) = read(field) {
                self.tokens[index] = Some(self.tokens[index].unwrap_or(0.0) + value);
            }
        }
        // Префикс сообщения: всё, что модель прочла на этом ходу.
        if read("tokens_in").is_some() || read("cache_read").is_some() || read("cache_write").is_some() {
            let prefix = read("tokens_in").unwrap_or(0.0) + read("cache_read").unwrap_or(0.0) + read("cache_write").unwrap_or(0.0);
            self.peak_prefix_tokens = Some(self.peak_prefix_tokens.map_or(prefix, |peak| peak.max(prefix)));
        }
    }

    fn document(&self) -> Value {
        let mut usage = json!({ "backend": self.backend });
        if let Some(model) = &self.model {
            usage["model"] = json!(model);
        }
        for (index, field) in TOKEN_FIELDS.iter().enumerate() {
            usage[*field] = json!(self.tokens[index].map(Num));
        }
        usage["wallclock_ms"] = json!(Num(self.wallclock_ms));
        if let Some(limits) = &self.rate_limits {
            usage["rate_limits"] = limits.clone();
        }
        if let Some(total) = self.session_cost_usd {
            usage["session_cost_usd"] = json!(Num(total));
        }
        // Цена, сообщённая бэкендом, и есть цена вызова; каталог цен исполнитель не ведёт.
        if let Some(cost) = self.reported_cost_usd {
            usage["reported_cost_usd"] = json!(Num(cost));
            usage["cost_usd"] = json!(Num(cost));
            usage["cost_source"] = json!("reported");
        }
        if let Some(peak) = self.peak_prefix_tokens {
            usage["peak_prefix_tokens"] = json!(Num(peak));
        }
        usage
    }
}

/// Отказ самого бэкенда: окно подписки либо аутентификация.
struct Refusal {
    class: &'static str,
    message: String,
    status_code: Option<i64>,
    reset_at: Option<i64>,
}

impl Refusal {
    fn document(&self) -> Value {
        let mut refusal = json!({ "class": self.class, "message": self.message });
        if let Some(code) = self.status_code {
            refusal["statusCode"] = json!(code);
        }
        if let Some(at) = self.reset_at {
            refusal["resetAt"] = json!(at);
        }
        refusal
    }

    fn describe(&self) -> String {
        if self.class == "unauthenticated" {
            return format!("отказ аутентификации бэкенда: {}. Обновите аутентификацию бэкенда и возобновите прогон командой burnex resume.", self.message);
        }
        let resets = self.reset_at.map_or_else(String::new, |at| format!("; окно сбросится {}", iso(at)));
        format!("упор в окно лимита подписки бэкенда: {}{resets}", self.message)
    }
}

/// Счётчики токенов записи бэкенда под именами журнала.
fn read_usage(raw: &Value) -> Option<Map<String, Value>> {
    let mapping = [("input_tokens", "tokens_in"), ("output_tokens", "tokens_out"), ("cache_read_input_tokens", "cache_read"), ("cache_creation_input_tokens", "cache_write")];
    let out: Map<String, Value> = mapping.iter().filter_map(|(from, to)| raw.get(*from).filter(|value| value.is_number()).map(|value| ((*to).to_string(), value.clone()))).collect();
    (!out.is_empty()).then_some(out)
}

fn read_rate_limits(record: &Value) -> Option<Value> {
    let mut out = Map::new();
    for (window, item) in record["rate_limits"].as_object()? {
        let Some(used) = item.get("used_percentage").or_else(|| item.get("used_pct")).filter(|value| value.is_number()) else { continue };
        let mut limit = json!({ "used_pct": used });
        if let Some(resets) = item.get("resets_at").filter(|value| value.is_number()) {
            limit["resets_at"] = resets.clone();
        }
        out.insert(window.clone(), limit);
    }
    (!out.is_empty()).then_some(Value::Object(out))
}

fn read_refusal(record: &Value) -> Option<Refusal> {
    if record["is_error"] != true {
        return None;
    }
    let status_code = record["api_error_status"].as_i64();
    if status_code.is_none() && record["terminal_reason"] != "api_error" {
        return None;
    }
    let message = record["result"].as_str().unwrap_or_default().to_string();
    let lower = message.to_lowercase();
    let class = match status_code {
        Some(429) => "rate_limit",
        Some(401 | 403) => "unauthenticated",
        Some(_) => return None,
        None if lower.contains("session limit") || lower.contains("usage limit") => "rate_limit",
        None if ["failed to authenticate", "authentication failed", "oauth session"].iter().any(|mark| lower.contains(mark)) => "unauthenticated",
        None => return None,
    };
    // Момент сброса окна из текста отказа исполнитель не разбирает.
    Some(Refusal { class, message, status_code, reset_at: None })
}

/// Действующие права шага: объявленные им, иначе права бэкенда; строгость наследуется.
fn effective_permissions(declared: Option<&Permissions>, base: Option<&Value>) -> Option<Permissions> {
    let list = |value: &Value| value.as_array().map(|items| items.iter().filter_map(Value::as_str).map(str::to_string).collect());
    let base = base.map(|base| Permissions { mode: base["mode"].as_str().map(str::to_string), allow: list(&base["allow"]), deny: list(&base["deny"]), enforce: base["enforce"].as_str().map(str::to_string) });
    let enforce = declared.and_then(|policy| policy.enforce.clone()).or_else(|| base.as_ref().and_then(|policy| policy.enforce.clone()));
    let mut policy = declared.cloned().or(base)?;
    if enforce.is_some() {
        policy.enforce = enforce;
    }
    Some(policy)
}

/// Что известно о вызове к моменту запуска.
struct Invocation<'i> {
    model: Option<&'i str>,
    effort: Option<&'i str>,
    session: &'i str,
    resume: bool,
    permissions: Option<&'i Permissions>,
    scratch: &'i Path,
}

/// Команда запуска `claude` и переменные, которые она добавляет окружению.
fn launch(config: &BackendConfig, invocation: &Invocation) -> (Vec<String>, Vec<(String, String)>) {
    let mut command: Vec<String> = [config.command.as_str(), "--print", "--output-format", "stream-json", "--verbose"].map(str::to_string).to_vec();
    let mut push = |items: &[&str]| command.extend(items.iter().map(|item| (*item).to_string()));
    if let Some(model) = invocation.model.or(config.default_model.as_deref()) {
        push(&["--model", model]);
    }
    if let Some(effort) = invocation.effort {
        push(&["--effort", effort]);
    }
    if config.sessions {
        push(&[if invocation.resume { "--resume" } else { "--session-id" }, invocation.session]);
    }
    let permissions = effective_permissions(invocation.permissions, config.permissions.as_ref());
    let strict = permissions.as_ref().is_some_and(|policy| policy.enforce.as_deref() == Some("strict"));
    let mode = permissions.as_ref().and_then(|policy| policy.mode.as_deref());
    let mut strict_mcp = false;
    if strict {
        push(&["--setting-sources", "project"]);
        if mode.is_none() {
            push(&["--permission-mode", "manual"]);
        }
        push(&["--add-dir", &invocation.scratch.to_string_lossy()]);
        if config.mcp {
            push(&["--strict-mcp-config"]);
            strict_mcp = true;
        }
    }
    if let Some(mode) = mode {
        push(&["--permission-mode", mode]);
    }
    let mut allow: Vec<&str> = permissions.as_ref().and_then(|policy| policy.allow.as_ref()).into_iter().flatten().map(String::as_str).collect();
    if strict && !allow.contains(&DATA_COMMAND_PERMISSION) {
        allow.push(DATA_COMMAND_PERMISSION);
    }
    if !allow.is_empty() {
        push(&["--allowedTools", &allow.join(" ")]);
    }
    if let Some(deny) = permissions.as_ref().and_then(|policy| policy.deny.as_ref()).filter(|deny| !deny.is_empty()) {
        push(&["--disallowedTools", &deny.join(" ")]);
    }
    let mut env = Vec::new();
    if !config.user_mcp {
        if !strict_mcp {
            push(&["--strict-mcp-config"]);
        }
        env.push(("ENABLE_CLAUDEAI_MCP_SERVERS".to_string(), "false".to_string()));
    }
    env.extend(config.env.iter().map(|(name, value)| (name.clone(), value.clone())));
    (command, env)
}

/// Что попытка узнала из потока бэкенда.
#[derive(Default)]
struct Stream {
    usage: Usage,
    text: Option<String>,
    init: Option<Value>,
    refusal: Option<Refusal>,
    /// Отказы в правах: инструмент и его вход.
    denials: Vec<(String, Option<Value>)>,
    observed: BTreeSet<Vec<u16>>,
    unparsed: Vec<String>,
    seen_messages: BTreeSet<String>,
}

impl Stream {
    /// Разобрать строку потока; `true` — строка принесла расход.
    fn line(&mut self, line: &str) -> bool {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            return false;
        }
        let Ok(record) = serde_json::from_str::<Value>(trimmed) else {
            self.unparsed.push(trimmed.to_string());
            return false;
        };
        match record["type"].as_str() {
            Some("system") if record["subtype"] == "init" => {
                self.init = Some(record);
                false
            }
            Some("assistant") => {
                let message = &record["message"];
                let tool = message["content"].as_array().into_iter().flatten().find(|block| block["type"] == "tool_use" && block["name"].is_string());
                if let Some(tool) = tool.filter(|tool| READING_TOOLS.contains(&tool["name"].as_str().unwrap_or_default()))
                    && let Some(path) = ["file_path", "path", "notebook_path", "pattern"].iter().find_map(|key| tool["input"][*key].as_str())
                {
                    self.observed.insert(path.encode_utf16().collect());
                }
                let Some(usage) = read_usage(&message["usage"]) else { return false };
                // Одно сообщение приходит несколькими записями: его расход считается однажды.
                if let Some(id) = message["id"].as_str()
                    && !self.seen_messages.insert(id.to_string())
                {
                    return false;
                }
                self.usage.add(&usage);
                true
            }
            Some("result") => {
                if let Some(text) = record["result"].as_str() {
                    self.text = Some(text.to_string());
                }
                if let Some(usage) = read_usage(&record["usage"]) {
                    self.usage.merge(&usage);
                    self.usage.session_cost_usd = record["total_cost_usd"].as_f64().or(self.usage.session_cost_usd);
                    self.usage.rate_limits = read_rate_limits(&record).or(self.usage.rate_limits.take());
                }
                self.refusal = read_refusal(&record).or(self.refusal.take());
                for denial in record["permission_denials"].as_array().into_iter().flatten().filter(|denial| denial.is_object()) {
                    let Some(tool) = denial.get("tool_name").or_else(|| denial.get("name")).and_then(Value::as_str) else { continue };
                    self.denials.push((tool.to_string(), denial.get("tool_input").or_else(|| denial.get("input")).cloned()));
                }
                true
            }
            _ => false,
        }
    }
}

/// Какой попытке какая модель и нужен ли ей разбор прошлого отказа.
fn plan_attempt(attempt: u32, attempts: &Attempts) -> (bool, Option<&str>) {
    if attempt <= 1 || attempts.escalation.is_empty() {
        return (false, None);
    }
    let step = &attempts.escalation[((attempt - 2) as usize).min(attempts.escalation.len() - 1)];
    (step.include_failure, step.model.as_deref())
}

impl Engine<'_> {
    /// Попытки шага агента.
    pub(crate) fn perform_agent(&self, place: &Place) -> Result<Performed> {
        let Place { run, step, dir: step_dir, tree_before, trail, started } = *place;
        let StepBody::Agent { agent, model, effort, session, prompt, permissions, .. } = &step.body else { bail!("шаг не агентский") };
        let config = self.config.backends.get(agent).with_context(|| format!("бэкенд {agent} не настроен"))?;
        let common = &step.common;
        let (job_id, step_id) = (&run.job.id, &common.id);
        // Пространство сессий — работа, её проход, попытка и итерация: новый круг начинает диалог заново.
        let pass = run.pass.map_or_else(String::new, |pass| format!("p{}.", pass.iteration));
        let job_attempt = run.attempt.map_or_else(String::new, |attempt| format!("{attempt}."));
        let alias = format!("{job_id}#{pass}{job_attempt}{}/{agent}/{session}", run.iteration.unwrap_or(1));
        let round = run.pass.map_or(0, |pass| pass.iteration) * 100_000 + run.iteration.unwrap_or(0);
        let scratch = run.job_dir.join("scratch");
        let timeout = Duration::from_millis(common.timeout_ms.0 as u64);
        let bounded = common.expect.iter().any(|predicate| matches!(predicate, burnex_document::model::Predicate::ChangedOnly { .. }));

        let max = (common.attempts.max.0 as u32).max(1);
        let mut attempts: Vec<Value> = Vec::new();
        let (mut status, mut reason, mut cause) = ("failed", None::<String>, "expect_failed");
        let mut previous_failure: Option<String> = None;
        let mut session_id = None;
        let mut last = Stream::default();
        let mut refused: Option<Refusal> = None;
        let mut script_calls = 0;
        let mut number = 0;
        // Потолок, перейдённый расходом попытки: попытка обрывается, новых не будет.
        let mut exceeded: Option<Exceeded> = None;
        while number < max && status == "failed" && refused.is_none() && (number == 0 || !self.canceled()) {
            if number > 0 && exceeded.is_none() {
                exceeded = self.exceeded(run, Some((step, started)));
            }
            if exceeded.is_some() {
                break;
            }
            number += 1;
            let (include_failure, plan_model) = plan_attempt(number, &common.attempts);
            let (id, resume) = self.state().sessions.acquire(&alias);
            session_id = Some(id.clone());
            let resolved_model = plan_model.or(model.as_deref());

            // Контекст шага исполнитель не собирает: в запрос идут сам запрос и разбор прошлого отказа.
            atomic_write(&step_dir.join("context.json"), &document(&json!({ "session": alias, "entries": [], "total_tokens": 0 })))?;
            let failure = previous_failure.as_ref().filter(|_| include_failure).map(|failure| format!("## Прошлая попытка не прошла проверку\n\n{failure}\n\nПочини причину, а не симптом."));
            let text = [Some(prompt.clone()), failure].into_iter().flatten().filter(|part| !part.is_empty()).collect::<Vec<_>>().join("\n\n");
            let suffix = if number == 1 { String::new() } else { format!(".{number}") };
            let prompt_file = step_dir.join(format!("prompt{suffix}.txt"));
            let mut file = fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&prompt_file).with_context(|| format!("не создан {}", prompt_file.display()))?;
            std::io::Write::write_all(&mut file, text.as_bytes())?;

            let invocation = Invocation { model: resolved_model, effort: effort.as_deref(), session: &id, resume: config.sessions && resume, permissions: permissions.as_deref(), scratch: &scratch };
            let (command, launch_env) = launch(config, &invocation);
            let mut env = self.attempt_env(run, step, step_dir, number)?;
            env.extend(launch_env);

            let stdout = step_dir.join(format!("stdout{suffix}.log"));
            let stderr = step_dir.join(format!("stderr{suffix}.log"));
            let started_at = iso(now_ms());
            let clock = Instant::now();
            let mut stream = Stream { usage: Usage { backend: agent.clone(), model: resolved_model.map(str::to_string), ..Usage::default() }, ..Stream::default() };
            // Цена вызова — прирост цены сессии: продолженная сессия сообщает сумму с начала.
            let cost_before = if config.sessions && resume { self.state().sessions.costs.get(&id).copied() } else { Some(0.0) };
            let weight = config.cache_read_weight.0;
            // Учесть расход попытки, как он известен на этот момент.
            let account = |stream: &mut Stream| -> Value {
                if let Some(total) = stream.usage.session_cost_usd {
                    stream.usage.reported_cost_usd = Some(cost_before.map_or(total, |before| (total - before).max(0.0)));
                }
                stream.usage.wallclock_ms = clock.elapsed().as_millis() as f64;
                let usage = stream.usage.document();
                self.state().usage.record((job_id, step_id), run.attempt, number, round, &usage, weight);
                usage
            };
            // Поток читается по мере прихода: расход, перешедший потолок, обрывает попытку.
            let mut on_line = |line: &str| -> bool {
                if stream.line(line) {
                    account(&mut stream);
                    if exceeded.is_none() {
                        exceeded = self.exceeded(run, Some((step, started)));
                    }
                }
                exceeded.is_some()
            };
            let ended = watch_process(&Spawn { argv: &command, shell: false, cwd: &run.cwd, env: &env, timeout, stdout: &stdout, stderr: &stderr, stdin: Some(&text) }, self.cancel_flag(), Some(&mut on_line))?;
            for line in &stream.unparsed {
                self.event(json!({ "kind": "backend.unparsed", "job": job_id, "step": step_id, "line": line }))?;
            }
            for (tool, input) in &stream.denials {
                let mut event = json!({ "kind": "permission.denied", "job": job_id, "step": step_id, "attempt": number, "tool": tool });
                if let Some(input) = input {
                    event["detail"] = json!(input.as_str().map_or_else(|| input.to_string(), str::to_string));
                }
                self.event(event)?;
            }
            let usage = account(&mut stream);
            if let Some(total) = stream.usage.session_cost_usd.filter(|_| config.sessions) {
                self.state().sessions.costs.insert(id.clone(), total);
            }

            let exit_code = match ended {
                Ended::Exited(code) | Ended::Aborted(code) => code,
                _ => None,
            };
            // Продолжение сессии не состоялось: следующая попытка начнёт диалог заново.
            if number == 1 && resume && matches!(ended, Ended::Exited(code) if code != Some(0)) && stream.init.is_none() {
                self.state().sessions.started.remove(&alias);
            }
            let outcome = |predicate: &str, detail: String| vec![json!({ "predicate": predicate, "passed": false, "hard": true, "detail": detail })];
            let code_text = || exit_code.map_or_else(|| "нет".to_string(), |code| code.to_string());
            let results: Vec<Value> = match ended {
                Ended::Timeout { .. } => outcome("timeout", format!("Шаг не завершился за {} мс", js_number(common.timeout_ms.0))),
                Ended::Canceled | Ended::Aborted(_) => outcome("canceled", "Прогон отменён".to_string()),
                _ if stream.refusal.is_some() => {
                    let refusal = stream.refusal.as_ref().expect("отказ");
                    vec![json!({ "predicate": "backend_refusal", "passed": false, "hard": true, "detail": refusal.describe(), "actual": refusal.document() })]
                }
                _ if exit_code != Some(0) => {
                    // Причину бэкенд пишет в конец своего потока ошибок.
                    let errors = String::from_utf8_lossy(&fs::read(&stderr).unwrap_or_default()).trim().to_string();
                    let lines: Vec<&str> = errors.split('\n').collect();
                    let detail = lines[lines.len().saturating_sub(3)..].join("\n");
                    vec![json!({ "predicate": "backend", "passed": false, "hard": true, "actual": exit_code, "detail": if detail.is_empty() { format!("бэкенд завершился кодом {}", code_text()) } else { detail } })]
                }
                _ => {
                    let check_env = self.step_env(run, Some(step), Some(step_dir), 1).0;
                    let changed = tree_before.filter(|_| bounded).and_then(|before| trail.changed_since(before));
                    let check = Check { exit_code, text: stream.text.as_deref().unwrap_or_default(), cwd: &run.cwd, env: &check_env, changed, dir: step_dir, attempt: number, timeout, calls: &mut script_calls };
                    self.evaluate_step(&common.expect, check)?
                }
            };
            let failed = results.iter().find(|result| result["passed"] == false && result["hard"] == true);
            reason = failed.map(|failed| failed["detail"].as_str().or(failed["predicate"].as_str()).unwrap_or_default().to_string());
            status = match (ended, failed) {
                (Ended::Canceled | Ended::Aborted(_), _) => "canceled",
                (_, Some(_)) => "failed",
                _ => "success",
            };
            cause = match failed.and_then(|failed| failed["predicate"].as_str()) {
                Some("timeout") => "timeout",
                Some("canceled") => "canceled",
                _ => "expect_failed",
            };
            for result in results.iter().filter(|result| result["passed"] == false && result["hard"] == true) {
                let detail = result["detail"].as_str().unwrap_or_default().to_string();
                self.event(json!({ "kind": "expect.failed", "job": job_id, "step": step_id, "attempt": number, "predicate": result["predicate"], "detail": detail }))?;
                self.say(&format!("{job_id}/{step_id}: предикат {} не прошёл (попытка {number}) — {detail}", result["predicate"].as_str().unwrap_or_default()));
            }
            atomic_write(&step_dir.join("expect.json"), &document(&json!({ "attempt": number, "results": results })))?;
            previous_failure.clone_from(&reason);

            let mut attempt = json!({ "attempt": number, "status": status });
            if status != "success" {
                attempt["reason"] = json!(reason.clone().unwrap_or_else(|| "проверка не пройдена".to_string()));
            }
            attempt["started_at"] = json!(started_at);
            attempt["finished_at"] = json!(iso(now_ms()));
            attempt["exit_code"] = json!(exit_code);
            attempt["usage"] = usage;
            attempt["permission_denials"] = json!(stream.denials.len());
            attempts.push(attempt);
            refused = stream.refusal.take();
            last = stream;
        }

        if let Some(found) = &exceeded {
            self.event(json!({ "kind": "budget.exceeded", "scope": found.scope, "job": job_id, "step": step_id, "dimension": found.dimension, "used": Num(found.used), "limit": Num(found.limit) }))?;
            // Попытку оборвал потолок, а не отмена прогона.
            if status == "canceled" && !self.canceled() {
                (status, reason, cause) = ("budget_exceeded", Some(found.describe()), "budget_exceeded");
            }
        }

        // Отказ бэкенда повтором не лечится: аутентификацию чинит человек, окно подписки — время.
        if let Some(refusal) = &refused {
            let mut event = json!({ "kind": "backend.refused", "job": job_id, "step": step_id, "attempt": number, "class": refusal.class });
            if let Some(code) = refusal.status_code {
                event["status_code"] = json!(code);
            }
            event["message"] = json!(refusal.message);
            self.event(event)?;
            (status, reason, cause) = match refusal.class {
                "unauthenticated" => ("failed", Some(refusal.describe()), "backend_unauthenticated"),
                _ => ("budget_exceeded", Some(format!("{job_id}/{step_id}: упор в окно лимита подписки бэкенда — {}", refusal.message)), "backend_rate_limited"),
            };
        }

        let mut extra = Vec::new();
        if let Some(id) = session_id {
            extra.push(("session", json!(id)));
        }
        if !last.observed.is_empty() {
            extra.push(("observed_inputs", json!(last.observed.iter().map(|path| String::from_utf16_lossy(path)).collect::<Vec<_>>())));
        }
        if let Some(init) = last.init {
            extra.push(("backend_init", init));
        }
        Ok(Performed { status, reason, cause, attempts, number, extra, exceeded })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use indexmap::IndexMap;

    fn backend() -> BackendConfig {
        BackendConfig {
            command: "claude".into(),
            enabled: true,
            default_model: Some("sonnet".into()),
            model_tiers: IndexMap::new(),
            concurrency: Num(1.0),
            cache_read_weight: Num(0.1),
            sessions: true,
            structured_output: true,
            strict_permissions: true,
            mcp: true,
            user_mcp: true,
            permissions: None,
            env: IndexMap::new(),
            credentials: IndexMap::new(),
        }
    }

    #[test]
    fn launch_starts_a_session_with_the_default_model() {
        let invocation = Invocation { model: None, effort: None, session: "s-1", resume: false, permissions: None, scratch: Path::new("/scratch") };
        let (command, env) = launch(&backend(), &invocation);
        assert_eq!(command, ["claude", "--print", "--output-format", "stream-json", "--verbose", "--model", "sonnet", "--session-id", "s-1"]);
        assert!(env.is_empty());
    }

    #[test]
    fn launch_resumes_under_strict_permissions_without_user_connectors() {
        let config = BackendConfig { user_mcp: false, permissions: Some(json!({ "enforce": "strict" })), env: IndexMap::from([("X".to_string(), "1".to_string())]), ..backend() };
        let declared = Permissions { mode: None, allow: Some(vec!["Read".into()]), deny: Some(vec!["WebFetch".into(), "Write".into()]), enforce: None };
        let invocation = Invocation { model: Some("opus"), effort: Some("high"), session: "s-2", resume: true, permissions: Some(&declared), scratch: Path::new("/scratch") };
        let (command, env) = launch(&config, &invocation);
        let expected = ["claude", "--print", "--output-format", "stream-json", "--verbose", "--model", "opus", "--effort", "high", "--resume", "s-2", "--setting-sources", "project", "--permission-mode", "manual", "--add-dir", "/scratch", "--strict-mcp-config", "--allowedTools", "Read Bash(burnex data *)", "--disallowedTools", "WebFetch Write"];
        assert_eq!(command, expected);
        assert_eq!(env, [("ENABLE_CLAUDEAI_MCP_SERVERS".to_string(), "false".to_string()), ("X".to_string(), "1".to_string())]);
    }

    #[test]
    fn stream_counts_a_message_once_and_takes_totals_from_the_result() {
        let mut stream = Stream::default();
        for line in [
            r#"{"type":"assistant","message":{"id":"m1","usage":{"input_tokens":400,"cache_read_input_tokens":100},"content":[{"type":"tool_use","name":"Read","input":{"file_path":"a.txt"}}]}}"#,
            r#"{"type":"assistant","message":{"id":"m1","usage":{"input_tokens":400,"cache_read_input_tokens":100},"content":[]}}"#,
            "шум",
            r#"{"type":"result","result":"готово","total_cost_usd":0.5,"usage":{"input_tokens":900,"output_tokens":7}}"#,
        ] {
            stream.line(line);
        }
        assert_eq!(stream.usage.tokens, [Some(900.0), Some(7.0), Some(100.0), None]);
        assert_eq!(stream.usage.peak_prefix_tokens, Some(500.0));
        assert_eq!(stream.usage.session_cost_usd, Some(0.5));
        assert_eq!(stream.text.as_deref(), Some("готово"));
        assert_eq!(stream.unparsed, ["шум"]);
        assert_eq!(stream.observed.len(), 1);
    }
}
