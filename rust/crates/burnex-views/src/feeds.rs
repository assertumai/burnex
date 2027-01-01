//! Ленты шагов с несколькими агентами (`GET /api/review-feed`,
//! `GET /api/discuss-feed`) — `src/parts/ui/reviewFeed.ts`, `discussFeed.ts`,
//! `participantJournal.ts`. Чтение терпимое: негодная строка или файл — пропуск.

use std::fs;
use std::path::{Path, PathBuf};

use burnex_base::units::json_number;
use burnex_document::lock::{LockParticipant, LockStep, read_lock};
use indexmap::IndexMap;
use serde_json::{Map, Value, json};

use crate::output::{list_dirs, participant_dir, reply_dir, thread_turn_dir};
use crate::reader::{Paths, date_ms, dir_names, find_step_dir, is_run_alive, list_loop_passes, num, plain, put, read_json, read_usage_soft};

const AGGREGATOR_ID: &str = "aggregator";
const AUTHOR_ID: &str = "author";
const DEFENDER_ID: &str = "defender";

fn word(record: &Value, key: &str) -> Option<String> {
    record.get(key).and_then(Value::as_str).map(str::to_string)
}

fn text_value(value: Option<String>) -> Option<Value> {
    value.map(Value::from)
}

/// Записи журнала по строкам: объекты со строковым `kind`; `None` — файла нет.
fn read_ndjson(path: &Path) -> Option<Vec<Value>> {
    let text = fs::read(path).ok().map(|bytes| String::from_utf8_lossy(&bytes).into_owned())?;
    Some(
        text.split('\n')
            .filter(|line| !burnex_base::units::js_trim(line).is_empty())
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .filter(|record| record.is_object() && record.get("kind").is_some_and(Value::is_string))
            .collect(),
    )
}

/// `step.json` вызова участника: исход и время попыток.
#[derive(Default, Clone)]
struct Call {
    status: Option<String>,
    reason: Option<String>,
    agent: Option<String>,
    model: Option<String>,
    focus: Option<String>,
    wallclock_ms: i64,
}

fn read_call(dir: &Path) -> Option<Call> {
    let record = read_json(&dir.join("step.json")).filter(Value::is_object)?;
    let mut wallclock_ms = 0;
    for attempt in record.get("attempts").and_then(Value::as_array).into_iter().flatten() {
        let moment = |key: &str| attempt.get(key).and_then(Value::as_str).and_then(date_ms);
        if let (Some(started), Some(finished)) = (moment("started_at"), moment("finished_at"))
            && finished >= started
        {
            wallclock_ms += finished - started;
        }
    }
    Some(Call { status: word(&record, "status"), reason: word(&record, "reason"), agent: word(&record, "agent"), model: word(&record, "model"), focus: word(&record, "focus"), wallclock_ms })
}

fn file_ref(run_dir: &Path, path: &Path) -> Option<Value> {
    let bytes = fs::metadata(path).ok()?.len();
    let name = path.file_name()?.to_string_lossy().into_owned();
    Some(json!({ "name": name, "path": path.strip_prefix(run_dir).ok()?.to_string_lossy(), "bytes": bytes }))
}

fn list_rounds(dir: &Path) -> Vec<u64> {
    let mut rounds: Vec<u64> = dir_names(&dir.join("rounds")).iter().filter(|name| !name.is_empty() && name.bytes().all(|byte| byte.is_ascii_digit())).filter_map(|name| name.parse().ok()).collect();
    rounds.sort_unstable();
    rounds
}

fn reused_from_of(step_dir: &Path) -> Option<String> {
    word(&read_json(&step_dir.join("step.json"))?, "reused_from")
}

/// Откуда читать ленту переиспользованного шага: исходный прогон и каталог шага в нём.
struct Reused {
    run_id: String,
    source: Option<(Paths, PathBuf)>,
}

fn reused_source(paths: &Paths, job: &str, step: &str, step_dir: &Path) -> Option<Reused> {
    let first = reused_from_of(step_dir)?;
    let mut run_id = first.clone();
    // Не больше 32 переиспользований подряд.
    for _ in 0..32 {
        let source = Paths::new(&paths.runs_root, &paths.key, &run_id);
        let Some(source_dir) = find_step_dir(&source, job, step, None) else { break };
        match reused_from_of(&source_dir) {
            None => return Some(Reused { run_id: first, source: Some((source, source_dir)) }),
            Some(next) => run_id = next,
        }
    }
    Some(Reused { run_id: first, source: None })
}

/// Расход участников шага из сводки прогона; время без сводки — по попыткам вызовов.
fn participant_usage(paths: &Paths, job: &str, step: &str) -> impl Fn(&str, i64) -> Value {
    let summary = read_usage_soft(paths).data;
    let reported = summary.and_then(|summary| summary.jobs.get(job)?.steps.get(step)?.participants.clone()).unwrap_or_default();
    move |id, wallclock_ms| {
        let entry = reported.get(id);
        let mut out = Map::new();
        out.insert("billableTokens".into(), entry.map_or(Value::Null, |entry| num(&entry.billable_tokens)));
        out.insert("costUsd".into(), entry.and_then(|entry| entry.cost_usd.as_ref()).map_or(Value::Null, num));
        put(&mut out, "costSource", entry.and_then(|entry| entry.cost_source.as_ref()).map(plain));
        out.insert("wallclockMs".into(), entry.map_or(json!(wallclock_ms), |entry| num(&entry.wallclock_ms)));
        Value::Object(out)
    }
}

fn lock_step(paths: &Paths, job: &str, step: &str) -> Option<LockStep> {
    read_lock(&paths.lock().to_string_lossy()).jobs.into_iter().find(|candidate| candidate.id == job)?.steps.into_iter().find(|candidate| candidate.id == step)
}

fn bare(id: &str) -> LockParticipant {
    LockParticipant { id: id.to_string(), agent: None, model: None, focus: None }
}

/// Участники журнала, о которых замок не знает, — по каталогам, без названных ролей.
fn journal_participants(step_dir: &Path, roles: &[&str]) -> Vec<LockParticipant> {
    list_dirs(&step_dir.join("participants")).iter().filter(|name| !roles.contains(&name.as_str())).map(|id| bare(id)).collect()
}

/// Текст реплики: части `parts[].text` через перевод строки.
fn text_of(record: &Value) -> String {
    let parts = record.get("parts").and_then(Value::as_array).into_iter().flatten();
    parts.filter_map(|part| part.get("text").and_then(Value::as_str)).collect::<Vec<_>>().join("\n")
}

fn count(record: &Value, key: &str) -> Value {
    record.get(key).and_then(Value::as_f64).map_or(json!(0), json_number)
}

/// Общее начало обеих лент: каталог шага, живость и источник переиспользования.
struct Stage {
    own_dir: Option<PathBuf>,
    step_dir: Option<PathBuf>,
    reused: Option<Reused>,
    alive: bool,
    done: bool,
}

fn stage(paths: &Paths, job: &str, step: &str, pass: Option<u64>) -> Stage {
    let last_pass = list_loop_passes(paths, job).last().copied();
    let past_pass = pass.zip(last_pass).is_some_and(|(pass, last)| pass < last);
    let own_dir = find_step_dir(paths, job, step, pass);
    let alive = !past_pass && is_run_alive(paths);
    let finished = own_dir.as_ref().is_some_and(|dir| dir.join("step.json").exists());
    let reused = own_dir.as_ref().and_then(|dir| reused_source(paths, job, step, dir));
    let step_dir = match &reused {
        None => own_dir.clone(),
        Some(reused) => reused.source.as_ref().map(|(_, dir)| dir.clone()),
    };
    Stage { own_dir, step_dir, reused, alive, done: !alive || finished }
}

fn reused_from(stage: &Stage) -> Option<Value> {
    stage.reused.as_ref().map(|reused| json!({ "runId": reused.run_id, "available": stage.step_dir.is_some() }))
}

// ── Лента шага `review` ─────────────────────────────────────────────────────

const FINDING_KEYS: [&str; 5] = ["severity", "title", "location", "detail", "suggestion"];

fn finding_of(item: &Value) -> Option<Map<String, Value>> {
    let record = item.as_object()?;
    Some(FINDING_KEYS.iter().filter_map(|key| Some(((*key).to_string(), json!(record.get(*key)?.as_str()?)))).collect())
}

fn review_responses(value: Option<&Value>) -> Vec<Value> {
    let stances = ["accept", "dispute", "clarify", "maintain", "withdraw", "revise"];
    let mut out = Vec::new();
    for record in value.and_then(Value::as_array).into_iter().flatten().filter(|item| item.is_object()) {
        let (Some(finding), Some(stance)) = (word(record, "finding"), word(record, "stance")) else { continue };
        if !stances.contains(&stance.as_str()) {
            continue;
        }
        let mut response = Map::new();
        response.insert("finding".into(), json!(finding));
        response.insert("stance".into(), json!(stance));
        response.insert("text".into(), json!(word(record, "text").unwrap_or_default()));
        put(&mut response, "evidence", text_value(word(record, "evidence").filter(|evidence| !evidence.is_empty())));
        put(&mut response, "severity", text_value(word(record, "severity")));
        out.push(Value::Object(response));
    }
    out
}

struct Finding {
    by: String,
    finding: Map<String, Value>,
    declared: Option<String>,
    severity: Option<String>,
    status: String,
}

impl Finding {
    fn revised_from(&self) -> Option<&String> {
        self.declared.as_ref().filter(|declared| self.severity.as_ref().is_some_and(|severity| severity != *declared))
    }
}

struct Reply {
    participant: String,
    defender: bool,
    thread: Option<String>,
    round: f64,
    responses: Vec<Value>,
    value: Map<String, Value>,
}

#[derive(Default)]
struct Defense {
    defender: Option<Value>,
    findings: IndexMap<String, Finding>,
    replies: Vec<Reply>,
    outcome: Option<Value>,
}

fn defender_of(record: &Value) -> Option<Value> {
    let mode = word(record, "mode").filter(|mode| ["resume", "fork", "fresh"].contains(&mode.as_str()))?;
    let mut out = Map::new();
    out.insert("mode".into(), json!(mode));
    for key in ["implementer", "agent", "model", "reason"] {
        put(&mut out, key, text_value(word(record, key)));
    }
    Some(Value::Object(out))
}

/// Разбор `defense.ndjson`: статус находки — `open`, пока её не закрыла строка `settled`.
fn read_defense(records: &[Value]) -> Defense {
    let mut defense = Defense::default();
    for record in records {
        match record["kind"].as_str().unwrap_or_default() {
            "defender" => defense.defender = defender_of(record).or(defense.defender.take()),
            "finding" => {
                let (Some(id), Some(by)) = (word(record, "id"), word(record, "by")) else { continue };
                if defense.findings.contains_key(&id) {
                    continue;
                }
                let finding = finding_of(record).unwrap_or_default();
                let severity = finding.get("severity").and_then(Value::as_str).map(str::to_string);
                defense.findings.insert(id, Finding { by, finding, declared: severity.clone(), severity, status: "open".to_string() });
            }
            "message" => {
                let from = word(record, "from");
                let defender = from.as_deref() == Some(DEFENDER_ID);
                // У ответа ревьюера ветка — он сам, даже если журнал её не записал.
                let thread = word(record, "thread").or(if defender { None } else { from.clone() });
                let (Some(from), Some(message_id), Some(round)) = (from, word(record, "messageId"), record.get("round").and_then(Value::as_f64)) else { continue };
                let responses = review_responses(record.get("responses"));
                if !defender {
                    for response in &responses {
                        if response["stance"] == "revise"
                            && let Some(severity) = word(response, "severity")
                            && let Some(entry) = defense.findings.get_mut(response["finding"].as_str().unwrap_or_default())
                        {
                            entry.severity = Some(severity);
                        }
                    }
                }
                let mut value = Map::new();
                value.insert("kind".into(), json!("reply"));
                value.insert("participant".into(), json!(from));
                value.insert("side".into(), json!(if defender { "defender" } else { "reviewer" }));
                put(&mut value, "thread", text_value(thread.clone()));
                value.insert("round".into(), json_number(round));
                value.insert("messageId".into(), json!(message_id));
                value.insert("text".into(), json!(text_of(record)));
                value.insert("responses".into(), json!(responses));
                if record.get("invalid") == Some(&Value::Bool(true)) {
                    value.insert("invalid".into(), json!(true));
                }
                put(&mut value, "failure", text_value(word(record, "failure")));
                defense.replies.push(Reply { participant: from, defender, thread, round, responses, value });
            }
            "settled" => {
                let (Some(entry), Some(status)) = (defense.findings.get_mut(&word(record, "finding").unwrap_or_default()), word(record, "status")) else { continue };
                if !["accepted", "withdrawn", "contested"].contains(&status.as_str()) {
                    continue;
                }
                entry.status = status;
                if let Some(severity) = word(record, "severity") {
                    entry.severity = Some(severity);
                }
            }
            "outcome" => {
                defense.outcome = Some(json!({ "kind": "outcome", "accepted": count(record, "accepted"), "withdrawn": count(record, "withdrawn"), "contested": count(record, "contested") }));
            }
            _ => {}
        }
    }
    // Ход защитника в общих раундах отвечает всем: ответы раскладываются по
    // ревьюерам в порядке записи их находок.
    let mut owners: Vec<&String> = Vec::new();
    for finding in defense.findings.values() {
        if !owners.contains(&&finding.by) {
            owners.push(&finding.by);
        }
    }
    for reply in defense.replies.iter_mut().filter(|reply| reply.defender && reply.thread.is_none()) {
        let mut groups = Vec::new();
        for reviewer in &owners {
            let owned = |response: &&Value| defense.findings.get(response["finding"].as_str().unwrap_or_default()).is_some_and(|finding| finding.by == **reviewer);
            let own: Vec<&Value> = reply.responses.iter().filter(owned).collect();
            if !own.is_empty() {
                groups.push(json!({ "reviewer": reviewer, "responses": own }));
            }
        }
        reply.value.insert("groups".into(), Value::Array(groups));
    }
    defense
}

/// Находки ревьюера для его сообщения: из журнала защиты, а пока их там нет — из его выхода.
fn reviewer_findings(reviewer: &str, output: &Value, defense: Option<&Defense>) -> Vec<Value> {
    let declared: Vec<Map<String, Value>> = output.get("findings").and_then(Value::as_array).into_iter().flatten().filter_map(finding_of).collect();
    let Some(defense) = defense else { return declared.into_iter().map(Value::Object).collect() };
    let logged: Vec<(&String, &Finding)> = defense.findings.iter().filter(|(_, finding)| finding.by == reviewer).collect();
    if logged.is_empty() {
        return declared
            .into_iter()
            .enumerate()
            .map(|(index, mut finding)| {
                finding.insert("id".into(), json!(format!("{reviewer}.{}", index + 1)));
                finding.insert("status".into(), json!("open"));
                Value::Object(finding)
            })
            .collect();
    }
    logged
        .into_iter()
        .map(|(id, entry)| {
            let mut finding = entry.finding.clone();
            finding.insert("id".into(), json!(id));
            finding.insert("status".into(), json!(entry.status));
            put(&mut finding, "severity", text_value(entry.severity.clone()));
            put(&mut finding, "revisedFrom", text_value(entry.revised_from().cloned()));
            Value::Object(finding)
        })
        .collect()
}

fn verdict_entry(participant: &str, status: Option<String>, reason: Option<String>, output: Option<Value>) -> Value {
    let mut entry = Map::new();
    entry.insert("kind".into(), json!("verdict"));
    entry.insert("participant".into(), json!(participant));
    put(&mut entry, "status", text_value(status));
    put(&mut entry, "reason", text_value(reason));
    put(&mut entry, "verdict", text_value(output.as_ref().and_then(|output| word(output, "verdict"))));
    put(&mut entry, "summary", text_value(output.as_ref().and_then(|output| word(output, "summary"))));
    put(&mut entry, "output", output);
    Value::Object(entry)
}

/// Один вызов участника строкой ленты.
fn session(thread: Option<&str>, round: Option<u64>, running: bool, call: Option<&Call>, stdout: Option<Value>) -> Value {
    let mut out = Map::new();
    put(&mut out, "thread", thread.map(Value::from));
    put(&mut out, "round", round.map(Value::from));
    out.insert("running".into(), json!(running));
    put(&mut out, "status", text_value(call.and_then(|call| call.status.clone())));
    put(&mut out, "reason", text_value(call.and_then(|call| call.reason.clone())));
    put(&mut out, "stdout", stdout);
    Value::Object(out)
}

struct Participant {
    id: String,
    reviewer: bool,
    status: Option<String>,
    reason: Option<String>,
    running: bool,
    value: Value,
}

/// Лента шага `review`; `None` — у шага нет ни каталога, ни записи в замке.
pub fn read_review_feed(paths: &Paths, job: &str, step: &str, pass: Option<u64>) -> Option<Value> {
    let stage = stage(paths, job, step, pass);
    let strategy = lock_step(paths, job, step).and_then(|step| step.review);
    if stage.own_dir.is_none() && strategy.is_none() {
        return None;
    }
    let (alive, done) = (stage.alive, stage.done);
    let step_dir = stage.step_dir.as_deref();
    let stdout_of = |path: &Path| if stage.reused.is_none() { file_ref(&paths.dir, path) } else { None };

    let reviewers: Vec<LockParticipant> = match (&strategy, step_dir) {
        (Some(strategy), _) if !strategy.reviewers.is_empty() => strategy.reviewers.clone(),
        (_, Some(dir)) => journal_participants(dir, &[AGGREGATOR_ID, DEFENDER_ID]),
        _ => Vec::new(),
    };
    let aggregator = strategy.as_ref().and_then(|strategy| strategy.aggregator.clone()).unwrap_or_else(|| bare(AGGREGATOR_ID));
    let records = step_dir.and_then(|dir| read_ndjson(&dir.join("defense.ndjson")));
    let declared_mode = strategy.as_ref().and_then(|strategy| strategy.mode.as_deref());
    let legacy_mode = declared_mode == Some("discussion") || step_dir.is_some_and(|dir| dir.join("discussion.ndjson").exists());
    let mode = match declared_mode {
        _ if legacy_mode => None,
        Some(mode @ ("independent" | "defend")) => Some(mode),
        _ if records.is_some() => Some("defend"),
        _ => None,
    };
    let defend = mode == Some("defend");
    let defense = defend.then(|| read_defense(records.as_deref().unwrap_or_default()));
    let usage_paths = stage.reused.as_ref().and_then(|reused| reused.source.as_ref()).map_or(paths, |(source, _)| source);
    let usage = participant_usage(usage_paths, job, step);

    let mut participants: Vec<Participant> = Vec::new();
    for (index, declared) in reviewers.iter().chain(std::iter::once(&aggregator)).enumerate() {
        let dir = step_dir.map(|step_dir| participant_dir(step_dir, &declared.id));
        let first = dir.as_deref().and_then(read_call);
        let present = dir.as_ref().is_some_and(|dir| dir.exists());
        let first_running = present && first.is_none() && alive;
        let mut sessions = Vec::new();
        if let Some(dir) = dir.as_ref().filter(|_| present) {
            sessions.push(session(None, None, first_running, first.as_ref(), stdout_of(&dir.join("stdout.log"))));
        }
        let mut wallclock_ms = first.as_ref().map_or(0, |call| call.wallclock_ms);
        let mut running = first_running;
        if let (Some(dir), Some(step_dir)) = (&dir, step_dir) {
            for round in list_rounds(dir) {
                let call_dir = reply_dir(step_dir, &declared.id, round);
                let call = read_call(&call_dir);
                let call_running = call.is_none() && alive;
                running |= call_running;
                wallclock_ms += call.as_ref().map_or(0, |call| call.wallclock_ms);
                sessions.push(session(None, Some(round), call_running, call.as_ref(), stdout_of(&call_dir.join("stdout.log"))));
            }
        }
        let first = first.unwrap_or_default();
        let mut value = Map::new();
        value.insert("id".into(), json!(declared.id));
        value.insert("role".into(), json!(if index == reviewers.len() { "aggregator" } else { "reviewer" }));
        put(&mut value, "agent", text_value(declared.agent.clone().or(first.agent)));
        put(&mut value, "model", text_value(declared.model.clone().or(first.model)));
        put(&mut value, "focus", text_value(declared.focus.clone().or(first.focus)));
        value.insert("color".into(), json!(index));
        put(&mut value, "status", text_value(first.status.clone()));
        put(&mut value, "reason", text_value(first.reason.clone()));
        value.insert("running".into(), json!(running));
        value.insert("sessions".into(), Value::Array(sessions));
        value.insert("usage".into(), usage(&declared.id, wallclock_ms));
        participants.push(Participant { id: declared.id.clone(), reviewer: index != reviewers.len(), status: first.status, reason: first.reason, running, value: Value::Object(value) });
    }

    // Защитник — один участник шага. В общих раундах его ходы лежат в
    // `participants/defender/rounds/<r>/`, в журнале прежнего формата — по веткам ревьюеров.
    let defender_root = step_dir.map(|dir| participant_dir(dir, DEFENDER_ID));
    let shared_rounds = defender_root.as_ref().is_some_and(|root| root.join("rounds").exists())
        || defense.as_ref().is_some_and(|defense| defense.replies.iter().any(|reply| reply.defender && reply.thread.is_none()));
    if defend {
        let mut sessions = Vec::new();
        let (mut wallclock_ms, mut running) = (0, false);
        let mut seen: Option<Call> = None;
        let mut turn = |call_dir: PathBuf, round: u64, thread: Option<&str>| {
            let call = read_call(&call_dir);
            if seen.is_none() {
                seen = call.clone();
            }
            let call_running = call.is_none() && alive;
            running |= call_running;
            wallclock_ms += call.as_ref().map_or(0, |call| call.wallclock_ms);
            sessions.push(session(thread, Some(round), call_running, call.as_ref(), stdout_of(&call_dir.join("stdout.log"))));
        };
        if let (Some(step_dir), Some(root)) = (step_dir, &defender_root) {
            if shared_rounds {
                for round in list_rounds(root) {
                    turn(reply_dir(step_dir, DEFENDER_ID, round), round, None);
                }
            } else {
                // Ветки — в порядке ревьюеров стратегии, незнакомые — следом по имени.
                let mut threads = list_dirs(root);
                threads.sort_by_key(|name| reviewers.iter().position(|reviewer| reviewer.id == *name).unwrap_or(usize::MAX));
                for thread in threads {
                    for round in list_rounds(&root.join(&thread)) {
                        turn(thread_turn_dir(step_dir, DEFENDER_ID, &thread, round), round, Some(&thread));
                    }
                }
            }
        }
        let declared = defense.as_ref().and_then(|defense| defense.defender.as_ref());
        let seen = seen.unwrap_or_default();
        let mut value = Map::new();
        value.insert("id".into(), json!(DEFENDER_ID));
        value.insert("role".into(), json!("defender"));
        put(&mut value, "agent", text_value(declared.and_then(|defender| word(defender, "agent")).or(seen.agent)));
        put(&mut value, "model", text_value(declared.and_then(|defender| word(defender, "model")).or(seen.model)));
        value.insert("color".into(), json!(reviewers.len() + 1));
        value.insert("running".into(), json!(running));
        value.insert("sessions".into(), Value::Array(sessions));
        value.insert("usage".into(), usage(DEFENDER_ID, wallclock_ms));
        participants.insert(reviewers.len(), Participant { id: DEFENDER_ID.to_string(), reviewer: false, status: None, reason: None, running, value: Value::Object(value) });
    }

    let reviewer_participants: Vec<&Participant> = participants.iter().filter(|participant| participant.reviewer).collect();
    // Прежний режим либо режим неизвестен и журнала защиты нет: ленту восстановить не из чего.
    let legacy = legacy_mode || (mode.is_none() && done);
    let replies: &[Reply] = defense.as_ref().map_or(&[], |defense| &defense.replies);
    let mut entries: Vec<Value> = Vec::new();
    if !legacy {
        if let Some(defender) = defense.as_ref().and_then(|defense| defense.defender.as_ref()) {
            let mut entry = Map::new();
            entry.insert("kind".into(), json!("defender"));
            entry.extend(defender.as_object().cloned().unwrap_or_default());
            entries.push(Value::Object(entry));
        }
        for reviewer in &reviewer_participants {
            let Some(status) = reviewer.status.as_ref().filter(|_| !reviewer.running) else { continue };
            let output = step_dir.filter(|_| status == "success").and_then(|dir| read_json(&participant_dir(dir, &reviewer.id).join("output.json")));
            let Some(output) = output else {
                // Ревьюер без находок: отказ либо успех без выхода.
                entries.push(json!({ "kind": "failure", "participant": reviewer.id, "reason": reviewer.reason.clone().unwrap_or_else(|| format!("status {status}")) }));
                continue;
            };
            let summary = word(&output, "summary").unwrap_or_default();
            entries.push(json!({ "kind": "findings", "participant": reviewer.id, "summary": summary, "findings": reviewer_findings(&reviewer.id, &output, defense.as_ref()) }));
            if !shared_rounds {
                entries.extend(replies.iter().filter(|reply| reply.thread.as_deref() == Some(&reviewer.id)).map(|reply| Value::Object(reply.value.clone())));
            }
        }
        if shared_rounds {
            // Раунды по порядку: ход защитника, затем ответы ревьюеров в порядке стратегии.
            let rank = |reply: &Reply| if reply.defender { -1 } else { reviewer_participants.iter().position(|reviewer| reviewer.id == reply.participant).unwrap_or(reviewer_participants.len()) as i64 };
            let mut ordered: Vec<&Reply> = replies.iter().collect();
            ordered.sort_by(|left, right| left.round.total_cmp(&right.round).then(rank(left).cmp(&rank(right))));
            entries.extend(ordered.into_iter().map(|reply| Value::Object(reply.value.clone())));
        }
        entries.extend(defense.as_ref().and_then(|defense| defense.outcome.clone()));
    }

    let judge = participants.iter().find(|participant| participant.value["role"] == "aggregator");
    match (judge, step_dir, &stage.own_dir) {
        (Some(Participant { id, status: Some(status), reason, .. }), Some(dir), _) => {
            entries.push(verdict_entry(id, Some(status.clone()), reason.clone(), read_json(&participant_dir(dir, id).join("output.json"))));
        }
        (_, None, Some(own_dir)) if stage.reused.is_some() => {
            // Исходного прогона нет: вердикт — выход шага, перенесённый при переиспользовании.
            let record = read_json(&own_dir.join("step.json")).filter(Value::is_object).unwrap_or(Value::Null);
            entries.push(verdict_entry(&aggregator.id, word(&record, "status"), word(&record, "reason"), read_json(&own_dir.join("output.json"))));
        }
        _ => {}
    }

    let findings: Vec<Value> = defense
        .iter()
        .flat_map(|defense| &defense.findings)
        .map(|(id, entry)| {
            let mut finding = Map::new();
            finding.insert("id".into(), json!(id));
            finding.insert("by".into(), json!(entry.by));
            finding.insert("status".into(), json!(entry.status));
            put(&mut finding, "title", entry.finding.get("title").cloned());
            put(&mut finding, "severity", text_value(entry.severity.clone()));
            put(&mut finding, "revisedFrom", text_value(entry.revised_from().cloned()));
            Value::Object(finding)
        })
        .collect();
    let mut threads = Vec::new();
    if let Some(defense) = &defense {
        for reviewer in &reviewer_participants {
            let own: Vec<&Finding> = defense.findings.values().filter(|finding| finding.by == reviewer.id).collect();
            if own.is_empty() {
                continue;
            }
            let mine = replies.iter().filter(|reply| reply.thread.as_deref() == Some(&reviewer.id));
            // Общие раунды — ходы самого ревьюера; ветки — прошедшие раунды ветки.
            let passed = if shared_rounds { json!(mine.filter(|reply| !reply.defender).count()) } else { json_number(mine.map(|reply| reply.round).fold(0.0, f64::max)) };
            threads.push(json!({ "reviewer": reviewer.id, "rounds": passed, "settled": own.iter().all(|finding| finding.status != "open") }));
        }
    }

    let mut out = Map::new();
    put(&mut out, "mode", mode.map(Value::from));
    if defend {
        out.insert("rounds".into(), strategy.as_ref().and_then(|strategy| strategy.rounds.as_ref()).map_or(json!(2), |rounds| json_number(rounds.0)));
        if shared_rounds {
            out.insert("defenseRounds".into(), json_number(replies.iter().filter(|reply| reply.defender).map(|reply| reply.round).fold(0.0, f64::max)));
        }
    }
    put(&mut out, "defender", defense.as_ref().and_then(|defense| defense.defender.clone()));
    out.insert("participants".into(), participants.iter().map(|participant| participant.value.clone()).collect());
    out.insert("entries".into(), Value::Array(entries));
    out.insert("findings".into(), Value::Array(findings));
    out.insert("threads".into(), Value::Array(threads));
    out.insert("legacy".into(), json!(legacy));
    if legacy_mode {
        out.insert("legacyMode".into(), json!("discussion"));
    }
    out.insert("done".into(), json!(done));
    put(&mut out, "reusedFrom", reused_from(&stage));
    Some(Value::Object(out))
}

// ── Лента шага `discuss` ────────────────────────────────────────────────────

const PHASES: [&str; 5] = ["proposals", "draft", "objections", "defense", "aggregate"];

fn list_of<'a>(record: &'a Value, key: &str) -> impl Iterator<Item = &'a Value> {
    record.get(key).and_then(Value::as_array).into_iter().flatten()
}

fn draft_of(record: &Value) -> Value {
    let text = |entry: &Value, key: &str| word(entry, key).unwrap_or_default();
    let decisions: Vec<Value> = list_of(record, "decisions")
        .filter(|entry| entry.is_object())
        .filter_map(|entry| {
            let options: Vec<Value> = list_of(entry, "options").filter_map(|option| Some(json!({ "by": word(option, "by")?, "summary": text(option, "summary") }))).collect();
            Some(json!({ "id": word(entry, "id")?, "question": text(entry, "question"), "choice": text(entry, "choice"), "rationale": text(entry, "rationale"), "options": options }))
        })
        .collect();
    let diagrams: Vec<Value> = list_of(record, "diagrams")
        .filter_map(|entry| {
            let decisions: Vec<&str> = list_of(entry, "decisions").filter_map(Value::as_str).collect();
            Some(json!({ "id": word(entry, "id")?, "title": text(entry, "title"), "source": word(entry, "source")?, "decisions": decisions }))
        })
        .collect();
    let risks: Vec<Value> = list_of(record, "risks").filter_map(|entry| Some(json!({ "risk": word(entry, "risk")?, "mitigation": text(entry, "mitigation") }))).collect();
    json!({ "summary": text(record, "summary"), "decisions": decisions, "diagrams": diagrams, "risks": risks })
}

fn discuss_responses(value: Option<&Value>) -> Vec<Value> {
    let mut out = Vec::new();
    for record in value.and_then(Value::as_array).into_iter().flatten().filter(|item| item.is_object()) {
        let (Some(objection), Some(stance)) = (word(record, "finding"), word(record, "stance")) else { continue };
        let mut response = Map::new();
        response.insert("objection".into(), json!(objection));
        response.insert("stance".into(), json!(stance));
        response.insert("text".into(), json!(word(record, "text").unwrap_or_default()));
        put(&mut response, "evidence", text_value(word(record, "evidence").filter(|evidence| !evidence.is_empty())));
        let change = record.get("change").filter(|change| change.is_object());
        if let Some(choice) = change.and_then(|change| word(change, "choice")) {
            response.insert("change".into(), json!({ "choice": choice, "rationale": change.and_then(|change| word(change, "rationale")).unwrap_or_default() }));
        }
        out.push(Value::Object(response));
    }
    out
}

#[derive(Default)]
struct DiscussLog {
    proposals: Vec<Map<String, Value>>,
    draft: Option<Value>,
    objections: Vec<Map<String, Value>>,
    /// Закрытия возражений: статус и раунд.
    settled: IndexMap<String, (String, Value)>,
    messages: Vec<Value>,
    outcome: Option<Value>,
}

fn read_discuss_log(records: &[Value]) -> DiscussLog {
    let mut log = DiscussLog::default();
    let round = |record: &Value| record.get("round").and_then(Value::as_f64).map_or(json!(0), json_number);
    for record in records {
        match record["kind"].as_str().unwrap_or_default() {
            "proposal" => {
                let Some(participant) = word(record, "participant") else { continue };
                let mut proposal = Map::new();
                proposal.insert("participant".into(), json!(participant));
                put(&mut proposal, "status", text_value(word(record, "status")));
                put(&mut proposal, "reason", text_value(word(record, "reason")));
                log.proposals.push(proposal);
            }
            "draft" => log.draft = Some(draft_of(record)),
            "objection" => {
                let (Some(id), Some(by), Some(target), Some(weight)) = (word(record, "id"), word(record, "by"), word(record, "target"), word(record, "weight")) else { continue };
                if weight != "blocking" && weight != "preference" {
                    continue;
                }
                let mut objection = Map::new();
                objection.insert("id".into(), json!(id));
                objection.insert("by".into(), json!(by));
                objection.insert("target".into(), json!(target));
                objection.insert("weight".into(), json!(weight));
                objection.insert("title".into(), json!(word(record, "title").unwrap_or_default()));
                put(&mut objection, "breaks", text_value(word(record, "breaks").filter(|text| !text.is_empty())));
                put(&mut objection, "alternative", text_value(word(record, "alternative").filter(|text| !text.is_empty())));
                log.objections.push(objection);
            }
            "settled" => {
                let (Some(id), Some(status)) = (word(record, "finding"), word(record, "status")) else { continue };
                if ["accepted", "withdrawn", "contested"].contains(&status.as_str()) {
                    log.settled.insert(id, (status, round(record)));
                }
            }
            "message" => {
                let (Some(id), Some(from)) = (word(record, "messageId"), word(record, "from")) else { continue };
                let mut message = Map::new();
                message.insert("id".into(), json!(id));
                message.insert("from".into(), json!(from));
                message.insert("round".into(), round(record));
                message.insert("text".into(), json!(text_of(record)));
                message.insert("responses".into(), json!(discuss_responses(record.get("responses"))));
                if record.get("invalid") == Some(&Value::Bool(true)) {
                    message.insert("invalid".into(), json!(true));
                }
                put(&mut message, "failure", text_value(word(record, "failure")));
                log.messages.push(Value::Object(message));
            }
            "outcome" => {
                log.outcome = Some(json!({ "accepted": count(record, "accepted"), "withdrawn": count(record, "withdrawn"), "contested": count(record, "contested"), "preference": count(record, "preference") }));
            }
            _ => {}
        }
    }
    log
}

/// Состояние фаз по журналу: запись следующей фазы означает, что прежняя кончилась.
fn phases_of(log: &DiscussLog, started: bool, participants: usize, aggregated: bool, done: bool) -> Vec<Value> {
    let objections_done = !log.objections.is_empty() || log.outcome.is_some();
    let blocking = log.objections.iter().any(|objection| objection["weight"] == "blocking");
    let finished = [log.draft.is_some() || log.proposals.len() >= participants.max(1), log.draft.is_some(), objections_done, log.outcome.is_some() && blocking, aggregated];
    let skipped = [false, false, false, objections_done && !blocking, false];
    let mut reached_running = !started;
    PHASES
        .iter()
        .enumerate()
        .map(|(index, name)| {
            let state = if finished[index] {
                "done"
            } else if skipped[index] || done {
                "skipped"
            } else if !reached_running {
                reached_running = true;
                "running"
            } else {
                "pending"
            };
            json!({ "name": name, "state": state })
        })
        .collect()
}

/// Первое замечание схемы `burnex:design-doc` к документу и его место.
pub fn design_doc_defect(output: &Value) -> Option<(String, String)> {
    let Some(record) = output.as_object() else { return Some(("Документ — не JSON-объект".to_string(), "(корень)".to_string())) };
    let engine_fields = ["agreed", "unresolved", "changed_by_aggregator"];
    let body: Map<String, Value> = record.iter().filter(|(key, _)| !engine_fields.contains(&key.as_str())).map(|(key, field)| (key.clone(), field.clone())).collect();
    let schema: Value = serde_json::from_str(include_str!("../../../../schema/design-doc.schema.json")).unwrap_or(Value::Null);
    if let Some(remark) = burnex_document::ajv::validate(&schema, &Value::Object(body.clone())).into_iter().next() {
        let unescape = |segment: &str| segment.replace("~1", "/").replace("~0", "~");
        let mut segments: Vec<String> = remark.path.split('/').skip(1).map(unescape).collect();
        if let Some(missing) = remark.message.strip_prefix("must have required property '").and_then(|rest| rest.strip_suffix('\'')) {
            segments.push(missing.to_string());
        } else if remark.message == "must NOT have additional properties" {
            // Имя лишнего ключа: первый ключ объекта, которого нет в его схеме.
            let (mut rules, mut value) = (&schema, &Value::Object(body));
            for segment in &segments {
                (rules, value) = match value {
                    Value::Array(items) => (&rules["items"], segment.parse::<usize>().ok().and_then(|index| items.get(index)).unwrap_or(&Value::Null)),
                    other => (&rules["properties"][segment.as_str()], other.get(segment.as_str()).unwrap_or(&Value::Null)),
                };
            }
            let extra = value.as_object().into_iter().flatten().map(|(key, _)| key).find(|key| rules["properties"].get(key.as_str()).is_none());
            segments.extend(extra.cloned());
        }
        let at = if segments.is_empty() { "(корень)".to_string() } else { segments.join(".") };
        return Some((format!("Документ не соответствует схеме burnex:design-doc: {}", remark.message), at));
    }
    if record.get("agreed").is_some_and(|agreed| !agreed.is_boolean()) {
        return Some(("Поле agreed — не boolean".to_string(), "agreed".to_string()));
    }
    for key in ["unresolved", "changed_by_aggregator"] {
        let listed = |value: &Value| value.as_array().is_some_and(|items| items.iter().all(Value::is_string));
        if record.get(key).is_some_and(|value| !listed(value)) {
            return Some((format!("Поле {key} — не массив строк"), key.to_string()));
        }
    }
    None
}

/// Лента шага `discuss`; `None` — у шага нет ни каталога, ни записи в замке.
pub fn read_discuss_feed(paths: &Paths, job: &str, step: &str, pass: Option<u64>) -> Option<Value> {
    let stage = stage(paths, job, step, pass);
    let strategy = lock_step(paths, job, step).and_then(|step| step.discuss);
    if stage.own_dir.is_none() && strategy.is_none() {
        return None;
    }
    let (alive, done) = (stage.alive, stage.done);
    let step_dir = stage.step_dir.as_deref();
    let ref_of = |path: &Path| if stage.reused.is_none() && path.exists() { file_ref(&paths.dir, path) } else { None };
    let usage_paths = stage.reused.as_ref().and_then(|reused| reused.source.as_ref()).map_or(paths, |(source, _)| source);
    let usage = participant_usage(usage_paths, job, step);

    let log = read_discuss_log(&step_dir.and_then(|dir| read_ndjson(&dir.join("discuss.ndjson"))).unwrap_or_default());
    let declared: Vec<LockParticipant> = match (&strategy, step_dir) {
        (Some(strategy), _) if !strategy.participants.is_empty() => strategy.participants.clone(),
        (_, Some(dir)) => journal_participants(dir, &[AGGREGATOR_ID, AUTHOR_ID]),
        _ => Vec::new(),
    };
    let dir_of = |id: &str| step_dir.map(|dir| dir.join("participants").join(id));

    // Вызов участника: строка ленты, идёт ли он и его исход.
    struct CallView {
        value: Value,
        running: bool,
        status: Option<String>,
    }
    let call_at = |dir: &Path, phase: &str, round: Option<u64>, retry: bool| -> Option<CallView> {
        if !dir.exists() {
            return None;
        }
        let call = read_call(dir);
        let running = call.is_none() && alive;
        let mut value = Map::new();
        value.insert("phase".into(), json!(phase));
        put(&mut value, "round", round.map(Value::from));
        if retry {
            value.insert("retry".into(), json!(true));
        }
        put(&mut value, "status", text_value(call.as_ref().and_then(|call| call.status.clone())));
        put(&mut value, "reason", text_value(call.as_ref().and_then(|call| call.reason.clone())));
        value.insert("running".into(), json!(running));
        put(&mut value, "stdout", ref_of(&dir.join("stdout.log")));
        put(&mut value, "output", ref_of(&dir.join("output.json")));
        Some(CallView { value: Value::Object(value), running, status: call.and_then(|call| call.status) })
    };
    let round_dirs = |dir: &Path| -> Vec<(u64, PathBuf)> { list_rounds(dir).into_iter().map(|round| (round, dir.join("rounds").join(round.to_string()))).collect() };
    let participant = |entry: &LockParticipant, role: &str, color: usize, calls: Vec<CallView>, dirs: &[PathBuf]| -> Value {
        let read: Vec<Option<Call>> = dirs.iter().map(|dir| read_call(dir)).collect();
        let wallclock_ms: i64 = read.iter().flatten().map(|call| call.wallclock_ms).sum();
        let first = read.into_iter().flatten().next().unwrap_or_default();
        let mut value = Map::new();
        value.insert("id".into(), json!(entry.id));
        value.insert("role".into(), json!(role));
        put(&mut value, "agent", text_value(entry.agent.clone().or(first.agent)));
        put(&mut value, "model", text_value(entry.model.clone().or(first.model)));
        put(&mut value, "focus", text_value(entry.focus.clone().or(first.focus)));
        value.insert("color".into(), json!(color));
        value.insert("running".into(), json!(calls.iter().any(|call| call.running)));
        value.insert("calls".into(), calls.into_iter().map(|call| call.value).collect());
        value.insert("usage".into(), usage(&entry.id, wallclock_ms));
        Value::Object(value)
    };

    let mut participants: Vec<Value> = Vec::new();
    for (index, entry) in declared.iter().enumerate() {
        let Some(dir) = dir_of(&entry.id) else {
            participants.push(participant(entry, "participant", index, Vec::new(), &[]));
            continue;
        };
        let rounds = round_dirs(&dir);
        let mut calls: Vec<CallView> = [call_at(&dir, "proposals", None, false), call_at(&dir.join("objections"), "objections", None, false)].into_iter().flatten().collect();
        calls.extend(rounds.iter().filter_map(|(round, path)| call_at(path, "defense", Some(*round), false)));
        let mut dirs = vec![dir.clone(), dir.join("objections")];
        dirs.extend(rounds.into_iter().map(|(_, path)| path));
        participants.push(participant(entry, "participant", index, calls, &dirs));
    }

    let (mut author_calls, mut author_dirs) = (Vec::new(), Vec::new());
    if let Some(author_dir) = dir_of(AUTHOR_ID) {
        let draft_dir = author_dir.join("draft");
        for (dir, retry) in [(draft_dir.clone(), false), (draft_dir.join("retry"), true)] {
            if let Some(call) = call_at(&dir, "draft", None, retry) {
                author_calls.push(call);
                author_dirs.push(dir);
            }
        }
        let rounds = round_dirs(&author_dir);
        author_calls.extend(rounds.iter().filter_map(|(round, path)| call_at(path, "defense", Some(*round), false)));
        author_dirs.extend(rounds.into_iter().map(|(_, path)| path));
    }
    let author = strategy.as_ref().and_then(|strategy| strategy.author.clone()).unwrap_or_else(|| bare(AUTHOR_ID));
    participants.push(participant(&author, "author", declared.len(), author_calls, &author_dirs));

    let aggregator_dir = dir_of(AGGREGATOR_ID);
    let aggregator_call = aggregator_dir.as_deref().and_then(|dir| call_at(dir, "aggregate", None, false));
    let aggregator_done = aggregator_call.as_ref().is_some_and(|call| call.status.is_some());
    let aggregator = strategy.as_ref().and_then(|strategy| strategy.aggregator.clone()).unwrap_or_else(|| bare(AGGREGATOR_ID));
    participants.push(participant(&aggregator, "aggregator", declared.len() + 1, aggregator_call.into_iter().collect(), &aggregator_dir.into_iter().collect::<Vec<_>>()));

    let proposals: Vec<Value> = log
        .proposals
        .iter()
        .map(|proposal| {
            let mut proposal = proposal.clone();
            let succeeded = proposal.get("status").and_then(Value::as_str) == Some("success");
            let content = dir_of(proposal["participant"].as_str().unwrap_or_default()).filter(|_| succeeded).and_then(|dir| read_json(&dir.join("output.json"))).filter(Value::is_object);
            put(&mut proposal, "summary", text_value(content.as_ref().and_then(|content| word(content, "summary"))));
            put(&mut proposal, "approach", text_value(content.as_ref().and_then(|content| word(content, "approach"))));
            Value::Object(proposal)
        })
        .collect();

    let objections: Vec<Value> = log
        .objections
        .iter()
        .map(|objection| {
            let mut objection = objection.clone();
            match log.settled.get(objection["id"].as_str().unwrap_or_default()) {
                _ if objection["weight"] == "preference" => objection.insert("status".into(), json!("note")),
                Some((status, round)) => {
                    objection.insert("status".into(), json!(status));
                    objection.insert("round".into(), round.clone())
                }
                // Защита кончилась, а закрытия нет — пункт спорный.
                None => objection.insert("status".into(), json!(if log.outcome.is_some() { "contested" } else { "open" })),
            };
            Value::Object(objection)
        })
        .collect();

    let output = step_dir.and_then(|dir| read_json(&dir.join("output.json")));
    let aggregated = output.is_some() || aggregator_done;
    let document_error = output.as_ref().and_then(design_doc_defect).map(|(message, at)| format!("{message} ({at})"));

    let mut out = Map::new();
    out.insert("rounds".into(), strategy.as_ref().and_then(|strategy| strategy.rounds.as_ref()).map_or(json!(1), |rounds| json_number(rounds.0)));
    out.insert("phases".into(), Value::Array(phases_of(&log, step_dir.is_some(), declared.len(), aggregated, done)));
    out.insert("participants".into(), Value::Array(participants));
    out.insert("proposals".into(), Value::Array(proposals));
    put(&mut out, "draft", log.draft);
    out.insert("objections".into(), Value::Array(objections));
    out.insert("messages".into(), Value::Array(log.messages));
    put(&mut out, "outcome", log.outcome);
    match (output, document_error) {
        (Some(output), Some(error)) => {
            out.insert("output".into(), output);
            out.insert("documentError".into(), json!(error));
        }
        (Some(document), None) => {
            out.insert("document".into(), document);
        }
        (None, _) => {}
    }
    out.insert("done".into(), json!(done));
    put(&mut out, "reusedFrom", reused_from(&stage));
    Some(Value::Object(out))
}
