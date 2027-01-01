//! Судья: второй проход проверок попытки. Перенос `run/exec/judgePass.ts`.
//!
//! Первый проход считает структурные проверки и оставляет судей заготовками «не вычислен».
//! Этот проход зовёт судей по порядку объявления и ставит их вердикты на свои места.
//! Судья — отдельный вызов агента: свой запрос, свой расход, свой каталог `judge-<n>` в каталоге шага.

use std::path::Path;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use burnex_base::units::{Num, js_number};
use burnex_document::model::{Predicate, Step};
use indexmap::IndexMap;
use serde_json::{Value, json};

use crate::agent::{Stream, schema_section, structured_from_text, uuid};
use crate::backend::{self, Invocation, Refusal};
use crate::job::JobRun;
use crate::process::{Ended, GRACE, Spawn, watch_process};
use crate::usage::Exceeded;
use crate::{Engine, document, make_dir};

/// Имя результата, которым отказ бэкенда встаёт на место проверки.
pub(crate) const BACKEND_REFUSAL: &str = "backend_refusal";

/// Что судят: попытка шага и то, что она дала.
pub(crate) struct Trial<'t> {
    pub run: &'t JobRun<'t>,
    pub step: &'t Step,
    /// Когда шаг начался: от этого момента идёт его бюджет времени.
    pub started: Instant,
    /// Каталог шага: в нём ложатся подкаталоги `judge-<n>`.
    pub dir: &'t Path,
    /// Задание шага без блока контекста: слова шага агента либо командная строка.
    pub task: String,
    pub text: &'t str,
    /// Структурированный вывод попытки; у командного шага без него — стандартный вывод.
    pub structured: Option<Value>,
    pub attempt: u32,
    pub timeout: Duration,
    /// Окружение шага: его же получает процесс судьи.
    pub env: &'t IndexMap<String, String>,
}

/// Заготовка первого прохода: место судьи в списке сохраняется.
pub(crate) fn placeholder(claim: &str) -> Value {
    unevaluated(claim, "судья вызывается вторым проходом")
}

fn unevaluated(claim: &str, reason: &str) -> Value {
    json!({ "predicate": "judge", "passed": true, "hard": false, "expected": claim, "detail": format!("не вычислен: {reason}") })
}

/// Задание командного шага, как его видит судья.
pub(crate) fn describe_task(step: &Step) -> String {
    use burnex_document::model::{ScriptOutcome, StepBody};
    match &step.body {
        StepBody::Agent { prompt, .. } => prompt.clone(),
        StepBody::Script { path, outcome, .. } => match outcome {
            ScriptOutcome::Resolved(resolved) => resolved.argv.join(" "),
            ScriptOutcome::Unresolved(_) => path.clone(),
        },
        StepBody::Run { command, .. } => command.as_str().map_or_else(|| command.as_array().into_iter().flatten().filter_map(Value::as_str).collect::<Vec<_>>().join(" "), str::to_string),
        StepBody::Plugin { fields, .. } => format!("Решение: {fields}"),
        _ => String::new(),
    }
}

/// Сложить расход двух независимых вызовов — шага и вызванного им судьи.
/// Окно лимитов и цена сессии не складываются: у них нечего суммировать.
pub(crate) fn sum_usage(base: &Value, addition: &Value) -> Value {
    let effective = |usage: &Value| -> Option<(f64, String)> {
        if let Some(cost) = usage["cost_usd"].as_f64() {
            return Some((cost, usage["cost_source"].as_str().unwrap_or("reported").to_string()));
        }
        usage["reported_cost_usd"].as_f64().map(|cost| (cost, "reported".to_string()))
    };
    let pair = |key: &str| (base[key].as_f64(), addition[key].as_f64());
    // Несообщённое остаётся несообщённым, только если оно таково у обоих.
    let total = |key: &str| match pair(key) {
        (None, None) => None,
        (a, b) => Some(a.unwrap_or(0.0) + b.unwrap_or(0.0)),
    };
    let mut sum = json!({ "backend": base["backend"] });
    if let Some(pricing) = addition.get("pricing").or_else(|| base.get("pricing")) {
        sum["pricing"] = pricing.clone();
    }
    if let Some(model) = base.get("model") {
        sum["model"] = model.clone();
    }
    for field in ["tokens_in", "tokens_out", "cache_read", "cache_write"] {
        sum[field] = json!(total(field).map(Num));
    }
    sum["wallclock_ms"] = json!(Num(base["wallclock_ms"].as_f64().unwrap_or(0.0) + addition["wallclock_ms"].as_f64().unwrap_or(0.0)));
    if let Some(reported) = total("reported_cost_usd") {
        sum["reported_cost_usd"] = json!(Num(reported));
    }
    let costs: Vec<(f64, String)> = [effective(base), effective(addition)].into_iter().flatten().collect();
    if let Some((_, first)) = costs.first() {
        sum["cost_usd"] = json!(Num(costs.iter().map(|(cost, _)| cost).sum()));
        sum["cost_source"] = json!(if costs.iter().all(|(_, source)| source == first) { first.as_str() } else { "mixed" });
    }
    if base["cost_incomplete"] == true || addition["cost_incomplete"] == true {
        sum["cost_incomplete"] = json!(true);
    }
    // Пик — максимум одного обращения: два независимых вызова своих префиксов не складывают.
    let peak = match pair("peak_prefix_tokens") {
        (Some(a), Some(b)) => Some(a.max(b)),
        (a, b) => a.or(b),
    };
    if let Some(peak) = peak {
        sum["peak_prefix_tokens"] = json!(Num(peak));
    }
    sum
}

/// Запрос судье: утверждение, задание шага, его результат и исходы остальных проверок.
fn build_prompt(claim: &str, trial: &Trial, others: &[&Value]) -> String {
    let mut parts = vec![
        format!("# Утверждение для проверки\n\n{claim}"),
        format!("# Задание шага\n\n{}", trial.task),
        format!("# Текстовый результат шага\n\n{}", if trial.text.is_empty() { "(пусто)" } else { trial.text }),
        format!("# Структурированный вывод шага\n\n{}", trial.structured.as_ref().map_or_else(|| "(отсутствует)".to_string(), |value| serde_json::to_string_pretty(value).unwrap_or_default())),
    ];
    if !others.is_empty() {
        let lines: Vec<String> = others
            .iter()
            .map(|result| format!("- {}: {}{}", result["predicate"].as_str().unwrap_or_default(), if result["passed"] == true { "пройдена" } else { "не пройдена" }, result["detail"].as_str().map_or_else(String::new, |detail| format!(" — {detail}"))))
            .collect();
        parts.push(format!("# Результаты остальных проверок\n\n{}", lines.join("\n")));
    }
    parts.push("Верни вердикт строго структурой { pass: boolean, reason: string } по переданной схеме.".to_string());
    parts.join("\n\n")
}

/// Вердикт принимается только структурой по схеме: `pass`, `reason` и ничего сверх них.
fn parse_verdict(structured: Option<&Value>) -> Option<(bool, &str)> {
    let fields = structured?.as_object()?;
    (fields.len() == 2).then_some(())?;
    Some((fields.get("pass")?.as_bool()?, fields.get("reason")?.as_str()?))
}

impl Engine<'_> {
    /// Вызвать судей попытки. `first` — результаты первого прохода в порядке `predicates`.
    /// `calls` — сквозной номер вызова судьи в шаге, `usage` — расход попытки, к которому прибавляется расход судей,
    /// `exceeded` — первый перейдённый потолок. Возвращает результаты и отказ бэкенда, если судья в него упёрся.
    pub(crate) fn judge_pass(&self, trial: &Trial, predicates: &[Predicate], first: Vec<Value>, calls: &mut u32, usage: &mut Option<Value>, exceeded: &mut Option<Exceeded>) -> Result<(Vec<Value>, Option<Refusal>)> {
        let is_judge = |predicate: &Predicate| matches!(predicate, Predicate::Judge { .. });
        if !predicates.iter().any(is_judge) {
            return Ok((first, None));
        }
        // Попытку уже отклонила жёсткая проверка, посчитанная без агента: платить за суждение о ней незачем.
        if predicates.iter().zip(&first).any(|(predicate, result)| !is_judge(predicate) && result["hard"] == true && result["passed"] == false) {
            return Ok((first, None));
        }
        let (run, step) = (trial.run, trial.step);
        let (job_id, step_id) = (&run.job.id, &step.common.id);
        let round = run.pass.map_or(0, |pass| pass.iteration) * 100_000;
        let mut results = first;
        for (index, predicate) in predicates.iter().enumerate() {
            let Predicate::Judge { claim, hard, agent, model } = predicate else { continue };
            // Действующий бюджет проверяется перед каждым вызовом.
            let found = self.exceeded(run, Some((step, trial.started)), None);
            let spent = found.is_some();
            if exceeded.is_none() {
                *exceeded = found;
            }
            if spent {
                results[index] = unevaluated(claim, "действующий бюджет уже исчерпан");
                continue;
            }
            *calls += 1;
            let others: Vec<&Value> = results.iter().enumerate().filter(|(other, _)| *other != index).map(|(_, result)| result).collect();
            let name = agent.as_deref().unwrap_or(&self.config.defaults.agent);
            let (result, spent, refusal) = self.call_judge(trial, name, model.as_deref(), claim, *hard, &others, *calls)?;
            let total = usage.as_ref().map_or_else(|| spent.clone(), |base| sum_usage(base, &spent));
            let weight = self.config.backends.get(total["backend"].as_str().unwrap_or_default()).map_or(1.0, |config| config.cache_read_weight.0);
            self.state().usage.record((job_id, step_id, None), run.attempt, trial.attempt, round, &total, weight);
            *usage = Some(total);
            if exceeded.is_none() {
                *exceeded = self.exceeded(run, Some((step, trial.started)), None);
            }
            results[index] = result;
            // Отказ бэкенда — не вердикт: следующие судьи упёрлись бы в него же.
            if refusal.is_some() {
                return Ok((results, refusal));
            }
        }
        Ok((results, None))
    }

    /// Один вызов судьи: результат проверки, расход вызова и отказ бэкенда, если он случился.
    #[allow(clippy::too_many_arguments)]
    fn call_judge(&self, trial: &Trial, name: &str, model: Option<&str>, claim: &str, hard: bool, others: &[&Value], call: u32) -> Result<(Value, Value, Option<Refusal>)> {
        let config = self.config.backends.get(name).with_context(|| format!("бэкенд судьи {name} не настроен"))?;
        let caps = backend::capabilities(name, config);
        let tier = backend::service_tier(name, config)?;
        // Бэкенд без своей схемы, но с итоговым текстом: схему вердикта держит движок.
        // Судья не продолжает диалог, поэтому claude получает схему флагом, а не началом запроса, как шаг в сессии.
        let text_mode = !(config.structured_output && matches!(name, "claude" | "codex" | "antigravity"));
        let schema = Path::new(self.engine_root).join("schema").join("judge-verdict.schema.json");
        let prompt = build_prompt(claim, trial, others);
        let prompt = if text_mode { format!("{prompt}\n\n{}", schema_section(&schema)) } else { prompt };
        // Свежий разговор без продолжения: судья не попадает в сессию шага. Идентификатор заводится только там, где его принимает бэкенд.
        let session = (!caps.backend_ids).then(uuid);
        let scratch = trial.run.job_dir.join("scratch");
        let invocation = Invocation { prompt: &prompt, model, effort: None, session: session.as_deref(), resume: false, fork: None, permissions: None, scratch: &scratch, schema: (!text_mode).then_some(schema.as_path()), mcp: None, project: self.project_root };
        let launch = backend::launch(name, config, &invocation)?;
        let dir = trial.dir.join(format!("judge-{call}"));
        make_dir(&dir)?;
        self.write(&dir.join("prompt.txt"), &prompt)?;

        // Окружение шага, поверх — бэкенда.
        let mut env = trial.env.clone();
        env.extend(launch.env);
        // Учётные данные бэкенда судья получает так же, как шаг агента.
        env.extend(self.vault.credentials.get(name).into_iter().flatten().cloned());
        let mut stream = Stream::judging(name, model);
        let slot = self.slots.take(name, config.concurrency.0);
        let clock = Instant::now();
        let mut on_line = |line: &str| -> bool {
            stream.apply(backend::parse(name, line, true, tier));
            // Непонятую строку судьи журнал не несёт.
            stream.unparsed.clear();
            false
        };
        let ended = watch_process(&Spawn { argv: &launch.command, shell: false, cwd: &trial.run.cwd, env: &env, timeout: trial.timeout, stdout: &dir.join("stdout.log"), stderr: &dir.join("stderr.log"), stdin: Some(&launch.stdin), mask: self.masker(), grace: GRACE, stall: Some((Duration::from_millis(self.config.defaults.stall_timeout_ms.0 as u64), &|silent| self.stalled(trial.run, trial.step, silent))) }, trial.run.cancel, Some(&mut on_line))?;
        drop(slot);
        // Текст итога главнее строк простого текста — как у шага агента.
        let text = stream.text.clone().or_else(|| stream.answer());
        let structured = if text_mode { structured_from_text(&schema, text.as_deref())?.0 } else { stream.structured.take() };
        // Судья всегда начинает новую сессию: до вызова она не стоила ничего.
        if let Some(total) = stream.usage.session_cost_usd {
            stream.usage.reported_cost_usd = Some(total.max(0.0));
        }
        stream.usage.wallclock_ms = clock.elapsed().as_millis() as f64;
        let usage = stream.usage.document(&self.prices);

        let verdict = if matches!(ended, Ended::Exited(_)) { parse_verdict(structured.as_ref()) } else { None };
        // Отказ бэкенда проверяется раньше разбора вердикта: он оставляет вывод пустым, но отказ это бэкенда, а не судьи.
        let refusal = stream.refusal.take();
        let result = match (&refusal, verdict) {
            (Some(refusal), _) => json!({ "predicate": BACKEND_REFUSAL, "passed": false, "hard": true, "detail": refusal.describe(), "actual": refusal.document() }),
            (None, Some((pass, reason))) => json!({ "predicate": "judge", "passed": pass, "hard": hard, "expected": claim, "detail": reason }),
            (None, None) => {
                let detail = match ended {
                    Ended::Timeout { .. } => format!("Судья не завершился за {} мс", js_number(trial.timeout.as_millis() as f64)),
                    Ended::Canceled | Ended::Aborted(_) => "Прогон отменён".to_string(),
                    Ended::SpawnFailed => "Процесс судьи не удалось запустить".to_string(),
                    Ended::Exited(_) => "Судья не вернул вердикт по схеме".to_string(),
                };
                json!({ "predicate": "judge", "passed": false, "hard": hard, "expected": claim, "detail": detail })
            }
        };
        self.write(&dir.join("verdict.json"), &document(&json!({ "attempt": trial.attempt, "claim": claim, "pass": verdict.map(|(pass, _)| pass), "reason": verdict.map(|(_, reason)| reason) })))?;
        self.write(&dir.join("usage.json"), &document(&usage))?;
        Ok((result, usage, refusal))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usage_of_two_calls_is_summed_and_a_verdict_needs_exactly_two_fields() {
        let step = json!({ "backend": "claude", "model": "a", "tokens_in": 10, "tokens_out": null, "cache_read": null, "cache_write": null, "wallclock_ms": 5, "cost_usd": 0.5, "cost_source": "reported", "reported_cost_usd": 0.5, "rate_limits": {}, "peak_prefix_tokens": 7 });
        let judge = json!({ "backend": "codex", "tokens_in": 1, "tokens_out": 2, "cache_read": null, "cache_write": null, "wallclock_ms": 3, "cost_usd": 0.25, "cost_source": "catalog" });
        let sum = sum_usage(&step, &judge);
        assert_eq!(sum, json!({ "backend": "claude", "model": "a", "tokens_in": 11, "tokens_out": 2, "cache_read": null, "cache_write": null, "wallclock_ms": 8, "reported_cost_usd": 0.5, "cost_usd": 0.75, "cost_source": "mixed", "peak_prefix_tokens": 7 }));
        assert_eq!(parse_verdict(Some(&json!({ "pass": true, "reason": "да" }))), Some((true, "да")));
        assert_eq!(parse_verdict(Some(&json!({ "pass": true, "reason": "да", "ещё": 1 }))), None);
        assert_eq!(parse_verdict(Some(&json!({ "pass": "true", "reason": "да" }))), None);
    }
}
