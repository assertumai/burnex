//! Экраны стратегий ревью и обсуждения (`/api/review-strategies`,
//! `/api/discussion-strategies`): файлы обоих слоёв с разбором и шагами,
//! которые их используют; сохранение и удаление файла. Правила те же, что в
//! `src/parts/ui/strategies.ts` и `src/parts/ui/screens/strategies.ts`.

use std::fs;
use std::path::{Path, PathBuf};

use burnex_document::model::StrategyUnresolved;
use burnex_document::paths::normalize;
use burnex_document::schema::{Kind, schema_of};
use burnex_document::strategy::{StrategyKind, StrategyLoad, describe_strategy_unresolved, layer_dirs, load_strategy};
use burnex_document::yaml_edit::edit;
use burnex_document::yaml_out::stringify;
use serde_json::{Map, Value, json};

use crate::Place;
use crate::settings::{is_slug, read_settings, tier_order};

/// Ответ с отказом: код и тело (`error`, при отказе формы — `rejected` и `at`).
pub type Failure = (u16, Value);

fn title(kind: StrategyKind) -> &'static str {
    if kind == StrategyKind::Review { "стратегия ревью" } else { "стратегия обсуждения" }
}

/// Каталоги слоёв: проектный — только когда демон знает свой проект.
fn dirs(kind: StrategyKind, place: &Place, project: Option<&Path>) -> Vec<(&'static str, String)> {
    let project_root = project.map(|root| root.to_string_lossy().into_owned()).unwrap_or_default();
    layer_dirs(kind, &project_root, &place.user_home.to_string_lossy()).into_iter().filter(|(layer, _)| *layer == "home" || project.is_some()).collect()
}

fn files(dir: &str) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir).into_iter().flatten().flatten().filter_map(|entry| entry.file_name().into_string().ok()).filter_map(|file| file.strip_suffix(".yml").map(str::to_string)).collect();
    names.sort_by(|left, right| tier_order(left, right));
    names
}

/// Что не так со стратегией: текст и место в документе. `document` — разобранный файл либо документ формы.
fn problem(kind: StrategyKind, load: &StrategyLoad, document: Option<&Value>) -> Option<Value> {
    let StrategyLoad::Unresolved { unresolved, .. } = load else { return None };
    Some(match unresolved {
        StrategyUnresolved::Invalid { at: Some(at), detail, .. } => json!({ "message": detail, "at": at }),
        StrategyUnresolved::Invalid { detail, .. } => {
            // Незнакомый ключ корня схема называет без места: местом служит сам ключ.
            let known = schema_of(if kind == StrategyKind::Review { Kind::ReviewStrategy } else { Kind::DiscussionStrategy }).get("properties").and_then(Value::as_object);
            let extra = document.and_then(Value::as_object).and_then(|fields| fields.keys().find(|key| known.is_some_and(|known| !known.contains_key(*key))));
            match extra {
                Some(key) => json!({ "message": detail, "at": key }),
                None => json!({ "message": detail }),
            }
        }
        StrategyUnresolved::NameMismatch { .. } => json!({ "message": describe_strategy_unresolved(unresolved, title(kind)), "at": "name" }),
        other => json!({ "message": describe_strategy_unresolved(other, title(kind)) }),
    })
}

fn real(path: &str) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| PathBuf::from(normalize(path)))
}

/// Шаги пайплайнов (карточки экрана пайплайнов), которые используют файл стратегии.
pub fn strategy_usage(kind: StrategyKind, pipelines: &[Value], path: &str) -> Vec<Value> {
    let (target, field) = (real(path), if kind == StrategyKind::Review { "reviewStrategy" } else { "discussStrategy" });
    let mut usage = Vec::new();
    for pipeline in pipelines {
        for job in pipeline["jobs"].as_array().into_iter().flatten() {
            for step in job["steps"].as_array().into_iter().flatten() {
                if step[field]["path"].as_str().is_some_and(|used| real(used) == target) {
                    usage.push(json!({ "pipeline": pipeline["name"], "file": pipeline["file"], "job": job["id"], "step": step["id"] }));
                }
            }
        }
    }
    usage
}

/// Модель экрана стратегий. `project` — проект, в котором поднят демон; `pipelines` — карточки его
/// пайплайнов. `None` — настройки не читаются, как у `read_settings`.
pub fn read_strategies(kind: StrategyKind, place: &Place, project: Option<&Path>, pipelines: &[Value], now: &str) -> Option<Value> {
    let backends = backend_names(place)?;
    let dirs = dirs(kind, place, project);
    let project_names: Vec<String> = dirs.iter().find(|(layer, _)| *layer == "project").map(|(_, dir)| files(dir)).unwrap_or_default();
    let home = place.user_home.to_string_lossy();
    let mut strategies = Vec::new();
    for (layer, dir) in &dirs {
        for name in files(dir) {
            let path = format!("{dir}/{name}.yml");
            // Файл исчез между чтением каталога и его самого.
            let Ok(bytes) = fs::read(&path) else { continue };
            let text = String::from_utf8_lossy(&bytes).into_owned();
            let document: Value = yaml_serde::from_str(&text).unwrap_or(Value::Null);
            let error = problem(kind, &load_strategy(kind, &name, &path, layer, &backends, &home), Some(&document));
            let mut view = Map::new();
            view.insert("name".into(), json!(name));
            view.insert("layer".into(), json!(layer));
            view.insert("path".into(), json!(path));
            view.insert("text".into(), json!(text));
            if *layer == "home" && project_names.contains(&name) {
                view.insert("shadowed".into(), json!(true));
            }
            match error {
                Some(error) => view.insert("error".into(), error),
                None => view.insert("document".into(), document),
            };
            view.insert("usage".into(), json!(strategy_usage(kind, pipelines, &path)));
            strategies.push(Value::Object(view));
        }
    }
    let mut overview = Map::new();
    for (layer, dir) in &dirs {
        overview.insert(if *layer == "project" { "projectDir" } else { "homeDir" }.into(), json!(dir));
    }
    overview.insert("strategies".into(), json!(strategies));
    overview.insert("generatedAt".into(), json!(now));
    Some(Value::Object(overview))
}

fn backend_names(place: &Place) -> Option<Vec<String>> {
    Some(read_settings(place)?["backends"].as_array()?.iter().filter_map(|backend| backend["name"].as_str()).map(str::to_string).collect())
}

fn refusal(message: String, rejected: bool, at: Option<&str>) -> Failure {
    let mut body = Map::new();
    body.insert("error".into(), json!(message));
    if rejected {
        body.insert("rejected".into(), json!(true));
    }
    if let Some(at) = at {
        body.insert("at".into(), json!(at));
    }
    (400, Value::Object(body))
}

fn strategy_path(kind: StrategyKind, place: &Place, project: Option<&Path>, layer: &str, name: &str) -> Result<(String, String), Failure> {
    if !is_slug(name) {
        return Err(refusal(format!("Strategy name “{name}”: use lowercase letters, digits, hyphens or underscores; start with a letter"), true, Some("name")));
    }
    let Some((_, dir)) = dirs(kind, place, project).into_iter().find(|(known, _)| *known == layer) else { return Err(refusal("The daemon does not know its project: the project layer is unavailable".to_string(), false, None)) };
    Ok((format!("{dir}/{name}.yml"), dir))
}

/// Удалить файл стратегии (`DELETE ?layer=…&name=…`).
pub fn delete_strategy(kind: StrategyKind, place: &Place, project: Option<&Path>, layer: Option<&str>, name: Option<&str>) -> Result<Value, Failure> {
    let (Some(layer @ ("project" | "home")), Some(name)) = (layer, name) else { return Err((400, json!({ "error": "Name the layer and the strategy to delete" }))) };
    let (path, _) = strategy_path(kind, place, project, layer, name)?;
    match fs::remove_file(&path) {
        Ok(()) => Ok(json!({ "ok": true })),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Err(refusal(format!("Strategy {name} does not exist in the {layer} layer: {path}"), false, None)),
        Err(error) => Err((500, json!({ "error": error.to_string() }))),
    }
}

/// Сохранить стратегию из формы (`PUT`): новую либо, без `create`, правкой существующего файла —
/// его комментарии и вид записи остаются. `None` — настройки не читаются, как у `read_settings`.
pub fn save_strategy(kind: StrategyKind, place: &Place, project: Option<&Path>, body: &Value) -> Option<Result<Value, Failure>> {
    let fields = body.as_object();
    let shaped = fields.is_some_and(|fields| fields.keys().all(|key| ["layer", "name", "document", "create"].contains(&key.as_str())) && fields.get("create").is_none_or(Value::is_boolean));
    let (Some(layer @ ("project" | "home")), Some(name), Some(document), true) = (body["layer"].as_str(), body["name"].as_str(), body["document"].as_object(), shaped) else {
        return Some(Err((400, json!({ "error": "Request body must name a layer, a strategy name and its document" }))));
    };
    let backends = backend_names(place)?;
    let (path, dir) = match strategy_path(kind, place, project, layer, name) {
        Ok(found) => found,
        Err(failure) => return Some(Err(failure)),
    };
    let exists = Path::new(&path).exists();
    if body["create"] == true && exists {
        return Some(Err(refusal(format!("Strategy {name} already exists in the {layer} layer: {path}"), true, Some("name"))));
    }
    if body["create"] != true && !exists {
        return Some(Err(refusal(format!("Strategy {name} does not exist in the {layer} layer: {path}"), false, None)));
    }
    let document = Value::Object(document.clone());
    let edited = if exists { fs::read_to_string(&path).map_err(|error| error.to_string()).and_then(|source| edit(&source, &document)) } else { Ok(stringify(&document, &[])) };
    let text = match edited {
        Ok(text) => text,
        Err(reason) => return Some(Err(refusal(format!("The file cannot be edited by the form, edit it by hand: {reason}"), false, None))),
    };
    let failed = |error: std::io::Error| Some(Err((500, json!({ "error": error.to_string() }))));
    if let Err(error) = fs::create_dir_all(&dir) {
        return failed(error);
    }
    // Проверяется записанный файл: тот же разбор, что у раскрытия пайплайна.
    let temporary = format!("{path}.tmp");
    if let Err(error) = fs::write(&temporary, text) {
        return failed(error);
    }
    if let Some(found) = problem(kind, &load_strategy(kind, name, &temporary, layer, &backends, &place.user_home.to_string_lossy()), Some(&document)) {
        let _ = fs::remove_file(&temporary);
        return Some(Err(refusal(found["message"].as_str().unwrap_or_default().to_string(), true, found["at"].as_str())));
    }
    match fs::rename(&temporary, &path) {
        Ok(()) => Some(Ok(json!({ "path": path }))),
        Err(error) => failed(error),
    }
}
