//! Каталог виджетов поставки и установка виджета в проект:
//! `GET /api/widgets/catalog`, `POST /api/widgets/install`
//! (`src/parts/ui/widgets.ts`, `screens/widgets/server.ts`, `projects.ts`).
//!
//! Сборка модулей виджетов (`/widgets/<проект>/<id>.js`, esbuild), проверка их
//! импортов и состав виджетов проектов остаются за Node.

use std::fs;
use std::path::Path;

use burnex_base::units::js_number;
use burnex_document::config::resolve::cabinet_dir;
use burnex_document::paths::join;
use serde_json::{Value, json};

use crate::dashboards::dashboard_fingerprint;
use crate::routes::is_safe_segment;
use crate::zod::{self, Shape, text};
use crate::{Reply, read_body};

const WIDGET_EXTENSION: &str = ".tsx";

/// Каталог виджетов поставки: `<корень движка>/src/builtin/widgets`.
pub fn builtin_widgets_dir(engine_root: &Path) -> String {
    join(&[&engine_root.to_string_lossy(), "src", "builtin", "widgets"])
}

/// Идентификаторы виджетов верхнего уровня каталога, отсортированные.
fn list_widget_ids_in(dir: &str) -> Vec<String> {
    let mut ids: Vec<String> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_file()))
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter_map(|name| name.strip_suffix(WIDGET_EXTENSION).filter(|stem| !stem.is_empty()).map(str::to_string))
        .collect();
    ids.sort();
    ids
}

/// Первый абзац первого блочного комментария `/** … */` файла без звёздочек.
pub fn widget_description(source: &str) -> String {
    let Some(start) = source.find("/**") else { return String::new() };
    let body = &source[start + 3..];
    let Some(end) = body.find("*/") else { return String::new() };
    let mut paragraph: Vec<&str> = Vec::new();
    for line in body[..end].split('\n') {
        let unstarred = match line.trim_start().strip_prefix('*') {
            Some(rest) => rest.strip_prefix(char::is_whitespace).unwrap_or(rest),
            None => line,
        };
        let line = unstarred.trim();
        if line.is_empty() {
            if !paragraph.is_empty() {
                break;
            }
            continue;
        }
        paragraph.push(line);
    }
    paragraph.join(" ")
}

/// `GET /api/widgets/catalog`: виджеты поставки с описанием и версией-отпечатком.
pub fn widgets_catalog_get(engine_root: &Path) -> Reply {
    let dir = builtin_widgets_dir(engine_root);
    let mut widgets = Vec::new();
    for id in list_widget_ids_in(&dir) {
        let file = join(&[&dir, &format!("{id}{WIDGET_EXTENSION}")]);
        let (Some((mtime, size)), Ok(source)) = (dashboard_fingerprint(&file), fs::read_to_string(&file)) else { continue };
        widgets.push(json!({ "id": id, "description": widget_description(&source), "version": format!("{}:{}", js_number(mtime), js_number(size)) }));
    }
    Ok(json!({ "widgets": widgets }))
}

/// Корень проекта по ключу: реестр `added-projects.json`, без него — указатель `projects.json`.
fn project_path(runs_root: &str, key: &str) -> Option<String> {
    let read = |name: &str| fs::read_to_string(join(&[runs_root, name])).ok().and_then(|text| serde_json::from_str::<Value>(&text).ok());
    let path_in = |index: &Value| index.get(key).and_then(|entry| entry.get("path")).and_then(Value::as_str).map(str::to_string);
    match read("added-projects.json") {
        Some(Value::Object(registry)) => path_in(&Value::Object(registry)),
        _ if Path::new(&join(&[runs_root, key])).is_dir() => read("projects.json").as_ref().and_then(path_in),
        _ => None,
    }
}

/// `POST /api/widgets/install`: копия виджета поставки в `<проект>/.burnex/widgets/<id>.tsx`.
/// Тело отказа отдаётся целиком: у ответа 409 рядом с `error` стоит `file`.
pub fn widgets_install_post(runs_root: &str, engine_root: &Path, body: &str) -> Result<Value, (u16, Value)> {
    let raw = read_body(body).map_err(|(status, message)| (status, json!({ "error": message })))?;
    if !zod::is_valid(&Shape::Object(vec![("projectKey", text(), true), ("id", text(), true)]), &raw) {
        return Err((400, json!({ "error": "Request body must carry projectKey and id" })));
    }
    let (key, id) = (raw["projectKey"].as_str().unwrap_or_default(), raw["id"].as_str().unwrap_or_default());
    let Some(project) = project_path(runs_root, key).filter(|path| Path::new(path).exists()) else { return Err((404, json!({ "error": "Project not found" }))) };

    let source = join(&[&builtin_widgets_dir(engine_root), &format!("{id}{WIDGET_EXTENSION}")]);
    if !is_safe_segment(id) || !Path::new(&source).exists() {
        return Err((404, json!({ "error": format!("Widget “{id}” is not in the catalog") })));
    }
    let target_dir = join(&[&cabinet_dir(Path::new(&project)).to_string_lossy(), "widgets"]);
    let target = join(&[&target_dir, &format!("{id}{WIDGET_EXTENSION}")]);
    if Path::new(&target).exists() {
        return Err((409, json!({ "error": format!("Widget “{id}” already exists in this project"), "file": target })));
    }
    let io = |error: std::io::Error| (500, json!({ "error": error.to_string() }));
    fs::create_dir_all(&target_dir).map_err(io)?;
    fs::copy(&source, &target).map_err(io)?;
    Ok(json!({ "installed": { "projectKey": key, "id": id, "file": target } }))
}
