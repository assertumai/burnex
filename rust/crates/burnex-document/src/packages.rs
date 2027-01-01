//! Пакеты проекта и домашнего слоя: манифест, указатель и слои поиска ресурсов.
//! Правила те же, что в `src/parts/packages/` и `document/layers.ts`.

use std::fs;
use std::path::Path;

use burnex_kernel::{Paths, Scope, Status, composition};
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
    /// Одноимённый пакет слоя выше перекрыл этот.
    pub shadowed: bool,
    /// Почему ядро пакет не включает: отключён, ждёт согласия, не хватает зависимости.
    pub inactive: Option<String>,
}

impl PackageEntry {
    /// Пакет участвует в поиске ресурсов.
    pub fn is_active(&self) -> bool {
        self.manifest.is_ok() && !self.shadowed && self.inactive.is_none()
    }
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
            PackageEntry { manifest: read_package_manifest(&dir), name, layer, dir, shadowed: false, inactive: None }
        })
        .collect()
}

/// Что ядро говорит о пакетах: `Err` — состояние не читается, и работать не может ни один.
struct Composition {
    /// Папки пакетов, добавленных командой `package add`.
    added: Vec<String>,
    /// Имя и причина, по которой пакет не работает.
    inactive: Result<Vec<(String, String)>, String>,
}

fn read_composition(project_root: Option<&str>, home: &str) -> Composition {
    let paths = Paths::new(home, project_root.map(Into::into));
    let snapshot = match composition(&paths, burnex_manifest::shipped()) {
        Ok(snapshot) => snapshot,
        Err(error) => return Composition { added: Vec::new(), inactive: Err(format!("состояние пакетов не читается: {error:#}")) },
    };
    let mut added = Vec::new();
    let mut inactive = Vec::new();
    for (name, entry) in &snapshot.entries {
        if let (Scope::Added, Some(dir)) = (entry.package.scope, &entry.package.dir) {
            added.push(dir.to_string_lossy().into_owned());
        }
        let reason = match &entry.status {
            Status::Active => continue,
            Status::Disabled => format!("отключён, включить: burnex package enable {name}"),
            Status::NeedsConsent => format!("ждёт согласия, дать: burnex package enable {name}"),
            Status::Blocked(reason) => format!("не работает: {reason}"),
        };
        inactive.push((name.clone(), reason));
    }
    // Манифест, который отклонило ядро, движок своим пакетом тоже не считает.
    inactive.extend(snapshot.broken.iter().map(|broken| (broken.name.clone(), format!("не работает: {}", broken.error))));
    Composition { added, inactive: Ok(inactive) }
}

/// Собрать указатель пакетов проекта и домашнего слоя. Папки, добавленные командой
/// `package add`, стоят в домашнем слое и перекрывают в нём одноимённые. Какие пакеты
/// работают, решает ядро: правило для движка и экранов то же, что у `burnex package list`.
pub fn build_package_index(project_root: Option<&str>, global_path: &str) -> PackageIndex {
    let project_dir = project_root.map(|root| join(&[&cabinet(root), "packages"]));
    let home_dir = join(&[&dirname(global_path), "packages"]);
    let composition = read_composition(project_root, &dirname(global_path));
    let mut packages = project_dir.as_deref().map(|dir| scan_layer(PackageLayer::Project, dir)).unwrap_or_default();
    let same = project_dir.as_deref().is_some_and(|dir| match (fs::canonicalize(dir), fs::canonicalize(&home_dir)) {
        (Ok(left), Ok(right)) => left == right,
        _ => dir == home_dir,
    });
    if !same {
        let home = scan_layer(PackageLayer::Home, &home_dir).into_iter().map(|entry| (entry, false));
        let added = composition.added.iter().map(|dir| {
            (PackageEntry { name: basename(dir).to_string(), layer: PackageLayer::Home, dir: dir.clone(), manifest: read_package_manifest(dir), shadowed: false, inactive: None }, true)
        });
        let mut layer: Vec<(PackageEntry, bool)> = home.chain(added).collect();
        layer.sort_by(|left, right| left.0.name.cmp(&right.0.name));
        let taken: Vec<String> = layer.iter().filter(|(_, added)| *added).map(|(entry, _)| entry.name.clone()).collect();
        for (mut entry, added) in layer {
            entry.shadowed = packages.iter().any(|own| own.layer == PackageLayer::Project && own.name == entry.name) || (!added && taken.contains(&entry.name));
            packages.push(entry);
        }
    }
    for entry in packages.iter_mut().filter(|entry| !entry.shadowed && entry.manifest.is_ok()) {
        entry.inactive = match &composition.inactive {
            Ok(inactive) => inactive.iter().find(|(name, _)| *name == entry.name).map(|(_, reason)| reason.clone()),
            Err(reason) => Some(reason.clone()),
        };
    }
    PackageIndex { packages }
}

/// Действующие пакеты слоя.
pub fn active_packages(index: &PackageIndex, layer: PackageLayer) -> impl Iterator<Item = &PackageEntry> {
    index.packages.iter().filter(move |entry| entry.layer == layer && entry.is_active())
}

pub fn describe_broken_packages(index: &PackageIndex) -> Vec<String> {
    index
        .packages
        .iter()
        .filter(|entry| !entry.shadowed)
        .filter_map(|entry| {
            let reason = match (&entry.manifest, &entry.inactive) {
                (Err(failure), _) => format!("сломан: {}", describe_package_failure(failure)),
                (Ok(_), Some(reason)) => reason.clone(),
                (Ok(_), None) => return None,
            };
            Some(format!("пакет {} ({}) {reason}", entry.name, if entry.layer == PackageLayer::Project { "проект" } else { "home" }))
        })
        .collect()
}

/// Пакет по имени: исправный, сломанный либо отсутствующий.
pub fn find_package<'a>(index: &'a PackageIndex, name: &str) -> Option<&'a PackageEntry> {
    index.packages.iter().find(|entry| entry.name == name && !entry.shadowed)
}

/// Часть пакета названа адресом `<пакет>/<имя>`: своих имён с косой чертой у движка нет.
pub fn is_package_address(name: &str) -> bool {
    burnex_manifest::split_address(name).is_some()
}

/// Пакет, который объявляет часть с этим адресом, и его манифест в виде, каким его видит ядро.
/// Ошибка — почему части нет.
pub fn package_part<'a>(index: &'a PackageIndex, address: &str, declared: impl Fn(&burnex_manifest::Parts) -> &std::collections::BTreeMap<String, String>) -> Result<(&'a PackageEntry, burnex_manifest::PackageManifest), String> {
    let (package, part) = burnex_manifest::split_address(address).ok_or("нужен адрес вида <пакет>/<имя>")?;
    let entry = find_package(index, package).ok_or_else(|| format!("пакета {package} нет"))?;
    match (&entry.manifest, &entry.inactive) {
        (Err(failure), _) => return Err(format!("пакет {package} сломан: {}", describe_package_failure(failure))),
        (Ok(_), Some(reason)) => return Err(format!("пакет {package} {reason}")),
        (Ok(_), None) => {}
    }
    let manifest = read_kernel_manifest(&entry.dir, package)?;
    let names = declared(&manifest.parts);
    if !names.contains_key(part) {
        return Err(format!("пакет {package} её не объявляет. Объявлены: {}", if names.is_empty() { "—".to_string() } else { names.keys().cloned().collect::<Vec<_>>().join(", ") }));
    }
    Ok((entry, manifest))
}

pub(crate) fn read_kernel_manifest(dir: &str, package: &str) -> Result<burnex_manifest::PackageManifest, String> {
    let file = join(&[dir, PACKAGE_MANIFEST_FILE]);
    let text = fs::read_to_string(&file).map_err(|error| format!("не прочитан {file}: {error}"))?;
    burnex_manifest::PackageManifest::parse(&text, package).map_err(|error| format!("{error:#}"))
}

/// Агенты действующих пакетов: `<пакет>/<имя>`.
pub fn package_agents(project: Option<&Path>, home: &Path) -> Vec<String> {
    active_parts(project, home, |parts| &parts.agents)
}

/// Источники секретов действующих пакетов: `<пакет>/<имя>`.
pub fn package_secrets(project: Option<&Path>, home: &Path) -> Vec<String> {
    active_parts(project, home, |parts| &parts.secrets)
}

fn active_parts(project: Option<&Path>, home: &Path, declared: impl Fn(&burnex_manifest::Parts) -> &std::collections::BTreeMap<String, String>) -> Vec<String> {
    let paths = Paths::new(home, project.map(Path::to_path_buf));
    let Ok(snapshot) = composition(&paths, burnex_manifest::shipped()) else { return Vec::new() };
    let active = snapshot.entries.iter().filter(|(_, entry)| entry.status == Status::Active);
    active.flat_map(|(name, entry)| declared(&entry.package.manifest.parts).keys().map(move |part| format!("{name}/{part}"))).collect()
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

#[cfg(test)]
mod tests {
    use super::*;

    /// Общие примеры с движком на Node (`test/packages-composition.test.ts`).
    #[test]
    fn composition_follows_the_shared_examples() {
        let cases: Value = serde_json::from_str(include_str!("../../../vectors/packages-composition.json")).unwrap();
        for case in cases.as_array().unwrap() {
            let root = tempfile::tempdir().unwrap();
            let (home, project) = (root.path().join("home"), root.path().join("project"));
            fs::create_dir_all(home.join("kernel")).unwrap();
            let mut state = case.get("state").cloned().unwrap_or_else(|| serde_json::json!({}));
            for (layer, dir) in [("home", home.join("packages")), ("added", root.path().join("added")), ("project", project.join(".burnex/packages"))] {
                for (name, files) in case.get(layer).and_then(Value::as_object).into_iter().flatten() {
                    fs::create_dir_all(dir.join(name)).unwrap();
                    for (file, text) in files.as_object().unwrap() {
                        fs::write(dir.join(name).join(file), text.as_str().unwrap()).unwrap();
                    }
                    if layer == "added" {
                        state["added"][name] = serde_json::json!(dir.join(name));
                    }
                }
            }
            if state.get("version").is_none() {
                state["version"] = serde_json::json!(1);
            }
            fs::write(home.join("kernel/packages.json"), state.to_string()).unwrap();

            let index = build_package_index(Some(&project.to_string_lossy()), &home.join("config.yml").to_string_lossy());
            let about = case["name"].as_str().unwrap();
            let expected = case["expected"].as_object().unwrap();
            assert_eq!(index.packages.iter().filter(|entry| !entry.shadowed).count(), expected.len(), "{about}");
            for (name, reason) in expected {
                let entry = find_package(&index, name).unwrap();
                match reason.as_str() {
                    None => assert_eq!(entry.inactive, None, "{about}: {name}"),
                    Some(reason) => assert!(entry.inactive.as_deref().is_some_and(|actual| actual.starts_with(reason)), "{about}: {name}: {:?}", entry.inactive),
                }
                assert_eq!(active_packages(&index, entry.layer).any(|active| active.name == *name), reason.is_null(), "{about}: {name}");
                if let Some(version) = case["versions"].get(name) {
                    assert_eq!(entry.manifest.as_ref().unwrap().version, version.as_str().unwrap(), "{about}: {name}");
                }
            }
        }
    }
}
