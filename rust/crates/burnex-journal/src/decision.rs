//! Решение по ожиданию прогона: выбор ожидания из `status.json` и проверка
//! предложенного исхода. Одни правила для шага `decision` исполнителя и для
//! маршрута сервера, принимающего решение с экрана.

use std::collections::HashSet;
use std::fmt;

use serde_json::{Map, Value, json};

/// Отказ решению: сообщение и подсказка, как у команды `burnex decide`.
#[derive(Debug)]
pub struct Refusal {
    pub message: String,
    pub hint: Option<String>,
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

fn refusal(message: impl Into<String>, hint: impl Into<String>) -> Refusal {
    Refusal { message: message.into(), hint: Some(hint.into()) }
}

fn address(item: &Value) -> String {
    format!("{}/{}", item["job"].as_str().unwrap_or_default(), item["step"].as_str().unwrap_or_default())
}

fn list(awaiting: &[&Value]) -> String {
    awaiting.iter().map(|item| address(item)).collect::<Vec<_>>().join(", ")
}

/// Ожидание, к которому относится решение: единственное либо названное адресом `работа/шаг` или именем шага.
pub fn select_awaiting<'a>(awaiting: &'a [Value], step: Option<&str>) -> Result<&'a Value, Refusal> {
    let all: Vec<&Value> = awaiting.iter().collect();
    if all.is_empty() {
        return Err(refusal("Прогон не ждёт решения", "burnex status покажет, идёт ли прогон и чего он ждёт"));
    }
    let Some(step) = step else {
        if all.len() > 1 {
            return Err(refusal("Прогон ждёт решения на нескольких шагах — укажите --step", format!("Ожидающие шаги: {}", list(&all))));
        }
        return Ok(all[0]);
    };
    if let Some(exact) = all.iter().find(|item| address(item) == step) {
        return Ok(exact);
    }
    let by_name: Vec<&Value> = all.iter().copied().filter(|item| item["step"].as_str() == Some(step)).collect();
    match by_name[..] {
        [] => Err(refusal(format!("Прогон не ждёт решения на шаге {step}"), format!("Ожидающие шаги: {}", list(&all)))),
        [only] => Ok(only),
        _ => Err(refusal(format!("Шаг {step} ждёт решения в нескольких работах — назовите работа/шаг"), format!("Ожидающие шаги: {}", list(&by_name)))),
    }
}

/// Предложенное решение.
#[derive(Debug, Clone, Copy, Default)]
pub struct Proposed<'a> {
    pub outcome: &'a str,
    pub reason: Option<&'a str>,
    pub restart_from: Option<&'a str>,
}

/// Проверить решение по перечню исходов ожидания (`имя → { effect, label? }`).
/// Ответ — `{ outcome, effect, reason?, restart_from? }`. `known_steps` — адреса шагов прогона, если они известны.
pub fn validate(outcomes: &Map<String, Value>, proposed: Proposed, known_steps: Option<&HashSet<String>>) -> Result<Value, Refusal> {
    let Some(spec) = outcomes.get(proposed.outcome) else {
        return Err(refusal(format!("Исход {} не входит в перечень ожидания", proposed.outcome), format!("Допустимы: {}", outcomes.keys().cloned().collect::<Vec<_>>().join(", "))));
    };
    if spec["effect"] == "reject" && proposed.reason.is_none_or(|reason| reason.trim().is_empty()) {
        return Err(refusal("Отклонение требует причины", "Укажите --reason «почему»"));
    }
    if spec["effect"] == "restart" {
        let Some(from) = proposed.restart_from else {
            return Err(refusal("Перезапуск требует шага, с которого продолжить", "Укажите --from job[/step]"));
        };
        if let Some(known) = known_steps.filter(|known| !known.contains(from)) {
            let mut sorted: Vec<&str> = known.iter().map(String::as_str).collect();
            sorted.sort_unstable();
            return Err(refusal(format!("Шаг {from} в прогоне не найден"), format!("Доступны: {}", sorted.join(", "))));
        }
    }
    let mut decision = json!({ "outcome": proposed.outcome, "effect": spec["effect"] });
    if let Some(reason) = proposed.reason {
        decision["reason"] = json!(reason);
    }
    if let Some(from) = proposed.restart_from {
        decision["restart_from"] = json!(from);
    }
    Ok(decision)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn outcomes() -> Map<String, Value> {
        json!({ "ok": { "effect": "continue" }, "no": { "effect": "reject" }, "again": { "effect": "restart" } }).as_object().cloned().unwrap()
    }

    #[test]
    fn decision_is_checked_against_the_declared_outcomes() {
        let propose = |outcome, reason, restart_from| validate(&outcomes(), Proposed { outcome, reason, restart_from }, Some(&HashSet::from(["ship/build".to_string()])));
        assert_eq!(propose("ok", None, None).unwrap(), json!({ "outcome": "ok", "effect": "continue" }));
        assert_eq!(propose("maybe", None, None).unwrap_err().hint.as_deref(), Some("Допустимы: ok, no, again"));
        assert_eq!(propose("no", Some("  "), None).unwrap_err().message, "Отклонение требует причины");
        assert_eq!(propose("no", Some("рано"), None).unwrap()["reason"], "рано");
        assert_eq!(propose("again", None, None).unwrap_err().message, "Перезапуск требует шага, с которого продолжить");
        assert_eq!(propose("again", None, Some("ship/test")).unwrap_err().message, "Шаг ship/test в прогоне не найден");
        assert_eq!(propose("again", None, Some("ship/build")).unwrap()["restart_from"], "ship/build");
    }

    #[test]
    fn awaiting_is_chosen_by_address_or_step_name() {
        let awaiting = vec![json!({ "job": "a", "step": "ask" }), json!({ "job": "b", "step": "ask" }), json!({ "job": "b", "step": "sign" })];
        assert_eq!(select_awaiting(&[], None).unwrap_err().message, "Прогон не ждёт решения");
        assert_eq!(select_awaiting(&awaiting[..1], None).unwrap()["job"], "a");
        assert_eq!(select_awaiting(&awaiting, None).unwrap_err().hint.as_deref(), Some("Ожидающие шаги: a/ask, b/ask, b/sign"));
        assert_eq!(select_awaiting(&awaiting, Some("b/ask")).unwrap()["job"], "b");
        assert_eq!(select_awaiting(&awaiting, Some("sign")).unwrap()["job"], "b");
        assert_eq!(select_awaiting(&awaiting, Some("ask")).unwrap_err().hint.as_deref(), Some("Ожидающие шаги: a/ask, b/ask"));
        assert_eq!(select_awaiting(&awaiting, Some("none")).unwrap_err().message, "Прогон не ждёт решения на шаге none");
    }
}
