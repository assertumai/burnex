//! Пакеты проекта и домашнего слоя: манифест, указатель и слои поиска ресурсов.
//! Правила те же, что в `src/parts/packages/` и `document/layers.ts`.

use std::fs;
use std::path::Path;

use serde_json::Value;

use crate::config::resolve::{cabinet_dir, home_root};
use crate::paths::{basename, dirname, join};
use crate::schema::{Kind, explain, schema_of};

pub const PACKAGE_MANIFEST_FILE: &str = "package.yml";
const RESERVED_PACKAGE_NAMES: [&str; 3] = ["burnex", "stepcast", "builtin"];

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PackageNeeds {
    pub backends: Vec<String>,
    pub mcp: Vec<String>,
    pub secrets: Vec<String>,
    pub packages: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageManifest {
    pub name: String,
    pub description: String,
    pub version: String,
    pub needs: PackageNeeds,
}

/// Почему пакет сломан: файл, место в нём и причина.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageFailure {
    pub file: String,
    pub at: Option<String>,
    pub message: String,
}

pub fn describe_package_failure(failure: &PackageFailure) -> String {
    let place = failure.at.as_ref().map_or_else(String::new, |at| format!(" ({at})"));
    format!("{}{place}: {}", failure.file, failure.message)
}

fn strings(value: Option<&Value>) -> Vec<String> {
    value.and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(str::to_string).collect()
}

/// Прочитать манифест пакета из его каталога.
pub fn read_package_manifest(package_dir: &str) -> Result<PackageManifest, PackageFailure> {
    let file = join(&[package_dir, PACKAGE_MANIFEST_FILE]);
    let fail = |message: String, at: Option<&str>| PackageFailure { file: file.clone(), at: at.map(str::to_string), message };
    let text = match fs::read_to_string(&file) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Err(fail("нет манифеста".to_string(), None)),
        Err(error) => return Err(fail(format!("манифест не читается: {error}"), None)),
    };
    let raw: Value = yaml_serde::from_str(&text).map_err(|error| fail(format!("манифест не разбирается как YAML: {error}"), None))?;
    if let Some(failure) = explain(schema_of(Kind::PackageManifest), &raw) {
        return Err(fail(format!("манифест не соответствует формату: {}", failure.message), failure.at.as_deref()));
    }
    for list in ["backends", "mcp", "secrets", "packages"] {
        for block in ["needs", "requires"] {
            let names = strings(raw.get(block).and_then(|needs| needs.get(list)));
            if names.iter().enumerate().any(|(index, name)| names[..index].contains(name)) {
                return Err(fail("манифест не соответствует формату: повтор в списке".to_string(), Some(&format!("{block}.{list}"))));
            }
        }
    }
    let field = |key: &str| raw.get(key).and_then(Value::as_str).unwrap_or_default().to_string();
    let name = field("name");
    if RESERVED_PACKAGE_NAMES.contains(&name.as_str()) {
        return Err(fail(format!("имя {name} зарезервировано за поставкой движка"), Some("name")));
    }
    let dir_name = basename(package_dir);
    if name != dir_name {
        return Err(fail(format!("имя пакета {name} расходится с именем каталога {dir_name}"), Some("name")));
    }
    let needs = if raw.get("version").and_then(Value::as_f64) == Some(1.0) {
        let list = |key: &str| strings(raw.get("needs").and_then(|needs| needs.get(key)));
        PackageNeeds { backends: list("backends"), mcp: list("mcp"), secrets: list("secrets"), packages: list("packages") }
    } else {
        let requires = raw.get("requires");
        PackageNeeds {
            backends: strings(requires.and_then(|requires| requires.get("backends"))),
            mcp: strings(requires.and_then(|requires| requires.get("mcp"))),
            secrets: Vec::new(),
            packages: requires.and_then(|requires| requires.get("packages")).and_then(Value::as_object).map(|packages| packages.keys().cloned().collect()).unwrap_or_default(),
        }
    };
    Ok(PackageManifest { name, description: field("description"), version: field("package_version"), needs })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PackageLayer {
    Project,
    Home,
}

impl PackageLayer {
    pub fn name(self) -> &'static str {
        match self {
            Self::Project => "project",
            Self::Home => "home",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageEntry {
    pub name: String,
    pub layer: PackageLayer,
    pub dir: String,
    pub manifest: Result<PackageManifest, PackageFailure>,
    /// Одноимённый пакет проекта перекрыл этот.
    pub shadowed: bool,
}

/// Пакеты обоих слоёв: сначала проект, затем дом.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PackageIndex {
    pub packages: Vec<PackageEntry>,
}

fn cabinet(root: &str) -> String {
    cabinet_dir(Path::new(root)).to_string_lossy().into_owned()
}

/// Каталог настроек пользователя: `~/.burnex` либо прежний `~/.stepcast`.
pub fn home_cabinet(home: &str) -> String {
    home_root(Path::new(home)).to_string_lossy().into_owned()
}

fn scan_layer(layer: PackageLayer, packages_dir: &str) -> Vec<PackageEntry> {
    let mut names: Vec<String> = fs::read_dir(packages_dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| !name.starts_with('.') && Path::new(&join(&[packages_dir, name])).is_dir())
        .collect();
    names.sort();
    names
        .into_iter()
        .map(|name| {
            let dir = join(&[packages_dir, &name]);
            PackageEntry { manifest: read_package_manifest(&dir), name, layer, dir, shadowed: false }
        })
        .collect()
}

/// Собрать указатель пакетов проекта и домашнего слоя.
pub fn build_package_index(project_root: Option<&str>, global_path: &str) -> PackageIndex {
    let project_dir = project_root.map(|root| join(&[&cabinet(root), "packages"]));
    let home_dir = join(&[&dirname(global_path), "packages"]);
    let mut packages = project_dir.as_deref().map(|dir| scan_layer(PackageLayer::Project, dir)).unwrap_or_default();
    let same = project_dir.as_deref().is_some_and(|dir| match (fs::canonicalize(dir), fs::canonicalize(&home_dir)) {
        (Ok(left), Ok(right)) => left == right,
        _ => dir == home_dir,
    });
    if !same {
        let home: Vec<PackageEntry> = scan_layer(PackageLayer::Home, &home_dir).into_iter().map(|entry| PackageEntry { shadowed: packages.iter().any(|own| own.name == entry.name), ..entry }).collect();
        packages.extend(home);
    }
    PackageIndex { packages }
}

/// Исправные неперекрытые пакеты слоя.
pub fn active_packages(index: &PackageIndex, layer: PackageLayer) -> impl Iterator<Item = &PackageEntry> {
    index.packages.iter().filter(move |entry| entry.layer == layer && entry.manifest.is_ok() && !entry.shadowed)
}

pub fn describe_broken_packages(index: &PackageIndex) -> Vec<String> {
    index
        .packages
        .iter()
        .filter(|entry| !entry.shadowed)
        .filter_map(|entry| entry.manifest.as_ref().err().map(|failure| (entry, failure)))
        .map(|(entry, failure)| format!("пакет {} ({}) сломан: {}", entry.name, if entry.layer == PackageLayer::Project { "проект" } else { "home" }, describe_package_failure(failure)))
        .collect()
}

/// Пакет по имени: исправный, сломанный либо отсутствующий.
pub fn find_package<'a>(index: &'a PackageIndex, name: &str) -> Option<&'a PackageEntry> {
    index.packages.iter().find(|entry| entry.name == name && !entry.shadowed)
}

/// Где лежит ресурс: слой, пакет и путь.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LayerHit {
    /// `project`, `home` либо `builtin`.
    pub layer: &'static str,
    pub package: Option<String>,
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LayerSearch {
    Hit(LayerHit),
    /// Ресурс приносят два пакета одного слоя.
    Conflict([String; 2]),
    Miss { searched: Vec<String>, broken: Vec<String> },
}

/// Корни поиска скриптов либо шагов.
#[derive(Debug, Clone)]
pub struct Roots {
    pub project: String,
    pub home: String,
    pub builtin: String,
    pub packages: PackageIndex,
}

/// Найти скрипт (`scripts`) либо шаг (`steps`) по слоям: проект, пакеты проекта,
/// дом, пакеты дома, поставка. Первое совпадение побеждает; два пакета одного
/// слоя с одним ресурсом — спор, нижние слои не просматриваются.
pub fn find_in_layers(kind: &str, name: &str, roots: &Roots, exists: &dyn Fn(&str) -> bool) -> LayerSearch {
    let mut searched = Vec::new();
    let mut listed = |dir: &str, candidate: &str| searched.push(if kind == "steps" { candidate.to_string() } else { dir.to_string() });
    let home_dir = home_cabinet(&roots.home);
    let free = [("project", join(&[&cabinet(&roots.project), kind])), ("home", join(&[&home_dir, kind]))];
    for (layer, own, package_layer) in [("project", &free[0].1, PackageLayer::Project), ("home", &free[1].1, PackageLayer::Home)] {
        let candidate = join(&[own, name]);
        listed(own, &candidate);
        if exists(&candidate) {
            return LayerSearch::Hit(LayerHit { layer, package: None, path: candidate });
        }
        let mut found: Vec<(String, String)> = Vec::new();
        for entry in active_packages(&roots.packages, package_layer) {
            let dir = join(&[&entry.dir, kind]);
            let candidate = join(&[&dir, name]);
            listed(&dir, &candidate);
            if exists(&candidate) {
                found.push((entry.name.clone(), candidate));
            }
        }
        if found.len() > 1 {
            return LayerSearch::Conflict([found[0].0.clone(), found[1].0.clone()]);
        }
        if let Some((package, path)) = found.pop() {
            return LayerSearch::Hit(LayerHit { layer, package: Some(package), path });
        }
    }
    let candidate = join(&[&roots.builtin, name]);
    listed(&roots.builtin, &candidate);
    if exists(&candidate) {
        return LayerSearch::Hit(LayerHit { layer: "builtin", package: None, path: candidate });
    }
    LayerSearch::Miss { searched, broken: describe_broken_packages(&roots.packages) }
}
