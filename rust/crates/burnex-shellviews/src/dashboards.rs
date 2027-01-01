//! Дашборды: `GET`/`POST /api/dashboards` (`src/parts/ui/dashboards.ts`,
//! `dashboardsFile.ts`, `dashboards/row.ts`).

use std::fs;
use std::path::Path;
use std::time::UNIX_EPOCH;

use burnex_document::config::resolve::{cabinet_dir, home_root};
use burnex_document::packages::{PackageLayer, active_packages, build_package_index};
use burnex_document::paths::join;
use serde_json::{Map, Value, json};

use crate::doc::{open, parse_yaml, print, write_file};
use crate::routes::is_safe_segment;
use crate::zod::{self, Shape, int, list, number, text};
use crate::{Refusal, Reply, Roots, read_body};

const DASHBOARD_EXTENSION: &str = ".yml";
const DASHBOARDS_DIR_NAME: &str = "dashboards";

fn param_key(key: &str) -> Option<String> {
    key.is_empty().then(|| "Too small: expected string to have >=1 characters".to_string())
}

fn document_shape() -> Shape {
    let at = Shape::Object(vec![("column", int(0), true), ("row", int(0), true), ("width", int(1), true), ("height", int(1), true)]);
    let scalar = Shape::Union(vec![Shape::Text { min: 0, max: None, check: None }, number(), Shape::Flag]);
    let cell = Shape::Object(vec![
        ("id", text(), true),
        ("widget", text(), true),
        ("at", at, true),
        ("title", text(), false),
        ("params", Shape::Record { key: param_key, value: Box::new(scalar) }, false),
    ]);
    Shape::Object(vec![("title", text(), false), ("grid", Shape::Object(vec![("columns", int(1), false)]), false), ("cells", list(cell), true)])
}

/// Документ после разбора: поля в порядке схемы, сетка по умолчанию — 12 колонок.
fn parsed_document(raw: &Value) -> Value {
    let parsed = zod::parsed(&document_shape(), raw);
    let columns = parsed.get("grid").and_then(|grid| grid.get("columns")).cloned().unwrap_or(json!(12));
    let mut out = Map::new();
    if let Some(title) = parsed.get("title") {
        out.insert("title".to_string(), title.clone());
    }
    out.insert("grid".to_string(), json!({ "columns": columns }));
    out.insert("cells".to_string(), parsed["cells"].clone());
    Value::Object(out)
}

/// Отказ, которому достаточно самого документа: повтор `id`, ячейка вне сетки, наложение.
fn check_document(document: &Value) -> Result<(), (String, Vec<String>)> {
    let cells: Vec<&Value> = document["cells"].as_array().into_iter().flatten().collect();
    let id = |cell: &Value| cell["id"].as_str().unwrap_or_default().to_string();
    let at = |cell: &Value, key: &str| cell["at"][key].as_f64().unwrap_or(0.0);
    let shown = |cell: &Value, key: &str| cell["at"][key].to_string();
    for (index, cell) in cells.iter().enumerate() {
        if cells[..index].iter().any(|earlier| id(earlier) == id(cell)) {
            return Err((format!("Cell {} is repeated", id(cell)), vec![id(cell)]));
        }
    }
    let columns = &document["grid"]["columns"];
    for cell in &cells {
        if at(cell, "column") < 0.0 || at(cell, "column") + at(cell, "width") > columns.as_f64().unwrap_or(0.0) {
            let message = format!("Cell {} (column {}, width {}) exceeds the grid of {columns} columns", id(cell), shown(cell, "column"), shown(cell, "width"));
            return Err((message, vec![id(cell)]));
        }
    }
    for (index, a) in cells.iter().enumerate() {
        for b in &cells[index + 1..] {
            let right = |cell: &Value| at(cell, "column") + at(cell, "width");
            let bottom = |cell: &Value| at(cell, "row") + at(cell, "height");
            if at(a, "column") < right(b) && at(b, "column") < right(a) && at(a, "row") < bottom(b) && at(b, "row") < bottom(a) {
                return Err((format!("Cells {} and {} overlap in the grid", id(a), id(b)), vec![id(a), id(b)]));
            }
        }
    }
    Ok(())
}

fn dashboard_path(dir: &str, id: &str) -> String {
    join(&[dir, &format!("{id}{DASHBOARD_EXTENSION}")])
}

/// Идентификаторы дашбордов верхнего уровня каталога, отсортированные.
fn list_dashboard_ids(dir: &str) -> Vec<String> {
    let mut ids: Vec<String> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_file()))
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter_map(|name| name.strip_suffix(DASHBOARD_EXTENSION).filter(|stem| !stem.is_empty() && !stem.chars().all(|symbol| symbol == '.')).map(str::to_string))
        .collect();
    ids.sort();
    ids
}

fn parse_dashboard_document(path: &str) -> Result<Value, Refusal> {
    let text = fs::read_to_string(path).map_err(|_| Refusal::burnex(format!("Dashboard file cannot be read: {path}")).file(path))?;
    let raw = parse_yaml(&text).map_err(|_| Refusal::burnex(format!("Dashboard file is not valid YAML: {path}")).file(path))?;
    if let Some(failure) = zod::explain(&document_shape(), &raw) {
        return Err(Refusal::burnex(format!("Dashboard file {path} does not match the format: {}", failure.message)).file(path).at(failure.at));
    }
    Ok(parsed_document(&raw))
}

enum SearchLayer {
    Free { layer: &'static str, dir: String },
    Packages { layer: &'static str, packages: Vec<(String, String)> },
}

/// Слои в порядке поиска: свободный проект, пакеты проекта, свободный home, пакеты home.
fn search_layers(roots: &Roots) -> Vec<SearchLayer> {
    let home = home_root(&roots.home).to_string_lossy().into_owned();
    let project = roots.project();
    let index = build_package_index(project.as_deref(), &join(&[&home, "config.yml"]));
    let packages_of = |layer: PackageLayer| active_packages(&index, layer).map(|entry| (entry.name.clone(), join(&[&entry.dir, DASHBOARDS_DIR_NAME]))).collect();
    let mut layers = Vec::new();
    if let Some(project) = &project {
        layers.push(SearchLayer::Free { layer: "project", dir: project_dashboards_dir(project) });
    }
    layers.push(SearchLayer::Packages { layer: "project", packages: packages_of(PackageLayer::Project) });
    layers.push(SearchLayer::Free { layer: "home", dir: join(&[&home, DASHBOARDS_DIR_NAME]) });
    layers.push(SearchLayer::Packages { layer: "home", packages: packages_of(PackageLayer::Home) });
    layers
}

fn project_dashboards_dir(project_root: &str) -> String {
    join(&[&cabinet_dir(Path::new(project_root)).to_string_lossy(), DASHBOARDS_DIR_NAME])
}

struct Located {
    layer: &'static str,
    path: String,
    package: Option<String>,
    conflict: Option<[String; 2]>,
}

/// Первый слой по порядку поиска, где есть дашборд `id`; конфликт слоя пакетов останавливает поиск.
fn locate(id: &str, layers: &[SearchLayer]) -> Option<Located> {
    for layer in layers {
        match layer {
            SearchLayer::Free { layer, dir } => {
                if list_dashboard_ids(dir).iter().any(|known| known == id) {
                    return Some(Located { layer, path: dashboard_path(dir, id), package: None, conflict: None });
                }
            }
            SearchLayer::Packages { layer, packages } => {
                let found: Vec<(&String, String)> = packages.iter().map(|(package, dir)| (package, dashboard_path(dir, id))).filter(|(_, path)| Path::new(path).exists()).collect();
                if let Some((package, path)) = found.first() {
                    let conflict = found.get(1).map(|(second, _)| [(*package).clone(), (*second).clone()]);
                    return Some(Located { layer, path: path.clone(), package: Some((*package).clone()), conflict });
                }
            }
        }
    }
    None
}

/// Действующий состав: дашборды и отказы, каждый с файлом-источником.
fn build(roots: &Roots) -> (Vec<Value>, Vec<Value>) {
    let layers = search_layers(roots);
    let mut ids: Vec<String> = Vec::new();
    for layer in &layers {
        match layer {
            SearchLayer::Free { dir, .. } => ids.extend(list_dashboard_ids(dir)),
            SearchLayer::Packages { packages, .. } => packages.iter().for_each(|(_, dir)| ids.extend(list_dashboard_ids(dir))),
        }
    }
    ids.sort();
    ids.dedup();

    let (mut dashboards, mut failures) = (Vec::new(), Vec::new());
    for id in ids {
        let Some(located) = locate(&id, &layers) else { continue };
        let mut entry = Map::new();
        entry.insert("id".to_string(), json!(id));
        entry.insert("layer".to_string(), json!(located.layer));
        if let Some(package) = &located.package {
            entry.insert("package".to_string(), json!(package));
        }
        entry.insert("file".to_string(), json!(located.path));
        let outcome = match &located.conflict {
            Some([first, second]) => Err(Refusal::burnex(format!("Dashboard {id} is provided by two packages of one layer: {first} and {second}"))),
            None => parse_dashboard_document(&located.path).and_then(|document| match check_document(&document) {
                Ok(()) => Ok(document),
                Err((message, cells)) => Err(Refusal::burnex(format!("Dashboard {id} ({}): {message}", located.path)).at(Some(cells.join(", ")))),
            }),
        };
        match outcome {
            Ok(document) => {
                entry.insert("document".to_string(), document);
                dashboards.push(Value::Object(entry));
            }
            Err(refusal) => {
                entry.insert("reason".to_string(), json!(refusal.message));
                if let Some(at) = refusal.at {
                    entry.insert("at".to_string(), json!(at));
                }
                failures.push(Value::Object(entry));
            }
        }
    }
    (dashboards, failures)
}

/// Отпечаток каталога дашбордов: имя, время правки и размер каждого файла;
/// каталога нет — `-`, пуст — `empty` (`dashboardsDirFingerprint`).
fn dir_fingerprint(dir: &str) -> String {
    if !Path::new(dir).exists() {
        return "-".to_string();
    }
    let ids = list_dashboard_ids(dir);
    if ids.is_empty() {
        return "empty".to_string();
    }
    let parts: Vec<String> = ids.iter().map(|id| crate::stat_part(&dashboard_path(dir, id))).collect();
    parts.join(",")
}

/// Отпечаток состава дашбордов: каталоги дома и проекта, каталог каждого
/// действующего пакета и состав самих пакетов (`dashboardsFingerprint`,
/// `daemon/watcher.ts`). Сдвиг отпечатка — повод пересобрать состав.
pub fn dashboards_fingerprint(roots: &Roots) -> String {
    let index = crate::packages::package_index(roots);
    let home = dir_fingerprint(&join(&[&home_root(&roots.home).to_string_lossy(), DASHBOARDS_DIR_NAME]));
    let project = roots.project().map_or("-".to_string(), |project| dir_fingerprint(&project_dashboards_dir(&project)));
    let packages: Vec<String> = index.packages.iter().filter(|entry| entry.manifest.is_ok() && !entry.shadowed).map(|entry| format!("{}/{}:{}", entry.layer.name(), entry.name, dir_fingerprint(&join(&[&entry.dir, DASHBOARDS_DIR_NAME])))).collect();
    format!("{home}|{project}|{}|{}", packages.join(","), crate::packages::packages_fingerprint(&index))
}

/// `GET /api/dashboards`: действующие дашборды и отказы файлов.
pub fn dashboards_get(roots: &Roots) -> Reply {
    let (dashboards, failures) = build(roots);
    Ok(json!({ "dashboards": dashboards, "failures": failures }))
}

fn writable_path(layer: &str, id: &str, roots: &Roots, from_package: bool) -> Result<String, Refusal> {
    if !is_safe_segment(id) {
        return Err(Refusal::burnex(format!("Dashboard id {id} is invalid")));
    }
    if layer == "home" && !from_package {
        return Ok(dashboard_path(&join(&[&home_root(&roots.home).to_string_lossy(), DASHBOARDS_DIR_NAME]), id));
    }
    match roots.project() {
        Some(project) => Ok(dashboard_path(&project_dashboards_dir(&project), id)),
        None => Err(Refusal::burnex("The daemon does not know the project root: there is nowhere to write the project dashboards layer".to_string())),
    }
}

/// Отпечаток файла — `mtimeMs` и размер, как их отдаёт `fs.statSync` в Node.
pub fn dashboard_fingerprint(path: &str) -> Option<(f64, f64)> {
    let meta = fs::metadata(path).ok()?;
    let modified = meta.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
    Some((modified.as_secs() as f64 * 1000.0 + f64::from(modified.subsec_nanos()) / 1e6, meta.len() as f64))
}

fn fingerprints_equal(base: Option<&Value>, current: Option<(f64, f64)>) -> bool {
    match (base, current) {
        (None, None) => true,
        (Some(base), Some((mtime, size))) => base["mtimeMs"].as_f64() == Some(mtime) && base["size"].as_f64() == Some(size),
        _ => false,
    }
}

/// Влить объект в узел-отображение, трогая только разошедшиеся ключи.
fn merge_into_map(node: &mut Map<String, Value>, target: &Map<String, Value>) {
    node.retain(|key, _| target.contains_key(key));
    for (key, value) in target {
        match (value, node.get_mut(key)) {
            (Value::Object(wanted), Some(Value::Object(current))) => merge_into_map(current, wanted),
            (_, Some(current)) if current == value => {}
            _ => drop(node.insert(key.clone(), value.clone())),
        }
    }
}

fn apply_document(doc: &mut Map<String, Value>, document: &Value) {
    match document.get("title") {
        None => drop(doc.shift_remove("title")),
        Some(title) if doc.get("title") == Some(title) => {}
        Some(title) => drop(doc.insert("title".to_string(), title.clone())),
    }
    if doc.get("grid") != Some(&document["grid"]) {
        doc.insert("grid".to_string(), document["grid"].clone());
    }
    let existing: Vec<Value> = doc.get("cells").and_then(Value::as_array).cloned().unwrap_or_default();
    let cells = document["cells"].as_array().into_iter().flatten().map(|cell| {
        // Ячейка с прежним `id` правится на месте: её ключи остаются в прежнем порядке.
        match existing.iter().rev().find(|known| known.get("id").is_some_and(Value::is_string) && known.get("id") == cell.get("id")) {
            Some(Value::Object(known)) => {
                let mut node = known.clone();
                merge_into_map(&mut node, cell.as_object().expect("ячейка — объект"));
                Value::Object(node)
            }
            _ => cell.clone(),
        }
    });
    doc.insert("cells".to_string(), Value::Array(cells.collect()));
}

fn write_dashboard(layer: &str, id: &str, document: &Value, base: Option<&Value>, roots: &Roots, from_package: Option<&str>) -> Result<(), Refusal> {
    if let Err((message, cells)) = check_document(document) {
        return Err(Refusal::burnex(format!("Dashboard {id} not saved: {message}")).at(Some(cells.join(", "))));
    }
    let path = writable_path(layer, id, roots, from_package.is_some())?;
    let changed = || Refusal::burnex(format!("Dashboard file {id} has changed since it was opened")).file(&path);

    match from_package {
        // Копия пакетного дашборда: сверяется файл пакета, целевого файла быть не должно.
        Some(package) => {
            let (dashboards, _) = build(roots);
            let source = dashboards.iter().find(|entry| entry["id"] == json!(id) && entry["package"] == json!(package));
            let Some(source) = source else { return Err(Refusal::burnex(format!("Dashboard {id} of package {package} is no longer there"))) };
            if !fingerprints_equal(base, dashboard_fingerprint(source["file"].as_str().unwrap_or_default())) || Path::new(&path).exists() {
                return Err(changed());
            }
        }
        None if !fingerprints_equal(base, dashboard_fingerprint(&path)) => return Err(changed()),
        None => {}
    }

    let (previous, source) = open(&path, "Dashboard file")?.map_or((None, String::new()), |(value, source)| (Some(value), source));
    let mut doc = match previous {
        Some(Value::Object(fields)) => {
            let value = Value::Object(fields);
            if let Some(failure) = zod::explain(&document_shape(), &value) {
                return Err(Refusal::burnex(format!("Dashboard file {path} does not match the format, write cancelled: {}", failure.message)).file(&path).at(failure.at));
            }
            let Value::Object(fields) = value else { unreachable!() };
            fields
        }
        Some(other) => {
            let failure = zod::explain(&document_shape(), &other);
            let message = failure.map_or_else(String::new, |failure| failure.message);
            return Err(Refusal::burnex(format!("Dashboard file {path} does not match the format, write cancelled: {message}")).file(&path));
        }
        None => Map::new(),
    };
    apply_document(&mut doc, document);
    write_file(&path, &print(&path, &source, &Value::Object(doc))?)
}

/// `POST /api/dashboards`: записать документ дашборда в файл слоя.
pub fn dashboards_post(roots: &Roots, body: &str) -> Reply {
    let raw = read_body(body)?;
    let shape = Shape::Object(vec![
        ("layer", Shape::Literal(&["home", "project"]), true),
        ("id", text(), true),
        ("document", document_shape(), true),
        ("baseFingerprint", Shape::Object(vec![("mtimeMs", number(), true), ("size", number(), true)]), false),
        ("package", text(), false),
    ]);
    if !zod::is_valid(&shape, &raw) {
        return Err((400, "Request body does not match the dashboard format".to_string()));
    }
    let document = parsed_document(&raw["document"]);
    write_dashboard(raw["layer"].as_str().unwrap_or_default(), raw["id"].as_str().unwrap_or_default(), &document, raw.get("baseFingerprint"), roots, raw.get("package").and_then(Value::as_str))?;
    Ok(json!({ "ok": true }))
}
