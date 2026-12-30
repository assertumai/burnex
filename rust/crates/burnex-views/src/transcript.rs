//! Разбор потока `stream-json` бэкенда Claude Code в записи хода агентского
//! шага — `src/parts/ui/transcript.ts`. Чистые функции от текста.

use serde_json::{Map, Value, json};

/// Разобрать текст в записи хода: `{ entries, carry }`. Последняя строка без
/// завершающего перевода не разбирается и возвращается остатком.
pub fn parse_transcript(text: &str) -> Value {
    let mut lines: Vec<&str> = text.split('\n').collect();
    let carry = lines.pop().unwrap_or_default();
    let entries: Vec<Value> = lines.into_iter().flat_map(parse_line).collect();
    json!({ "entries": entries, "carry": carry })
}

/// Свести вызовы инструментов с их исходами по идентификатору вызова.
pub fn merge_tool_outcomes(entries: &[Value]) -> Vec<Value> {
    let mut merged: Vec<Value> = Vec::new();
    let mut calls: Vec<(String, usize)> = Vec::new();
    for entry in entries {
        let id = entry["callId"].as_str().unwrap_or_default().to_string();
        match entry["kind"].as_str() {
            Some("tool_call") => {
                calls.retain(|(known, _)| *known != id);
                calls.push((id, merged.len()));
            }
            Some("tool_result") => {
                let index = calls.iter().find(|(known, _)| *known == id).map(|(_, index)| *index);
                if let Some(call) = index.and_then(|index| merged.get_mut(index)).filter(|call| call["kind"] == "tool_call" && call.get("outcome").is_none()) {
                    call["outcome"] = entry["outcome"].clone();
                    continue;
                }
            }
            _ => {}
        }
        merged.push(entry.clone());
    }
    merged
}

/// Значение, как его прочёл бы `JSON.parse`: любое число — число двойной точности,
/// целое печатается без дробной части.
fn as_js(value: Value) -> Value {
    match value {
        // Точное целое остаётся как записано; остальное идёт через двойную точность.
        Value::Number(number) if number.as_i64().is_some_and(|whole| whole.unsigned_abs() <= 1 << 53) => Value::Number(number),
        Value::Number(number) => number.as_f64().map_or(Value::Null, burnex_base::units::json_number),
        Value::Array(items) => items.into_iter().map(as_js).collect(),
        Value::Object(fields) => fields.into_iter().map(|(key, field)| (key, as_js(field))).collect(),
        other => other,
    }
}

fn raw(line: &str) -> Vec<Value> {
    vec![json!({ "kind": "raw", "line": line })]
}

fn content(record: &Value) -> &[Value] {
    record.get("message").and_then(|message| message.get("content")).and_then(Value::as_array).map_or(&[], Vec::as_slice)
}

fn parse_line(line: &str) -> Vec<Value> {
    let trimmed = burnex_base::units::js_trim(line);
    if trimmed.is_empty() {
        return Vec::new();
    }
    let Ok(record) = serde_json::from_str::<Value>(trimmed).map(as_js) else { return raw(line) };
    let kind = record.get("type").and_then(Value::as_str);
    let entries = match kind {
        Some("system") if record.get("subtype").and_then(Value::as_str) == Some("init") => vec![json!({ "kind": "session", "data": record })],
        Some("assistant") => content(&record).iter().filter_map(assistant_block).collect(),
        Some("user") => content(&record).iter().filter_map(user_block).collect(),
        Some("result") => {
            let mut entry = Map::new();
            entry.insert("kind".into(), json!("result"));
            if let Some(text) = record.get("result").and_then(Value::as_str) {
                entry.insert("text".into(), json!(text));
            }
            vec![Value::Object(entry)]
        }
        _ => Vec::new(),
    };
    if entries.is_empty() { raw(line) } else { entries }
}

fn assistant_block(item: &Value) -> Option<Value> {
    let word = |key: &str| item.get(key).and_then(Value::as_str);
    match word("type")? {
        "text" => Some(json!({ "kind": "reply", "text": word("text")?, "thinking": false })),
        "thinking" => Some(json!({ "kind": "reply", "text": word("thinking")?, "thinking": true })),
        "tool_use" => {
            let mut entry = Map::new();
            entry.insert("kind".into(), json!("tool_call"));
            entry.insert("callId".into(), json!(word("id")?));
            entry.insert("name".into(), json!(word("name")?));
            // Поля без значения `JSON.stringify` не пишет.
            if let Some(input) = item.get("input") {
                entry.insert("input".into(), input.clone());
            }
            Some(Value::Object(entry))
        }
        _ => None,
    }
}

fn user_block(item: &Value) -> Option<Value> {
    if item.get("type").and_then(Value::as_str) != Some("tool_result") {
        return None;
    }
    let mut outcome = Map::new();
    if let Some(content) = item.get("content") {
        outcome.insert("content".into(), content.clone());
    }
    outcome.insert("isError".into(), json!(item.get("is_error") == Some(&Value::Bool(true))));
    Some(json!({ "kind": "tool_result", "callId": item.get("tool_use_id")?.as_str()?, "outcome": outcome }))
}
