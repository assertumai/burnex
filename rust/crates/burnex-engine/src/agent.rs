//! Шаг агента: запуск бэкенда, учёт событий его потока, сессии и расход попытки.
//! Перенос `run/exec/agentStep.ts` и участка `runAgentStep`; сами бэкенды — в `backend`.

use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use burnex_base::units::{Num, js_number};
use burnex_document::model::{Attempts, ContextEntry, StepBody};
use burnex_journal::clock::{iso, now_ms};
use serde_json::{Map, Value, json};

use crate::backend::{self, Delta, Event, Invocation, Refusal};
use crate::prices::{Prices, estimate};
use crate::process::{Ended, GRACE, Spawn, captured_log, watch_process};
use crate::step::Place;
use crate::usage::Exceeded;
use crate::step::{Check, Performed};
use crate::{Engine, context, document};

/// Инструменты, чтение которыми считается наблюдённым входом шага.
const READING_TOOLS: &[&str] = &["Read", "Grep", "Glob", "NotebookRead"];

/// Сессии прогона: какой диалог продолжает шаг и сколько он уже стоил.
#[derive(Default)]
pub(crate) struct Sessions {
    started: HashMap<String, String>,
    /// Чужие диалоги, форком которых псевдоним начинает свой: исходный диалог при этом не меняется.
    forks: HashMap<String, String>,
    costs: HashMap<String, f64>,
    /// Счётчики токенов диалога на конец его прошлого вызова — у бэкенда с итогом по ходу или диалогу.
    tokens: HashMap<String, [f64; 4]>,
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
pub(crate) fn uuid() -> String {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).expect("источник случайности");
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    format!("{}-{}-{}-{}-{}", &hex[..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..])
}

/// Расход попытки, как он пишется в запись шага.
#[derive(Clone, Default)]
pub(crate) struct Usage {
    pub backend: String,
    pub model: Option<String>,
    tokens: [Option<f64>; 4],
    pub wallclock_ms: f64,
    rate_limits: Option<Value>,
    pub reported_cost_usd: Option<f64>,
    pub session_cost_usd: Option<f64>,
    peak_prefix_tokens: Option<f64>,
    /// Как бэкенд считает вход и по какому тарифу: от этого зависит цена по каталогу.
    pricing: Option<Value>,
}

const TOKEN_FIELDS: [&str; 4] = ["tokens_in", "tokens_out", "cache_read", "cache_write"];

/// Расход хода из итога, про который бэкенд не говорит, ход это или весь диалог: минус счётчики
/// диалога на конец прошлого вызова. Они только растут, поэтому итог меньше прежнего — расход хода.
/// Без прежних счётчиков запись не меняется: завысить лучше, чем занизить.
fn turn_tokens(patch: &mut Map<String, Value>, before: Option<[f64; 4]>) {
    let Some(before) = before.filter(|_| patch.get("pricing").is_some_and(|pricing| pricing["input_scope"] == "thread_or_turn")) else { return };
    let total = counters_of(patch);
    if total.iter().zip(before).any(|(total, before)| *total < before) {
        return;
    }
    for (index, field) in TOKEN_FIELDS.iter().enumerate() {
        if let Some(value) = patch.get_mut(*field).filter(|value| value.is_number()) {
            *value = json!(total[index] - before[index]);
        }
    }
    patch["pricing"]["input_scope"] = json!("turn");
}

fn counters_of(patch: &Map<String, Value>) -> [f64; 4] {
    TOKEN_FIELDS.map(|field| patch.get(field).and_then(Value::as_f64).unwrap_or(0.0))
}

impl Usage {
    /// Значения, пришедшие от бэкенда, заменяют прежние.
    fn merge(&mut self, patch: &Map<String, Value>) {
        self.pricing = patch.get("pricing").cloned().or(self.pricing.take());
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
        self.pricing = patch.get("pricing").cloned().or(self.pricing.take());
        self.peak(patch);
    }

    /// Пик префикса по расходу одного сообщения.
    fn peak(&mut self, patch: &Map<String, Value>) {
        let read = |field: &str| patch.get(field).and_then(Value::as_f64);
        // Префикс сообщения: всё, что модель прочла на этом ходу. Счёт входа за диалог префиксом не является.
        let per_request = patch.get("pricing").and_then(|pricing| pricing["input_scope"].as_str()).is_none_or(|scope| scope == "request");
        if per_request && (read("tokens_in").is_some() || read("cache_read").is_some() || read("cache_write").is_some()) {
            let prefix = read("tokens_in").unwrap_or(0.0) + read("cache_read").unwrap_or(0.0) + read("cache_write").unwrap_or(0.0);
            self.peak_prefix_tokens = Some(self.peak_prefix_tokens.map_or(prefix, |peak| peak.max(prefix)));
        }
    }

    pub(crate) fn document(&self, prices: &Prices) -> Value {
        let mut usage = json!({ "backend": self.backend });
        if let Some(pricing) = &self.pricing {
            usage["pricing"] = pricing.clone();
        }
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
        // Цена, сообщённая бэкендом, и есть цена вызова; иначе она считается по каталогу, если по нему считается.
        let thread_wide = self.pricing.as_ref().is_some_and(|pricing| pricing["input_scope"] == "thread_or_turn");
        let entry = self.model.as_ref().filter(|_| self.tokens[0].is_some() && self.tokens[1].is_some()).and_then(|model| prices.find(&self.backend, model));
        if let Some(cost) = self.reported_cost_usd {
            usage["reported_cost_usd"] = json!(Num(cost));
            usage["cost_usd"] = json!(Num(cost));
            usage["cost_source"] = json!("reported");
        } else if thread_wide {
            usage["cost_incomplete"] = json!(true);
        } else if let Some(entry) = entry {
            match estimate(entry, self.tokens, self.pricing.as_ref()) {
                Some(cost) => {
                    usage["cost_usd"] = json!(Num(cost));
                    usage["cost_source"] = json!("catalog");
                }
                None => usage["cost_incomplete"] = json!(true),
            }
        }
        if let Some(peak) = self.peak_prefix_tokens {
            usage["peak_prefix_tokens"] = json!(Num(peak));
        }
        usage
    }
}

/// Что попытка узнала из потока бэкенда.
#[derive(Default)]
pub(crate) struct Stream {
    pub usage: Usage,
    pub text: Option<String>,
    init: Option<Value>,
    pub refusal: Option<Refusal>,
    /// Отказы в правах: инструмент и его вход.
    denials: Vec<(String, Option<Value>)>,
    observed: BTreeSet<Vec<u16>>,
    pub unparsed: Vec<String>,
    seen_messages: BTreeSet<String>,
    /// Диалог, который сообщил сам бэкенд.
    session: Option<String>,
    /// Строки ответа бэкенда, пишущего простым текстом.
    pieces: Vec<String>,
    /// Структура по схеме, выданная бэкендом.
    pub structured: Option<Value>,
    /// Расход сообщения замещает накопленный, а не прибавляется: так его считает судья.
    pub replacing: bool,
}

impl Stream {
    /// Поток вызова судьи: расход сообщения замещает накопленный.
    pub(crate) fn judging(backend: &str, model: Option<&str>) -> Self {
        Self { usage: Usage { backend: backend.to_string(), model: model.map(str::to_string), ..Usage::default() }, replacing: true, ..Self::default() }
    }

    /// Учесть запись потока; `true` — запись принесла расход.
    pub(crate) fn apply(&mut self, event: Event) -> bool {
        match event {
            Event::Ignored => false,
            Event::Unparsed(line) => {
                self.unparsed.push(line);
                false
            }
            Event::Init { data, session } => {
                self.init = Some(data);
                self.session = session.or(self.session.take());
                false
            }
            Event::Tool { name, input, usage } => {
                if READING_TOOLS.contains(&name.as_str())
                    && let Some(path) = ["file_path", "path", "notebook_path", "pattern"].iter().find_map(|key| input[*key].as_str())
                {
                    self.observed.insert(path.encode_utf16().collect());
                }
                usage.is_some_and(|delta| self.spend(delta))
            }
            Event::Usage(delta) => self.spend(delta),
            Event::Result(outcome) => {
                // Запись без счётчиков расход не меняет: учитывать её — значит объявить счётчики несообщёнными.
                let counted = outcome.usage.is_some();
                self.text = outcome.text.or(self.text.take());
                if let Some(usage) = &outcome.usage {
                    self.usage.merge(usage);
                    self.usage.session_cost_usd = outcome.session_cost_usd.or(self.usage.session_cost_usd);
                    self.usage.rate_limits = outcome.rate_limits.or(self.usage.rate_limits.take());
                }
                self.refusal = outcome.refusal.or(self.refusal.take());
                self.denials.extend(outcome.denials);
                self.structured = outcome.structured.or(self.structured.take());
                counted
            }
            Event::Text(line) => {
                self.pieces.push(line);
                false
            }
        }
    }

    /// Расход сообщения: одно сообщение приходит несколькими записями и считается однажды.
    fn spend(&mut self, delta: Delta) -> bool {
        if self.replacing {
            self.usage.merge(&delta.usage);
            self.usage.peak(&delta.usage);
            return true;
        }
        if let Some(id) = delta.message
            && !self.seen_messages.insert(id)
        {
            return false;
        }
        self.usage.add(&delta.usage);
        true
    }

    /// Ответ бэкенда: его итог, иначе строки простого текста без пустых краёв.
    pub(crate) fn answer(&self) -> Option<String> {
        if self.text.is_some() {
            return self.text.clone();
        }
        let first = self.pieces.iter().position(|piece| !piece.trim().is_empty())?;
        let last = self.pieces.iter().rposition(|piece| !piece.trim().is_empty())?;
        Some(self.pieces[first..=last].join("\n"))
    }
}

/// Раздел запроса: какую форму ответа ждёт движок.
pub(crate) fn schema_section(schema: &Path) -> String {
    let text = fs::read_to_string(schema).unwrap_or_default();
    format!("## Формат итогового ответа\n\nЗакончи ответ одним блоком ```json с JSON-значением, которое проходит эту JSON Schema.\nПосле блока ничего не пиши: движок возьмёт последний JSON-блок ответа и проверит его схемой.\n\n```json\n{}\n```", text.trim())
}

/// Индекс закрывающей скобки значения, начатого в `start`, с учётом строк.
fn balanced_end(text: &[char], start: usize) -> Option<usize> {
    let (mut depth, mut in_string, mut index) = (0i64, false, start);
    while index < text.len() {
        let char = text[index];
        if in_string {
            if char == '\\' {
                index += 1;
            } else if char == '"' {
                in_string = false;
            }
        } else if char == '"' {
            in_string = true;
        } else if char == '{' || char == '[' {
            depth += 1;
        } else if char == '}' || char == ']' {
            depth -= 1;
            if depth == 0 {
                return Some(index);
            }
        }
        index += 1;
    }
    None
}

/// Последний JSON итогового текста: последний огороженный блок, разбираемый как JSON,
/// а без него — последний сбалансированный объект или список хвоста текста.
fn extract_last_json(text: &str) -> Option<Value> {
    let parse = |source: &str| if source.is_empty() { None } else { serde_json::from_str::<Value>(source).ok() };
    let fence = regress::Regex::new("```[A-Za-z]*[ \\t]*\\r?\\n([\\s\\S]*?)```").ok()?;
    let fences: Vec<&str> = fence.find_iter(text).filter_map(|found| found.group(1).map(|range| &text[range])).collect();
    if let Some(value) = fences.iter().rev().find_map(|body| parse(body.trim())) {
        return Some(value);
    }
    let chars: Vec<char> = text.chars().collect();
    let from = chars.len().saturating_sub(64 * 1024);
    let mut best: Option<(usize, Value)> = None;
    for start in from..chars.len() {
        if chars[start] != '{' && chars[start] != '[' {
            continue;
        }
        let Some(end) = balanced_end(&chars, start) else { continue };
        if best.as_ref().is_some_and(|(found, _)| end <= *found) {
            continue;
        }
        if let Some(value) = parse(&chars[start..=end].iter().collect::<String>()) {
            best = Some((end, value));
        }
    }
    best.map(|(_, value)| value)
}

/// Структура из итогового текста и результат её проверки схемой вызова.
pub(crate) fn structured_from_text(schema: &Path, text: Option<&str>) -> Result<(Option<Value>, Value)> {
    let expected = schema.to_string_lossy();
    let Some(found) = text.and_then(extract_last_json) else {
        return Ok((None, json!({ "predicate": "output_schema", "passed": false, "hard": true, "expected": expected, "detail": "итоговый ответ не содержит JSON: закончи ответ блоком ```json по схеме" })));
    };
    Ok(match crate::step::schema_remarks(schema, &found)? {
        // Негодная структура дальше не выдаётся: потребитель увидел бы её ответом шага.
        Some(detail) => (None, json!({ "predicate": "output_schema", "passed": false, "hard": true, "expected": expected, "detail": format!("JSON ответа не проходит схему:\n{detail}") })),
        None => (Some(found), json!({ "predicate": "output_schema", "passed": true, "hard": true, "expected": expected })),
    })
}

/// Какой попытке какая модель и нужен ли ей разбор прошлого отказа.
pub(crate) fn plan_attempt(attempt: u32, attempts: &Attempts) -> (bool, Option<&str>) {
    if attempt <= 1 || attempts.escalation.is_empty() {
        return (false, None);
    }
    let step = &attempts.escalation[((attempt - 2) as usize).min(attempts.escalation.len() - 1)];
    (step.include_failure, step.model.as_deref())
}

/// Имя диалога в прогоне. Пространство сессий — работа, её проход, попытка и итерация:
/// новый круг начинает диалог заново.
pub(crate) fn session_alias(run: &crate::job::JobRun, agent: &str, session: &str) -> String {
    let pass = run.pass.map_or_else(String::new, |pass| format!("p{}.", pass.iteration));
    let job_attempt = run.attempt.map_or_else(String::new, |attempt| format!("{attempt}."));
    // Работы одной группы сессий продолжают общий диалог: пространство имён — сама группа.
    match &run.job.session_group {
        Some(group) => format!("{group}/{agent}/{session}"),
        None => format!("{}#{pass}{job_attempt}{}/{agent}/{session}", run.job.id, run.iteration.unwrap_or(1)),
    }
}

/// Отметка: диалог уже получил контекст работы и выходы её предшественников.
fn job_mark(run: &crate::job::JobRun, alias: &str) -> String {
    format!("{alias}\0job:{}#{}", run.job.id, run.attempt.unwrap_or(0))
}

impl Engine<'_> {
    /// Продолжить диалог шага, оборванный в исходном прогоне: контекст в нём уже есть, а расход и цена
    /// сессии на конец оборванной попытки известны.
    pub(crate) fn continue_session(&self, run: &crate::job::JobRun, step: &str, (agent, session): (&str, &str), previous: &Value, source: &str) -> Result<()> {
        let id = previous["session"].as_str().unwrap_or_default();
        let alias = session_alias(run, agent, session);
        self.seed_session(run, &alias, id, false);
        self.state().interrupted.insert(format!("{}/{step}", run.job.id));
        self.event(json!({ "kind": "session.continued", "job": run.job.id, "step": step, "session": id, "source": source }))?;
        let Some(usage) = previous["attempts"].as_array().and_then(|attempts| attempts.last()?.get("usage")) else { return Ok(()) };
        let weight = self.config.backends.get(usage["backend"].as_str().unwrap_or_default()).map_or(1.0, |config| config.cache_read_weight.0);
        self.state().usage.carry(&run.job.id, step, usage, weight);
        if let Some(cost) = usage["session_cost_usd"].as_f64() {
            self.note_session_cost(id, cost);
        }
        Ok(())
    }

    /// Забыть диалог: следующий вызов псевдонима начнёт его заново, с полным контекстом.
    pub(crate) fn forget_session(&self, alias: &str) {
        let mut state = self.state();
        state.sessions.started.remove(alias);
        state.sessions.forks.remove(alias);
        let profile = format!("{alias}\0");
        state.context_sent.retain(|sent| sent != alias && !sent.starts_with(&profile));
    }

    /// Посадить под псевдоним готовый диалог: вызовы псевдонима продолжат его либо начнут его форком
    /// (`fork`). Контекст в нём уже есть.
    pub(crate) fn seed_session(&self, run: &crate::job::JobRun, alias: &str, id: &str, fork: bool) {
        let mut state = self.state();
        let sessions = &mut state.sessions;
        if fork { &mut sessions.forks } else { &mut sessions.started }.insert(alias.to_string(), id.to_string());
        state.context_sent.insert(job_mark(run, alias));
        state.context_sent.insert(alias.to_string());
    }

    /// Диалог, форком которого начинается диалог псевдонима.
    pub(crate) fn fork_source(&self, alias: &str) -> Option<String> {
        self.state().sessions.forks.get(alias).cloned()
    }

    /// Отметить цену диалога, если этот прогон её ещё не знает: её сообщил исходный прогон.
    pub(crate) fn note_session_cost(&self, id: &str, usd: f64) {
        self.state().sessions.costs.entry(id.to_string()).or_insert(usd);
    }

    /// Попытки шага агента.
    pub(crate) fn perform_agent(&self, place: &Place) -> Result<Performed> {
        self.perform_call(place, None)
    }

    /// Вызов агента: сам шаг агента либо участник шага `review` или `discuss` — его расход ложится под тот же шаг
    /// отдельной записью. Исполнение повторяется целиком, пока его обрывает ожидание сброса окна лимита.
    pub(crate) fn perform_call(&self, place: &Place, participant: Option<&str>) -> Result<Performed> {
        loop {
            if let Some(performed) = self.call_pass(place, participant)? {
                return Ok(performed);
            }
        }
    }

    /// Попытки вызова агента. `None` — окно лимита переждали: вызов исполняется заново.
    fn call_pass(&self, place: &Place, participant: Option<&str>) -> Result<Option<Performed>> {
        let Place { run, step, dir: step_dir, tree_before, trail, started, .. } = *place;
        let StepBody::Agent { agent, model, effort, session, prompt, permissions, output_schema_path, profile, profile_context, mcp, .. } = &step.body else { bail!("шаг не агентский") };
        let config = self.config.backends.get(agent).with_context(|| format!("бэкенд {agent} не настроен"))?;
        let caps = backend::capabilities(agent, config);
        let tier = backend::service_tier(agent, config)?;
        let common = &step.common;
        // Схему ответа держит движок (в запросе и по итоговому тексту) либо сам бэкенд.
        let schema = output_schema_path.as_deref().map(Path::new);
        let text_schema = schema.filter(|_| caps.schema == Some("text"));
        let native_schema = schema.filter(|_| caps.schema == Some("native"));
        let mut structured: Option<Value> = None;
        let (job_id, step_id) = (&run.job.id, &common.id);
        // Выдержка о непройденной проверке прошлой итерации: одна на все попытки шага.
        let iteration_note = run.previous_check.as_deref().and_then(|previous| crate::note::iteration_note(previous, self.config.context.note_max_tokens.0));
        if let Some((_, Some(cut))) = &iteration_note {
            self.event(json!({ "kind": "context.note_truncated", "job": job_id, "step": step_id, "original_tokens": Num(cut.original_tokens), "final_tokens": Num(cut.final_tokens) }))?;
        }
        let alias = session_alias(run, agent, session);
        let round = run.pass.map_or(0, |pass| pass.iteration) * 100_000;
        let scratch = run.job_dir.join("scratch");
        let timeout = Duration::from_millis(common.timeout_ms.0 as u64);
        let bounded = common.expect.iter().any(|predicate| matches!(predicate, burnex_document::model::Predicate::ChangedOnly { .. }));

        // Источник знания работы: отбор идёт по её дереву, а не по каталогу запуска.
        let knowledge = self.knowledge_source(&run.cwd)?;
        let max = (common.attempts.max.0 as u32).max(1);
        let mut attempts: Vec<Value> = Vec::new();
        let (mut status, mut reason, mut cause) = ("failed", None::<String>, "expect_failed");
        let mut previous_failure: Option<String> = None;
        let mut session_id = None;
        let mut last = Stream::default();
        let mut refused: Option<Refusal> = None;
        let mut script_calls = 0;
        let mut judge_calls = 0;
        let mut number = 0;
        // Потолок, перейдённый расходом попытки: попытка обрывается, новых не будет.
        let mut exceeded: Option<Exceeded> = None;
        while number < max && status == "failed" && refused.is_none() && (number == 0 || !run.canceled()) {
            if number > 0 && exceeded.is_none() {
                exceeded = self.exceeded(run, Some((step, started)), None);
            }
            if exceeded.is_some() {
                break;
            }
            number += 1;
            let (include_failure, plan_model) = plan_attempt(number, &common.attempts);
            // Идентификатор диалога заводит движок либо сообщает бэкенд: во втором случае до первого ответа его нет.
            let (id, resume) = if caps.backend_ids {
                let known = self.state().sessions.started.get(&alias).cloned();
                let resume = known.is_some();
                (known, resume)
            } else {
                let (id, resume) = self.state().sessions.acquire(&alias);
                (Some(id), resume)
            };
            let resume = caps.sessions && resume;
            // Форк — только у начала диалога: следующие вызовы продолжают уже сам форк.
            let fork = self.fork_source(&alias).filter(|_| caps.forks && !resume);
            session_id = id.clone().or(session_id);
            let resolved_model = plan_model.or(model.as_deref());

            // Контекст пайплайна и работы диалог получает однажды; бэкенд без сессий — каждым вызовом.
            let first = self.state().context_sent.insert(alias.clone()) || !caps.sessions;
            // Контекст работы и выходы предшественников — один раз на работу внутри диалога:
            // вторая работа группы сессий приносит своё знание в уже начатый разговор.
            let first_in_job = self.state().context_sent.insert(job_mark(run, &alias)) || !caps.sessions;
            let limits = &self.config.context;
            // Заметку о провале прошлого прогона получает первый вызов агента в работе, названной планом.
            // Первый вызов продолженного диалога вместо неё узнаёт, что прошлый оборвали.
            let interrupted = participant.is_none() && self.state().interrupted.remove(&format!("{job_id}/{step_id}"));
            let noted = if interrupted {
                Some(crate::note::INTERRUPTED.to_string())
            } else if self.resume.is_some_and(|plan| plan.failure_note_job.as_ref() == Some(job_id)) { self.state().failure_note.take() } else { None };
            let own: Vec<ContextEntry> = iteration_note.iter().map(|(text, _)| text.clone()).chain(noted).map(|text| ContextEntry::Text { text }).chain(common.context.iter().cloned()).collect();
            // Контекст профиля — один раз на диалог, у каждого профиля свой.
            let profile_level = profile.as_ref().zip(profile_context.as_ref()).filter(|(name, _)| self.state().context_sent.insert(format!("{alias}\0profile:{name}")) || !caps.sessions);
            let mut levels: Vec<(String, &[ContextEntry])> = profile_level.into_iter().map(|(name, entries)| (format!("profile:{name}"), &entries[..])).collect();
            if common.context_inherit {
                levels.push(("pipeline".to_string(), if first { &self.pipeline.context[..] } else { &[] }));
                levels.push(("job".to_string(), if first_in_job { &run.job.context[..] } else { &[] }));
            }
            levels.push(("step".to_string(), &own[..]));
            // Выходы работ выше по графу диалог получает вместе с контекстом работы.
            let upstream: Vec<(String, String)> = if first_in_job {
                let selected = &run.job.context_upstream;
                self.upstream_outputs(job_id).into_iter().filter(|(owner, ..)| match selected.as_ref() {
                    Value::String(mode) => mode == "all",
                    Value::Array(names) => names.iter().any(|name| name.as_str() == Some(owner)),
                    _ => true,
                }).map(|(_, path, value)| (path, serde_json::to_string_pretty(&value).unwrap_or_default())).collect()
            } else {
                Vec::new()
            };
            let sources = context::Sources { workspace: &run.cwd, levels, upstream, exclude: &common.context_exclude, deny: &limits.deny, inline_threshold: limits.inline_threshold.0, max_tokens: common.context_max_tokens.unwrap_or(limits.max_tokens).0, note_max_tokens: iteration_note.as_ref().map(|_| limits.note_max_tokens.0), knowledge: knowledge.as_deref() };
            let mut note = |note: context::Note| match note {
                context::Note::Denied(path, pattern) => self.event(json!({ "kind": "context.denied", "job": job_id, "step": step_id, "path": path, "pattern": pattern })),
                context::Note::Downgraded(path, tokens) => self.event(json!({ "kind": "context.downgraded", "job": job_id, "step": step_id, "path": path, "tokens": Num(tokens) })),
            };
            let assembled = match context::assemble(&sources, &mut note) {
                Ok(assembled) => assembled,
                Err(error) => {
                    // Шаг, до запуска которого дело не дошло, каталога в журнале не оставляет.
                    let _ = fs::remove_dir(step_dir);
                    return Err(context::worded(error));
                }
            };
            self.write(&step_dir.join("context.json"), &document(&json!({ "session": alias, "entries": assembled.entries, "total_tokens": Num(assembled.total_tokens) })))?;
            let failure = previous_failure.as_ref().filter(|_| include_failure).map(|failure| format!("## Прошлая попытка не прошла проверку\n\n{failure}\n\nПочини причину, а не симптом."));
            let text = [Some(assembled.text), Some(prompt.clone()), failure].into_iter().flatten().filter(|part| !part.is_empty()).collect::<Vec<_>>().join("\n\n");
            let text = match text_schema {
                Some(schema) => format!("{text}\n\n{}", schema_section(schema)),
                None => text,
            };
            let invocation = Invocation { prompt: &text, model: resolved_model, effort: effort.as_deref().filter(|_| caps.effort), session: id.as_deref(), resume, fork: fork.as_deref(), permissions: permissions.as_deref(), scratch: &scratch, schema: native_schema, mcp: mcp.as_deref(), project: self.project_root };
            let launch = backend::launch(agent, config, &invocation)?;
            let suffix = if number == 1 { String::new() } else { format!(".{number}") };
            let prompt_file = step_dir.join(format!("prompt{suffix}.txt"));
            let mut file = fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&prompt_file).with_context(|| format!("не создан {}", prompt_file.display()))?;
            // Агенту запрос уходит как есть, на диск — без значений секретов: их мог нести вставленный выход прошлой работы.
            std::io::Write::write_all(&mut file, self.vault.masker.mask(&text).as_bytes())?;

            let mut env = self.attempt_env(run, step, step_dir, number)?;
            env.extend(launch.env);
            // Учётные данные бэкенда накладываются последними.
            env.extend(self.vault.credentials.get(agent).into_iter().flatten().cloned());

            let stdout = step_dir.join(format!("stdout{suffix}.log"));
            let stderr = step_dir.join(format!("stderr{suffix}.log"));
            // Срок попытки и её длительность отсчитываются от старта программы, а не от постановки в очередь.
            let slot = self.slots.take(agent, config.concurrency.0);
            let started_at = iso(now_ms());
            let clock = Instant::now();
            let mut stream = Stream { usage: Usage { backend: agent.clone(), model: resolved_model.map(str::to_string), ..Usage::default() }, ..Stream::default() };
            // Цена вызова — прирост цены сессии: продолженная сессия сообщает сумму с начала, форк — вместе с исходной.
            let cost_before = if let Some(source) = &fork { self.state().sessions.costs.get(source).copied() } else if resume { id.as_ref().and_then(|id| self.state().sessions.costs.get(id).copied()) } else { Some(0.0) };
            let weight = config.cache_read_weight.0;
            // Учесть расход попытки, как он известен на этот момент.
            let account = |stream: &mut Stream| -> Value {
                if let Some(total) = stream.usage.session_cost_usd {
                    stream.usage.reported_cost_usd = Some(cost_before.map_or(total, |before| (total - before).max(0.0)));
                }
                stream.usage.wallclock_ms = clock.elapsed().as_millis() as f64;
                let usage = stream.usage.document(&self.prices);
                self.state().usage.record((job_id, step_id, participant), run.attempt, number, round, &usage, weight);
                usage
            };
            // Поток читается по мере прихода: расход, перешедший потолок, обрывает попытку.
            // Непонятая строка уходит в журнал сразу: копить их до конца вызова — держать в памяти весь вывод.
            let mut unwritten = None;
            let mut on_line = |line: &str| -> bool {
                let mut event = backend::parse(agent, line, !resume && fork.is_none(), tier);
                // Итог по ходу или диалогу: продолженный диалог сообщает сумму с начала, расход вызова — её прирост.
                if let backend::Event::Usage(delta) = &mut event
                    && caps.sessions
                    && delta.usage.get("pricing").is_some_and(|pricing| ["turn", "thread_or_turn"].iter().any(|scope| pricing["input_scope"] == *scope))
                    && let Some(owner) = stream.session.as_ref().or(id.as_ref())
                {
                    let before = self.state().sessions.tokens.insert(owner.clone(), counters_of(&delta.usage));
                    turn_tokens(&mut delta.usage, before);
                }
                let spent = stream.apply(event);
                for line in stream.unparsed.drain(..) {
                    unwritten = self.event(json!({ "kind": "backend.unparsed", "job": job_id, "step": step_id, "line": line })).err().or(unwritten.take());
                }
                if spent {
                    let usage = account(&mut stream);
                    if exceeded.is_none() {
                        exceeded = self.exceeded(run, Some((step, started)), Some(&usage));
                    }
                }
                exceeded.is_some() || unwritten.is_some()
            };
            let ended = watch_process(&Spawn { argv: &launch.command, shell: false, cwd: &run.cwd, env: &env, timeout, stdout: &stdout, stderr: &stderr, stdin: Some(&launch.stdin), mask: self.masker(), grace: GRACE, stall: Some((Duration::from_millis(self.config.defaults.stall_timeout_ms.0 as u64), &|silent| self.stalled(run, step, silent))) }, run.cancel, Some(&mut on_line))?;
            drop(slot);
            if let Some(error) = unwritten {
                return Err(error);
            }
            stream.text = stream.answer();
            // Диалог, названный бэкендом, продолжат следующие вызовы того же псевдонима.
            if let Some(named) = &stream.session {
                session_id = Some(named.clone());
                self.state().sessions.started.insert(alias.clone(), named.clone());
            }
            for (tool, input) in &stream.denials {
                let mut event = json!({ "kind": "permission.denied", "job": job_id, "step": step_id, "attempt": number, "tool": tool });
                if let Some(input) = input {
                    event["detail"] = json!(input.as_str().map_or_else(|| input.to_string(), str::to_string));
                }
                self.event(event)?;
            }
            let usage = account(&mut stream);
            // Полное время попытки известно только теперь: после последнего события расхода потолок мог перейти оно одно.
            if exceeded.is_none() {
                exceeded = self.exceeded(run, Some((step, started)), Some(&usage));
            }
            if let (Some(total), Some(owner)) = (stream.usage.session_cost_usd.filter(|_| caps.sessions), session_id.as_ref()) {
                self.state().sessions.costs.insert(owner.clone(), total);
            }

            let exit_code = match ended {
                Ended::Exited(code) | Ended::Aborted(code) => code,
                _ => None,
            };
            // Продолжение сессии не состоялось: следующая попытка начнёт диалог заново.
            if number == 1 && resume && matches!(ended, Ended::Exited(code) if code != Some(0)) && stream.init.is_none() {
                self.forget_session(&alias);
                self.state().context_sent.remove(&job_mark(run, &alias));
            }
            // Форка не случилось: следующая попытка форкает снова, а не продолжает выданный движком идентификатор.
            if fork.is_some() && matches!(ended, Ended::Exited(code) if code != Some(0)) && stream.init.is_none() {
                self.state().sessions.started.remove(&alias);
            }
            // Структура попытки: из итогового текста по схеме движка либо от бэкенда.
            let mut text_check = None;
            if let Some(schema) = text_schema {
                let (value, result) = structured_from_text(schema, stream.text.as_deref())?;
                structured = value;
                text_check = Some(result);
            } else {
                structured = stream.structured.take();
            }
            // Состав поднятых серверов сообщает запись `init`; несообщённый или непонятный состав сличения не запускает.
            let connected: Option<Vec<&str>> = stream.init.as_ref().and_then(|init| init["mcp_servers"].as_array()).and_then(|servers| {
                let known: Option<Vec<(&str, &str)>> = servers.iter().map(|server| Some((server["name"].as_str()?, server["status"].as_str()?))).collect();
                Some(known?.into_iter().filter(|(_, status)| *status == "connected").map(|(name, _)| name).collect())
            });
            let missing_servers: Vec<&String> = match (mcp.as_deref(), &connected, &ended) {
                (Some(declared), Some(connected), Ended::Exited(_)) if agent == "claude" => declared.keys().filter(|name| !connected.contains(&name.as_str())).collect(),
                _ => Vec::new(),
            };
            for server in &missing_servers {
                self.event(json!({ "kind": "mcp_server.unavailable", "job": job_id, "step": step_id, "attempt": number, "server": server }))?;
            }
            let outcome = |predicate: &str, detail: String| vec![json!({ "predicate": predicate, "passed": false, "hard": true, "detail": detail })];
            // Отказ бэкенда, в который упёрся судья попытки.
            let mut judge_refusal: Option<Refusal> = None;
            let code_text = || exit_code.map_or_else(|| "нет".to_string(), |code| code.to_string());
            let results: Vec<Value> = match ended {
                Ended::Timeout { .. } => outcome("timeout", format!("Шаг не завершился за {} мс", js_number(common.timeout_ms.0))),
                Ended::Canceled | Ended::Aborted(_) => outcome("canceled", "Прогон отменён".to_string()),
                // Объявленный сервер не поднялся — попытка отказывает этим одним, не доходя до проверок.
                _ if !missing_servers.is_empty() => missing_servers.iter().map(|server| json!({ "predicate": "mcp_server_unavailable", "passed": false, "hard": true, "detail": format!("MCP-сервер {server} не поднялся"), "actual": { "server": server } })).collect(),
                _ if stream.refusal.is_some() => {
                    let refusal = stream.refusal.as_ref().expect("отказ");
                    vec![json!({ "predicate": "backend_refusal", "passed": false, "hard": true, "detail": refusal.describe(), "actual": refusal.document() })]
                }
                _ if exit_code != Some(0) => {
                    // Причину бэкенд пишет в конец своего потока ошибок.
                    let errors = captured_log(&stderr).trim().to_string();
                    let lines: Vec<&str> = errors.split('\n').collect();
                    let detail = lines[lines.len().saturating_sub(3)..].join("\n");
                    vec![json!({ "predicate": "backend", "passed": false, "hard": true, "actual": exit_code, "detail": if detail.is_empty() { format!("бэкенд завершился кодом {}", code_text()) } else { detail } })]
                }
                _ => {
                    let check_env = self.step_env(run, Some(step), Some(step_dir), 1).0;
                    let changed = tree_before.filter(|_| bounded).and_then(|before| trail.changed_since(before));
                    let check = Check { exit_code, text: stream.text.as_deref().unwrap_or_default(), cwd: &run.cwd, env: &check_env, changed, dir: step_dir, attempt: number, timeout, calls: &mut script_calls, structured: structured.as_ref(), cancel: run.cancel };
                    let first = self.evaluate_step(&common.expect, check)?;
                    // Судьи — второй проход: их расход прибавляется к расходу самого шага.
                    let judge_env = self.step_env(run, Some(step), Some(step_dir), number).0;
                    let trial = crate::judge::Trial { run, step, started, dir: step_dir, task: prompt.clone(), text: stream.text.as_deref().unwrap_or_default(), structured: structured.clone(), attempt: number, timeout, env: &judge_env };
                    let (results, refusal) = self.judge_pass(&trial, &common.expect, first, &mut judge_calls, &mut Some(usage.clone()), &mut exceeded)?;
                    judge_refusal = refusal;
                    self.check_cost_unreported(run, step, number)?;
                    results
                }
            };
            // Проверка схемы движка — первым результатом завершившегося вызова: её провал и есть причина повтора.
            let results: Vec<Value> = match (text_check, ended) {
                (Some(check), Ended::Exited(_)) => std::iter::once(check).chain(results).collect(),
                _ => results,
            };
            let failed = results.iter().find(|result| result["passed"] == false && result["hard"] == true);
            reason = failed.map(|failed| failed["detail"].as_str().or(failed["predicate"].as_str()).unwrap_or_default().to_string());
            status = match (ended, failed) {
                (Ended::Canceled | Ended::Aborted(_), _) => "canceled",
                // Проверку оборвала отмена: отказ говорит о ней, а не о шаге.
                (_, Some(_)) if run.canceled() => "canceled",
                (_, Some(_)) => "failed",
                _ => "success",
            };
            cause = match failed.and_then(|failed| failed["predicate"].as_str()) {
                Some("timeout") => "timeout",
                _ if status == "canceled" => "canceled",
                _ => "expect_failed",
            };
            for result in results.iter().filter(|result| result["passed"] == false && result["hard"] == true) {
                let detail = result["detail"].as_str().unwrap_or_default().to_string();
                self.event(json!({ "kind": "expect.failed", "job": job_id, "step": step_id, "attempt": number, "predicate": result["predicate"], "detail": detail }))?;
            }
            self.write(&step_dir.join("expect.json"), &document(&json!({ "attempt": number, "results": results })))?;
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
            refused = stream.refusal.take().or(judge_refusal);
            last = stream;
        }

        if let Some(found) = &exceeded {
            self.event(json!({ "kind": "budget.exceeded", "scope": found.scope, "job": job_id, "step": step_id, "dimension": found.dimension, "used": Num(found.used), "limit": Num(found.limit) }))?;
        }

        // Шаг, остановленный отказом бэкенда или ожиданием окна, записывается без наблюдений вызова — как у движка.
        let bare = refused.is_some() || exceeded.as_ref().is_some_and(|found| found.wait);
        if let Some(refusal) = &refused {
            match self.backend_refused(run, step, number, refusal)? {
                crate::wait::Refused::Retry => return Ok(None),
                crate::wait::Refused::Final(outcome, why, halt) => (status, reason, cause) = (outcome, why, halt),
            }
        } else if let Some(found) = exceeded.clone().filter(|found| found.wait) {
            // Перейдённую долю окна велено переждать. Отмена важнее: ждать уже нечего.
            let waited = if run.canceled() {
                crate::wait::Waited::Canceled
            } else {
                // Переисполняется один участник: записи его соседей, идущих одновременно, живые.
                match participant {
                    Some(participant) => self.state().usage.seal_step(job_id, step_id, participant),
                    None => self.state().usage.seal(job_id, step_id),
                }
                self.await_window(run, found.resets_at, (job_id, step_id), &found.scope, Some(found.limit))?
            };
            match waited {
                crate::wait::Waited::Resumed => return Ok(None),
                crate::wait::Waited::Canceled => {
                    (status, cause) = ("canceled", "canceled");
                    exceeded = None;
                }
                crate::wait::Waited::Stopped(why) => {
                    let stopped = Exceeded { wait: false, degeneration: Some(why), ..found };
                    (status, reason, cause) = ("budget_exceeded", Some(stopped.describe()), "budget_exceeded");
                    exceeded = Some(stopped);
                }
            }
        } else if let Some(found) = &exceeded {
            // Попытку оборвал потолок, а не отмена прогона.
            if status == "canceled" && !run.canceled() {
                (status, reason, cause) = ("budget_exceeded", Some(found.describe()), "budget_exceeded");
            }
        }

        let mut extra = Vec::new();
        if let Some(id) = session_id {
            extra.push(("session", json!(id)));
        }
        if bare {
            return Ok(Some(Performed { status, reason, cause, attempts, number, extra, exceeded, structured: None }));
        }
        if !last.observed.is_empty() {
            extra.push(("observed_inputs", json!(last.observed.iter().map(|path| String::from_utf16_lossy(path)).collect::<Vec<_>>())));
        }
        if let Some(init) = last.init {
            extra.push(("backend_init", init));
        }
        Ok(Some(Performed { status, reason, cause, attempts, number, extra, exceeded, structured }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_resumed_thread_total_is_counted_by_its_growth() {
        let usage = |input: i64, cached: i64, output: i64, fresh: bool| {
            let line = json!({ "type": "turn.completed", "usage": { "input_tokens": input, "cached_input_tokens": cached, "cache_write_input_tokens": 0, "output_tokens": output } });
            let backend::Event::Usage(delta) = backend::parse("codex", &line.to_string(), fresh, "standard") else { panic!("ждали расход") };
            delta.usage
        };
        // Счётчики записаны с codex-cli 0.177.4.
        let before = counters_of(&usage(69180, 64122, 676, true));
        let mut grown = usage(84244, 78893, 714, false);
        turn_tokens(&mut grown, Some(before));
        assert_eq!(counters_of(&grown), [293.0, 38.0, 14771.0, 0.0]);
        assert_eq!(grown["pricing"]["input_scope"], "turn");
        // Итог меньше прежнего — расход хода; без прежних счётчиков вычитать не из чего.
        for (mut kept, before) in [(usage(18448, 12032, 66, false), Some(before)), (usage(84244, 78893, 714, false), None)] {
            let was = kept.clone();
            turn_tokens(&mut kept, before);
            assert_eq!(kept, was);
        }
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
            stream.apply(backend::parse("claude", line, true, "standard"));
        }
        assert_eq!(stream.usage.tokens, [Some(900.0), Some(7.0), Some(100.0), None]);
        assert_eq!(stream.usage.peak_prefix_tokens, Some(500.0));
        assert_eq!(stream.usage.session_cost_usd, Some(0.5));
        assert_eq!(stream.text.as_deref(), Some("готово"));
        assert_eq!(stream.unparsed, ["шум"]);
        assert_eq!(stream.observed.len(), 1);
    }
}
