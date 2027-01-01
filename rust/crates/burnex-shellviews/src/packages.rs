//! Пакеты слоёв: `GET /api/packages` (`src/parts/packages/summary.ts`,
//! `src/parts/ui/packages.ts`, `screens/packages/server.ts`).

use std::cmp::Ordering;
use std::fs;
use std::path::Path;

use burnex_document::config::resolve::{cabinet_dir, home_root};
use burnex_document::packages::{PackageEntry, PackageIndex, PackageLayer, build_package_index, describe_package_failure};
use burnex_document::paths::join;
use serde_json::{Map, Value, json};

use crate::doc::parse_yaml;
use crate::screens::home_kernel;
use crate::{NOT_PORTED, Reply, Roots, dashboards, routes};

const KIND_ORDER: [&str; 8] = ["pipelines", "steps", "scripts", "plugins", "widgets", "screens", "dashboards", "routes"];

fn entries_of(dir: &str) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir).into_iter().flatten().flatten().filter_map(|entry| entry.file_name().into_string().ok()).collect();
    names.sort();
    names
}

fn names_with_suffix(dir: &str, suffixes: &[&str]) -> Vec<String> {
    let mut names: Vec<String> = entries_of(dir).iter().filter_map(|name| suffixes.iter().find_map(|suffix| name.strip_suffix(suffix)).filter(|stem| !stem.is_empty()).map(str::to_string)).collect();
    names.sort();
    names.dedup();
    names
}

/// `id` строк `routes.yml` пакета; нечитаемый файл даёт пустой список.
fn route_ids(package_dir: &str) -> Vec<String> {
    let rows = fs::read_to_string(join(&[package_dir, "routes.yml"])).ok().and_then(|text| parse_yaml(&text).ok()).and_then(|document| document.get("routes").and_then(Value::as_array).cloned()).unwrap_or_default();
    let mut ids: Vec<String> = rows.iter().filter_map(|row| row.get("id").and_then(Value::as_str)).map(str::to_string).collect();
    ids.sort();
    ids.dedup();
    ids
}

/// Что лежит в каталоге пакета: имена ресурсов по видам, пустой вид опущен.
fn package_contents(dir: &str) -> Map<String, Value> {
    let is_dir = |path: String| Path::new(&path).is_dir();
    let under = |kind: &str| join(&[dir, kind]);
    let found: [Vec<String>; 8] = [
        names_with_suffix(&under("pipelines"), &[".yml", ".yaml"]),
        entries_of(&under("steps")).into_iter().filter(|name| Path::new(&join(&[dir, "steps", name, "step.yml"])).exists()).collect(),
        entries_of(&under("scripts")).into_iter().filter(|name| !is_dir(join(&[dir, "scripts", name]))).collect(),
        entries_of(&under("plugins")).into_iter().filter(|name| is_dir(join(&[dir, "plugins", name]))).collect(),
        names_with_suffix(&under("widgets"), &[".tsx"]),
        names_with_suffix(&under("screens"), &[".tsx"]),
        names_with_suffix(&under("dashboards"), &[".yml"]),
        route_ids(dir),
    ];
    KIND_ORDER.iter().zip(found).filter(|(_, names)| !names.is_empty()).map(|(kind, names)| ((*kind).to_string(), json!(names))).collect()
}

fn status_of(entry: &PackageEntry) -> &'static str {
    if entry.shadowed {
        "shadowed"
    } else if entry.manifest.is_err() {
        "broken"
    } else if entry.inactive.is_some() {
        "inactive"
    } else {
        "ok"
    }
}

/// Сводка пакетов — та же, что у `burnex package list --json`.
fn summarize(index: &PackageIndex) -> Vec<Value> {
    let active = |name: &String| index.packages.iter().any(|candidate| candidate.is_active() && &candidate.name == name);
    index
        .packages
        .iter()
        .map(|entry| {
            let mut summary = Map::new();
            summary.insert("name".to_string(), json!(entry.name));
            summary.insert("layer".to_string(), json!(entry.layer.name()));
            summary.insert("dir".to_string(), json!(entry.dir));
            summary.insert("status".to_string(), json!(status_of(entry)));
            if let (false, Err(failure)) = (entry.shadowed, &entry.manifest) {
                summary.insert("reason".to_string(), json!(describe_package_failure(failure)));
            }
            if let (false, Some(reason)) = (entry.shadowed, &entry.inactive) {
                summary.insert("reason".to_string(), json!(reason));
            }
            if entry.shadowed {
                let by_project = index.packages.iter().any(|other| other.layer == PackageLayer::Project && other.name == entry.name);
                summary.insert("shadowedBy".to_string(), json!(if by_project { "project" } else { "home" }));
            }
            if let Ok(manifest) = &entry.manifest {
                summary.insert("version".to_string(), json!(manifest.version));
                summary.insert("description".to_string(), json!(manifest.description));
            }
            let contents = package_contents(&entry.dir);
            let provides: Vec<&str> = KIND_ORDER.iter().copied().filter(|kind| contents.contains_key(*kind) || (*kind == "routes" && Path::new(&join(&[&entry.dir, "routes.yml"])).exists())).collect();
            summary.insert("provides".to_string(), json!(provides));
            summary.insert("contents".to_string(), Value::Object(contents));
            if let Ok(manifest) = &entry.manifest {
                // Бэкенды не сверяются: реестра у сводки демона нет («не проверено» не значит «не хватает»).
                let mut unmet = Map::new();
                let missing: Vec<&String> = manifest.needs.packages.iter().filter(|name| !active(name)).collect();
                if !missing.is_empty() {
                    unmet.insert("packages".to_string(), json!(missing));
                }
                for (key, declared) in [("mcp", &manifest.needs.mcp), ("secrets", &manifest.needs.secrets)] {
                    if !declared.is_empty() {
                        unmet.insert(key.to_string(), json!(declared));
                    }
                }
                if !unmet.is_empty() {
                    summary.insert("unmetNeeds".to_string(), Value::Object(unmet));
                }
            }
            Value::Object(summary)
        })
        .collect()
}

/// Имена, которые приносят два и более действующих пакета одного слоя.
fn package_conflicts(summaries: &[Value]) -> Vec<Value> {
    let mut conflicts = Vec::new();
    for layer in ["project", "home"] {
        let active: Vec<&Value> = summaries.iter().filter(|summary| summary["layer"] == json!(layer) && summary["status"] == json!("ok")).collect();
        for kind in KIND_ORDER.iter().filter(|kind| !matches!(**kind, "pipelines" | "screens")) {
            let mut owners: Vec<(String, Vec<String>)> = Vec::new();
            for summary in &active {
                for id in summary["contents"][kind].as_array().into_iter().flatten().filter_map(Value::as_str) {
                    let name = summary["name"].as_str().unwrap_or_default().to_string();
                    match owners.iter_mut().find(|(owner, _)| owner == id) {
                        Some((_, names)) => names.push(name),
                        None => owners.push((id.to_string(), vec![name])),
                    }
                }
            }
            owners.sort_by(|a, b| a.0.cmp(&b.0));
            for (id, mut names) in owners.into_iter().filter(|(_, names)| names.len() > 1) {
                names.sort();
                let message = format!("{kind} {id} приносят два пакета одного слоя — {} и {}", names[0], names[1]);
                conflicts.push(json!({ "layer": layer, "kind": kind, "id": id, "packages": names, "message": message }));
            }
        }
    }
    conflicts
}

/// Сравнение строк как `localeCompare` в корневой локали для имён ресурсов:
/// знаки раньше цифр, цифры раньше букв, буквы без учёта регистра (строчная
/// раньше заглавной при прочих равных).
pub fn locale_compare(left: &str, right: &str) -> Ordering {
    let rank = |symbol: char| {
        let class = if symbol.is_alphabetic() { 2 } else if symbol.is_numeric() { 1 } else { 0 };
        let mark = match symbol {
            '_' => 0,
            '-' => 1,
            ',' => 2,
            ';' => 3,
            ':' => 4,
            '!' => 5,
            '?' => 6,
            '.' => 7,
            other => 8 + other as u32,
        };
        (class, if class == 0 { mark } else { symbol.to_lowercase().next().unwrap_or(symbol) as u32 })
    };
    let primary = left.chars().map(rank).cmp(right.chars().map(rank));
    primary.then_with(|| left.chars().map(char::is_uppercase).cmp(right.chars().map(char::is_uppercase)))
}

/// Порядок отказов: слой проекта, затем home; внутри — пакет, вид, `id`.
fn compare_problems(a: &Value, b: &Value) -> Ordering {
    if a["layer"] != b["layer"] {
        return if a["layer"] == json!("project") { Ordering::Less } else { Ordering::Greater };
    }
    let text = |value: &Value| value.as_str().unwrap_or_default().to_string();
    locale_compare(&text(&a["packages"][0]), &text(&b["packages"][0])).then_with(|| locale_compare(&text(&a["kind"]), &text(&b["kind"]))).then_with(|| locale_compare(&text(&a["id"]), &text(&b["id"])))
}

/// Отпечаток пакетов обоих корней: имя, слой, состояние и манифест каждого
/// (`packagesFingerprint`, `daemon/watcher.ts`).
pub fn packages_fingerprint(index: &PackageIndex) -> String {
    let parts: Vec<String> = index.packages.iter().map(|entry| format!("{}/{}:{}:{}", entry.layer.name(), entry.name, status_of(entry), crate::stat_part(&join(&[&entry.dir, "package.yml"])))).collect();
    parts.join(",")
}

/// Указатель пакетов демона: проект, в котором он поднят, и дом.
pub fn package_index(roots: &Roots) -> PackageIndex {
    build_package_index(roots.project().as_deref(), &join(&[&home_root(&roots.home).to_string_lossy(), "config.yml"]))
}

/// `GET /api/packages`: сводка пакетов, отказы их ресурсов и каталоги слоёв.
///
/// Отказы плагинов пакетов видит только состав строк Node: дом, где пакет
/// приносит плагин, отдаётся Node (`NOT_PORTED`).
pub fn packages_get(roots: &Roots) -> Reply {
    let home = home_root(&roots.home).to_string_lossy().into_owned();
    let global_path = join(&[&home, "config.yml"]);
    let project = roots.project();
    let index = build_package_index(project.as_deref(), &global_path);
    let summaries = summarize(&index);
    if summaries.iter().any(|summary| summary["contents"].get("plugins").is_some()) {
        return Err((NOT_PORTED, "Отказы плагинов пакетов называет состав строк Node".to_string()));
    }
    let plugins_error = home_kernel(roots)?;

    let conflicts = package_conflicts(&summaries);
    let conflicted = |layer: &str, kind: &str, id: &Value| conflicts.iter().any(|conflict| conflict["layer"] == json!(layer) && conflict["kind"] == json!(kind) && &conflict["id"] == id);
    let layer_of = |name: &Value| {
        let named = |summary: &&Value| &summary["name"] == name;
        summaries.iter().filter(named).find(|summary| summary["status"] == json!("ok")).or_else(|| summaries.iter().find(named)).map(|summary| summary["layer"].clone())
    };

    let mut problems: Vec<Value> = Vec::new();
    let board = dashboards::dashboards_get(roots)?;
    for failure in board["failures"].as_array().into_iter().flatten().filter(|failure| failure.get("package").is_some()) {
        let layer = layer_of(&failure["package"]).unwrap_or_else(|| failure["layer"].clone());
        if conflicted(layer.as_str().unwrap_or_default(), "dashboards", &failure["id"]) {
            continue;
        }
        problems.push(json!({ "layer": layer, "packages": [failure["package"]], "kind": "dashboards", "id": failure["id"], "file": failure["file"], "message": failure["reason"] }));
    }
    // Таблица маршрутов не собралась — у демона на старте она пуста, отказов пакетов в ней нет.
    let failures = routes::build(roots).map(|built| built.failures).unwrap_or_default();
    for failure in failures.iter().filter(|failure| failure["packages"].as_array().is_some_and(|packages| packages.len() == 1)) {
        problems.push(json!({ "layer": failure["layer"], "packages": failure["packages"], "kind": "routes", "file": failure["file"], "message": failure["message"] }));
    }
    problems.extend(conflicts.iter().cloned());
    problems.sort_by(compare_problems);

    let mut layers = Map::new();
    if let Some(project) = &project {
        layers.insert("project".to_string(), json!(join(&[&cabinet_dir(Path::new(project)).to_string_lossy(), "packages"])));
    }
    layers.insert("home".to_string(), json!(join(&[&home, "packages"])));
    let mut body = json!({ "packages": summaries, "problems": problems, "layers": layers });
    if let Some(reason) = plugins_error {
        body["pluginsError"] = json!(reason);
    }
    Ok(body)
}
