//! Проверка формы значения JSON с отказами словами библиотеки zod: тексты
//! отказов уходят в подсказки команд и в причины негодных записей, поэтому
//! обязаны совпадать с прежним движком. Покрыто ровно то, чем пользуются схемы
//! знания и очереди предложений.

use serde_json::{Map, Value};

/// Дополнительное правило значения и сообщение о его нарушении.
pub(crate) type Rule<T> = (fn(&T) -> bool, &'static str);

pub(crate) enum Shape {
    /// Строка; `min` — непустая; `pattern` — проверка со своим текстом отказа.
    Text { min: bool, pattern: Option<Rule<str>> },
    /// Число; `min_zero` — неотрицательное.
    Number { min_zero: bool },
    Bool,
    OneOf(&'static [&'static str]),
    List(Box<Shape>),
    /// Строгий объект: незнакомый ключ — отказ. `rule` — проверка целого со своим текстом.
    Record { fields: Vec<Field>, rule: Option<Rule<Map<String, Value>>> },
    /// Объединение: отказ любой ветви даёт один общий текст `Invalid input`.
    Either(Vec<Shape>),
    Null,
}

pub(crate) enum Presence {
    Required,
    Optional,
    /// Отсутствующее поле получает пустой список.
    EmptyList,
}

pub(crate) struct Field {
    pub name: &'static str,
    pub shape: Shape,
    pub presence: Presence,
}

pub(crate) fn text() -> Shape {
    Shape::Text { min: false, pattern: None }
}

pub(crate) fn filled() -> Shape {
    Shape::Text { min: true, pattern: None }
}

pub(crate) fn list(item: Shape) -> Shape {
    Shape::List(Box::new(item))
}

pub(crate) fn record(fields: Vec<Field>) -> Shape {
    Shape::Record { fields, rule: None }
}

pub(crate) fn required(name: &'static str, shape: Shape) -> Field {
    Field { name, shape, presence: Presence::Required }
}

pub(crate) fn optional(name: &'static str, shape: Shape) -> Field {
    Field { name, shape, presence: Presence::Optional }
}

pub(crate) fn defaulted(name: &'static str, shape: Shape) -> Field {
    Field { name, shape, presence: Presence::EmptyList }
}

/// Отказ: текст и признак «прерывает» — после такого проверка целого (`rule`) не идёт.
struct Issue {
    message: String,
    aborts: bool,
}

fn received(value: Option<&Value>) -> &'static str {
    match value {
        None => "undefined",
        Some(Value::Null) => "null",
        Some(Value::Bool(_)) => "boolean",
        Some(Value::Number(_)) => "number",
        Some(Value::String(_)) => "string",
        Some(Value::Array(_)) => "array",
        Some(Value::Object(_)) => "object",
    }
}

fn wrong_type(expected: &str, value: Option<&Value>, issues: &mut Vec<Issue>) -> Value {
    issues.push(Issue { message: format!("Invalid input: expected {expected}, received {}", received(value)), aborts: true });
    Value::Null
}

fn walk(shape: &Shape, value: Option<&Value>, issues: &mut Vec<Issue>) -> Value {
    match shape {
        Shape::Text { min, pattern } => {
            let Some(Value::String(found)) = value else { return wrong_type("string", value, issues) };
            if *min && found.is_empty() {
                issues.push(Issue { message: "Too small: expected string to have >=1 characters".into(), aborts: false });
            }
            if let Some((check, message)) = pattern
                && !check(found)
            {
                issues.push(Issue { message: (*message).to_string(), aborts: false });
            }
            Value::String(found.clone())
        }
        Shape::Number { min_zero } => {
            let Some(Value::Number(found)) = value else { return wrong_type("number", value, issues) };
            if *min_zero && found.as_f64().is_some_and(|number| number < 0.0) {
                issues.push(Issue { message: "Too small: expected number to be >=0".into(), aborts: false });
            }
            Value::Number(found.clone())
        }
        Shape::Bool => match value {
            Some(Value::Bool(found)) => Value::Bool(*found),
            _ => wrong_type("boolean", value, issues),
        },
        Shape::Null => match value {
            Some(Value::Null) => Value::Null,
            _ => wrong_type("null", value, issues),
        },
        Shape::OneOf(options) => match value {
            Some(Value::String(found)) if options.contains(&found.as_str()) => Value::String(found.clone()),
            _ => {
                let listed: Vec<String> = options.iter().map(|option| format!("\"{option}\"")).collect();
                issues.push(Issue { message: format!("Invalid option: expected one of {}", listed.join("|")), aborts: true });
                Value::Null
            }
        },
        Shape::List(item) => {
            let Some(Value::Array(found)) = value else { return wrong_type("array", value, issues) };
            Value::Array(found.iter().map(|element| walk(item, Some(element), issues)).collect())
        }
        Shape::Either(branches) => {
            for branch in branches {
                let mut own = Vec::new();
                let parsed = walk(branch, value, &mut own);
                if own.is_empty() {
                    return parsed;
                }
            }
            issues.push(Issue { message: "Invalid input".into(), aborts: true });
            Value::Null
        }
        Shape::Record { fields, rule } => {
            let Some(Value::Object(found)) = value else { return wrong_type("object", value, issues) };
            let before = issues.len();
            let mut out = Map::new();
            for field in fields {
                match (found.get(field.name), &field.presence) {
                    (None, Presence::Optional) => {}
                    (None, Presence::EmptyList) => {
                        out.insert(field.name.to_string(), Value::Array(Vec::new()));
                    }
                    (given, _) => {
                        out.insert(field.name.to_string(), walk(&field.shape, given, issues));
                    }
                }
            }
            let unknown: Vec<String> = found.keys().filter(|key| !fields.iter().any(|field| field.name == key.as_str())).map(|key| format!("\"{key}\"")).collect();
            if !unknown.is_empty() {
                let noun = if unknown.len() == 1 { "key" } else { "keys" };
                issues.push(Issue { message: format!("Unrecognized {noun}: {}", unknown.join(", ")), aborts: true });
            }
            if let Some((check, message)) = rule
                && !issues[before..].iter().any(|issue| issue.aborts)
                && !check(found)
            {
                issues.push(Issue { message: (*message).to_string(), aborts: false });
            }
            Value::Object(out)
        }
    }
}

/// Значение в форме схемы (ключи в порядке схемы, умолчания на месте) либо тексты отказов.
pub(crate) fn parse(shape: &Shape, value: &Value) -> Result<Value, Vec<String>> {
    let mut issues = Vec::new();
    let parsed = walk(shape, Some(value), &mut issues);
    if issues.is_empty() { Ok(parsed) } else { Err(issues.into_iter().map(|issue| issue.message).collect()) }
}

/// Подсказка отказа контракта: тексты через «; », не длиннее 400 знаков.
pub(crate) fn hint(messages: &[String]) -> String {
    crate::text::utf16_head(&messages.join("; "), 400)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{check_response_shape, index_response_shape, select_response_shape, write_request_shape, write_response_shape};
    use serde_json::json;

    fn messages(shape: &Shape, value: Value) -> Vec<String> {
        parse(shape, &value).err().unwrap_or_default()
    }

    /// Векторы сняты прежним движком (zod 4.4.3): `KnowledgeWriteRequestSchema` списком и схемы ответов.
    #[test]
    fn messages_match_zod() {
        let write = list(write_request_shape());
        let id_rule = "Идентификатор состоит из букв, цифр, точки, дефиса и подчёркивания и начинается с буквы или цифры";
        for (value, expected) in [
            (json!([1]), vec!["Invalid input: expected object, received number"]),
            (json!([null]), vec!["Invalid input: expected object, received null"]),
            (json!([[]]), vec!["Invalid input: expected object, received array"]),
            (json!([{}]), vec!["Invalid input: expected string, received undefined"; 3]),
            (json!([{"id": "", "title": "t", "body": "b"}]), vec!["Too small: expected string to have >=1 characters", id_rule]),
            (json!([{"id": "-a", "title": "t", "body": "b"}]), vec![id_rule]),
            (
                json!([{"id": "a", "title": "t", "body": "b", "scope": "x", "anchors": [1, null, {}, [], true], "status": "x", "supersedes": {}}]),
                vec![
                    "Invalid input: expected array, received string",
                    "Invalid input: expected string, received number",
                    "Invalid input: expected string, received null",
                    "Invalid input: expected string, received object",
                    "Invalid input: expected string, received array",
                    "Invalid input: expected string, received boolean",
                    "Invalid option: expected one of \"active\"|\"superseded\"",
                    "Invalid input: expected array, received object",
                ],
            ),
            (json!([{"id": "a", "title": "t", "body": "b", "status": 1, "a": 1, "b": 2}]), vec!["Invalid option: expected one of \"active\"|\"superseded\"", "Unrecognized keys: \"a\", \"b\""]),
            (json!([{"id": "a", "title": "t", "body": "b", "scope": null, "status": null}]), vec!["Invalid input: expected array, received null", "Invalid option: expected one of \"active\"|\"superseded\""]),
            (json!([{"id": "a", "title": 1.5, "body": false}]), vec!["Invalid input: expected string, received number", "Invalid input: expected string, received boolean"]),
        ] {
            assert_eq!(messages(&write, value.clone()), expected, "{value}");
        }
        let select = select_response_shape();
        let one_of = "Запись знания обязана нести ровно одно из path и text";
        for (value, expected) in [
            (json!({}), vec!["Invalid input: expected array, received undefined"]),
            (json!({"entries": [{"id": "a", "title": "t", "tokens": 1}]}), vec![one_of]),
            (json!({"entries": [{"id": "a", "title": "t", "tokens": -1, "path": "p", "text": "x"}]}), vec!["Too small: expected number to be >=0", one_of]),
            (json!({"entries": [{"id": "a", "title": "t", "tokens": "1", "path": "p"}]}), vec!["Invalid input: expected number, received string"]),
            (json!(5), vec!["Invalid input: expected object, received number"]),
            (json!({"entries": [{"id": "a", "title": "t", "tokens": 1, "zzz": 1}]}), vec!["Unrecognized key: \"zzz\""]),
            (json!({"entries": [{"id": "a", "title": "t", "tokens": 1, "path": null}]}), vec!["Invalid input: expected string, received null"]),
        ] {
            assert_eq!(messages(&select, value.clone()), expected, "{value}");
        }
        let check = check_response_shape();
        for (value, expected) in [
            (json!({}), vec!["Invalid input: expected boolean, received undefined"]),
            (
                json!({"ok": 1, "problems": [{"kind": "", "level": "green", "detail": "d"}]}),
                vec!["Invalid input: expected boolean, received number", "Too small: expected string to have >=1 characters", "Invalid option: expected one of \"red\"|\"yellow\""],
            ),
            (json!({"ok": true, "recorded": {"dated": [{"id": "a"}]}}), vec!["Invalid input: expected string, received undefined"; 2]),
            (json!({"ok": true, "problems": null}), vec!["Invalid input: expected array, received null"]),
        ] {
            assert_eq!(messages(&check, value.clone()), expected, "{value}");
        }
        assert_eq!(parse(&check, &json!({"ok": true, "recorded": {}})).unwrap(), json!({"ok": true, "problems": [], "recorded": {"dated": [], "cleared": []}}));
        assert_eq!(parse(&index_response_shape(), &json!({"entries": [{"title": "t", "id": "a"}]})).unwrap().to_string(), r#"{"entries":[{"id":"a","title":"t","scope":[]}]}"#);
        assert_eq!(messages(&write_response_shape(), json!({"ok": "x", "path": 1})), vec!["Invalid input: expected boolean, received string", "Invalid input: expected string, received number"]);
    }
}
