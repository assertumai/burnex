//! Общее у многоагентных шагов `review` и `discuss`: участник как вызов агента в своём
//! каталоге и своей сессии, общие раунды защиты пунктов, исполнение по нескольку разом.
//! Перенос `run/exec/reviewDefense.ts` и общей части `reviewStep.ts`, `discussStep.ts`:
//! участника исполняет тот же вызов агента, что и обычный агентский шаг (`agent.rs`).

use std::fs;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use anyhow::{Context, Result};
use burnex_base::units::Num;
use burnex_document::config::typed::Config;
use burnex_document::model::{Attempts, EscalationStep, Job, Participant, Permissions, Pipeline, Predicate, Step, StepBody};
use burnex_journal::atomic_write;
use indexmap::IndexMap;
use serde_json::{Map, Value, json};

use crate::step::{Performed, Place};
use crate::{Engine, backend, document, make_dir};

pub(crate) const AGGREGATOR: &str = "aggregator";
pub(crate) const DEFENDER: &str = "defender";
pub(crate) const AUTHOR: &str = "author";

/// Склеить непустые части запроса пустой строкой.
pub(crate) fn join_parts(parts: Vec<Option<String>>) -> String {
    parts.into_iter().flatten().filter(|part| !part.is_empty()).collect::<Vec<_>>().join("\n\n")
}

/// Агент и модель — подпись участника: «codex · gpt-5».
pub(crate) fn agent_label(agent: &str, model: Option<&str>) -> String {
    model.map_or_else(|| agent.to_string(), |model| format!("{agent} · {model}"))
}

/// Строковое поле записи; чего нет — пустая строка.
pub(crate) fn text<'v>(value: &'v Value, key: &str) -> &'v str {
    value[key].as_str().unwrap_or_default()
}

/// Встроенная схема поставки.
pub(crate) fn packaged_schema(engine_root: &str, name: &str) -> String {
    Path::new(engine_root).join("schema").join(format!("{name}.schema.json")).to_string_lossy().into_owned()
}

pub(crate) fn read_schema(path: &str) -> Result<Value> {
    serde_json::from_str(&fs::read_to_string(path).with_context(|| format!("не прочитана схема {path}"))?).with_context(|| format!("схема {path} — не JSON"))
}

/// Попытки хода участника: невалидный ответ получает один повтор с ошибкой схемы.
pub(crate) fn turn_attempts() -> Attempts {
    Attempts { max: Num(2.0), escalation: vec![EscalationStep { include_failure: true, model: None }] }
}

/// Псевдоним сессии участника: `<шаг>/<участник>` — сессии живут только внутри шага.
pub(crate) fn participant_session(step: &Step, participant: &str) -> String {
    format!("{}/{participant}", step.common.id)
}

/// Исход участника: что отдал вызов агента, и проверки его последней попытки.
pub(crate) struct Turn {
    pub done: Performed,
    /// Результаты проверок последней попытки.
    pub last: Vec<Value>,
    /// Каталог участника: в нём лежит отчёт о проверках.
    pub dir: Option<PathBuf>,
}

impl Turn {
    /// Исход без вызова: отказ шага либо остановка бюджетом.
    pub fn bare(status: &'static str, reason: String, cause: &'static str, exceeded: Option<crate::usage::Exceeded>) -> Self {
        Self { done: Performed { status, reason: Some(reason), cause, attempts: Vec::new(), number: 1, extra: Vec::new(), exceeded, structured: None }, last: Vec::new(), dir: None }
    }

    /// Ход оборвали отмена или бюджет.
    pub fn halted(&self) -> bool {
        matches!(self.done.status, "canceled" | "budget_exceeded")
    }

    /// Ответ участника по схеме, если ход удался.
    pub fn answer(&self) -> Option<&Value> {
        self.done.structured.as_ref().filter(|_| self.done.status == "success")
    }

    /// Почему ответа нет.
    pub fn why(&self) -> String {
        self.done.reason.clone().unwrap_or_else(|| format!("статус {}", self.done.status))
    }
}

/// Место участника в шаге: роль, фаза обсуждения, раунд защиты.
#[derive(Clone, Copy)]
pub(crate) struct Seat<'s> {
    pub role: &'s str,
    pub phase: Option<&'s str>,
    pub round: Option<u32>,
    /// Писать ли происхождение выбора агента участника.
    pub origin: bool,
}

impl<'s> Seat<'s> {
    pub fn of(role: &'s str) -> Self {
        Self { role, phase: None, round: None, origin: true }
    }

    pub fn phase(self, phase: &'s str) -> Self {
        Self { phase: Some(phase), ..self }
    }

    pub fn round(self, round: u32) -> Self {
        Self { round: Some(round), ..self }
    }
}

/// Многоагентный шаг в исполнении: где он идёт и чьё семейство событий пишет.
pub(crate) struct Panel<'p, 'e> {
    pub engine: &'p Engine<'e>,
    pub place: &'p Place<'p>,
    /// `review` либо `discuss`.
    pub family: &'static str,
    pub permissions: Option<std::sync::Arc<Permissions>>,
}

impl Panel<'_, '_> {
    pub fn step(&self) -> &Step {
        self.place.step
    }

    fn ids(&self) -> (&str, &str) {
        (&self.place.run.job.id, &self.place.step.common.id)
    }

    pub fn event(&self, kind: &str, mut fields: Value) -> Result<()> {
        let (job, step) = self.ids();
        let mut event = Map::from_iter([("kind".to_string(), json!(format!("{}.{kind}", self.family))), ("job".to_string(), json!(job)), ("step".to_string(), json!(step))]);
        event.append(fields.as_object_mut().context("поля события — объект")?);
        self.engine.event(Value::Object(event))
    }

    /// Дописать строку журнала шага.
    pub fn record(&self, file: &str, entry: &Value) -> Result<()> {
        let path = self.place.dir.join(file);
        let mut target = fs::OpenOptions::new().append(true).create(true).mode(0o600).open(&path).with_context(|| format!("не открыт {}", path.display()))?;
        target.write_all(format!("{entry}\n").as_bytes()).with_context(|| format!("не дописан {}", path.display()))
    }

    /// Записать схему проверки хода в его каталог.
    pub fn check_file(&self, dir: &Path, name: &str, schema: &Value) -> Result<String> {
        make_dir(dir)?;
        let path = dir.join(name);
        atomic_write(&path, &document(schema))?;
        Ok(path.to_string_lossy().into_owned())
    }

    pub fn participant_dir(&self, participant: &str) -> PathBuf {
        self.place.dir.join("participants").join(participant)
    }

    pub fn resumable(&self, agent: &str) -> bool {
        self.engine.config.backends.get(agent).is_some_and(|config| backend::capabilities(agent, config).sessions)
    }

    pub fn concurrency(&self) -> usize {
        (self.engine.config.limits.concurrency.0.floor() as usize).max(1)
    }

    /// Исход `budget_exceeded`, если бюджет шага уже перейдён.
    pub fn budget_stop(&self) -> Option<Turn> {
        let found = self.engine.exceeded(self.place.run, Some((self.place.step, self.place.started)), None)?;
        Some(Turn::bare("budget_exceeded", found.describe(), "budget_exceeded", Some(found)))
    }

    /// Забыть сессии участников: повтор шага в следующем проходе начинает их заново, с полным контекстом.
    pub fn forget(&self, agent: &str, session: &str) {
        self.engine.forget_session(&crate::agent::session_alias(self.place.run, agent, session));
    }

    /// Вызов участника как шаг агента: бэкенд, модель, сессия, права, контекст шага и профиля.
    #[allow(clippy::too_many_arguments)]
    pub fn call(&self, who: &Participant, session: String, prompt: String, schema: &str, expect: Vec<Predicate>, attempts: Attempts, carries_context: bool) -> Step {
        let mut common = self.step().common.clone();
        common.expect = expect;
        common.attempts = attempts;
        if !carries_context {
            common.context = Vec::new();
        }
        let body = StepBody::Agent {
            agent: who.agent.clone(),
            model: who.model.clone(),
            effort: who.effort.clone(),
            session,
            prompt,
            prompt_source: None,
            output_schema_path: Some(schema.to_string()),
            permissions: self.permissions.clone(),
            mcp: None,
            profile: who.profile.clone(),
            profile_context: who.profile_context.clone(),
            profile_context_fingerprint: who.profile_context_fingerprint.clone(),
        };
        Step { common, body }
    }

    /// Ход участника: встроенная схема ответа и схема проверки хода, один повтор невалидного ответа.
    pub fn turn(&self, who: &Participant, prompt: String, schema: &str, check: &str, carries_context: bool) -> Step {
        self.call(who, participant_session(self.step(), &who.id), prompt, schema, vec![Predicate::Schema { path: check.to_string() }], turn_attempts(), carries_context)
    }

    /// Исполнить участника: события, вызов агента, запись участника в его каталоге.
    pub fn run_one(&self, who: &Participant, seat: Seat, call: &Step, dir: &Path) -> Result<Turn> {
        let Seat { role, phase, round, origin } = seat;
        let engine = self.engine;
        let (job, step) = self.ids();
        let StepBody::Agent { agent, model, effort, session, .. } = &call.body else { anyhow::bail!("вызов участника — не шаг агента") };
        make_dir(dir)?;
        let mut head = json!({ "participant": who.id });
        if let Some(phase) = phase {
            head["phase"] = json!(phase);
        }
        if let Some(round) = round {
            head["round"] = json!(round);
        }
        let mut started = head.clone();
        started["agent"] = json!(agent);
        if let Some(model) = model {
            started["model"] = json!(model);
        }
        self.event("participant.started", started)?;

        // Участник вызывается не раз, и номера его попыток начинаются заново: прежний расход запечатывается, а не затирается.
        engine.state().usage.seal_step(job, step, &who.id);
        let place = Place { step: call, dir, ..*self.place };
        let done = engine.perform_call(&place, Some(&who.id))?;
        let last = fs::read_to_string(dir.join("expect.json")).ok().and_then(|text| serde_json::from_str::<Value>(&text).ok()).filter(|_| !done.attempts.is_empty()).and_then(|report| report["results"].as_array().cloned()).unwrap_or_default();

        let mut record = json!({ "participant": who.id, "role": role });
        if let Some(phase) = phase {
            record["phase"] = json!(phase);
        }
        if let Some(round) = round {
            record["round"] = json!(round);
        }
        record["agent"] = json!(agent);
        for (key, value) in [("model", model), ("effort", effort), ("profile", &who.profile)] {
            if let Some(value) = value {
                record[key] = json!(value);
            }
        }
        if who.local_profile {
            record["local_profile"] = json!(true);
        }
        let key = format!("{job}/{step}/{}", who.id);
        if let Some(chosen) = engine.expanded.agent_origins.get(&key).filter(|_| origin) {
            let mut found = json!({ "agent": chosen });
            for (name, origins) in [("model", &engine.expanded.model_origins), ("effort", &engine.expanded.effort_origins)] {
                if let Some(value) = origins.get(&key) {
                    found[name] = json!(value);
                }
            }
            record["origin"] = found;
        }
        if let Some(focus) = &who.focus {
            record["focus"] = json!(focus);
        }
        record["session"] = json!(session);
        if let Some((_, id)) = done.extra.iter().find(|(key, _)| *key == "session") {
            record["session_id"] = id.clone();
        }
        record["status"] = json!(done.status);
        if let Some(reason) = &done.reason {
            record["reason"] = json!(reason);
        }
        record["attempts"] = json!(done.attempts);
        atomic_write(&dir.join("step.json"), &document(&record))?;
        if let Some(structured) = &done.structured {
            atomic_write(&dir.join("output.json"), &document(structured))?;
        }

        let mut finished = head;
        finished["status"] = json!(done.status);
        if let Some(reason) = &done.reason {
            finished["reason"] = json!(reason);
        }
        self.event("participant.finished", finished)?;
        Ok(Turn { done, last, dir: Some(dir.to_path_buf()) })
    }

    /// Исход шага — исход участника без его сессии: сессии участников живут внутри шага.
    /// Отчёт о проверках участника становится отчётом шага.
    pub fn finish(&self, mut turn: Turn) -> Result<Performed> {
        turn.done.extra.retain(|(key, _)| *key != "session");
        if let Some(report) = turn.dir.as_ref().filter(|_| !turn.done.attempts.is_empty()).and_then(|dir| fs::read_to_string(dir.join("expect.json")).ok()) {
            atomic_write(&self.place.dir.join("expect.json"), &report)?;
        }
        turn.done.number = (turn.done.attempts.len() as u32).max(1);
        Ok(turn.done)
    }
}

/// Исполнить задачи не более чем по `limit` одновременно, сохранив порядок исходов.
pub(crate) fn pool<T: Sync, R: Send>(items: &[T], limit: usize, run: impl Fn(&T) -> Result<R> + Sync) -> Result<Vec<R>> {
    let workers = limit.min(items.len()).max(1);
    if workers == 1 {
        return items.iter().map(&run).collect();
    }
    let next = AtomicUsize::new(0);
    let results: Mutex<Vec<Option<Result<R>>>> = Mutex::new(items.iter().map(|_| None).collect());
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                loop {
                    let index = next.fetch_add(1, Ordering::SeqCst);
                    let Some(item) = items.get(index) else { break };
                    let result = run(item);
                    results.lock().unwrap_or_else(std::sync::PoisonError::into_inner)[index] = Some(result);
                }
            });
        }
    });
    results.into_inner().unwrap_or_else(std::sync::PoisonError::into_inner).into_iter().map(|result| result.unwrap_or_else(|| Err(anyhow::anyhow!("участник не исполнен")))).collect()
}

/// Сторона защиты: участник и его пункты в порядке выхода.
pub(crate) struct Branch<'b> {
    pub who: &'b Participant,
    pub items: Vec<Value>,
}

/// Сторона в ходе: её пункты и те, что ещё открыты.
pub(crate) struct Side<'b> {
    pub who: &'b Participant,
    pub items: &'b [Value],
    pub open: Vec<Value>,
}

/// Ход раунда: номер, возобновлена ли сессия, действующие серьёзности и переписка до него.
pub(crate) struct TurnView<'t> {
    pub round: u32,
    /// Сессия отвечающего возобновляется: прежние ходы уже в ней.
    pub resumed: bool,
    pub severities: &'t IndexMap<String, String>,
    pub messages: &'t [Value],
}

/// Слова и ходы защиты: запросы, проверочные схемы по открытым id и сами вызовы.
pub(crate) trait Dialect: Sync {
    fn defender_prompt(&self, turn: &TurnView, sides: &[Side]) -> String;
    fn rebuttal_prompt(&self, turn: &TurnView, side: &Side) -> String;
    fn defense_check(&self, open: &[String]) -> Result<Value>;
    fn rebuttal_check(&self, open: &[String]) -> Result<Value>;
    /// Ход защитника в раунде.
    fn defend(&self, round: u32, prompt: String, check: Value, carries_context: bool) -> Result<Turn>;
    /// Ход стороны в раунде.
    fn rebut(&self, who: &Participant, round: u32, prompt: String, check: Value, carries_context: bool) -> Result<Turn>;
}

pub(crate) struct Defense<'d, 'p, 'e> {
    pub panel: &'d Panel<'p, 'e>,
    /// Журнал шага: `defense.ndjson` либо `discuss.ndjson`.
    pub file: &'static str,
    /// Id защитника в репликах и событиях: `defender` у ревью, `author` у обсуждения.
    pub defender_id: &'static str,
    pub rounds: u32,
    /// Агент защитника: возобновляется ли его сессия.
    pub defender_agent: &'d str,
    /// Сессия защитника уже несёт контекст шага.
    pub defender_has_context: bool,
    pub branches: &'d [Branch<'d>],
    pub dialect: &'d dyn Dialect,
}

/// Чем кончилась защита: переписка, итоги пунктов (статус и серьёзность) и, если её оборвали, исход того хода.
pub(crate) struct Defended {
    pub messages: Vec<Value>,
    pub settled: IndexMap<String, (&'static str, Option<String>)>,
    pub stopped: Option<Turn>,
}

struct Rounds {
    messages: Vec<Value>,
    settled: IndexMap<String, (&'static str, Option<String>)>,
    severities: IndexMap<String, String>,
    /// Открытые пункты стороны; выбывшая сторона удаляется.
    open: IndexMap<String, Vec<Value>>,
    stopped: Option<Turn>,
    round: u32,
}

impl Defense<'_, '_, '_> {
    fn write(&self, state: &mut Rounds, from: &str, thread: Option<&str>, turn: &Turn, answer: Option<&Value>) -> Result<()> {
        let said = answer.and_then(|answer| answer["text"].as_str());
        // `messageId` сквозной по шагу: номер выдаётся в момент записи.
        let mut record = json!({ "kind": "message", "messageId": format!("m{}", state.messages.len() + 1), "role": "agent", "from": from });
        if let Some(thread) = thread {
            record["thread"] = json!(thread);
        }
        record["round"] = json!(state.round);
        record["parts"] = said.map_or_else(|| json!([]), |said| json!([{ "kind": "text", "text": said }]));
        record["responses"] = answer.and_then(|answer| answer["responses"].as_array().cloned()).map_or_else(|| json!([]), Value::Array);
        let mut event = json!({ "participant": from });
        if let Some(thread) = thread {
            event["thread"] = json!(thread);
        }
        event["round"] = json!(state.round);
        event["message_id"] = record["messageId"].clone();
        if said.is_none() {
            // Хода нет: невалиден — последняя попытка отклонена только схемой хода; иначе сбой вызова с его причиной.
            let failed: Vec<&Value> = turn.last.iter().filter(|result| result["passed"] == false && result["hard"] == true).collect();
            if !failed.is_empty() && failed.iter().all(|result| result["predicate"] == "schema") {
                record["invalid"] = json!(true);
                event["invalid"] = json!(true);
            } else {
                record["failure"] = json!(turn.why());
                event["failure"] = json!(turn.why());
            }
        }
        self.panel.record(self.file, &record)?;
        state.messages.push(record);
        self.panel.event("message", event)
    }

    fn close(&self, state: &mut Rounds, side: &str, id: &str, status: &'static str) -> Result<()> {
        let Some(list) = state.open.get_mut(side).filter(|list| list.iter().any(|item| item["id"] == id)) else { return Ok(()) };
        list.retain(|item| item["id"] != id);
        let severity = state.severities.get(id).cloned();
        state.settled.insert(id.to_string(), (status, severity.clone()));
        let mut record = json!({ "kind": "settled", "finding": id, "status": status });
        if let Some(severity) = severity {
            record["severity"] = json!(severity);
        }
        record["round"] = json!(state.round);
        self.panel.record(self.file, &record)?;
        self.panel.event("settled", json!({ "finding": id, "status": status }))
    }

    /// Последнее слово за стороной: её открытые — `contested`, и она выбывает.
    fn contest(&self, state: &mut Rounds, side: &str) -> Result<()> {
        let ids: Vec<String> = state.open.get(side).into_iter().flatten().map(|item| text(item, "id").to_string()).collect();
        for id in ids {
            self.close(state, side, &id, "contested")?;
        }
        state.open.shift_remove(side);
        Ok(())
    }

    /// Ход оборвали отмена или бюджет — защита кончается для всех. Оборванный ход возвращается назад, если он её не кончил.
    fn halts(state: &mut Rounds, turn: Turn) -> Option<Turn> {
        if !turn.halted() {
            return Some(turn);
        }
        // Отмена важнее бюджета: шаг отменён, даже если соседний ход уже упёрся в потолок.
        if state.stopped.as_ref().is_none_or(|stopped| turn.done.status == "canceled" && stopped.done.status != "canceled") {
            state.stopped = Some(turn);
        }
        None
    }

    fn budget_halts(&self, state: &mut Rounds) -> bool {
        if state.stopped.is_none() {
            state.stopped = self.panel.budget_stop();
        }
        state.stopped.is_some()
    }

    fn sides(&self, state: &Rounds) -> Vec<Side<'_>> {
        self.branches.iter().filter_map(|branch| state.open.get(&branch.who.id).filter(|open| !open.is_empty()).map(|open| Side { who: branch.who, items: &branch.items, open: open.clone() })).collect()
    }

    /// Общие раунды: в раунде один ход защитника на открытые пункты всех сторон, затем стороны
    /// с открытыми пунктами отвечают в своих сессиях. Раунды, закрытия, `contested` по лимиту
    /// и сбою, порядок записей и бюджет — движка, а не просьба в запросе.
    pub fn run(&self) -> Result<Defended> {
        fn lock(state: &Mutex<Rounds>) -> std::sync::MutexGuard<'_, Rounds> {
            state.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
        }
        let severities = self.branches.iter().flat_map(|branch| &branch.items).filter_map(|item| Some((text(item, "id").to_string(), item["severity"].as_str()?.to_string()))).collect();
        let open = self.branches.iter().map(|branch| (branch.who.id.clone(), branch.items.clone())).collect();
        let state = Mutex::new(Rounds { messages: Vec::new(), settled: IndexMap::new(), severities, open, stopped: None, round: 1 });
        let defender_resumes = self.panel.resumable(self.defender_agent);
        let ids_of = |open: &[Value]| -> Vec<String> { open.iter().map(|item| text(item, "id").to_string()).collect() };

        loop {
            let (round, prompt, ids) = {
                let mut state = lock(&state);
                if state.round > self.rounds {
                    break;
                }
                let current = self.sides(&state);
                if current.is_empty() || self.budget_halts(&mut state) {
                    break;
                }
                let ids: Vec<String> = current.iter().flat_map(|side| ids_of(&side.open)).collect();
                let view = TurnView { round: state.round, resumed: state.round > 1 && defender_resumes, severities: &state.severities, messages: &state.messages };
                (state.round, self.dialect.defender_prompt(&view, &current), ids)
            };
            let defense = self.dialect.defend(round, prompt, self.dialect.defense_check(&ids)?, !self.defender_has_context && (round == 1 || !defender_resumes))?;
            let answering = {
                let mut state = lock(&state);
                let Some(defense) = Self::halts(&mut state, defense) else { break };
                let answer = defense.answer().cloned();
                self.write(&mut state, self.defender_id, None, &defense, answer.as_ref())?;
                // Ход защитника без ответа кончает защиту: открытые всех — `contested`.
                let Some(answer) = answer else { break };
                for response in answer["responses"].as_array().into_iter().flatten().filter(|response| response["stance"] == "accept") {
                    let id = text(response, "finding");
                    let side = state.open.iter().find(|(_, list)| list.iter().any(|item| item["id"] == id)).map(|(side, _)| side.clone());
                    if let Some(side) = side {
                        self.close(&mut state, &side, id, "accepted")?;
                    }
                }
                self.sides(&state)
            };
            pool(&answering, self.panel.concurrency(), |side| -> Result<()> {
                let reviewer_resumes = self.panel.resumable(&side.who.agent);
                let prompt = {
                    let mut state = lock(&state);
                    if self.budget_halts(&mut state) {
                        return Ok(());
                    }
                    let view = TurnView { round, resumed: reviewer_resumes, severities: &state.severities, messages: &state.messages };
                    self.dialect.rebuttal_prompt(&view, side)
                };
                let rebuttal = self.dialect.rebut(side.who, round, prompt, self.dialect.rebuttal_check(&ids_of(&side.open))?, !reviewer_resumes)?;
                let mut state = lock(&state);
                let Some(rebuttal) = Self::halts(&mut state, rebuttal) else { return Ok(()) };
                let answer = rebuttal.answer().cloned();
                self.write(&mut state, &side.who.id, Some(&side.who.id), &rebuttal, answer.as_ref())?;
                // Ход стороны без ответа: её открытые — `contested`, дальше она не идёт.
                let Some(answer) = answer else { return self.contest(&mut state, &side.who.id) };
                for response in answer["responses"].as_array().into_iter().flatten() {
                    let id = text(response, "finding");
                    match (response["stance"].as_str(), response["severity"].as_str()) {
                        (Some("withdraw"), _) => self.close(&mut state, &side.who.id, id, "withdrawn")?,
                        (Some("revise"), Some(severity)) => drop(state.severities.insert(id.to_string(), severity.to_string())),
                        _ => {}
                    }
                }
                Ok(())
            })?;
            let mut state = lock(&state);
            if state.stopped.is_some() {
                break;
            }
            state.round += 1;
        }
        // Последнее слово за стороной: открытое после лимита, сбоя защитника или обрыва — `contested`.
        let mut state = state.into_inner().unwrap_or_else(std::sync::PoisonError::into_inner);
        state.round = state.round.min(self.rounds);
        let left: Vec<String> = state.open.keys().cloned().collect();
        for side in left {
            self.contest(&mut state, &side)?;
        }
        Ok(Defended { messages: state.messages, settled: state.settled, stopped: state.stopped })
    }
}

/// Агентские вызовы шага `review` или `discuss`, как их видят проверки до исполнения:
/// участник, его `id` и нужна ли ему схема ответа. У шага без разрешённой стратегии вызовов нет.
pub(crate) fn members(step: &Step) -> Vec<(&str, &Participant)> {
    match &step.body {
        StepBody::Review { reviewers, aggregator: Some(aggregator), defender, mode, .. } => {
            let mut found: Vec<(&str, &Participant)> = reviewers.iter().map(|entry| (entry.id.as_str(), entry)).collect();
            found.push((AGGREGATOR, aggregator));
            found.extend(defender.as_ref().filter(|_| mode == "defend").map(|entry| (DEFENDER, entry)));
            found
        }
        StepBody::Discuss { participants, author: Some(author), aggregator: Some(aggregator), .. } => {
            let mut found: Vec<(&str, &Participant)> = participants.iter().map(|entry| (entry.id.as_str(), entry)).collect();
            found.push((AUTHOR, author));
            found.push((AGGREGATOR, aggregator));
            found
        }
        _ => Vec::new(),
    }
}

/// Чего исполнитель не умеет в шаге `review` или `discuss`: участник — вызов агента, и к нему
/// те же требования, что к шагу агента. `cost_declared` — в пайплайне объявлен денежный потолок.
pub(crate) fn unsupported(pipeline: &Pipeline, job: &Job, step: &Step, config: &Config, cost_declared: bool) -> Option<String> {
    let permissions = match &step.body {
        StepBody::Review { permissions, .. } | StepBody::Discuss { permissions, .. } => permissions.as_deref(),
        _ => return None,
    };
    for (id, who) in members(step) {
        let at = |what: String| Some(format!("{what} (участник {id})"));
        let agent = who.agent.as_str();
        let Some(backend) = config.backends.get(agent).filter(|_| backend::BACKENDS.contains(&agent)) else { return at(format!("бэкенд {agent}")) };
        let caps = backend::capabilities(agent, backend);
        if agent != "claude" {
            if crate::untranslated_permissions(agent, permissions, backend) {
                return at(format!("права (permissions) у бэкенда {agent}"));
            }
            if who.effort.is_some() && !caps.effort {
                return at(format!("effort у бэкенда {agent}"));
            }
            if !backend.user_mcp {
                return at(format!("изоляция от MCP пользователя (user_mcp) у бэкенда {agent}"));
            }
            if backend.env.contains_key("BURNEX_CODEX_SERVICE_TIER") {
                return at("тариф codex (BURNEX_CODEX_SERVICE_TIER)".to_string());
            }
            if cost_declared {
                return at(format!("денежный потолок при бэкенде {agent}, не сообщающем цену"));
            }
        }
        if !backend.credentials.is_empty() {
            return at("учётные данные бэкенда (credentials)".to_string());
        }
        // Каждый участник отвечает JSON по схеме.
        if matches!((caps.schema, agent), (None, _) | (Some("native"), "antigravity")) {
            return at(format!("ответ по схеме у бэкенда {agent}"));
        }
        if who.profile_context.as_deref().and_then(|entries| crate::uncollectable(entries, false)).is_some() {
            return at("запись знания или шаблон со скобками в контексте профиля".to_string());
        }
    }
    // Защитником режима `defend` может стать форк сессии имплементатора: его исполнитель не ведёт.
    if let StepBody::Review { mode, implementer: Some(implementer), .. } = &step.body
        && mode == "defend"
        && implementer.job != job.id
    {
        let shared = pipeline.jobs.iter().find(|other| other.id == implementer.job).is_some_and(|other| other.session_group.is_some())
            || pipeline.jobs.iter().any(|other| other.steps.iter().any(|candidate| !(other.id == job.id && candidate.common.id == step.common.id) && matches!(&candidate.body, StepBody::Review { implementer: Some(named), .. } if named == implementer)));
        if shared {
            return Some("защитник режима defend — форк сессии имплементатора (её может продолжить другой шаг)".to_string());
        }
    }
    None
}
