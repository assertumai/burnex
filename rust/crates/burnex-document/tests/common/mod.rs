//! Сравнение значений JSON с указанием первого места расхождения.

use serde_json::Value;

/// Первое расхождение: путь и оба значения. `None` — значения равны.
pub fn diff(got: &Value, expected: &Value) -> Option<String> {
    fn walk(got: &Value, expected: &Value, path: &str) -> Option<String> {
        match (got, expected) {
            (Value::Object(left), Value::Object(right)) => {
                for (key, value) in left {
                    match right.get(key) {
                        Some(other) => {
                            if let Some(found) = walk(value, other, &format!("{path}/{key}")) {
                                return Some(found);
                            }
                        }
                        None => return Some(format!("{path}/{key}: лишнее у Rust: {value}")),
                    }
                }
                right.iter().find(|(key, _)| !left.contains_key(*key)).map(|(key, value)| format!("{path}/{key}: нет у Rust: {value}"))
            }
            (Value::Array(left), Value::Array(right)) => {
                for (index, (value, other)) in left.iter().zip(right).enumerate() {
                    if let Some(found) = walk(value, other, &format!("{path}/{index}")) {
                        return Some(found);
                    }
                }
                (left.len() != right.len()).then(|| format!("{path}: длина {} у Rust, {} у TypeScript", left.len(), right.len()))
            }
            _ => (got != expected).then(|| format!("{path}:\n  Rust:       {got}\n  TypeScript: {expected}")),
        }
    }
    walk(got, expected, "")
}
