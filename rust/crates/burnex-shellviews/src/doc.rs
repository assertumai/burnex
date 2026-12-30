//! Чтение и запись файлов слоёв YAML. Нынешний движок правит файл через
//! `Document` библиотеки `yaml` и сохраняет комментарии и вид записи
//! пользователя. Здесь правится только файл «простого вида» — тот, чей текст
//! совпадает с печатью собственного разбора (без комментариев, потоковой
//! записи и переносов): для него правка дерева значений даёт тот же текст.
//! Остальные файлы запись отдаёт Node ответом `NOT_PORTED`.

use std::fs;

use burnex_base::units::json_number;
use burnex_document::paths::dirname;
use burnex_document::yaml_out::stringify;
use serde_json::Value;

use crate::{NOT_PORTED, Refusal};

/// Числа как в JavaScript: целое значение — целым.
pub fn tidy(value: Value) -> Value {
    match value {
        Value::Number(number) if !number.is_i64() && !number.is_u64() => number.as_f64().map_or(Value::Number(number.clone()), json_number),
        Value::Array(items) => Value::Array(items.into_iter().map(tidy).collect()),
        Value::Object(fields) => Value::Object(fields.into_iter().map(|(key, field)| (key, tidy(field))).collect()),
        other => other,
    }
}

pub fn parse_yaml(text: &str) -> Result<Value, String> {
    yaml_serde::from_str::<Value>(text).map(tidy).map_err(|error| error.to_string())
}

fn not_ported(why: &str) -> Refusal {
    Refusal { status: NOT_PORTED, message: format!("Запись этого файла остаётся за Node: {why}"), file: None, at: None }
}

/// Есть ли в дереве то, что `Document` печатает иначе, чем печать значений:
/// пустой список или объект (разобранный узел помнит потоковую запись).
fn has_empty_collection(value: &Value) -> bool {
    match value {
        Value::Array(items) => items.is_empty() || items.iter().any(has_empty_collection),
        Value::Object(fields) => fields.is_empty() || fields.values().any(has_empty_collection),
        _ => false,
    }
}

/// Строка, которую `Document` перенёс бы (ширина строки 80) или записал блоком.
fn wraps(value: &Value) -> bool {
    let long = |text: &str| text.contains('\n') || (text.chars().count() > 40 && text.contains(char::is_whitespace));
    match value {
        Value::String(text) => long(text),
        Value::Array(items) => items.iter().any(wraps),
        Value::Object(fields) => fields.iter().any(|(key, field)| long(key) || wraps(field)),
        _ => false,
    }
}

/// Открыть файл слоя для правки: `None` — файла нет; иначе его дерево.
/// `what` — «Routes file» либо «Dashboard file» для текста отказа.
pub fn open_plain(path: &str, what: &str) -> Result<Option<Value>, Refusal> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(Refusal::burnex(format!("{what} cannot be read: {path}")).file(path)),
    };
    // Текст отказа разбора — слова библиотеки `yaml`: его называет Node.
    let value = parse_yaml(&text).map_err(|_| not_ported("файл не разбирается как YAML"))?;
    if has_empty_collection(&value) || wraps(&value) || stringify(&value, &[]) != text {
        return Err(not_ported("в файле есть комментарии или своя запись"));
    }
    Ok(Some(value))
}

/// Текст файла после правки.
pub fn print(value: &Value) -> Result<String, Refusal> {
    if wraps(value) {
        return Err(not_ported("длинная строка переносится"));
    }
    Ok(stringify(value, &[]))
}

fn io_refusal(error: &std::io::Error) -> Refusal {
    Refusal { status: 500, message: error.to_string(), file: None, at: None }
}

pub fn write_file(path: &str, text: &str) -> Result<(), Refusal> {
    fs::create_dir_all(dirname(path)).map_err(|error| io_refusal(&error))?;
    fs::write(path, text).map_err(|error| io_refusal(&error))
}

/// Запись через временный файл и переименование.
pub fn write_atomic(path: &str, text: &str) -> Result<(), Refusal> {
    fs::create_dir_all(dirname(path)).map_err(|error| io_refusal(&error))?;
    let temporary = format!("{path}.{}.tmp", std::process::id());
    fs::write(&temporary, text).map_err(|error| io_refusal(&error))?;
    fs::rename(&temporary, path).map_err(|error| io_refusal(&error))
}
