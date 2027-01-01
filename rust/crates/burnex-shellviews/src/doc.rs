//! Чтение и запись файлов слоёв YAML. Правится дерево значений, а текст файла — только там, где значение
//! изменилось (`yaml_edit`): комментарии и вид записи пользователя остаются.

use std::fs;

use burnex_base::units::json_number;
use burnex_document::paths::dirname;
use burnex_document::yaml_edit::edit;
use serde_json::Value;

use crate::Refusal;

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

/// Открыть файл слоя для правки: `None` — файла нет; иначе его дерево и текст.
/// `what` — «Routes file» либо «Dashboard file» для текста отказа.
pub fn open(path: &str, what: &str) -> Result<Option<(Value, String)>, Refusal> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(Refusal::burnex(format!("{what} cannot be read: {path}")).file(path)),
    };
    let value = parse_yaml(&text).map_err(|reason| Refusal::burnex(format!("{what} {path} is not valid YAML, write cancelled: {reason}")).file(path))?;
    Ok(Some((value, text)))
}

/// Текст файла после правки; `source` — его текст до неё.
pub fn print(path: &str, source: &str, value: &Value) -> Result<String, Refusal> {
    edit(source, value).map_err(|reason| Refusal::burnex(format!("{path} cannot be edited from the dashboard, edit it by hand: {reason}")).file(path))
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
