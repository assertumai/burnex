//! Решение с экрана (`POST /api/run/decision`): запрос проверяется по ожиданию
//! прогона, после чего решение записывает отсоединённая команда `burnex decide`
//! в каталоге проекта. Правила и ответы те же, что в `src/parts/ui/screens/decisions/server.ts`.

use std::path::Path;

use axum::http::StatusCode;
use burnex_journal::RunPaths;
use burnex_journal::decision::{Proposed, select_awaiting, validate};
use serde_json::{Map, Value};

use crate::schedule::{read_json, shown_projects};

/// Команда, которая запишет решение: каталог проекта и аргументы `burnex`.
#[derive(Debug, PartialEq)]
pub struct Launch {
    pub cwd: String,
    pub args: Vec<String>,
}

/// Имя проекта или прогона в адресе: один сегмент пути, без выхода наверх.
fn safe_segment(value: &str) -> bool {
    !value.is_empty() && !value.contains("..") && !value.contains(['/', '\\'])
}

/// Проверить запрос решения. Отказ — код ответа и текст ошибки.
pub fn accept(runs_root: &Path, body: &[u8]) -> Result<Launch, (StatusCode, String)> {
    let refuse = |status, message: &str| Err((status, message.to_string()));
    let Ok(raw) = serde_json::from_slice::<Value>(if body.is_empty() { b"{}" } else { body }) else {
        return refuse(StatusCode::BAD_REQUEST, "Request body is not valid JSON");
    };
    // Поля — непустые строки, лишних нет; `run` и `outcome` обязательны.
    let fields = raw.as_object().filter(|fields| fields.iter().all(|(key, value)| matches!(key.as_str(), "run" | "outcome" | "step" | "reason" | "from") && value.as_str().is_some_and(|text| !text.is_empty())));
    let text = |fields: &Map<String, Value>, key: &str| fields.get(key).and_then(Value::as_str).map(str::to_string);
    let Some((fields, run, outcome)) = fields.and_then(|fields| Some((fields, text(fields, "run")?, text(fields, "outcome")?))) else {
        return refuse(StatusCode::BAD_REQUEST, "Request body does not match the format: run, outcome and, optionally, step, reason, from");
    };
    let (step, reason, from) = (text(fields, "step"), text(fields, "reason"), text(fields, "from"));

    let parts: Vec<&str> = run.split('/').filter(|part| !part.is_empty()).collect();
    let [key, run_id] = parts[..] else { return refuse(StatusCode::BAD_REQUEST, "run must look like <project>/<run>") };
    if !safe_segment(key) || !safe_segment(run_id) {
        return refuse(StatusCode::BAD_REQUEST, "run must look like <project>/<run>");
    }
    let Some(cwd) = shown_projects(runs_root).into_iter().find(|(shown, _)| shown == key).and_then(|(_, path)| path) else {
        return Err((StatusCode::BAD_REQUEST, format!("Project {key} is unknown to the projects.json index")));
    };
    let Some(status) = read_json(&RunPaths::new(runs_root, key, run_id).status()) else {
        return Err((StatusCode::NOT_FOUND, format!("Run {run_id} not found")));
    };

    let awaiting = status["awaiting"].as_array().map_or(&[][..], Vec::as_slice);
    let proposed = Proposed { outcome: &outcome, reason: reason.as_deref(), restart_from: from.as_deref() };
    let checked = select_awaiting(awaiting, step.as_deref()).and_then(|found| validate(found["outcomes"].as_object().unwrap_or(&Map::new()), proposed, None));
    if let Err(refusal) = checked {
        return Err((StatusCode::BAD_REQUEST, refusal.message));
    }

    let mut args = vec!["decide".to_string(), run_id.to_string(), outcome];
    for (flag, value) in [("--step", step), ("--reason", reason), ("--from", from)] {
        args.extend(value.into_iter().flat_map(|value| [flag.to_string(), value]));
    }
    Ok(Launch { cwd, args })
}
