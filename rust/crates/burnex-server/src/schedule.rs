//! Экран расписаний (`GET /api/schedule`): записи `triggers.schedule` пайплайнов
//! показанных проектов, ближайшее срабатывание каждой и последний запуск по ней.
//! Только чтение. Правила те же, что в `src/parts/ui/schedule.ts`.
//!
//! Проект с плагинами или с пайплайнами пакетов знает только движок на Node:
//! тогда модель не строится, и запрос уходит ему.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use burnex_document::config::merge::Source;
use burnex_document::config::resolve::{ResolveOptions, Resolved, cabinet_dir, has_foreign_plugins, has_plugins, resolve_config};
use burnex_document::cron::{ScheduleEntry, check_schedule_entry, next_occurrence};
use burnex_document::expand::{ExpandOptions, expand_pipeline};
use burnex_document::load::read_yaml_document;
use burnex_document::packages::{PackageLayer, active_packages, build_package_index};
use burnex_journal::clock::iso;
use burnex_journal::{RunPaths, list_runs};
use serde_json::{Map, Value, json};

/// Где сервер берёт пайплайны.
#[derive(Debug, Clone)]
pub struct Place {
    /// Дом Burnex: `~/.burnex`.
    pub burnex_home: PathBuf,
    /// Дом пользователя.
    pub user_home: PathBuf,
    /// Корень поставки движка.
    pub engine_root: PathBuf,
}

impl Place {
    pub fn resolve(&self, cwd: &Path) -> Result<Resolved, burnex_base::Fault> {
        resolve_config(&ResolveOptions { cwd: cwd.to_path_buf(), home: self.user_home.clone(), global_path: Some(self.burnex_home.join("config.yml")), ..ResolveOptions::default() })
    }
}

pub(crate) fn read_json(file: &Path) -> Option<Value> {
    serde_json::from_str(&fs::read_to_string(file).ok()?).ok()
}

/// Показанные проекты: ключ и путь. Список — добавленные вручную, без него — все, у кого есть прогоны.
pub(crate) fn shown_projects(runs_root: &Path) -> Vec<(String, Option<String>)> {
    if let Some(Value::Object(registry)) = read_json(&runs_root.join("added-projects.json")) {
        let mut shown: Vec<(String, Option<String>)> = registry.iter().filter_map(|(key, entry)| Some((key.clone(), Some(entry.get("path")?.as_str()?.to_string())))).collect();
        shown.sort();
        return shown;
    }
    let index = read_json(&runs_root.join("projects.json")).unwrap_or_default();
    let mut keys: Vec<String> = fs::read_dir(runs_root).into_iter().flatten().flatten().filter(|entry| entry.path().is_dir()).filter_map(|entry| entry.file_name().into_string().ok()).collect();
    keys.sort();
    keys.into_iter().map(|key| (index[&key]["path"].as_str().map(str::to_string), key)).map(|(path, key)| (key, path)).collect()
}

/// Файлы пайплайнов проекта: файл по умолчанию и каталог `pipelines` кабинета.
fn pipeline_files(project: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let root = if !project.join("burnex.yml").exists() && project.join("stepcast.yml").exists() { project.join("stepcast.yml") } else { project.join("burnex.yml") };
    if root.exists() {
        files.push(root);
    }
    let mut named: Vec<PathBuf> = fs::read_dir(cabinet_dir(project).join("pipelines")).into_iter().flatten().flatten().map(|entry| entry.path()).filter(|path| path.extension().is_some_and(|extension| extension == "yml" || extension == "yaml")).collect();
    named.sort();
    files.extend(named);
    let kind = regress::Regex::with_flags(r"^kind:\s*pipeline\s*$", "m").expect("постоянное выражение");
    files.retain(|file| fs::read(file).is_ok_and(|bytes| kind.find(&String::from_utf8_lossy(&bytes).chars().take(4096).collect::<String>()).is_some()));
    files
}

/// Входы для показа: обязательный вход без значения по умолчанию получает заглушку своего типа.
fn display_inputs(pipeline: &Path) -> Map<String, Value> {
    let Ok(document) = read_yaml_document(pipeline) else { return Map::new() };
    let declared = document.get("inputs").and_then(Value::as_object);
    declared
        .into_iter()
        .flatten()
        .filter(|(_, spec)| spec.get("required") == Some(&Value::Bool(true)) && spec.get("default").is_none())
        .map(|(name, spec)| {
            let stub = match spec.get("type").and_then(Value::as_str) {
                Some("int") => json!(0),
                Some("bool") => json!(false),
                _ => json!(format!("<{name}>")),
            };
            (name.clone(), stub)
        })
        .collect()
}

fn canonical(path: &str) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| PathBuf::from(path))
}

fn relative(project: &Path, file: &Path) -> String {
    file.strip_prefix(project).map_or_else(|_| file.to_string_lossy().into_owned(), |inside| inside.to_string_lossy().into_owned())
}

/// Отказ с местом и подсказкой: экран показывает их рядом с текстом.
fn failure(fault: &burnex_base::Fault, project: &Path) -> Map<String, Value> {
    let mut fields = Map::new();
    fields.insert("error".to_string(), json!(fault.message));
    if let Some(file) = fault.file.as_ref().map(|file| relative(project, Path::new(file))).filter(|file| !file.is_empty()) {
        fields.insert("errorFile".to_string(), json!(file));
    }
    if let Some(at) = &fault.at {
        fields.insert("errorAt".to_string(), json!(at));
    }
    if let Some(hint) = &fault.hint {
        fields.insert("errorHint".to_string(), json!(hint));
    }
    fields
}

/// Запуски проекта по расписанию: имя прогона, манифест, статус.
fn scheduled_runs(runs_root: &Path, key: &str) -> Vec<(String, Value, Option<String>)> {
    list_runs(runs_root, key)
        .into_iter()
        .filter_map(|run_id| {
            let paths = RunPaths::new(runs_root, key, &run_id);
            let manifest = read_json(&paths.manifest()).filter(|manifest| manifest["trigger"]["kind"].as_str() == Some("schedule"))?;
            let status = manifest["status"].as_str().map(str::to_string).or_else(|| read_json(&paths.status())?.get("status")?.as_str().map(str::to_string));
            Some((run_id, manifest, status))
        })
        .collect()
}

/// Модель проекта; `None` — проект ведёт движок на Node.
fn project_view(place: &Place, runs_root: &Path, key: &str, path: &str, now_ms: i64) -> Option<Value> {
    let project = Path::new(path);
    let mut view = json!({ "projectKey": key, "projectPath": path });
    let resolved = match place.resolve(project) {
        Ok(resolved) => resolved,
        Err(fault) => {
            view.as_object_mut()?.extend(failure(&fault, project));
            view["pipelines"] = json!([]);
            view["pipelineErrors"] = json!([]);
            return Some(view);
        }
    };
    let index = build_package_index(Some(path), &resolved.global_path.to_string_lossy());
    let package_pipelines = [PackageLayer::Project, PackageLayer::Home].into_iter().flat_map(|layer| active_packages(&index, layer)).any(|package| fs::read_dir(Path::new(&package.dir).join("pipelines")).is_ok_and(|mut entries| entries.next().is_some()));
    if has_plugins(&resolved, project) || package_pipelines {
        return None;
    }
    let mut runs: Option<Vec<(String, Value, Option<String>)>> = None;
    let (mut pipelines, mut errors) = (Vec::new(), Vec::new());
    for file in pipeline_files(project) {
        let address = relative(project, &file);
        let inputs = display_inputs(&file);
        let expanded = expand_pipeline(&ExpandOptions { pipeline_path: &file.to_string_lossy(), config: &resolved.config, inputs: &inputs, engine_root: &place.engine_root.to_string_lossy(), home: &place.user_home.to_string_lossy(), project_root: None });
        let pipeline = match expanded {
            Ok(expanded) => expanded.pipeline,
            Err(fault) => {
                let mut entry = Map::from_iter([("pipeline".to_string(), json!(address))]);
                entry.extend(failure(&fault, project));
                errors.push(Value::Object(entry));
                continue;
            }
        };
        let schedule = pipeline.triggers.map(|triggers| triggers.schedule).unwrap_or_default();
        if schedule.is_empty() {
            continue;
        }
        let runs = runs.get_or_insert_with(|| scheduled_runs(runs_root, key));
        let pipeline_file = canonical(&pipeline.file);
        let entries: Vec<Value> = schedule
            .iter()
            .enumerate()
            .map(|(index, declared)| {
                let matching = runs
                    .iter()
                    .filter(|(_, manifest, _)| {
                        let trigger = &manifest["trigger"];
                        canonical(manifest["pipeline_file"].as_str().unwrap_or_default()) == pipeline_file && trigger["cron"].as_str() == declared.cron.as_deref() && trigger["timezone"].as_str() == declared.timezone.as_deref()
                    })
                    .max_by_key(|(_, manifest, _)| manifest["started_at"].as_str().unwrap_or_default());
                let mut entry = json!({ "index": index });
                match check_schedule_entry(&ScheduleEntry { cron: declared.cron.as_deref(), timezone: declared.timezone.as_deref() }, index) {
                    Err(fault) => {
                        if let Some(cron) = &declared.cron {
                            entry["cron"] = json!(cron);
                        }
                        if let Some(timezone) = &declared.timezone {
                            entry["timezone"] = json!(timezone);
                        }
                        entry["defaultTimezone"] = json!(declared.timezone.is_none());
                        entry["error"] = json!(fault.reason);
                    }
                    Ok(checked) => {
                        entry["cron"] = json!(declared.cron);
                        entry["timezone"] = json!(checked.timezone);
                        entry["defaultTimezone"] = json!(checked.default_timezone);
                        match next_occurrence(&checked.mask, &checked.timezone, now_ms) {
                            Ok(at) => entry["next"] = json!(iso(at)),
                            Err(reason) => entry["error"] = json!(reason),
                        }
                    }
                }
                if let Some((run_id, manifest, status)) = matching {
                    let mut last = json!({ "runId": run_id, "moment": manifest["trigger"]["moment"], "catchup": manifest["trigger"]["catchup"] });
                    if let Some(status) = status {
                        last["status"] = json!(status);
                    }
                    entry["lastRun"] = last;
                }
                entry
            })
            .collect();
        pipelines.push(json!({ "pipeline": address, "entries": entries }));
    }
    view["pipelines"] = json!(pipelines);
    view["pipelineErrors"] = json!(errors);
    Some(view)
}

/// Корень прогонов демона: `~/.burnex/runs`, если домашняя конфигурация не называет другой.
/// Пока в ней ошибка, действует корень, прочитанный до правки: экраны прогонов от неё не пустеют.
pub fn runs_root(place: &Place) -> PathBuf {
    static LAST: Mutex<BTreeMap<PathBuf, PathBuf>> = Mutex::new(BTreeMap::new());
    let named = place.resolve(&place.user_home).ok().and_then(|resolved| if resolved.merged.provenance.get("runs.root") == Some(&Source::Builtin) { Some(place.burnex_home.join("runs")) } else { resolved.runs_root().ok() });
    let mut last = LAST.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    match named {
        Some(root) => {
            last.insert(place.burnex_home.clone(), root.clone());
            root
        }
        None => last.get(&place.burnex_home).cloned().unwrap_or_else(|| place.burnex_home.join("runs")),
    }
}

/// Объявлен ли где-нибудь плагин на JavaScript не из поставки: в доме, в проекте сервера `cwd` либо в показанном
/// проекте. Его вклады знает только движок на Node. Неразрешённая конфигурация плагинов не даёт.
pub fn needs_node(place: &Place, cwd: &Path) -> bool {
    let projects = shown_projects(&runs_root(place));
    let roots = [cwd.to_path_buf()].into_iter().chain(projects.into_iter().filter_map(|(_, path)| path.map(PathBuf::from)).filter(|path| path != cwd && path.exists()));
    roots.into_iter().any(|root| place.resolve(&root).is_ok_and(|resolved| has_foreign_plugins(&resolved, &root)))
}

/// Модель экрана на момент `now_ms`; `None` — экран ведёт движок на Node.
pub fn build_schedule(place: &Place, now_ms: i64) -> Option<Value> {
    let runs_root = runs_root(place);
    let mut projects = Vec::new();
    for (key, path) in shown_projects(&runs_root) {
        let Some(path) = path.filter(|path| Path::new(path).exists()) else { continue };
        projects.push(project_view(place, &runs_root, &key, &path, now_ms)?);
    }
    Some(json!({ "projects": projects, "service": { "present": false }, "generatedAt": iso(now_ms) }))
}
