//! Входы пайплайна (`inputs`) и параметры подключаемой работы (`with`):
//! сверка с объявлением, умолчания, приведение к объявленному виду.
//! Правила те же, что в `src/parts/pipeline/document/params.ts`.

use burnex_base::Fault;
use burnex_base::units::{js_number, js_to_number, json_number};
use serde_json::{Map, Value};

/// Чьи значения разрешаются: от этого зависят место отказа и подсказка.
#[derive(Debug, Clone, Copy)]
pub struct ParamContext<'a> {
    pub file: &'a str,
    /// `inputs` либо `with`.
    pub what: &'a str,
    /// Работа, которая передаёт `with`.
    pub owner: Option<&'a str>,
}

/// Значение строкой, как его печатает JavaScript.
fn shown(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Number(number) => js_number(number.as_f64().unwrap_or(f64::NAN)),
        other => other.to_string(),
    }
}

fn coerce(value: &Value, kind: &str, name: &str, context: ParamContext, at: &str) -> Result<Value, Fault> {
    let refuse = |expected: &str| Fault::new(format!("Параметр {name} должен быть {expected}, получено {}", shown(value))).file(Some(context.file)).at(Some(at));
    match kind {
        "bool" => match (value, shown(value).to_lowercase().as_str()) {
            (Value::Bool(_), _) => Ok(value.clone()),
            (_, "true") => Ok(Value::Bool(true)),
            (_, "false") => Ok(Value::Bool(false)),
            _ => Err(refuse("логическим").hint("Допустимы true и false")),
        },
        "int" => {
            let parsed = value.as_f64().unwrap_or_else(|| js_to_number(&shown(value)));
            if parsed.is_finite() && parsed.fract() == 0.0 { Ok(json_number(parsed + 0.0)) } else { Err(refuse("целым")) }
        }
        _ => Ok(Value::String(shown(value))),
    }
}

/// Разрешить значения по объявлению. Итог идёт в порядке объявления; параметр
/// без значения, умолчания и требования в итог не попадает.
pub fn resolve_params(declared: &Map<String, Value>, provided: &Map<String, Value>, context: ParamContext) -> Result<Map<String, Value>, Fault> {
    let place = context.owner.map_or_else(|| context.what.to_string(), |owner| format!("{owner}.{}", context.what));
    if let Some(name) = provided.keys().find(|name| !declared.contains_key(*name)) {
        let mut known: Vec<&str> = declared.keys().map(String::as_str).collect();
        known.sort_unstable();
        let hint = if known.is_empty() { "Объявленных параметров нет".to_string() } else { format!("Объявлены: {}", known.join(", ")) };
        return Err(Fault::new(format!("Параметр {name} не объявлен")).file(Some(context.file)).at(Some(&format!("{place}.{name}"))).hint(hint));
    }
    let mut resolved = Map::new();
    for (name, spec) in declared {
        let at = format!("{place}.{name}");
        let kind = spec.get("type").and_then(Value::as_str).unwrap_or("string");
        let Some(value) = provided.get(name).or_else(|| spec.get("default")) else {
            if spec.get("required") == Some(&Value::Bool(true)) {
                let hint = if context.what == "inputs" { format!("Передайте --input {name}=<значение>") } else { format!("Добавьте {name} в with") };
                return Err(Fault::new(format!("Не передан обязательный параметр {name}")).file(Some(context.file)).at(Some(&at)).hint(hint));
            }
            continue;
        };
        resolved.insert(name.clone(), coerce(value, kind, name, context, &at)?);
    }
    Ok(resolved)
}
