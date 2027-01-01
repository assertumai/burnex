//! Документ пайплайна: чистые функции — выражения условий, подстановки,
//! расписания, шаблоны, выходы работ. Каждая сверяется с реализацией TypeScript
//! общими векторами из `rust/vectors`.

pub mod agent_choice;
pub mod ajv;
pub mod config;
pub mod cron;
pub mod expand;
pub mod expr;
pub mod glob;
pub mod graph;
pub mod interpolate;
pub mod lint;
pub mod load;
pub mod lock;
pub mod model;
pub mod outputs;
pub mod packages;
pub mod params;
pub mod paths;
pub mod schema;
pub mod strategy;
pub mod target;
pub mod uses;
pub mod yaml_edit;
pub mod yaml_out;

use serde_json::Value;

/// Значение по пути так, как его находит JavaScript: поле объекта, элемент
/// списка по номеру, длина списка. Отсутствие — `None` (`undefined`), а не `null`.
pub(crate) enum Found<'a> {
    Value(&'a Value),
    /// Длина списка: у JSON такого значения нет, у JavaScript есть.
    Length(usize),
}

pub(crate) fn lookup<'a, S: AsRef<str>>(root: &'a Value, path: &[S]) -> Option<Found<'a>> {
    let mut cursor = Found::Value(root);
    for segment in path {
        let segment = segment.as_ref();
        cursor = match cursor {
            Found::Value(Value::Object(fields)) => Found::Value(fields.get(segment)?),
            Found::Value(Value::Array(items)) if segment == "length" => Found::Length(items.len()),
            // Номер элемента — только в каноническом виде: «01» в JavaScript не номер.
            Found::Value(Value::Array(items)) => Found::Value(items.get(segment.parse::<usize>().ok().filter(|index| index.to_string() == segment)?)?),
            _ => return None,
        };
    }
    Some(cursor)
}
