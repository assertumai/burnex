//! Проверка документа схемой. Схемы пайплайна, работы и файла конфигурации
//! выгружены из определений zod (`npm run vectors:rust`) и вшиты в программу:
//! правило формы остаётся одно, в TypeScript, а Rust его исполняет.
//!
//! Проверки, которые zod делает кодом (`refine`), в выгрузку не попадают и
//! переносятся отдельно, вместе с тем, что их использует.

use std::sync::LazyLock;

use serde_json::Value;

/// Какой документ проверяется.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Pipeline,
    Job,
    Config,
}

static PIPELINE: LazyLock<Value> = LazyLock::new(|| parse(include_str!("../schemas/pipeline.schema.json")));
static JOB: LazyLock<Value> = LazyLock::new(|| parse(include_str!("../schemas/job.schema.json")));
static CONFIG: LazyLock<Value> = LazyLock::new(|| parse(include_str!("../schemas/config.schema.json")));

fn parse(text: &str) -> Value {
    serde_json::from_str(text).unwrap_or(Value::Bool(false))
}

/// Схема документа.
pub fn schema_of(kind: Kind) -> &'static Value {
    match kind {
        Kind::Pipeline => &PIPELINE,
        Kind::Job => &JOB,
        Kind::Config => &CONFIG,
    }
}

/// Соответствует ли документ своей схеме.
pub fn conforms(kind: Kind, document: &Value) -> bool {
    is_valid(schema_of(kind), document)
}

/// Пробельный символ в понимании регулярных выражений JavaScript.
fn js_space(symbol: char) -> bool {
    symbol == '\u{feff}' || (symbol.is_whitespace() && symbol != '\u{85}')
}

fn word(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

/// Ответ шаблона схемы. Шаблонов немного, и каждый разобран вручную: так
/// программе не нужна библиотека регулярных выражений. `None` — шаблон незнаком.
pub fn pattern_matches(pattern: &str, text: &str) -> Option<bool> {
    let bytes = text.as_bytes();
    let lower = |byte: &u8| byte.is_ascii_lowercase() || byte.is_ascii_digit();
    let slug = |byte: &u8| lower(byte) || *byte == b'_' || *byte == b'-';
    Some(match pattern {
        r"\S" => text.chars().any(|symbol| !js_space(symbol)),
        "^[a-z][a-z0-9_-]*$" => bytes.first().is_some_and(u8::is_ascii_lowercase) && bytes.iter().all(slug),
        "^[a-z][a-z0-9_-]{0,63}$" => bytes.first().is_some_and(u8::is_ascii_lowercase) && bytes.iter().all(slug) && bytes.len() <= 64,
        "^[A-Z_][A-Z0-9_]*$" => {
            let upper = |byte: &u8| byte.is_ascii_uppercase() || *byte == b'_';
            bytes.first().is_some_and(upper) && bytes.iter().all(|byte| upper(byte) || byte.is_ascii_digit())
        }
        "^[A-Za-z_][A-Za-z0-9_]*$" => bytes.first().is_some_and(|byte| byte.is_ascii_alphabetic() || *byte == b'_') && bytes.iter().all(|byte| word(*byte)),
        "^(?!BURNEX_|STEPCAST_)" => !text.starts_with("BURNEX_") && !text.starts_with("STEPCAST_"),
        "^[A-Za-z0-9_-]+$" => !bytes.is_empty() && bytes.iter().all(|byte| word(*byte) || *byte == b'-'),
        r"^\.\S+$" => text.strip_prefix('.').is_some_and(|rest| !rest.is_empty() && !rest.chars().any(js_space)),
        "^[^.]+$" => !text.is_empty() && !text.contains('.'),
        r"^\$\{[^}]+\}$" => text.strip_prefix("${").and_then(|rest| rest.strip_suffix('}')).is_some_and(|inner| !inner.is_empty() && !inner.contains('}')),
        "^[a-z0-9]+(-[a-z0-9]+)*$" => text.split('-').all(|part| !part.is_empty() && part.bytes().all(|byte| lower(&byte))),
        _ => return None,
    })
}

fn same(left: &Value, right: &Value) -> bool {
    match (left.as_f64(), right.as_f64()) {
        (Some(left), Some(right)) => left == right,
        _ => left == right,
    }
}

fn has_type(name: &str, value: &Value) -> bool {
    match name {
        "string" => value.is_string(),
        "number" => value.is_number(),
        "integer" => value.as_f64().is_some_and(|number| number.fract() == 0.0),
        "boolean" => value.is_boolean(),
        "object" => value.is_object(),
        "array" => value.is_array(),
        "null" => value.is_null(),
        _ => false,
    }
}

/// Проходит ли значение схему. Незнакомое ключевое слово значение отклоняет:
/// молча пропустить правило опаснее, чем отказать.
pub fn is_valid(schema: &Value, value: &Value) -> bool {
    let rules = match schema {
        Value::Bool(pass) => return *pass,
        Value::Object(rules) => rules,
        _ => return false,
    };
    let bound = |rule: &Value, check: fn(f64, f64) -> bool| match (value.as_f64(), rule.as_f64()) {
        (Some(number), Some(limit)) => check(number, limit),
        _ => true,
    };
    let size = |rule: &Value, length: Option<usize>, check: fn(usize, usize) -> bool| match (length, rule.as_u64()) {
        (Some(length), Some(limit)) => check(length, limit as usize),
        _ => true,
    };
    let every = |list: &Value, check: &dyn Fn(&Value) -> bool| list.as_array().is_some_and(|options| options.iter().all(check));
    rules.iter().all(|(keyword, rule)| match keyword.as_str() {
        "$schema" | "description" | "title" | "default" => true,
        "type" => rule.as_str().is_some_and(|name| has_type(name, value)),
        "const" => same(rule, value),
        "enum" => rule.as_array().is_some_and(|options| options.iter().any(|option| same(option, value))),
        "anyOf" => rule.as_array().is_some_and(|options| options.iter().any(|option| is_valid(option, value))),
        "allOf" => every(rule, &|option| is_valid(option, value)),
        "not" => !is_valid(rule, value),
        "minLength" => size(rule, value.as_str().map(|text| text.encode_utf16().count()), |length, limit| length >= limit),
        "maxLength" => size(rule, value.as_str().map(|text| text.encode_utf16().count()), |length, limit| length <= limit),
        "pattern" => match (value.as_str(), rule.as_str()) {
            (Some(text), Some(pattern)) => pattern_matches(pattern, text).unwrap_or(false),
            _ => true,
        },
        "minimum" => bound(rule, |number, limit| number >= limit),
        "maximum" => bound(rule, |number, limit| number <= limit),
        "exclusiveMinimum" => bound(rule, |number, limit| number > limit),
        "exclusiveMaximum" => bound(rule, |number, limit| number < limit),
        "minItems" => size(rule, value.as_array().map(Vec::len), |length, limit| length >= limit),
        "maxItems" => size(rule, value.as_array().map(Vec::len), |length, limit| length <= limit),
        "minProperties" => size(rule, value.as_object().map(serde_json::Map::len), |length, limit| length >= limit),
        "items" => value.as_array().is_none_or(|items| items.iter().all(|item| is_valid(rule, item))),
        "required" => value.as_object().is_none_or(|fields| every(rule, &|name| name.as_str().is_some_and(|name| fields.contains_key(name)))),
        "propertyNames" => value.as_object().is_none_or(|fields| fields.keys().all(|name| is_valid(rule, &Value::String(name.clone())))),
        "properties" => match (value.as_object(), rule.as_object()) {
            (Some(fields), Some(declared)) => declared.iter().all(|(name, inner)| fields.get(name).is_none_or(|field| is_valid(inner, field))),
            _ => true,
        },
        "additionalProperties" => {
            let declared = rules.get("properties").and_then(Value::as_object);
            value.as_object().is_none_or(|fields| fields.iter().filter(|(name, _)| !declared.is_some_and(|known| known.contains_key(*name))).all(|(_, field)| is_valid(rule, field)))
        }
        _ => false,
    })
}
