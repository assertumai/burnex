//! Проверка значения произвольной JSON Schema — схемой параметров шага `uses`
//! и схемой полей вида шага. Замечания звучат как у ajv, которым их проверяет
//! нынешний движок: порядок ключевых слов и тексты те же.
//!
//! Перенесено то, чем пользуются схемы шагов: виды значений, перечни, границы
//! чисел, строк и списков, поля объекта, объединения, `if`. Схему с остальными
//! словами называет `unsupported`: такой прогон ведёт движок на Node. `validate`
//! её не пропускает — непроверенное значение годным не считается.

use regress::Regex;
use serde_json::{Map, Value};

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
    if rules.get("not").is_some_and(|inner| at(inner, value, path).is_empty()) {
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
    if let Some(condition) = rules.get("if") {
        let branch = if at(condition, value, path).is_empty() { "then" } else { "else" };
        let remarks = rules.get(branch).map(|inner| at(inner, value, path)).unwrap_or_default();
        if !remarks.is_empty() {
            out.extend(remarks);
            out.push(Remark { path: path.to_string(), message: format!("must match \"{branch}\" schema") });
        }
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
            if let Some(pattern) = rules.get("pattern").and_then(Value::as_str).filter(|pattern| compile(pattern).is_none_or(|regex| regex.find(text).is_none())) {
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
    match unsupported(schema) {
        Some(what) => vec![Remark { path: String::new(), message: format!("схему проверяет только движок на Node: {what}") }],
        None => at(schema, value, ""),
    }
}

const TYPES: [&str; 7] = ["null", "boolean", "string", "array", "object", "number", "integer"];

/// Шаблон строки: ajv собирает его с флагом `u`.
fn compile(pattern: &str) -> Option<Regex> {
    Regex::with_flags(pattern, "u").ok()
}

/// Чего в схеме этот проверяющий не умеет: слово, которое ajv исполняет, а он нет, либо знакомое
/// слово не той формы. Негодную схему отвергает сам движок, своими словами.
pub fn unsupported(schema: &Value) -> Option<String> {
    let rules = match schema {
        Value::Bool(_) => return None,
        Value::Object(rules) => rules,
        _ => return Some("схема — не объект и не логическое значение".to_string()),
    };
    let size = |rule: &Value| rule.as_f64().is_some_and(|size| size >= 0.0 && size.fract() == 0.0);
    let schemas = |rule: &Value| rule.as_array().filter(|options| !options.is_empty()).map(|options| options.iter().find_map(unsupported));
    for (keyword, rule) in rules {
        // Внешний слой: `None` — форма слова не та; внутренний — изъян вложенной схемы.
        let inner: Option<Option<String>> = match keyword.as_str() {
            "type" => {
                let named = |name: &Value| name.as_str().is_some_and(|name| TYPES.contains(&name));
                (named(rule) || rule.as_array().is_some_and(|names| !names.is_empty() && names.iter().all(named))).then_some(None)
            }
            "enum" => rule.as_array().filter(|options| !options.is_empty()).map(|_| None),
            "required" => rule.as_array().filter(|names| names.iter().all(Value::is_string)).map(|_| None),
            "maximum" | "minimum" | "exclusiveMaximum" | "exclusiveMinimum" => rule.is_number().then_some(None),
            "multipleOf" => rule.as_f64().filter(|step| *step > 0.0).map(|_| None),
            "maxLength" | "minLength" | "maxItems" | "minItems" => size(rule).then_some(None),
            "uniqueItems" => rule.is_boolean().then_some(None),
            "pattern" => rule.as_str().and_then(compile).map(|_| None),
            "$schema" => rule.as_str().filter(|dialect| dialect.trim_end_matches('#') == "https://json-schema.org/draft/2020-12/schema").map(|_| None),
            "anyOf" | "oneOf" | "allOf" => schemas(rule),
            "not" | "if" | "then" | "else" | "items" | "contains" | "additionalProperties" => Some(unsupported(rule)),
            "properties" => rule.as_object().map(|fields| fields.values().find_map(unsupported)),
            // Слова, которые ajv исполняет, а этот проверяющий нет.
            "$ref" | "$dynamicRef" | "$recursiveRef" | "$dynamicAnchor" | "$recursiveAnchor" | "id" | "nullable" | "discriminator" | "patternProperties" | "propertyNames" | "minProperties" | "maxProperties"
            | "prefixItems" | "minContains" | "maxContains" | "dependencies" | "dependentRequired" | "dependentSchemas" | "unevaluatedProperties" | "unevaluatedItems" => None,
            // Пояснения и незнакомые слова ajv пропускает (`strict: false`).
            _ => Some(None),
        };
        match inner {
            None => return Some(format!("слово {keyword} в JSON Schema")),
            Some(Some(what)) => return Some(what),
            Some(None) => {}
        }
    }
    None
}

/// Почему схема сама негодна — в объёме, который замечает раскрытие.
pub fn schema_defect(schema: &Value) -> Option<String> {
    fn walk(node: &Value, path: &str) -> Option<String> {
        let rules = node.as_object()?;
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

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn messages(schema: Value, value: Value) -> Vec<String> {
        validate(&schema, &value).into_iter().map(|remark| format!("{} {}", remark.path, remark.message)).collect()
    }

    #[test]
    fn a_pattern_of_any_shape_is_executed() {
        let verdict = json!({ "type": "object", "properties": { "verdict": { "type": "string", "pattern": "^approved$" } } });
        assert_eq!(messages(verdict.clone(), json!({ "verdict": "rejected" })), ["/verdict must match pattern \"^approved$\""]);
        assert!(messages(verdict, json!({ "verdict": "approved" })).is_empty());
        assert!(messages(json!({ "pattern": "^\\p{Lu}(?=.*\\d)" }), json!("Щит 7")).is_empty());
        assert_eq!(messages(json!({ "pattern": "^\\p{Lu}(?=.*\\d)" }), json!("щит 7")).len(), 1);
    }

    #[test]
    fn a_condition_chooses_the_branch() {
        let schema = json!({ "if": { "properties": { "weight": { "const": "blocking" } }, "required": ["weight"] }, "then": { "properties": { "breaks": { "type": "string" } } }, "else": { "required": ["note"] } });
        assert_eq!(messages(schema.clone(), json!({ "weight": "blocking", "breaks": null })), ["/breaks must be string", " must match \"then\" schema"]);
        assert_eq!(messages(schema.clone(), json!({ "weight": "low" })), [" must have required property 'note'", " must match \"else\" schema"]);
        assert!(messages(schema, json!({ "weight": "low", "note": 1 })).is_empty());
    }

    /// Слово, которого проверяющий не знает, находится на любой глубине, и значение не проходит молча.
    #[test]
    fn a_word_out_of_reach_is_named_and_never_passes() {
        let out_of_reach = [
            json!({ "$ref": "#/$defs/verdict", "$defs": { "verdict": { "const": "ok" } } }),
            json!({ "patternProperties": { "^x": { "type": "string" } } }),
            json!({ "propertyNames": { "pattern": "^x" } }),
            json!({ "prefixItems": [{ "type": "string" }] }),
            json!({ "dependentRequired": { "a": ["b"] } }),
            json!({ "minProperties": 1 }),
            json!({ "maxProperties": 1 }),
            json!({ "unevaluatedProperties": false }),
            json!({ "contains": {}, "minContains": 2 }),
            json!({ "type": "string", "nullable": true }),
            json!({ "pattern": "(" }),
            json!({ "type": "strng" }),
            json!({ "minLength": "3" }),
            json!({ "$schema": "http://json-schema.org/draft-07/schema#" }),
        ];
        for schema in out_of_reach {
            assert!(unsupported(&schema).is_some(), "{schema}");
            for outer in [json!({ "properties": { "a": schema } }), json!({ "items": schema }), json!({ "allOf": [{ "not": schema }] }), json!({ "if": true, "then": schema })] {
                assert!(unsupported(&outer).is_some(), "{outer}");
                assert_eq!(validate(&outer, &json!({})).len(), 1, "{outer}");
            }
        }
        // Поле с именем слова — не слово, пояснения и незнакомые слова ajv пропускает.
        assert_eq!(unsupported(&json!({ "$id": "x", "title": "t", "format": "uri", "x-own": 1, "$defs": {}, "properties": { "$ref": { "type": "string" }, "if": {} } })), None);
    }

    /// Схемы поставки, которыми проверяются ответы агентов, исполнитель проверяет сам.
    #[test]
    fn shipped_answer_schemas_are_within_reach() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../schema");
        let mut seen = 0;
        for entry in std::fs::read_dir(dir).unwrap().flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if ["discuss-", "review-", "judge-", "design-"].iter().any(|prefix| name.starts_with(prefix)) && !name.contains("strategy") {
                let schema = serde_json::from_str(&std::fs::read_to_string(entry.path()).unwrap()).unwrap();
                assert_eq!(unsupported(&schema), None, "{name}");
                seen += 1;
            }
        }
        assert!(seen >= 9, "{seen}");
    }
}
