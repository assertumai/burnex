//! Экран «Предложения»: обзор очереди всех проектов, событие потока, отпечаток
//! каталога очереди (`src/parts/ui/proposals.ts`) и маршрут `/api/proposals`
//! (`src/parts/ui/screens/proposals/server.ts`) — чистыми функциями с JSON.

use std::path::Path;

use anyhow::Result;
use burnex_base::Fault;
use burnex_base::units::js_number;
use burnex_document::config::resolve::{ResolveOptions, resolve_config};
use serde_json::{Value, json};

use crate::proposals::{accept_proposal, list_proposal_files, mtime_ms, proposals_dir_path, read_proposals_dir, reject_proposal, resolve_proposal_target};
use crate::text::{js_cmp, read_text};

fn read_json(file: &Path) -> Option<Value> {
    serde_json::from_slice(&std::fs::read(file).ok()?).ok()
}

/// Показанные проекты: ключ и путь. Реестр добавленных вручную, без него — все каталоги корня прогонов.
fn shown_projects(runs_root: &Path) -> Vec<(String, Option<String>)> {
    if let Some(Value::Object(registry)) = read_json(&runs_root.join("added-projects.json")) {
        let mut shown: Vec<(String, Option<String>)> = registry.iter().filter_map(|(key, entry)| Some((key.clone(), Some(entry.get("path")?.as_str()?.to_string())))).collect();
        shown.sort_by(|left, right| js_cmp(&left.0, &right.0));
        return shown;
    }
    let index = read_json(&runs_root.join("projects.json")).unwrap_or_default();
    let mut keys: Vec<String> = std::fs::read_dir(runs_root).into_iter().flatten().flatten().filter(|entry| entry.path().is_dir()).filter_map(|entry| entry.file_name().into_string().ok()).collect();
    keys.sort_by(|left, right| js_cmp(left, right));
    keys.into_iter()
        .map(|key| {
            let path = index.get(&key).and_then(|entry| entry.get("path")).and_then(Value::as_str).map(str::to_string);
            (key, path)
        })
        .collect()
}

/// Очередь предложений каждого проекта с известным путём:
/// `{ projects: [{ projectKey, records, invalid }] }`. Проект без каталога
/// очереди — законное состояние, пустой раздел, не пропуск.
pub fn build_proposals(runs_root: &Path) -> Result<Value> {
    let mut projects = Vec::new();
    for (key, path) in shown_projects(runs_root) {
        let Some(path) = path.filter(|path| Path::new(path).exists()) else { continue };
        let read = read_proposals_dir(Path::new(&path))?;
        projects.push(json!({ "projectKey": key, "records": read.records, "invalid": read.invalid }));
    }
    Ok(json!({ "projects": projects }))
}

/// Обзор очереди в форме события потока: содержимое записей снимается,
/// остальное идёт как есть — поток несёт только состав очереди.
pub fn proposals_stream_payload(overview: &Value) -> Value {
    let projects: Vec<Value> = overview["projects"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|project| {
            let records: Vec<Value> = project["records"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|record| {
                    let mut record = record.clone();
                    if let Some(fields) = record.as_object_mut() {
                        fields.shift_remove("content");
                    }
                    record
                })
                .collect();
            json!({ "projectKey": project["projectKey"], "records": records, "invalid": project["invalid"] })
        })
        .collect();
    json!({ "projects": projects })
}

/// Отпечаток каталога очереди проекта — имя и время правки с размером каждой
/// записи. Отсутствие каталога — законное состояние отпечатка.
pub fn proposals_dir_fingerprint(project: &Path) -> String {
    let dir = proposals_dir_path(project);
    let Some(files) = list_proposal_files(&dir) else { return "-".to_string() };
    if files.is_empty() {
        return "empty".to_string();
    }
    let marks: Vec<String> = files
        .iter()
        .map(|name| match std::fs::metadata(dir.join(name)) {
            Ok(meta) => format!("{name}:{}:{}", js_number(mtime_ms(&meta)), meta.len()),
            Err(_) => format!("{name}:-"),
        })
        .collect();
    marks.join(",")
}

/// Содержимое цели сейчас — `null`, если файла нет либо цель не разрешилась.
fn current_content_of(project: &Path, target: &str) -> Value {
    match resolve_proposal_target(project, target) {
        Ok(resolved) if resolved.absolute_path.exists() => read_text(&resolved.absolute_path).map_or(Value::Null, Value::String),
        _ => Value::Null,
    }
}

/// `GET /api/proposals`: записи всех проектов вместе с текущим содержимым цели
/// и действующим режимом доставки. Неразбираемая конфигурация одного проекта не
/// гасит очередь остальных: причина идёт негодной записью, режим считается `queue`.
pub fn proposals_get(runs_root: &Path, user_home: &Path, burnex_home: &Path) -> Result<Value> {
    let overview = build_proposals(runs_root)?;
    let shown = shown_projects(runs_root);
    let mut projects = Vec::new();
    for project in overview["projects"].as_array().into_iter().flatten() {
        let Some(path) = shown.iter().find(|(key, _)| project["projectKey"] == key.as_str()).and_then(|(_, path)| path.as_deref()) else { continue };
        let options = ResolveOptions { cwd: Path::new(path).to_path_buf(), home: user_home.to_path_buf(), global_path: Some(burnex_home.join("config.yml")), ..ResolveOptions::default() };
        let mut invalid = project["invalid"].as_array().cloned().unwrap_or_default();
        let mode = match resolve_config(&options) {
            Ok(resolved) => resolved.config.project.proposals,
            Err(fault) => {
                invalid.push(json!({ "file": ".burnex/config.yml", "reason": format!("project configuration cannot be parsed, delivery mode falls back to queue: {}", fault.message) }));
                "queue".to_string()
            }
        };
        let records: Vec<Value> = project["records"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|record| {
                let mut record = record.clone();
                record["currentContent"] = current_content_of(Path::new(path), record["target"].as_str().unwrap_or_default());
                record
            })
            .collect();
        projects.push(json!({ "projectKey": project["projectKey"], "projectPath": path, "mode": mode, "records": records, "invalid": invalid }));
    }
    Ok(json!({ "projects": projects }))
}

/// `POST /api/proposals`: решить одну названную запись. Возвращает код ответа и тело.
pub fn proposals_post(runs_root: &Path, body: &str) -> (u16, Value) {
    let Ok(raw) = serde_json::from_str::<Value>(if body.is_empty() { "{}" } else { body }) else {
        return (400, json!({ "error": "Request body is not valid JSON" }));
    };
    let filled = |key: &str| raw.get(key).and_then(Value::as_str).filter(|text| !text.is_empty());
    let (Some(project), Some(id), Some(decision)) = (filled("project"), filled("id"), filled("decision").filter(|decision| matches!(*decision, "accept" | "reject"))) else {
        return (400, json!({ "error": "Request body does not match the format: project, id and decision (accept|reject)" }));
    };
    if raw.as_object().is_none_or(|fields| fields.len() != 3) {
        return (400, json!({ "error": "Request body does not match the format: project, id and decision (accept|reject)" }));
    }
    let Some(path) = shown_projects(runs_root).into_iter().find(|(key, _)| key == project).and_then(|(_, path)| path) else {
        return (400, json!({ "error": format!("Project {project} is unknown to the projects.json index") }));
    };
    let decided = if decision == "accept" { accept_proposal(Path::new(&path), id, None) } else { reject_proposal(Path::new(&path), id, None) };
    match decided {
        Ok(record) => (200, json!({ "ok": true, "record": record })),
        Err(error) => match error.downcast_ref::<Fault>() {
            Some(fault) => (400, json!({ "error": fault.message })),
            None => (500, json!({ "error": error.to_string() })),
        },
    }
}
