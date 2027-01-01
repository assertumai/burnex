//! Реестр проектов витрины (`/api/projects`): список, добавление по пути,
//! снятие. Правила те же, что в `src/parts/ui/projects.ts`.
//!
//! Системный диалог выбора папки (`/api/projects/pick`) не перенесён: его ведёт Node.

use std::fs;
use std::path::Path;

use burnex_base::units::js_trim;
use burnex_journal::{atomic_write, find_project_root, list_runs, project_key};
use serde_json::{Map, Value, json};

use crate::Refusal;

pub const REGISTRY_FILE: &str = "added-projects.json";

fn read_json(file: &Path) -> Option<Value> {
    serde_json::from_str(&fs::read_to_string(file).ok()?).ok()
}

/// Реестр добавленных проектов: ключ → путь и время добавления. `None` — файла
/// нет или он не читается: тогда показываются все проекты с прогонами.
fn read_registry(runs_root: &Path) -> Option<Vec<(String, String, String)>> {
    let Value::Object(raw) = read_json(&runs_root.join(REGISTRY_FILE))? else { return None };
    Some(raw.iter().filter_map(|(key, entry)| Some((key.clone(), entry.get("path")?.as_str()?.to_string(), entry.get("added_at").and_then(Value::as_str).unwrap_or_default().to_string()))).collect())
}

fn write_registry(runs_root: &Path, registry: &[(String, String, String)]) -> Result<(), Refusal> {
    let document: Map<String, Value> = registry.iter().map(|(key, path, added)| (key.clone(), json!({ "path": path, "added_at": added }))).collect();
    let text = serde_json::to_string_pretty(&document).map_err(Refusal::internal)?;
    fs::create_dir_all(runs_root).map_err(Refusal::internal)?;
    atomic_write(&runs_root.join(REGISTRY_FILE), &format!("{text}\n")).map_err(Refusal::internal)
}

/// Показанные проекты: ключ и путь. Реестр есть — только добавленные; нет — все каталоги корня прогонов.
pub fn shown_projects(runs_root: &Path) -> Vec<(String, Option<String>)> {
    if let Some(mut registry) = read_registry(runs_root) {
        registry.sort();
        return registry.into_iter().map(|(key, path, _)| (key, Some(path))).collect();
    }
    let index = read_json(&runs_root.join("projects.json")).unwrap_or_default();
    let mut keys: Vec<String> = fs::read_dir(runs_root).into_iter().flatten().flatten().filter(|entry| entry.path().is_dir()).filter_map(|entry| entry.file_name().into_string().ok()).collect();
    keys.sort();
    keys.into_iter()
        .map(|key| {
            let path = index.get(&key).and_then(|entry| entry.get("path")).and_then(Value::as_str).map(str::to_string);
            (key, path)
        })
        .collect()
}

fn view(runs_root: &Path, key: &str, path: &str, added: &str) -> Value {
    let runs = list_runs(runs_root, key);
    let mut view = Map::new();
    view.insert("key".into(), json!(key));
    view.insert("path".into(), json!(path));
    view.insert("exists".into(), json!(Path::new(path).exists()));
    view.insert("runs".into(), json!(runs.len()));
    if let Some(latest) = runs.first() {
        view.insert("latestRun".into(), json!(latest));
    }
    if !added.is_empty() {
        view.insert("addedAt".into(), json!(added));
    }
    Value::Object(view)
}

/// Модель экрана проектов. `now` — момент ответа в виде ISO.
pub fn build_projects(runs_root: &Path, now: &str) -> Value {
    let registry = read_registry(runs_root);
    let mut added = registry.clone().unwrap_or_default();
    added.sort();
    let projects: Vec<Value> = added.iter().map(|(key, path, added)| view(runs_root, key, path, added)).collect();
    json!({ "registered": registry.is_some(), "projects": projects, "generatedAt": now })
}

/// Добавить проект по пути папки; ключ считается от корня проекта. Возвращает запись проекта.
pub fn add_project(runs_root: &Path, raw_path: &str, now: &str) -> Result<Value, Refusal> {
    let path = js_trim(raw_path);
    if !path.starts_with('/') {
        return Err(Refusal::bad(format!("Project path must be absolute: {raw_path}")));
    }
    if !Path::new(path).is_dir() {
        return Err(Refusal::bad(format!("Project path is not an existing directory: {path}")));
    }
    let root = find_project_root(Path::new(path));
    let key = project_key(&root);
    let mut registry = read_registry(runs_root).unwrap_or_default();
    if !registry.iter().any(|(known, ..)| *known == key) {
        registry.push((key.clone(), root.to_string_lossy().into_owned(), now.to_string()));
    }
    write_registry(runs_root, &registry)?;
    let (_, path, added) = registry.iter().find(|(known, ..)| *known == key).ok_or_else(|| Refusal::internal("запись проекта не найдена"))?;
    Ok(view(runs_root, &key, path, added))
}

/// Снять проект с витрины. Журнал его прогонов остаётся на диске.
pub fn remove_project(runs_root: &Path, key: &str) -> Result<(), Refusal> {
    let mut registry = read_registry(runs_root).unwrap_or_default();
    let before = registry.len();
    registry.retain(|(known, ..)| known != key);
    if registry.len() == before {
        return Err(Refusal::bad(format!("Project {key} is not in the added projects registry")));
    }
    write_registry(runs_root, &registry)
}

/// Тело запроса экрана: `POST /api/projects` (`{ path }`) и `DELETE /api/projects` (`{ key }`).
/// Ответ — модель экрана после изменения, как у Node.
pub fn change_projects(runs_root: &Path, method: &str, body: &str, now: &str) -> Result<Value, Refusal> {
    let field = if method == "DELETE" { "key" } else { "path" };
    let raw: Value = serde_json::from_str(if body.is_empty() { "{}" } else { body }).map_err(|_| Refusal::bad("Request body is not valid JSON"))?;
    let value = match raw.as_object() {
        Some(fields) if fields.len() == 1 => fields.get(field).and_then(Value::as_str).filter(|value| !value.is_empty()),
        _ => None,
    };
    let Some(value) = value else { return Err(Refusal::bad(format!("Request body does not match the format: {field}"))) };
    if method == "DELETE" { remove_project(runs_root, value)? } else { add_project(runs_root, value, now).map(drop)? }
    Ok(build_projects(runs_root, now))
}
