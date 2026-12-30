//! Проверка значения произвольной JSON Schema — схемой параметров шага `uses`
//! и схемой полей вида шага. Замечания звучат как у ajv, которым их проверяет
//! нынешний движок: порядок ключевых слов и тексты те же.
//!
//! Перенесено то, чем пользуются манифесты: виды значений, перечни, границы
//! чисел, строк и списков, поля объекта, объединения. Шаблон строки, который
//! не разобран в `schema::pattern_matches`, считается выполненным.

use serde_json::{Map, Value};

use crate::schema::pattern_matches;

/// Замечание проверки: путь к значению (`/a/0`, корень — пустая строка) и текст.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Remark {
    pub path: String,
    pub message: String,
}

fn type_group(name: &str) -> &'static str {
    match name {
        "integer" | "number" => "number",
        "string" => "string",
        "array" => "array",
        "object" => "object",
        _ => "",
    }
}

fn group_of(keyword: &str) -> &'static str {
    match keyword {
        "maximum" | "minimum" | "exclusiveMaximum" | "exclusiveMinimum" | "multipleOf" => "number",
        "maxLength" | "minLength" | "pattern" | "format" => "string",
        "maxItems" | "minItems" | "uniqueItems" | "prefixItems" | "items" | "contains" => "array",
        "maxProperties" | "minProperties" | "required" | "propertyNames" | "additionalProperties" | "properties" | "patternProperties" => "object",
        _ => "",
    }
}

fn is_type(name: &str, value: &Value) -> bool {
    match name {
        "null" => value.is_null(),
        "boolean" => value.is_boolean(),
        "string" => value.is_string(),
        "array" => value.is_array(),
        "object" => value.is_object(),
        "number" => value.is_number(),
        "integer" => value.as_f64().is_some_and(|number| number.fract() == 0.0),
        _ => false,
    }
}

fn same(left: &Value, right: &Value) -> bool {
    match (left.as_f64(), right.as_f64()) {
        (Some(left), Some(right)) => left == right,
        _ => left == right,
    }
}

fn shown(limit: &Value) -> String {
    limit.as_f64().map_or_else(|| limit.to_string(), burnex_base::units::js_number)
}

fn escape(key: &str) -> String {
    key.replace('~', "~0").replace('/', "~1")
}

/// Числовая граница: ключевое слово, слово сравнения в сообщении, проверка.
type Bound = (&'static str, &'static str, fn(f64, f64) -> bool);

fn check(schema: &Value, value: &Value, path: &str, out: &mut Vec<Remark>) {
    let rules = match schema {
        Value::Bool(false) => return out.push(Remark { path: path.to_string(), message: "boolean schema is false".to_string() }),
        Value::Object(rules) => rules,
        _ => return,
    };
    let mut note = |message: String| out.push(Remark { path: path.to_string(), message });
    let types: Vec<&str> = match rules.get("type") {
        Some(Value::String(name)) => vec![name.as_str()],
        Some(Value::Array(names)) => names.iter().filter_map(Value::as_str).collect(),
        _ => Vec::new(),
    };
    let wrong_type = !types.is_empty() && !types.iter().any(|name| is_type(name, value));
    let type_message = || format!("must be {}", types.join(","));
    // Единственный вид с правилами своей группы называется после общих слов, остальные — сразу.
    let deferred = types.len() == 1 && rules.keys().any(|keyword| group_of(keyword) == type_group(types[0]) && !type_group(types[0]).is_empty());
    if wrong_type && !deferred {
        note(type_message());
    }
    general(rules, value, path, out);
    for group in ["number", "string", "array", "object"] {
        if !rules.keys().any(|keyword| group_of(keyword) == group) {
            continue;
        }
        let fits = match group {
            "number" => value.is_number(),
            "string" => value.is_string(),
            "array" => value.is_array(),
            _ => value.is_object(),
        };
        if fits {
            typed(group, rules, value, path, out);
        } else if wrong_type && deferred && type_group(types[0]) == group {
            out.push(Remark { path: path.to_string(), message: type_message() });
        }
    }
}

/// Слова, не привязанные к виду значения.
fn general(rules: &Map<String, Value>, value: &Value, path: &str, out: &mut Vec<Remark>) {
    let mut note = |message: &str| out.push(Remark { path: path.to_string(), message: message.to_string() });
    if rules.get("const").is_some_and(|expected| !same(expected, value)) {
        note("must be equal to constant");
    }
    if rules.get("enum").and_then(Value::as_array).is_some_and(|options| !options.iter().any(|option| same(option, value))) {
        note("must be equal to one of the allowed values");
    }
    if rules.get("not").is_some_and(|inner| validate(inner, value).is_empty()) {
        note("must NOT be valid");
    }
    if let Some(options) = rules.get("anyOf").and_then(Value::as_array) {
        let branches: Vec<Vec<Remark>> = options.iter().map(|option| at(option, value, path)).collect();
        if !branches.iter().any(Vec::is_empty) {
            out.extend(branches.into_iter().flatten());
            out.push(Remark { path: path.to_string(), message: "must match a schema in anyOf".to_string() });
        }
    }
    if let Some(options) = rules.get("oneOf").and_then(Value::as_array) {
        let branches: Vec<Vec<Remark>> = options.iter().map(|option| at(option, value, path)).collect();
        if branches.iter().filter(|branch| branch.is_empty()).count() != 1 {
            out.extend(branches.into_iter().flatten());
            out.push(Remark { path: path.to_string(), message: "must match exactly one schema in oneOf".to_string() });
        }
    }
    for option in rules.get("allOf").and_then(Value::as_array).into_iter().flatten() {
        check(option, value, path, out);
    }
}

fn typed(group: &str, rules: &Map<String, Value>, value: &Value, path: &str, out: &mut Vec<Remark>) {
    let mut note = |message: String| out.push(Remark { path: path.to_string(), message });
    let limit = |keyword: &str| rules.get(keyword).filter(|limit| limit.is_number());
    match (group, value) {
        ("number", Value::Number(number)) => {
            let number = number.as_f64().unwrap_or(f64::NAN);
            let bounds: [Bound; 4] =
                [("maximum", "<=", |x, y| x <= y), ("minimum", ">=", |x, y| x >= y), ("exclusiveMaximum", "<", |x, y| x < y), ("exclusiveMinimum", ">", |x, y| x > y)];
            for (keyword, sign, holds) in bounds {
                if let Some(bound) = limit(keyword).filter(|bound| !holds(number, bound.as_f64().unwrap_or(f64::NAN))) {
                    note(format!("must be {sign} {}", shown(bound)));
                }
            }
            if let Some(step) = limit("multipleOf").filter(|step| (number / step.as_f64().unwrap_or(1.0)).fract() != 0.0) {
                note(format!("must be multiple of {}", shown(step)));
            }
        }
        ("string", Value::String(text)) => {
            let length = text.chars().count() as f64;
            if let Some(bound) = limit("maxLength").filter(|bound| length > bound.as_f64().unwrap_or(f64::MAX)) {
                note(format!("must NOT have more than {} characters", shown(bound)));
            }
            if let Some(bound) = limit("minLength").filter(|bound| length < bound.as_f64().unwrap_or(0.0)) {
                note(format!("must NOT have fewer than {} characters", shown(bound)));
            }
            if let Some(pattern) = rules.get("pattern").and_then(Value::as_str).filter(|pattern| pattern_matches(pattern, text) == Some(false)) {
                note(format!("must match pattern \"{pattern}\""));
            }
        }
        ("array", Value::Array(items)) => {
            let length = items.len() as f64;
            if let Some(bound) = limit("maxItems").filter(|bound| length > bound.as_f64().unwrap_or(f64::MAX)) {
                note(format!("must NOT have more than {} items", shown(bound)));
            }
            if let Some(bound) = limit("minItems").filter(|bound| length < bound.as_f64().unwrap_or(0.0)) {
                note(format!("must NOT have fewer than {} items", shown(bound)));
            }
            if rules.get("uniqueItems") == Some(&Value::Bool(true)) {
                let twin = (1..items.len()).rev().find_map(|later| (0..later).rev().find(|earlier| same(&items[*earlier], &items[later])).map(|earlier| (earlier, later)));
                if let Some((earlier, later)) = twin {
                    note(format!("must NOT have duplicate items (items ## {earlier} and {later} are identical)"));
                }
            }
            if let Some(inner) = rules.get("items") {
                for (index, item) in items.iter().enumerate() {
                    check(inner, item, &format!("{path}/{index}"), out);
                }
            }
            // Ни один элемент не подошёл — названы замечания к каждому и само слово; подошёл хоть один — тихо.
            if let Some(inner) = rules.get("contains") {
                let misses: Vec<Vec<Remark>> = items.iter().enumerate().map(|(index, item)| at(inner, item, &format!("{path}/{index}"))).collect();
                if !misses.iter().any(Vec::is_empty) {
                    out.extend(misses.into_iter().flatten());
                    out.push(Remark { path: path.to_string(), message: "must contain at least 1 valid item(s)".to_string() });
                }
            }
        }
        ("object", Value::Object(fields)) => {
            for name in rules.get("required").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).filter(|name| !fields.contains_key(*name)) {
                note(format!("must have required property '{name}'"));
            }
            let declared = rules.get("properties").and_then(Value::as_object);
            if let Some(extra) = rules.get("additionalProperties") {
                for (name, field) in fields.iter().filter(|(name, _)| declared.is_none_or(|known| !known.contains_key(*name))) {
                    match extra {
                        Value::Bool(false) => out.push(Remark { path: path.to_string(), message: "must NOT have additional properties".to_string() }),
                        inner => check(inner, field, &format!("{path}/{}", escape(name)), out),
                    }
                }
            }
            for (name, inner) in declared.into_iter().flatten() {
                if let Some(field) = fields.get(name) {
                    check(inner, field, &format!("{path}/{}", escape(name)), out);
                }
            }
        }
        _ => {}
    }
}

fn at(schema: &Value, value: &Value, path: &str) -> Vec<Remark> {
    let mut out = Vec::new();
    check(schema, value, path, &mut out);
    out
}

/// Все замечания схемы к значению; пусто — значение проходит.
pub fn validate(schema: &Value, value: &Value) -> Vec<Remark> {
    at(schema, value, "")
}

/// Почему схема сама негодна — в объёме, который замечает раскрытие.
pub fn schema_defect(schema: &Value) -> Option<String> {
    fn walk(node: &Value, path: &str) -> Option<String> {
        let rules = node.as_object()?;
        const TYPES: [&str; 7] = ["null", "boolean", "string", "array", "object", "number", "integer"];
        let named = |name: &Value| name.as_str().is_some_and(|name| TYPES.contains(&name));
        match rules.get("type") {
            None => {}
            Some(Value::Array(names)) if names.iter().all(named) => {}
            Some(name) if named(name) => {}
            Some(_) => return Some(format!("schema is invalid: data{path}/type must be equal to one of the allowed values, data{path}/type must be array, data{path}/type must match a schema in anyOf")),
        }
        for (name, inner) in rules.get("properties").and_then(Value::as_object).into_iter().flatten() {
            if let Some(defect) = walk(inner, &format!("{path}/properties/{}", escape(name))) {
                return Some(defect);
            }
        }
        rules.get("items").and_then(|inner| walk(inner, &format!("{path}/items")))
    }
    walk(schema, "")
}
