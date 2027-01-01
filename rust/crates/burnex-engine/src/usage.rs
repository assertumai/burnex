//! Расход прогона: счётчики попыток, сводка `usage.json` и блок бюджета `status.json`.
//! Перенос `run/budget/accumulator.ts`: потолки токенов, денег и времени; без ожидания
//! окна лимитов (`rate_limit`). Участник шага `review` или `discuss` — своя запись под тем же шагом.

use std::time::Instant;

use burnex_base::units::{Num, format_duration, format_money, format_tokens};
use burnex_document::model::{Budget, Loop, Step};
use burnex_journal::progress::UsageSnapshot;

use crate::Engine;
use crate::job::JobRun;
use indexmap::IndexMap;
use serde_json::{Map, Value, json};

/// Счётчики одной попытки шага.
#[derive(Clone, Default)]
struct Counters {
    tokens_in: f64,
    tokens_out: f64,
    cache_read: f64,
    cache_write: f64,
    billable: f64,
    cost_micro_usd: f64,
    /// Попыток с известной ценой.
    priced: u32,
    from_reported: u32,
    from_catalog: u32,
    wallclock_ms: f64,
    backend: String,
    model: Option<String>,
    peak: Option<f64>,
}

impl Counters {
    /// Счётчики попытки по её расходу.
    fn of(usage: &Value, cache_read_weight: f64) -> Self {
        let number = |key: &str| usage[key].as_f64().unwrap_or(0.0);
        let cost = effective_cost(usage);
        Self {
            tokens_in: number("tokens_in"),
            tokens_out: number("tokens_out"),
            cache_read: number("cache_read"),
            cache_write: number("cache_write"),
            billable: (number("tokens_in") + number("tokens_out") + number("cache_write") + number("cache_read") * cache_read_weight + 0.5).floor(),
            cost_micro_usd: cost.map_or(0.0, |(usd, _)| (usd * 1_000_000.0 + 0.5).floor()),
            priced: u32::from(cost.is_some()),
            from_reported: u32::from(cost.is_some_and(|(_, source)| source != "catalog")),
            from_catalog: u32::from(cost.is_some_and(|(_, source)| source != "reported")),
            wallclock_ms: number("wallclock_ms"),
            backend: usage["backend"].as_str().unwrap_or_default().to_string(),
            model: usage["model"].as_str().map(str::to_string),
            peak: usage["peak_prefix_tokens"].as_f64(),
        }
    }

    fn add(&mut self, other: &Self) {
        self.tokens_in += other.tokens_in;
        self.tokens_out += other.tokens_out;
        self.cache_read += other.cache_read;
        self.cache_write += other.cache_write;
        self.billable += other.billable;
        self.cost_micro_usd += other.cost_micro_usd;
        self.priced += other.priced;
        self.from_reported += other.from_reported;
        self.from_catalog += other.from_catalog;
        self.wallclock_ms += other.wallclock_ms;
        self.peak = match (self.peak, other.peak) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (a, b) => a.or(b),
        };
    }

    fn source(&self) -> Option<&'static str> {
        match (self.from_catalog > 0, self.from_reported > 0) {
            (true, true) => Some("mixed"),
            (true, false) => Some("catalog"),
            (false, true) => Some("reported"),
            (false, false) => None,
        }
    }

    /// Цена и её источник: пишутся, только если цена известна.
    fn cost_into(&self, target: &mut Map<String, Value>) {
        if let Some(source) = self.source().filter(|_| self.priced > 0) {
            target.insert("cost_usd".into(), json!(Num(self.cost_micro_usd / 1_000_000.0)));
            target.insert("cost_source".into(), json!(source));
        }
    }
}

/// Цена вызова, как её видит учёт: посчитанная либо сообщённая бэкендом.
fn effective_cost(usage: &Value) -> Option<(f64, &str)> {
    if let Some(cost) = usage["cost_usd"].as_f64() {
        return Some((cost, usage["cost_source"].as_str().unwrap_or("reported")));
    }
    usage["reported_cost_usd"].as_f64().map(|cost| (cost, "reported"))
}

/// Адрес попытки: работа, шаг, попытка работы, попытка шага.
#[derive(Clone, PartialEq, Eq, Hash)]
struct Address {
    job: String,
    step: String,
    job_attempt: Option<u32>,
    attempt: u32,
    /// Который раз шаг исполняется в этой работе: проходы не затирают друг друга.
    round: u32,
    /// Участник шага `review` или `discuss`: потолок шага общий, сводка разложена по участникам.
    participant: Option<String>,
    /// Прошлая итерация `until`: остаётся в счёте работы и прогона, но не в потолке шага.
    past: bool,
    /// Номер запечатывания: прежний вызов участника с тем же номером попытки остаётся учтённым.
    seal: u32,
}

/// Номер запечатывания у расхода, перенесённого из исходного прогона.
const CARRIED: u32 = u32::MAX;

/// Попытки шагов одной работы, по шагам.
type StepEntries<'u> = IndexMap<&'u str, Vec<(&'u Address, &'u Counters)>>;

impl Engine<'_> {
    /// Перейдённый потолок среди областей шага: шаг, работа, цикл, прогон. Без шага — области работы.
    /// `usage` — расход попытки, только что учтённый: по нему сверяется доля окна лимитов.
    pub(crate) fn exceeded(&self, run: &JobRun, step: Option<(&Step, Instant)>, usage: Option<&Value>) -> Option<Exceeded> {
        let job = run.job;
        let pass = run.pass.map_or(0, |pass| pass.iteration);
        let state = self.state();
        let mut scopes = Vec::new();
        if let Some((step, started)) = step {
            scopes.push(Scope { name: format!("{}/{}", job.id, step.common.id), reach: Reach::Step { job: &job.id, step: &step.common.id, pass }, limits: Limits::of(step.common.budget.as_ref()), started: Some(started) });
        }
        // Время работы вне шага считается от начала прогона, как у движка.
        scopes.push(Scope { name: format!("работа {}", job.id), reach: Reach::Job { job: &job.id, pass }, limits: Limits::of(job.budget.as_ref()), started: step.map(|_| run.started) });
        if let Some(def) = run.pass.and_then(|pass| self.pipeline.loops.iter().find(|def| def.id == pass.loop_id)) {
            scopes.push(Self::loop_scope(def, state.loops.get(&def.id).and_then(|runtime| runtime.started)));
        }
        // Освобождённой работе от области прогона остаётся один сторож окна лимитов: это не потолок расхода.
        let run_limits = Limits::of(self.pipeline.budget.as_ref());
        if job.budget_exempt != Some(true) {
            scopes.push(Scope { name: "пайплайн".to_string(), reach: Reach::Run, limits: run_limits, started: None });
        } else if run_limits.rate_limit_pct.is_some() {
            scopes.push(Scope { name: "пайплайн".to_string(), reach: Reach::Run, limits: Limits { rate_limit_pct: run_limits.rate_limit_pct, wait: run_limits.wait, ..Limits::default() }, started: None });
        }
        state.usage.check(&scopes, &|since| crate::active_ms(&state.waits, since.unwrap_or(self.started)) as f64, usage)
    }

    fn loop_scope(def: &Loop, started: Option<Instant>) -> Scope<'_> {
        let limits = Limits { tokens: None, cost_micro_usd: def.cost_micro_usd.map(|value| value.0), wallclock_ms: def.wallclock_ms.map(|value| value.0), rate_limit_pct: None, wait: false };
        Scope { name: format!("цикл {}", def.id), reach: Reach::Loop(&def.jobs), limits, started }
    }

    /// Исчерпан ли бюджет цикла: проверяется на границе прохода.
    pub(crate) fn loop_exhausted(&self, def: &Loop) -> bool {
        let state = self.state();
        let scope = Self::loop_scope(def, state.loops.get(&def.id).and_then(|runtime| runtime.started));
        state.usage.check(&[scope], &|since| crate::active_ms(&state.waits, since.unwrap_or(self.started)) as f64, None).is_some()
    }
}

/// Потолки одной области.
#[derive(Default, Clone, Copy)]
pub(crate) struct Limits {
    pub tokens: Option<f64>,
    pub cost_micro_usd: Option<f64>,
    pub wallclock_ms: Option<f64>,
    /// Доля окна лимита подписки, процентов.
    pub rate_limit_pct: Option<f64>,
    /// Перейдённую долю окна пережидают (`on_exceed: wait`), а не останавливаются на ней.
    pub wait: bool,
}

impl Limits {
    pub fn of(budget: Option<&Budget>) -> Self {
        let Some(budget) = budget else { return Self::default() };
        Self { tokens: budget.tokens.map(|value| value.0), cost_micro_usd: budget.cost_micro_usd.map(|value| value.0), wallclock_ms: budget.wallclock_ms.map(|value| value.0), rate_limit_pct: budget.rate_limit_pct.map(|value| value.0), wait: budget.on_exceed == "wait" }
    }
}

/// Чей расход считается в области.
pub(crate) enum Reach<'a> {
    /// Шаг в текущем проходе цикла: все его попытки, попытки работы и итерации.
    Step { job: &'a str, step: &'a str, pass: u32 },
    /// Работа в текущем проходе цикла.
    Job { job: &'a str, pass: u32 },
    /// Участники цикла за все проходы.
    Loop(&'a [String]),
    Run,
}

/// Область бюджета: имя для человека, чей расход, потолки, с какого момента идёт её время.
pub(crate) struct Scope<'a> {
    pub name: String,
    pub reach: Reach<'a>,
    pub limits: Limits,
    /// Начало области; у прогона время считается от его начала.
    pub started: Option<Instant>,
}

/// Перейдённый потолок.
#[derive(Clone)]
pub(crate) struct Exceeded {
    pub scope: String,
    /// Потолок всего прогона: он останавливает прогон, даже если шаг дошёл до конца.
    pub run: bool,
    pub dimension: &'static str,
    pub used: f64,
    pub limit: f64,
    /// Перейдена доля окна, которую велено переждать.
    pub wait: bool,
    /// Момент сброса окна, как его сообщил бэкенд: миллисекунды эпохи.
    pub resets_at: Option<f64>,
    /// Почему ожидание выродилось в остановку.
    pub degeneration: Option<String>,
}

impl Exceeded {
    pub fn describe(&self) -> String {
        let amounts = match self.dimension {
            "tokens" => format!("передано {} трафика при потолке {}", format_tokens(self.used), format_tokens(self.limit)),
            "cost" => format!("потрачено {} при потолке {}", format_money(self.used), format_money(self.limit)),
            "rate_limit" => format!("окно лимитов израсходовано на {}% при потолке {}%", burnex_base::units::js_number(self.used), burnex_base::units::js_number(self.limit)),
            _ => format!("прошло {} при потолке {}", format_duration(self.used), format_duration(self.limit)),
        };
        match &self.degeneration {
            Some(degeneration) => format!("{}: {amounts}; {degeneration}", self.scope),
            None => format!("{}: {amounts}", self.scope),
        }
    }
}

#[derive(Default)]
pub(crate) struct UsageBook {
    attempts: IndexMap<Address, Counters>,
    /// Расход попыток, оборванных отменой в исходном прогоне, по работе и шагу: в потолки и итоги этого
    /// прогона он не входит, а в сводке складывается с первой попыткой продолжившего шага.
    carried: IndexMap<(String, String), Counters>,
    unreported: Vec<&'static str>,
    /// Попытки, цена которых неизвестна.
    unpriced: Vec<Address>,
    /// Дата каталога цен: называется, если по нему посчитана хоть одна цена.
    catalog_as_of: String,
    /// Сколько раз расход запечатывался.
    seals: u32,
    /// Событие о несообщённой цене уже отдано: оно одно на прогон.
    cost_unreported_told: bool,
}

/// Попытка в сводке шага: попытка работы, номер попытки и участник.
type AttemptSlot<'a> = (Option<u32>, u32, Option<&'a str>);

impl UsageBook {
    pub fn new(catalog_as_of: String) -> Self {
        Self { catalog_as_of, ..Self::default() }
    }

    /// Записать расход попытки; повторная запись того же адреса заменяет прежнюю.
    pub fn record(&mut self, (job, step, participant): (&str, &str, Option<&str>), job_attempt: Option<u32>, attempt: u32, round: u32, usage: &Value, cache_read_weight: f64) {
        for field in ["tokens_in", "tokens_out", "cache_read", "cache_write"] {
            if usage[field].is_null() && !self.unreported.contains(&field) {
                self.unreported.push(field);
            }
        }
        if usage.get("peak_prefix_tokens").is_none() && !self.unreported.contains(&"peak_prefix_tokens") {
            self.unreported.push("peak_prefix_tokens");
        }
        let address = Address { job: job.to_string(), step: step.to_string(), job_attempt, attempt, round, participant: participant.map(str::to_string), past: false, seal: 0 };
        self.unpriced.retain(|known| *known != address);
        if effective_cost(usage).is_none() || usage["cost_incomplete"] == true {
            self.unpriced.push(address.clone());
        }
        self.attempts.insert(address, Counters::of(usage, cache_read_weight));
    }

    /// Перенести расход попытки, оборванной отменой в исходном прогоне.
    pub fn carry(&mut self, job: &str, step: &str, usage: &Value, cache_read_weight: f64) {
        for field in ["tokens_in", "tokens_out", "cache_read", "cache_write"] {
            if usage[field].is_null() && !self.unreported.contains(&field) {
                self.unreported.push(field);
            }
        }
        self.carried.insert((job.to_string(), step.to_string()), Counters::of(usage, cache_read_weight));
    }

    /// Запечатать расход участника шага: его следующий вызов начинает номера попыток заново,
    /// а прежний расход остаётся в потолках и сводке. Уже запечатанные записи участника
    /// перекладываются в конец вместе с живыми — так же, как в Node: от этого зависит порядок сводки.
    pub fn seal_step(&mut self, job: &str, step: &str, participant: &str) {
        let live: Vec<Address> = self.attempts.keys().filter(|address| address.job == job && address.step == step && address.participant.as_deref() == Some(participant)).cloned().collect();
        for address in live {
            let Some(counters) = self.attempts.shift_remove(&address) else { continue };
            self.seals += 1;
            let sealed = Address { seal: self.seals, ..address.clone() };
            for known in self.unpriced.iter_mut().filter(|known| **known == address) {
                *known = sealed.clone();
            }
            self.attempts.insert(sealed, counters);
        }
    }

    /// Запечатать расход шага перед его переисполнением: новые попытки начнут счёт под теми же номерами,
    /// а расход оборванных останется учтённым.
    pub fn seal(&mut self, job: &str, step: &str) {
        self.seal_where(false, |address| address.job == job && address.step == step);
    }

    /// Начать следующую итерацию `until`: номера попыток идут заново, расход прошлой остаётся в счёте работы и прогона.
    pub fn begin_iteration(&mut self, job: &str) {
        self.seal_where(true, |address| address.job == job);
    }

    fn seal_where(&mut self, past: bool, chosen: impl Fn(&Address) -> bool) {
        let entries: Vec<(Address, Counters)> = self.attempts.drain(..).collect();
        for (mut address, counters) in entries {
            if chosen(&address) && (address.seal == 0 || past) {
                self.seals += 1;
                let sealed = Address { seal: self.seals, past: address.past || past, ..address.clone() };
                if let Some(known) = self.unpriced.iter_mut().find(|known| **known == address) {
                    *known = sealed.clone();
                }
                address = sealed;
            }
            self.attempts.insert(address, counters);
        }
    }

    /// Отдать событие о несообщённой цене не более одного раза за прогон.
    pub fn take_cost_unreported(&mut self, declared: bool) -> bool {
        if !declared || self.cost_unreported_told || self.unpriced.is_empty() {
            return false;
        }
        self.cost_unreported_told = true;
        true
    }

    /// Ни одна попытка прогона не принесла цены.
    pub fn cost_never_reported(&self) -> bool {
        self.attempts.keys().all(|address| self.unpriced.contains(address))
    }

    /// Первый перейдённый потолок среди областей, от ближней к дальней.
    pub fn check(&self, scopes: &[Scope], elapsed_since: &dyn Fn(Option<Instant>) -> f64, usage: Option<&Value>) -> Option<Exceeded> {
        const PASS: u32 = 100_000;
        for scope in scopes {
            let within = |address: &Address| match &scope.reach {
                Reach::Step { job, step, pass } => address.job == *job && address.step == *step && address.round / PASS == *pass && !address.past,
                Reach::Job { job, pass } => address.job == *job && address.round / PASS == *pass,
                Reach::Loop(jobs) => jobs.contains(&address.job),
                Reach::Run => true,
            };
            let mut used = Counters::default();
            self.attempts.iter().filter(|(address, _)| within(address)).for_each(|(_, counters)| used.add(counters));
            let run = matches!(scope.reach, Reach::Run);
            let exceeded = |dimension, used, limit| Some(Exceeded { scope: scope.name.clone(), run, dimension, used, limit, wait: false, resets_at: None, degeneration: None });
            if let Some(limit) = scope.limits.tokens.filter(|limit| used.billable > *limit) {
                return exceeded("tokens", used.billable, limit);
            }
            if let Some(limit) = scope.limits.cost_micro_usd.filter(|limit| used.cost_micro_usd > *limit) {
                return exceeded("cost", used.cost_micro_usd, limit);
            }
            // Время области идёт от её начала, у прогона — от его начала; ожидания решения вычтены.
            let elapsed = elapsed_since(scope.started.filter(|_| !run));
            if let Some(limit) = scope.limits.wallclock_ms.filter(|limit| elapsed > *limit) {
                return exceeded("wallclock", elapsed, limit);
            }
            // Из окон, перешедших порог, берётся то, что сбросится позже.
            if let (Some(limit), Some(windows)) = (scope.limits.rate_limit_pct, usage.and_then(|usage| usage["rate_limits"].as_object())) {
                let over = windows.values().filter(|window| window["used_pct"].as_f64().is_some_and(|used| used > limit));
                let worst = over.fold(None::<&Value>, |worst, window| match worst {
                    Some(kept) if window["resets_at"].as_f64().unwrap_or(f64::NEG_INFINITY) <= kept["resets_at"].as_f64().unwrap_or(f64::NEG_INFINITY) => Some(kept),
                    _ => Some(window),
                });
                if let Some((window, used)) = worst.and_then(|window| Some((window, window["used_pct"].as_f64()?))) {
                    return Some(Exceeded { wait: scope.limits.wait, resets_at: window["resets_at"].as_f64(), ..exceeded("rate_limit", used, limit)? });
                }
            }
        }
        None
    }

    fn total(&self) -> Counters {
        let mut total = Counters::default();
        self.attempts.values().for_each(|counters| total.add(counters));
        total
    }

    /// Накопленный расход прогона для ленты хода.
    pub fn snapshot(&self, elapsed_ms: f64) -> UsageSnapshot {
        let total = self.total();
        UsageSnapshot {
            tokens: total.billable,
            cost_micro_usd: (total.priced > 0).then_some(total.cost_micro_usd),
            cost_source: total.source().map(str::to_string),
            elapsed_ms,
            cost_unreported_attempts: self.unpriced.len() as f64,
        }
    }

    /// Блок `budget` документа `status.json`, без пределов.
    pub fn budget(&self, elapsed_ms: u64) -> Value {
        let total = self.total();
        let mut budget = json!({ "tokens_used": Num(total.billable), "cost_used_usd": Num(total.cost_micro_usd / 1_000_000.0) });
        if !self.unpriced.is_empty() {
            budget["cost_unreported_attempts"] = json!(self.unpriced.len());
        }
        if let Some(source) = total.source().filter(|_| total.priced > 0) {
            budget["cost_source"] = json!(source);
        }
        if total.from_catalog > 0 {
            budget["cost_catalog_as_of"] = json!(self.catalog_as_of);
        }
        budget["wallclock_ms"] = json!(elapsed_ms);
        budget
    }

    /// Документ `usage.json`.
    pub fn report(&self, run_id: &str, elapsed_ms: u64) -> Value {
        let total = self.total();
        let mut totals = json!({ "tokens_in": Num(total.tokens_in), "tokens_out": Num(total.tokens_out), "cache_read": Num(total.cache_read), "cache_write": Num(total.cache_write), "billable_tokens": Num(total.billable), "wallclock_ms": elapsed_ms });
        total.cost_into(totals.as_object_mut().expect("объект"));
        let mut unreported: Vec<&str> = self.unreported.clone();
        if !self.unpriced.is_empty() {
            unreported.push("reported_cost_usd");
        }
        unreported.sort_unstable();

        let mut jobs: IndexMap<&str, StepEntries> = IndexMap::new();
        for (address, counters) in &self.attempts {
            jobs.entry(&address.job).or_default().entry(&address.step).or_default().push((address, counters));
        }
        // Перенесённая попытка читается как первая попытка продолжившего шага; работа без своего расхода её не показывает.
        let carried: Vec<(Address, &Counters)> = self.carried.iter().map(|((job, step), counters)| (Address { job: job.clone(), step: step.clone(), job_attempt: self.attempts.keys().filter(|address| address.job == *job).filter_map(|address| address.job_attempt).max(), attempt: 1, round: 0, participant: None, past: false, seal: CARRIED }, counters)).collect();
        for (address, counters) in &carried {
            if let Some(steps) = jobs.get_mut(address.job.as_str()) {
                steps.entry(&address.step).or_default().push((address, counters));
            }
        }
        let summary = |counters: &Counters| {
            let mut entry = Map::new();
            entry.insert("billable_tokens".into(), json!(Num(counters.billable)));
            entry.insert("wallclock_ms".into(), json!(Num(counters.wallclock_ms)));
            counters.cost_into(&mut entry);
            entry
        };
        let mut job_reports = Map::new();
        for (job, steps) in jobs {
            let mut job_total = Counters::default();
            let mut step_reports = Map::new();
            for (step, entries) in steps {
                let mut step_total = Counters::default();
                // В итог работы перенесённый расход не входит: его считал исходный прогон.
                entries.iter().filter(|(address, _)| address.seal != CARRIED).for_each(|(_, counters)| job_total.add(counters));
                let mut participants: IndexMap<&str, Counters> = IndexMap::new();
                // Попытки с одним номером — итерации, проходы и повторные вызовы участника — складываются.
                let mut merged: IndexMap<AttemptSlot, (Counters, bool)> = IndexMap::new();
                for (address, counters) in entries {
                    step_total.add(counters);
                    if let Some(participant) = address.participant.as_deref() {
                        participants.entry(participant).or_default().add(counters);
                    }
                    let slot = merged.entry((address.job_attempt, address.attempt, address.participant.as_deref())).or_insert_with(|| (Counters { backend: counters.backend.clone(), model: counters.model.clone(), ..Counters::default() }, false));
                    slot.0.add(counters);
                    slot.0.backend.clone_from(&counters.backend);
                    slot.0.model.clone_from(&counters.model);
                    slot.1 |= self.unpriced.contains(address);
                }
                merged.sort_by(|a, _, b, _| (a.0, a.1).cmp(&(b.0, b.1)));
                let attempts: Vec<Value> = merged
                    .iter()
                    .map(|((job_attempt, attempt, participant), (counters, incomplete))| {
                        let mut entry = Map::new();
                        entry.insert("attempt".into(), json!(attempt));
                        if let Some(job_attempt) = job_attempt {
                            entry.insert("job_attempt".into(), json!(job_attempt));
                        }
                        if let Some(participant) = participant {
                            entry.insert("participant".into(), json!(participant));
                        }
                        entry.insert("backend".into(), json!(counters.backend));
                        if let Some(model) = &counters.model {
                            entry.insert("model".into(), json!(model));
                        }
                        entry.insert("billable_tokens".into(), json!(Num(counters.billable)));
                        entry.insert("wallclock_ms".into(), json!(Num(counters.wallclock_ms)));
                        if let Some(peak) = counters.peak {
                            entry.insert("peak_prefix_tokens".into(), json!(Num(peak)));
                        }
                        if *incomplete && counters.priced > 0 {
                            entry.insert("cost_incomplete".into(), json!(true));
                        }
                        counters.cost_into(&mut entry);
                        Value::Object(entry)
                    })
                    .collect();
                let mut entry = summary(&step_total);
                if let Some(peak) = step_total.peak {
                    entry.insert("peak_prefix_tokens".into(), json!(Num(peak)));
                }
                if !participants.is_empty() {
                    entry.insert("participants".into(), Value::Object(participants.iter().map(|(id, counters)| ((*id).to_string(), Value::Object(summary(counters)))).collect()));
                }
                entry.insert("attempts".into(), Value::Array(attempts));
                step_reports.insert(step.to_string(), Value::Object(entry));
            }
            let mut entry = summary(&job_total);
            entry.insert("steps".into(), Value::Object(step_reports));
            job_reports.insert(job.to_string(), Value::Object(entry));
        }
        let mut report = json!({ "run_id": run_id, "total": totals });
        if total.from_catalog > 0 {
            report["cost_catalog_as_of"] = json!(self.catalog_as_of);
        }
        report["unreported"] = json!(unreported);
        report["jobs"] = Value::Object(job_reports);
        report
    }
}
