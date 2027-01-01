//! Таблица маршрутов и меню: `GET`/`POST /api/routes`, `POST /api/nav`,
//! `POST /api/nav/reset` (`src/parts/ui/routes.ts`, `routesFile.ts`,
//! `screens/routes/server.ts`, `screens/navigation/server.ts`).

use std::collections::HashMap;
use std::fs;
use std::path::Path;

use burnex_document::config::resolve::{cabinet_dir, home_root};
use burnex_document::packages::{PackageLayer, active_packages, build_package_index};
use burnex_document::paths::join;
use serde_json::{Map, Value, json};

use crate::doc::{open, parse_yaml, print, write_atomic};
use crate::zod::{self, Shape, list, nullable, number, text};
use crate::{Refusal, Reply, Roots, read_body};

const ROUTES_FILE_NAME: &str = "routes.yml";
const MAX_ICON_LENGTH: usize = 16_384;

// --- разбор шаблона пути (`routes.ts`) -------------------------------------

/// Сегмент шаблона: статический либо параметр (имя, необязательность).
enum Segment<'a> {
    Static(&'a str),
    Param(&'a str, bool),
}

fn parse_template(path: &str) -> Vec<Segment<'_>> {
    let parts: Vec<&str> = path.split('/').filter(|part| !part.is_empty()).collect();
    let last = parts.len().saturating_sub(1);
    parts
        .iter()
        .enumerate()
        .map(|(index, part)| match part.strip_prefix(':') {
            None => Segment::Static(part),
            Some(name) => match name.strip_suffix('?').filter(|_| index == last) {
                Some(name) => Segment::Param(name, true),
                None => Segment::Param(name, false),
            },
        })
        .collect()
}

/// Ключ сравнения путей: имя параметра на адрес не влияет.
pub fn normalized_template(path: &str) -> String {
    let key = |segment: &Segment| match segment {
        Segment::Static(value) => (*value).to_string(),
        Segment::Param(_, true) => ":?".to_string(),
        Segment::Param(_, false) => ":".to_string(),
    };
    parse_template(path).iter().map(key).collect::<Vec<_>>().join("/")
}

fn template_param_names(path: &str) -> Vec<&str> {
    parse_template(path).into_iter().filter_map(|segment| if let Segment::Param(name, _) = segment { Some(name) } else { None }).collect()
}

/// Имена из подстановок `${params.<имя>}`.
fn param_placeholder_names(value: &str) -> Vec<&str> {
    let mut names = Vec::new();
    let mut rest = value;
    while let Some(start) = rest.find("${params.") {
        let tail = &rest[start + "${params.".len()..];
        let length = tail.bytes().take_while(|byte| byte.is_ascii_alphanumeric() || *byte == b'_').count();
        if length > 0 && tail[length..].starts_with('}') {
            names.push(&tail[..length]);
            rest = &tail[length + 1..];
        } else {
            rest = &rest[start + 2..];
        }
    }
    names
}

/// Сегмент, пригодный для пути на диске: без разделителей и шага вверх.
pub fn is_safe_segment(value: &str) -> bool {
    !value.is_empty() && !value.contains("..") && !value.contains('/') && !value.contains('\\')
}

/// Путь, который разбирает сам демон: страница по нему не открывается.
pub fn is_reserved_path(pathname: &str) -> bool {
    pathname == "/api" || ["/api/", "/widgets/", "/plugins/", "/shared/"].iter().any(|prefix| pathname.starts_with(prefix))
}

// --- форма файла маршрутов ---------------------------------------------------

fn icon_check(value: &str) -> Option<String> {
    let lower = value.to_ascii_lowercase();
    let schemed = ["data:", "http:", "https:", "file:", "javascript:"].iter().any(|scheme| lower.starts_with(scheme));
    let image = ["png", "webp", "jpeg", "gif"].iter().any(|kind| {
        value.strip_prefix("data:image/").and_then(|rest| rest.strip_prefix(kind)).and_then(|rest| rest.strip_prefix(";base64,")).is_some_and(|data| !data.is_empty() && data.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"+/=".contains(&byte)))
    });
    (schemed && !image).then(|| "icon must be a set name, text:<glyphs>, or a base64 data:image/png|webp|jpeg|gif".to_string())
}

fn nav_icon() -> Shape {
    Shape::Text { min: 1, max: Some(MAX_ICON_LENGTH), check: Some(icon_check) }
}

fn route_name(key: &str) -> Option<String> {
    let fits = !key.is_empty() && key.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'_');
    (!fits).then(|| "Invalid string: must match pattern /^[A-Za-z0-9_]+$/".to_string())
}

fn path_check(value: &str) -> Option<String> {
    (!value.starts_with('/')).then(|| "path must start with /".to_string())
}

fn row_shape() -> Shape {
    let target = |key: &'static str| Shape::Object(vec![(key, text(), true)]);
    let nav = Shape::Object(vec![
        ("title", text(), false),
        ("order", number(), false),
        ("group", nullable(text()), false),
        ("active_for", list(text()), false),
        ("icon", nav_icon(), false),
        ("hidden", Shape::Flag, false),
    ]);
    Shape::Object(vec![
        ("id", text(), true),
        ("path", Shape::Text { min: 0, max: None, check: Some(path_check) }, false),
        ("target", Shape::Union(vec![target("screen"), target("widget"), target("dashboard"), target("package_screen")]), false),
        ("params", Shape::Record { key: route_name, value: Box::new(Shape::Text { min: 0, max: None, check: None }) }, false),
        ("values", Shape::Record { key: route_name, value: Box::new(Shape::List { item: Box::new(text()), min: 1 }) }, false),
        ("nav", nav, false),
        ("enabled", Shape::Flag, false),
    ])
}

fn document_shape() -> Shape {
    let group = Shape::Object(vec![("id", text(), true), ("title", text(), false), ("order", number(), false)]);
    Shape::Object(vec![("routes", list(row_shape()), true), ("nav_groups", list(group), false)])
}

fn layer_shape() -> Shape {
    Shape::Literal(&["home", "project"])
}

fn nav_patch_shape() -> Shape {
    let route = Shape::Object(vec![
        ("id", text(), true),
        ("title", nullable(text()), false),
        ("order", nullable(number()), false),
        ("group", nullable(text()), false),
        ("icon", nullable(nav_icon()), false),
        ("hidden", nullable(Shape::Flag), false),
    ]);
    let group = Shape::Object(vec![("id", text(), true), ("title", nullable(text()), false), ("order", nullable(number()), false)]);
    Shape::Object(vec![("routes", list(route), false), ("groups", list(group), false), ("removeGroups", list(text()), false)])
}

// --- чтение слоёв и сборка таблицы -------------------------------------------

fn builtin_routes_path(roots: &Roots) -> String {
    join(&[&roots.engine_root.to_string_lossy(), "src", "builtin", ROUTES_FILE_NAME])
}

fn home_dir(roots: &Roots) -> String {
    home_root(&roots.home).to_string_lossy().into_owned()
}

fn home_routes_path(roots: &Roots) -> String {
    join(&[&home_dir(roots), ROUTES_FILE_NAME])
}

fn project_routes_path(project_root: &str) -> String {
    join(&[&cabinet_dir(Path::new(project_root)).to_string_lossy(), ROUTES_FILE_NAME])
}

fn read_document(path: &str) -> Result<Value, Refusal> {
    let text = fs::read_to_string(path).map_err(|_| Refusal::burnex(format!("Routes file cannot be read: {path}")).file(path))?;
    let raw = parse_yaml(&text).map_err(|_| Refusal::burnex(format!("Routes file is not valid YAML: {path}")).file(path))?;
    let shape = document_shape();
    if let Some(failure) = zod::explain(&shape, &raw) {
        return Err(Refusal::burnex(format!("Routes file {path} does not match the format: {}", failure.message)).file(path).at(failure.at));
    }
    Ok(zod::parsed(&shape, &raw))
}

struct LayerFile {
    layer: &'static str,
    package: Option<String>,
    path: String,
    rows: Vec<Value>,
    groups: Vec<Value>,
}

fn items(document: &Value, key: &str) -> Vec<Value> {
    document.get(key).and_then(Value::as_array).cloned().unwrap_or_default()
}

fn read_layer(layer: &'static str, path: &str, required: bool, package: Option<&str>) -> Result<Option<LayerFile>, Refusal> {
    if !required && !Path::new(path).exists() {
        return Ok(None);
    }
    let document = read_document(path)?;
    Ok(Some(LayerFile { layer, package: package.map(str::to_string), path: path.to_string(), rows: items(&document, "routes"), groups: items(&document, "nav_groups") }))
}

fn row_id(row: &Value) -> &str {
    row.get("id").and_then(Value::as_str).unwrap_or_default()
}

/// `routes.yml` пакетов одного слоя: битый файл исключает пакет, `id` в двух
/// пакетах — эту строку обоих; оба отказа уходят в `failures`.
fn read_package_layers(layer: &'static str, packages: &[(String, String)], failures: &mut Vec<Value>) -> Result<Vec<LayerFile>, Refusal> {
    let mut files = Vec::new();
    for (package, path) in packages {
        match read_layer(layer, path, false, Some(package)) {
            Ok(Some(file)) => files.push(file),
            Ok(None) => {}
            Err(refusal) => failures.push(json!({ "layer": layer, "packages": [package], "file": path, "message": refusal.message })),
        }
    }

    let mut owners: Vec<(String, Vec<usize>)> = Vec::new();
    for (index, file) in files.iter().enumerate() {
        let mut seen: Vec<&str> = Vec::new();
        for id in file.rows.iter().map(row_id) {
            if seen.contains(&id) {
                continue;
            }
            seen.push(id);
            match owners.iter_mut().find(|(owner, _)| owner == id) {
                Some((_, list)) => list.push(index),
                None => owners.push((id.to_string(), vec![index])),
            }
        }
    }
    let mut conflicted: Vec<String> = Vec::new();
    for (id, list) in owners.into_iter().filter(|(_, list)| list.len() > 1) {
        let names: Vec<&str> = list.iter().map(|index| files[*index].package.as_deref().unwrap_or_default()).collect();
        let paths: Vec<&str> = list.iter().map(|index| files[*index].path.as_str()).collect();
        failures.push(json!({
            "layer": layer,
            "packages": names,
            "id": id,
            "file": paths[1],
            "message": format!("Route {id} is declared by two packages of one layer: {} ({}); rename the route in one package, remove one package, or override it in .burnex/routes.yml", names.join(" and "), paths.join(", ")),
        }));
        conflicted.push(id);
    }
    for file in &mut files {
        file.rows.retain(|row| !conflicted.iter().any(|id| id == row_id(row)));
    }
    Ok(files)
}

/// Поле строки, слитое по листьям, и его источник.
type Slot = (Value, Value);

#[derive(Default)]
struct MergedRow {
    fields: HashMap<&'static str, Slot>,
    touched: Vec<String>,
}

const NAV_FIELDS: [(&str, &str, &str); 6] = [
    ("title", "navTitle", "title"),
    ("order", "navOrder", "order"),
    ("group", "navGroup", "group"),
    ("active_for", "navActiveFor", "activeFor"),
    ("icon", "navIcon", "icon"),
    ("hidden", "navHidden", "hidden"),
];

fn merge_rows(layers: &[LayerFile]) -> Vec<(String, MergedRow)> {
    let mut merged: Vec<(String, MergedRow)> = Vec::new();
    for layer in layers {
        let mut source = Map::new();
        source.insert("layer".to_string(), json!(layer.layer));
        if let Some(package) = &layer.package {
            source.insert("package".to_string(), json!(package));
        }
        source.insert("file".to_string(), json!(layer.path));
        let source = Value::Object(source);
        for raw in &layer.rows {
            let id = row_id(raw);
            let position = merged.iter().position(|(known, _)| known == id).unwrap_or_else(|| {
                merged.push((id.to_string(), MergedRow::default()));
                merged.len() - 1
            });
            let entry = &mut merged[position].1;
            entry.touched.push(layer.path.clone());
            for key in ["path", "target", "params", "values", "enabled"] {
                if let Some(value) = raw.get(key) {
                    entry.fields.insert(key, (value.clone(), source.clone()));
                }
            }
            for (leaf, field, _) in NAV_FIELDS {
                if let Some(value) = raw.get("nav").and_then(|nav| nav.get(leaf)) {
                    entry.fields.insert(field, (value.clone(), source.clone()));
                }
            }
        }
    }
    merged
}

fn to_route_target(raw: &Value) -> Value {
    let (kind, id) = raw.as_object().and_then(|fields| fields.iter().next()).map(|(kind, id)| (kind.as_str(), id.clone())).unwrap_or_default();
    json!({ "kind": kind, "id": id })
}

fn build_nav(fields: &HashMap<&'static str, Slot>) -> Option<Value> {
    if NAV_FIELDS.iter().all(|(_, field, _)| !fields.contains_key(field)) {
        return None;
    }
    let mut nav = Map::new();
    for (_, field, name) in NAV_FIELDS {
        let Some((value, _)) = fields.get(field) else { continue };
        // `group: null` снимает группу нижнего слоя; `hidden: false` — то же, что его отсутствие.
        if (field == "navGroup" && value.is_null()) || (field == "navHidden" && value != &Value::Bool(true)) {
            continue;
        }
        nav.insert(name.to_string(), value.clone());
    }
    Some(Value::Object(nav))
}

fn merge_groups(layers: &[LayerFile]) -> Vec<Value> {
    let mut groups: Vec<(String, Map<String, Value>, Vec<&'static str>)> = Vec::new();
    for layer in layers {
        for raw in &layer.groups {
            let id = row_id(raw);
            let position = groups.iter().position(|(known, _, _)| known == id).unwrap_or_else(|| {
                // Порядок ключей ответа — порядок присваивания в Node: `layers` заведён первым.
                let mut entry = Map::new();
                entry.insert("id".to_string(), json!(id));
                entry.insert("layers".to_string(), Value::Null);
                groups.push((id.to_string(), entry, Vec::new()));
                groups.len() - 1
            });
            let (_, entry, names) = &mut groups[position];
            for key in ["title", "order"] {
                if let Some(value) = raw.get(key) {
                    entry.insert(key.to_string(), value.clone());
                }
            }
            if !names.contains(&layer.layer) {
                names.push(layer.layer);
            }
        }
    }
    groups
        .into_iter()
        .map(|(_, mut entry, names)| {
            entry.insert("layers".to_string(), json!(names));
            Value::Object(entry)
        })
        .collect()
}

/// Итог сборки таблицы пяти слоёв.
pub(crate) struct Built {
    /// Действующие маршруты с источником каждого поля (форма `GET /api/routes`).
    pub entries: Vec<Value>,
    pub disabled: Vec<Value>,
    pub failures: Vec<Value>,
    pub nav_groups: Vec<Value>,
}

/// Собрать таблицу: встроенное ← пакеты home ← home ← пакеты проекта ← проект.
pub(crate) fn build(roots: &Roots) -> Result<Built, Refusal> {
    let mut layers: Vec<LayerFile> = Vec::new();
    layers.extend(read_layer("builtin", &builtin_routes_path(roots), true, None)?);

    let home = home_dir(roots);
    let project = roots.project();
    let index = build_package_index(project.as_deref(), &join(&[&home, "config.yml"]));
    let packages_of = |layer: PackageLayer| -> Vec<(String, String)> { active_packages(&index, layer).map(|entry| (entry.name.clone(), join(&[&entry.dir, ROUTES_FILE_NAME]))).collect() };

    let mut failures = Vec::new();
    layers.extend(read_package_layers("home", &packages_of(PackageLayer::Home), &mut failures)?);
    layers.extend(read_layer("home", &home_routes_path(roots), false, None)?);
    layers.extend(read_package_layers("project", &packages_of(PackageLayer::Project), &mut failures)?);
    if let Some(project) = &project {
        layers.extend(read_layer("project", &project_routes_path(project), false, None)?);
    }

    let mut entries: Vec<Value> = Vec::new();
    let mut disabled: Vec<Value> = Vec::new();
    for (id, row) in merge_rows(&layers) {
        let fields = &row.fields;
        let value = |key: &str| fields.get(key).map(|(value, _)| value);
        let nav = build_nav(fields);

        // Экран отключённого пакета: ни адреса, ни пункта меню, даже если слой пользователя их правил.
        if value("target").and_then(|target| target["screen"].as_str()).is_some_and(|screen| !crate::screens::works(roots, screen)) {
            continue;
        }

        if let Some((Value::Bool(false), source)) = fields.get("enabled") {
            let mut entry = Map::new();
            entry.insert("id".to_string(), json!(id));
            if let Some(path) = value("path") {
                entry.insert("path".to_string(), path.clone());
            }
            if let Some(target) = value("target") {
                entry.insert("target".to_string(), to_route_target(target));
            }
            if let Some(nav) = nav {
                entry.insert("nav".to_string(), nav);
            }
            entry.insert("disabledBy".to_string(), source.clone());
            disabled.push(Value::Object(entry));
            continue;
        }

        let (Some((path, path_source)), Some((target, _))) = (fields.get("path"), fields.get("target")) else {
            return Err(Refusal::burnex(format!("Route {id} declares neither path nor target in any layer")).file(row.touched.last().map_or("", String::as_str)).at(Some(id)));
        };
        let path_text = path.as_str().unwrap_or_default();
        let source_file = |source: &Value| source.get("file").and_then(Value::as_str).unwrap_or_default().to_string();
        if is_reserved_path(path_text) {
            return Err(Refusal::burnex(format!("Route {id} declares a reserved path {path_text}")).file(&source_file(path_source)).at(Some(id)));
        }
        if let Some((params, source)) = fields.get("params") {
            let names = template_param_names(path_text);
            for (key, value) in params.as_object().into_iter().flatten() {
                if let Some(name) = param_placeholder_names(value.as_str().unwrap_or_default()).into_iter().find(|name| !names.contains(name)) {
                    let message = format!("Route {id}: target parameter {key} references ${{params.{name}}}, which is absent from path {path_text}");
                    return Err(Refusal::burnex(message).file(&source_file(source)).at(Some(format!("{id}.params.{key}"))));
                }
            }
        }

        let mut entry = Map::new();
        entry.insert("id".to_string(), json!(id));
        entry.insert("path".to_string(), path.clone());
        entry.insert("target".to_string(), to_route_target(target));
        for key in ["params", "values"] {
            if let Some(value) = value(key) {
                entry.insert(key.to_string(), value.clone());
            }
        }
        if let Some(nav) = nav {
            entry.insert("nav".to_string(), nav);
        }
        let mut sources = Map::new();
        for key in ["path", "target", "params", "values", "navTitle", "navOrder", "navGroup", "navActiveFor", "navIcon", "navHidden", "enabled"] {
            if let Some((_, source)) = fields.get(key) {
                sources.insert(key.to_string(), source.clone());
            }
        }
        entry.insert("sources".to_string(), Value::Object(sources));
        entries.push(Value::Object(entry));
    }

    // Путь принадлежит одному маршруту: шаблоны, различающиеся именами параметров, — тот же адрес.
    let mut taken: Vec<(String, &Value)> = Vec::new();
    for entry in &entries {
        let path = entry["path"].as_str().unwrap_or_default();
        let key = normalized_template(path);
        if let Some((_, existing)) = taken.iter().find(|(known, _)| *known == key) {
            let file = |entry: &Value| entry["sources"]["path"]["file"].as_str().unwrap_or_default().to_string();
            let (first, second) = (row_id(existing), row_id(entry));
            return Err(Refusal::burnex(format!("Path {path} is taken by routes {first} ({}) and {second} ({})", file(existing), file(entry))).at(Some(second.to_string())));
        }
        taken.push((key, entry));
    }

    Ok(Built { entries, disabled, failures, nav_groups: merge_groups(&layers) })
}

/// Отпечаток таблицы маршрутов: файлы трёх слоёв, `routes.yml` каждого
/// действующего пакета и состав самих пакетов (`routesFingerprint`,
/// `daemon/watcher.ts`). Сдвиг отпечатка — повод пересобрать таблицу.
pub fn routes_fingerprint(roots: &Roots) -> String {
    let index = crate::packages::package_index(roots);
    let mut paths = vec![builtin_routes_path(roots), home_routes_path(roots)];
    paths.extend(roots.project().map(|project| project_routes_path(&project)));
    paths.extend(index.packages.iter().filter(|entry| entry.manifest.is_ok() && !entry.shadowed).map(|entry| join(&[&entry.dir, ROUTES_FILE_NAME])));
    let mut parts: Vec<String> = paths.iter().map(|path| crate::stat_part(path)).collect();
    parts.push(crate::stat_part(&crate::screens::kernel_state(roots).to_string_lossy()));
    parts.push(crate::packages::packages_fingerprint(&index));
    parts.join("|")
}

/// `GET /api/routes`: действующая таблица с источниками и диагностикой.
///
/// Нынешний демон при отказе сборки держит последнюю успешную таблицу; у
/// чистой функции памяти нет, поэтому отказ даёт пустую таблицу и `buildError`
/// — как у демона, поднятого на уже сломанном слое. Отказ файла поставки —
/// отказ подъёма витрины (код 500).
pub fn routes_get(roots: &Roots) -> Reply {
    match build(roots) {
        Ok(built) => Ok(json!({ "routes": built.entries, "navGroups": built.nav_groups, "disabled": built.disabled, "packageFailures": built.failures })),
        Err(refusal) if refusal.file.as_deref() == Some(&builtin_routes_path(roots)) => Err((500, refusal.message)),
        Err(refusal) => Ok(json!({ "routes": [], "navGroups": [], "disabled": [], "packageFailures": [], "buildError": refusal.message })),
    }
}

/// Таблица адресов при отключённых пайплайнах: остаются экраны, которым движок не нужен,
/// а корень вместо домашнего экрана открывает пакеты.
pub fn without_pipelines(roots: &Roots) -> Reply {
    let mut view = routes_get(roots)?;
    if let Some(routes) = view["routes"].as_array_mut() {
        for route in routes.iter_mut().filter(|route| route["path"] == "/") {
            route["target"] = json!({ "kind": "screen", "id": "screen-packages" });
            route.as_object_mut().expect("маршрут — объект").remove("nav");
        }
        routes.retain(|route| route["target"]["kind"] == "screen" && route["target"]["id"].as_str().is_some_and(|id| crate::screens::WITHOUT_PIPELINES.contains(&id)));
    }
    Ok(view)
}

// --- запись в файл слоя -------------------------------------------------------

fn writable_layer_path(layer: &str, roots: &Roots) -> Result<String, Refusal> {
    if layer == "home" {
        return Ok(home_routes_path(roots));
    }
    match roots.project() {
        Some(project) => Ok(project_routes_path(&project)),
        None => Err(Refusal::burnex("The daemon does not know the project root: there is nowhere to write the project routes layer".to_string())),
    }
}

/// Дерево файла слоя для записи; `None` во втором поле — файла не было.
fn open_layer_document(path: &str) -> Result<(Value, Option<String>), Refusal> {
    let Some((value, source)) = open(path, "Routes file")? else { return Ok((json!({ "routes": [] }), None)) };
    if let Some(failure) = zod::explain(&document_shape(), &value) {
        return Err(Refusal::burnex(format!("Routes file {path} does not match the format, write cancelled: {}", failure.message)).file(path).at(failure.at));
    }
    Ok((value, Some(source)))
}

fn rows_mut<'a>(doc: &'a mut Value, key: &str) -> &'a mut Vec<Value> {
    let fields = doc.as_object_mut().expect("документ слоя — объект");
    let list = fields.entry(key.to_string()).or_insert_with(|| Value::Array(Vec::new()));
    list.as_array_mut().expect("список строк слоя")
}

/// Листья `nav`, которых форма экрана «Маршруты» не знает: запись строки их не стирает.
const NAV_LEAVES_KEPT_ON_ROW_WRITE: [&str; 3] = ["active_for", "icon", "hidden"];

fn write_route_row(layer: &str, row: &Value, roots: &Roots) -> Result<(), Refusal> {
    let path = writable_layer_path(layer, roots)?;
    let (mut doc, previous) = open_layer_document(&path)?;
    let rows = rows_mut(&mut doc, "routes");
    match rows.iter().position(|existing| row_id(existing) == row_id(row)) {
        None => rows.push(row.clone()),
        Some(index) => {
            let mut nav = Map::new();
            for leaf in NAV_LEAVES_KEPT_ON_ROW_WRITE {
                let own = row.get("nav").and_then(|nav| nav.get(leaf));
                if let (Some(kept), None) = (rows[index].get("nav").and_then(|nav| nav.get(leaf)), own) {
                    nav.insert(leaf.to_string(), kept.clone());
                }
            }
            for (key, value) in row.get("nav").and_then(Value::as_object).into_iter().flatten() {
                nav.insert(key.clone(), value.clone());
            }
            let mut next = row.clone();
            if !nav.is_empty() {
                next["nav"] = Value::Object(nav);
            }
            rows[index] = next;
        }
    }
    write_atomic(&path, &print(&path, previous.as_deref().unwrap_or_default(), &doc)?)
}

/// `POST /api/routes`: записать строку маршрута в файл слоя.
pub fn routes_post(roots: &Roots, body: &str) -> Reply {
    let raw = read_body(body)?;
    let shape = Shape::Object(vec![("layer", layer_shape(), true), ("route", row_shape(), true)]);
    if !zod::is_valid(&shape, &raw) {
        return Err((400, "Request body does not match the format of a route row and layer".to_string()));
    }
    let parsed = zod::parsed(&shape, &raw);
    write_route_row(parsed["layer"].as_str().unwrap_or_default(), &parsed["route"], roots)?;
    Ok(json!({ "ok": true }))
}

/// Листья `nav`, которыми распоряжается экран меню.
const NAV_MENU_LEAVES: [&str; 5] = ["title", "order", "group", "icon", "hidden"];

/// Индекс строки списка `key` с названным `id`; строки нет — добавляется одним `id`.
fn ensure_list_row(doc: &mut Value, key: &str, id: &str) -> usize {
    let rows = rows_mut(doc, key);
    rows.iter().position(|row| row_id(row) == id).unwrap_or_else(|| {
        rows.push(json!({ "id": id }));
        rows.len() - 1
    })
}

/// Убрать из слоя то, что после правки ничего не объявляет.
fn prune_empty_nav(doc: &mut Value) {
    let rows = rows_mut(doc, "routes");
    for index in (0..rows.len()).rev() {
        let Some(row) = rows[index].as_object_mut() else { continue };
        if row.get("nav").and_then(Value::as_object).is_some_and(Map::is_empty) {
            row.shift_remove("nav");
        }
        if row.len() == 1 && row.contains_key("id") {
            rows.remove(index);
        }
    }
    let fields = doc.as_object_mut().expect("документ слоя — объект");
    if fields.get("nav_groups").and_then(Value::as_array).is_some_and(Vec::is_empty) {
        fields.shift_remove("nav_groups");
    }
}

/// Сохранить файл слоя и проверить, что таблица с ним собирается; отказ
/// сборки возвращает файл к прежнему содержимому.
fn save_layer_checked(path: &str, doc: &Value, previous: Option<&str>, roots: &Roots) -> Result<(), Refusal> {
    write_atomic(path, &print(path, previous.unwrap_or_default(), doc)?)?;
    if let Err(refusal) = build(roots) {
        match previous {
            None => drop(fs::remove_file(path)),
            Some(text) => drop(fs::write(path, text)),
        }
        return Err(refusal);
    }
    Ok(())
}

/// Отказ `deleteIn` библиотеки `yaml` на отсутствующем узле: обычная ошибка, код 500.
fn missing_collection(key: &str, rest: &str) -> Refusal {
    Refusal { status: 500, message: format!("Expected YAML collection at {key}. Remaining path: {rest}"), file: None, at: None }
}

fn write_nav_patch(layer: &str, patch: &Value, roots: &Roots) -> Result<(), Refusal> {
    let path = writable_layer_path(layer, roots)?;
    let (mut doc, previous) = open_layer_document(&path)?;

    for item in patch.get("routes").and_then(Value::as_array).into_iter().flatten() {
        let index = ensure_list_row(&mut doc, "routes", row_id(item));
        let row = rows_mut(&mut doc, "routes")[index].as_object_mut().expect("строка маршрута — объект");
        for leaf in NAV_MENU_LEAVES {
            let Some(value) = item.get(leaf) else { continue };
            if value.is_null() && leaf != "group" {
                match row.get_mut("nav").and_then(Value::as_object_mut) {
                    Some(nav) => drop(nav.shift_remove(leaf)),
                    None => return Err(missing_collection("nav", leaf)),
                }
            } else {
                let nav = row.entry("nav".to_string()).or_insert_with(|| Value::Object(Map::new()));
                nav[leaf] = value.clone();
            }
        }
    }

    for item in patch.get("groups").and_then(Value::as_array).into_iter().flatten() {
        let index = ensure_list_row(&mut doc, "nav_groups", row_id(item));
        let group = rows_mut(&mut doc, "nav_groups")[index].as_object_mut().expect("группа — объект");
        for leaf in ["title", "order"] {
            match item.get(leaf) {
                None => {}
                Some(Value::Null) => drop(group.shift_remove(leaf)),
                Some(value) => drop(group.insert(leaf.to_string(), value.clone())),
            }
        }
    }

    for id in patch.get("removeGroups").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str) {
        if let Some(groups) = doc.get_mut("nav_groups").and_then(Value::as_array_mut)
            && let Some(index) = groups.iter().position(|group| row_id(group) == id)
        {
            groups.remove(index);
        }
    }

    prune_empty_nav(&mut doc);
    save_layer_checked(&path, &doc, previous.as_deref(), roots)
}

fn reset_nav(layer: &str, roots: &Roots) -> Result<(), Refusal> {
    let path = writable_layer_path(layer, roots)?;
    if !Path::new(&path).exists() {
        return Ok(());
    }
    let (mut doc, previous) = open_layer_document(&path)?;
    for row in rows_mut(&mut doc, "routes") {
        if let Some(nav) = row.get_mut("nav").and_then(Value::as_object_mut) {
            for leaf in NAV_MENU_LEAVES {
                nav.shift_remove(leaf);
            }
        }
    }
    doc.as_object_mut().expect("документ слоя — объект").shift_remove("nav_groups");
    prune_empty_nav(&mut doc);
    save_layer_checked(&path, &doc, previous.as_deref(), roots)
}

fn menu_edit(body: &str, shape: &Shape) -> Result<Value, (u16, String)> {
    let raw = read_body(body)?;
    if !zod::is_valid(shape, &raw) {
        return Err((400, "Request body does not match the format of a menu edit".to_string()));
    }
    Ok(zod::parsed(shape, &raw))
}

/// `POST /api/nav`: правка названных листьев меню в файле слоя.
pub fn nav_post(roots: &Roots, body: &str) -> Reply {
    let parsed = menu_edit(body, &Shape::Object(vec![("layer", layer_shape(), true), ("patch", nav_patch_shape(), true)]))?;
    write_nav_patch(parsed["layer"].as_str().unwrap_or_default(), &parsed["patch"], roots)?;
    Ok(json!({ "ok": true }))
}

/// `POST /api/nav/reset`: снять из слоя все настройки меню.
pub fn nav_reset_post(roots: &Roots, body: &str) -> Reply {
    let parsed = menu_edit(body, &Shape::Object(vec![("layer", layer_shape(), true)]))?;
    reset_nav(parsed["layer"].as_str().unwrap_or_default(), roots)?;
    Ok(json!({ "ok": true }))
}
