//! Виджеты (`src/parts/ui/widgets.ts`, `widgetImports.ts`, `screens/widgets/server.ts`): состав виджетов
//! проекта и его пакетов, поиск файла по адресу, каталог поставки и установка виджета в проект.
//! Сборку модуля ведёт сервер (`burnex-server`, `widgets.rs`).

use std::fs;
use std::path::Path;
use std::sync::LazyLock;

use burnex_base::units::js_number;
use burnex_document::config::resolve::{cabinet_dir, home_root};
use burnex_document::packages::{PackageLayer, active_packages, build_package_index};
use burnex_document::paths::join;
use regress::Regex;
use serde_json::{Value, json};

use crate::dashboards::dashboard_fingerprint;
use crate::routes::is_safe_segment;
use crate::shared::{TABLE_VERSION, shared};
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

/// Адрес каталога поставки вместо ключа проекта: `/widgets/builtin/<id>.js`.
const BUILTIN_KEY: &str = "builtin";

/// Отметка папки пакета, поставленного из внешнего источника (`burnex-kernel`, `install.rs`).
const INSTALL_MARK: &str = ".burnex-install.json";

/// Чей файл: слой, пакет и не чужой ли он.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WidgetSource {
    pub layer: &'static str,
    pub package: Option<String>,
    /// Пакет из внешнего источника: его код живёт только в изолированной рамке.
    pub foreign: bool,
}

impl WidgetSource {
    fn view(&self) -> Value {
        let mut view = json!({ "layer": self.layer });
        if let Some(package) = &self.package {
            view["package"] = json!(package);
        }
        if self.foreign {
            view["foreign"] = json!(true);
        }
        view
    }
}

/// Где виджет.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Located {
    Found { file: String, source: WidgetSource },
    /// Виджет с этим именем приносят два пакета одного слоя: не отдаётся ни один.
    Conflict { packages: [String; 2], source: WidgetSource },
    Missing,
}

/// Настоящий путь файла, если он внутри каталога: ссылка наружу вынесла бы любой файл диска.
fn contained(dir: &str, file: &str) -> Option<String> {
    let (dir, file) = (fs::canonicalize(dir).ok()?, fs::canonicalize(file).ok()?);
    (file != dir && file.starts_with(&dir)).then(|| file.to_string_lossy().into_owned())
}

/// Каталоги, из которых проект берёт виджеты: свой, пакеты проекта, пакеты дома.
struct Sources {
    own: String,
    /// Действующие пакеты: слой, имя, каталог.
    packages: Vec<(&'static str, String, String)>,
}

impl Sources {
    fn of(project: &str, home: &Path) -> Self {
        let index = build_package_index(Some(project), &home_root(home).join("config.yml").to_string_lossy());
        let packages = [PackageLayer::Project, PackageLayer::Home].into_iter().flat_map(|layer| active_packages(&index, layer)).map(|entry| (entry.layer.name(), entry.name.clone(), entry.dir.clone())).collect();
        Self { own: join(&[&cabinet_dir(Path::new(project)).to_string_lossy(), "widgets"]), packages }
    }

    fn found(&self, kind: &str, id: &str, (layer, name, dir): &(&'static str, String, String)) -> Located {
        let parts = join(&[dir, kind]);
        match contained(&parts, &join(&[&parts, &format!("{id}{WIDGET_EXTENSION}")])) {
            Some(file) => Located::Found { file, source: WidgetSource { layer, package: Some(name.clone()), foreign: Path::new(dir).join(INSTALL_MARK).exists() } },
            None => Located::Missing,
        }
    }

    /// Найденный выше и отвергнутый файл нижним слоем не подменяется.
    fn widget(&self, id: &str) -> Located {
        if !is_safe_segment(id) {
            return Located::Missing;
        }
        let name = format!("{id}{WIDGET_EXTENSION}");
        let own = join(&[&self.own, &name]);
        if Path::new(&own).exists() {
            return contained(&self.own, &own).map_or(Located::Missing, |file| Located::Found { file, source: WidgetSource { layer: "project", package: None, foreign: false } });
        }
        for layer in ["project", "home"] {
            let having: Vec<_> = self.packages.iter().filter(|(of, _, dir)| *of == layer && Path::new(&join(&[dir, "widgets", &name])).exists()).collect();
            match having.as_slice() {
                [] => {}
                [package] => return self.found("widgets", id, package),
                [first, second, ..] => return Located::Conflict { packages: [first.1.clone(), second.1.clone()], source: WidgetSource { layer, package: Some(first.1.clone()), foreign: false } },
            }
        }
        Located::Missing
    }

    fn screen(&self, package: &str, id: &str) -> Located {
        if !is_safe_segment(id) {
            return Located::Missing;
        }
        self.packages.iter().find(|(_, name, _)| name == package).map_or(Located::Missing, |found| self.found("screens", id, found))
    }

    fn ids(&self) -> Vec<String> {
        let mut ids = list_widget_ids_in(&self.own);
        ids.extend(self.packages.iter().flat_map(|(_, _, dir)| list_widget_ids_in(&join(&[dir, "widgets"]))));
        ids.sort();
        ids.dedup();
        ids
    }

    /// Виджеты проекта по именам: вид без признака устаревания и файл.
    fn widgets(&self) -> Vec<(Value, Option<String>)> {
        self.ids()
            .into_iter()
            .filter_map(|id| match self.widget(&id) {
                Located::Found { file, source } => Some((json!({ "id": id, "version": widget_version(&file)?, "source": source.view() }), Some(file))),
                Located::Conflict { packages: [first, second], source } => Some((json!({ "id": id, "version": "conflict", "source": source.view(), "error": format!("Виджет {id} приносят два пакета одного слоя — {first} и {second}") }), None)),
                Located::Missing => None,
            })
            .collect()
    }

    fn screens(&self) -> Vec<Value> {
        let listed = self.packages.iter().flat_map(|package| list_widget_ids_in(&join(&[&package.2, "screens"])).into_iter().map(move |id| (package, id)));
        listed
            .filter_map(|(package, id)| match self.screen(&package.1, &id) {
                Located::Found { file, source } => Some(json!({ "id": id, "version": widget_version(&file)?, "source": source.view() })),
                _ => None,
            })
            .collect()
    }
}

/// Версия файла: время правки и размер.
pub fn widget_version(file: &str) -> Option<String> {
    dashboard_fingerprint(file).map(|(modified, size)| format!("{}:{}", js_number(modified), js_number(size)))
}

/// Файл по адресу `/widgets/<ключ>/<id>` либо `/widgets/<ключ>/<пакет>/<id>`; сегменты уже раскодированы.
pub fn locate(runs_root: &str, home: &Path, engine_root: &Path, segments: &[String]) -> Located {
    let (key, rest) = match segments {
        [key, rest @ ..] if segments.iter().all(|segment| is_safe_segment(segment)) => (key, rest),
        _ => return Located::Missing,
    };
    if key == BUILTIN_KEY {
        let file = rest.first().filter(|_| rest.len() == 1).map(|id| join(&[&builtin_widgets_dir(engine_root), &format!("{id}{WIDGET_EXTENSION}")]));
        return file.filter(|file| Path::new(file).exists()).map_or(Located::Missing, |file| Located::Found { file, source: WidgetSource { layer: "home", package: None, foreign: false } });
    }
    let Some(project) = project_path(runs_root, key).filter(|path| Path::new(path).exists()) else { return Located::Missing };
    let sources = Sources::of(&project, home);
    match rest {
        [id] => sources.widget(id),
        [package, id] => sources.screen(package, id),
        _ => Located::Missing,
    }
}

/// Раздел проекта в событии `widgets`.
pub fn project_widgets(key: &str, project: &str, home: &Path) -> Value {
    let sources = Sources::of(project, home);
    let widgets: Vec<Value> = sources
        .widgets()
        .into_iter()
        .map(|(mut view, file)| {
            if let Some(deprecated) = file.and_then(|file| fs::read(file).ok()).and_then(|source| unresolved_import(&String::from_utf8_lossy(&source))) {
                view["deprecated"] = deprecated;
            }
            view
        })
        .collect();
    let mut view = json!({ "projectKey": key, "widgets": widgets });
    let screens = sources.screens();
    if !screens.is_empty() {
        view["screens"] = json!(screens);
    }
    view
}

/// Отпечаток состава виджетов проекта: без чтения самих файлов.
pub fn widgets_fingerprint(project: &str, home: &Path) -> String {
    let sources = Sources::of(project, home);
    let views = sources.widgets().into_iter().map(|(view, _)| view).chain(sources.screens());
    views.map(|view| view.to_string()).collect::<Vec<_>>().join(",")
}

/// Импорт виджета из общего модуля: имя модуля и имена из фигурных скобок.
struct WidgetImport {
    specifier: String,
    names: Vec<String>,
}

/// Импорты виджета, кроме файлов рядом. Разбор построчный и осторожный: чего не понял, о том молчит.
fn widget_imports(source: &str) -> Vec<WidgetImport> {
    static BLOCK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"/\*[\s\S]*?\*/").expect("постоянное выражение"));
    static LINE: LazyLock<Regex> = LazyLock::new(|| Regex::with_flags(r"(^|[^:])//.*$", "m").expect("постоянное выражение"));
    static IMPORT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"^\s*import\s+(?:type\s+)?([^;]+?)\s+from\s+['"]([^'"]+)['"]\s*;?\s*$"#).expect("постоянное выражение"));
    static RENAMED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s+as\s+").expect("постоянное выражение"));
    let text = BLOCK.replace_all(source, "");
    let text = LINE.replace_all(&text, "$1");
    let mut imports = Vec::new();
    for line in text.split('\n') {
        let Some(found) = IMPORT.find(line) else { continue };
        let part = |group: usize| found.group(group).map(|range| &line[range]).unwrap_or_default();
        let (clause, specifier) = (part(1), part(2));
        if specifier.starts_with('.') || specifier.starts_with('/') {
            continue;
        }
        let named = clause.split_once('{').and_then(|(_, rest)| rest.split_once('}')).map(|(names, _)| names).unwrap_or_default();
        // `Table as T`: таблица сверяет исходное имя.
        let names = named.split(',').map(|name| RENAMED.find(name.trim()).map_or(name.trim(), |found| &name.trim()[..found.start()]));
        imports.push(WidgetImport { specifier: specifier.to_string(), names: names.filter(|name| !name.is_empty()).map(str::to_string).collect() });
    }
    imports
}

/// Чего общие модули страницы не дают: вид (`specifier` — модуля, `name` — имени в нём), модуль и имя.
fn unresolved(imports: &[WidgetImport]) -> Vec<(&'static str, &str, &str)> {
    imports
        .iter()
        .flat_map(|import| {
            let specifier = import.specifier.as_str();
            match shared(specifier) {
                None => vec![("specifier", specifier, specifier)],
                Some(entry) => import.names.iter().filter(|name| !entry.names.contains(&name.as_str())).map(|name| ("name", specifier, name.as_str())).collect(),
            }
        })
        .collect()
}

/// Первый импорт, которого общие модули страницы не дают: такой виджет устарел.
fn unresolved_import(source: &str) -> Option<Value> {
    unresolved(&widget_imports(source)).first().map(|(kind, _, name)| json!({ "kind": kind, "name": name }))
}

/// Состав виджетов проекта для команды `burnex widgets --json`.
pub fn widgets_summary(project: &str, home: &Path) -> Value {
    let sources = Sources::of(project, home);
    let widgets: Vec<Value> = sources
        .ids()
        .into_iter()
        .filter_map(|id| match sources.widget(&id) {
            Located::Found { file, source } => {
                let text = fs::read(&file).ok()?;
                let imports = widget_imports(&String::from_utf8_lossy(&text));
                let specifiers: Vec<&str> = imports.iter().map(|import| import.specifier.as_str()).collect();
                let unresolved: Vec<Value> = unresolved(&imports).into_iter().map(|(kind, specifier, name)| json!({ "kind": kind, "specifier": specifier, "name": name })).collect();
                Some(json!({ "id": id, "file": file, "source": source.view(), "imports": specifiers, "unresolved": unresolved }))
            }
            // Страница такой виджет не отдаёт; здесь он назван с причиной, а не пропадает из состава молча.
            Located::Conflict { packages: [first, second], source } => Some(json!({ "id": id, "source": { "layer": source.layer }, "imports": [], "unresolved": [], "error": format!("declared by two packages of one layer: {first} and {second}") })),
            Located::Missing => None,
        })
        .collect();
    json!({ "widgets": widgets, "tableVersion": TABLE_VERSION })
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
