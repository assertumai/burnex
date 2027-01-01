//! Владелец пункта очереди как прогон: живость и родство по `resumed_from`
//! (`run/journal/owner.ts`), корень прогонов действующей конфигурации и данные
//! работы, которыми `backlog pick` подписывает узел графа (`run/journal/data.ts`).

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use burnex_document::config::merge::Source;
use burnex_document::config::resolve::{ResolveOptions, Resolved, resolve_config};
use burnex_journal::{Run, RunManifest, RunPaths, alive::is_run_alive, atomic_write, list_runs, project_key, read_document};
use serde_json::{Map, Value};

use crate::select::{OwnerState, parse_run_owner, run_owner};
use crate::text::{Fail, Kind, Res, join};

/// Действующая конфигурация проекта в каталоге `cwd`.
pub fn config(cwd: &Path, burnex_home: &Path, user_home: &Path) -> Res<Resolved> {
    let options = ResolveOptions {
        cwd: cwd.to_path_buf(),
        home: user_home.to_path_buf(),
        global_path: Some(burnex_home.join("config.yml")),
        ..ResolveOptions::default()
    };
    Ok(resolve_config(&options)?)
}

/// Корень прогонов: `runs.root`. Пока ключ не задан, прогоны лежат в доме
/// Burnex — он может быть не в доме пользователя.
pub fn runs_root(resolved: &Resolved, burnex_home: &Path) -> Res<PathBuf> {
    if resolved.merged.provenance.get("runs.root") == Some(&Source::Builtin) {
        return Ok(burnex_home.join("runs"));
    }
    Ok(resolved.runs_root()?)
}

/// Прогоны одного проекта в корне прогонов.
pub struct ProjectRuns {
    pub root: PathBuf,
    pub key: String,
}

impl ProjectRuns {
    pub fn new(root: PathBuf, project_root: &Path) -> Self {
        Self { root, key: project_key(project_root) }
    }

    fn paths(&self, run_id: &str) -> RunPaths {
        RunPaths::new(&self.root, &self.key, run_id)
    }

    fn alive(&self, run_id: &str) -> bool {
        Run::read(self.paths(run_id)).is_ok_and(|run| is_run_alive(&run))
    }

    /// Прогон `ancestor` — сам `run_id` либо его предок по цепочке `resumed_from`.
    /// Повтор идентификатора и нечитаемый манифест обрывают цепочку: родство,
    /// которое не доказано, не признаётся.
    pub fn is_run_or_ancestor(&self, ancestor: &str, run_id: &str) -> bool {
        let mut seen = HashSet::new();
        let mut current = Some(run_id.to_string());
        while let Some(id) = current.filter(|id| !seen.contains(id)) {
            if id == ancestor {
                return true;
            }
            let paths = self.paths(&id);
            let Ok(manifest) = read_document::<RunManifest>(&paths, &paths.manifest()) else { return false };
            seen.insert(id);
            current = manifest.resumed_from;
        }
        false
    }

    /// «Свой» для исхода от имени прогона `run_id`: владелец пункта — этот же
    /// прогон либо его предок по `resume`.
    pub fn is_own(&self, claimed_by: &str, run_id: &str) -> bool {
        claimed_by == run_owner(run_id) || parse_run_owner(claimed_by).is_some_and(|id| self.is_run_or_ancestor(id, run_id))
    }

    /// Суд о владельцах: формы иной, чем `run:<id>`, и без каталога прогона —
    /// «не судим»; живой прогон — жив; иначе жив, если его работу продолжает
    /// живой прогон по цепочке `resumed_from`, и мёртв, если такого нет.
    pub fn judge<'a>(&self, owners: impl Iterator<Item = &'a str>) -> HashMap<String, OwnerState> {
        let mut answers = HashMap::new();
        let mut alive_runs: Option<Vec<String>> = None;
        for owner in owners {
            if answers.contains_key(owner) {
                continue;
            }
            let state = match parse_run_owner(owner) {
                None => OwnerState::Unknown,
                Some(id) if !self.paths(id).dir.exists() => OwnerState::Unknown,
                Some(id) if self.alive(id) => OwnerState::Alive,
                Some(id) => {
                    let alive = alive_runs.get_or_insert_with(|| list_runs(&self.root, &self.key).into_iter().filter(|run| self.alive(run)).collect());
                    if alive.iter().any(|run| self.is_run_or_ancestor(id, run)) { OwnerState::Alive } else { OwnerState::Dead }
                }
            };
            answers.insert(owner.to_string(), state);
        }
        answers
    }
}

/// Ключ данных: латинские буквы, цифры, подчёркивание и дефис.
fn is_data_key(key: &str) -> bool {
    !key.is_empty() && key.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
}

/// Ключи объекта в порядке JavaScript: сперва номера по возрастанию, затем
/// прочие в порядке вставки.
pub fn js_key_order(map: Map<String, Value>) -> Map<String, Value> {
    let index = |key: &str| key.parse::<u32>().ok().filter(|number| *number != u32::MAX && number.to_string() == key);
    let (mut numbers, names): (Vec<_>, Vec<_>) = map.into_iter().partition(|(key, _)| index(key).is_some());
    numbers.sort_by_key(|(key, _)| index(key));
    numbers.into_iter().chain(names).collect()
}

/// Дописать значения поверх уже опубликованных данных работы. Запись ограничена
/// объявлением работы в `resolved.json`: необъявленный ключ отказывает раньше,
/// чем коснулся файла.
pub fn merge_job_data(job_dir: &str, patch: &[(String, String)]) -> Res<()> {
    for (key, _) in patch {
        if !is_data_key(key) {
            return Err(Fail::new(format!("Недопустимый ключ данных «{key}»")).hint("Ключ — латинские буквы, цифры, подчёркивание и дефис; точка сделала бы ${jobs.<работа>.data.<ключ>} двусмысленным"));
        }
    }
    let resolved = join(job_dir, "resolved.json");
    let declaration = fs::read(&resolved).ok().and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok()).filter(Value::is_object);
    let declared: Vec<&str> = declaration.as_ref().and_then(|found| found.get("data")).and_then(Value::as_array).map(|items| items.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
    let subject = match declaration.as_ref().and_then(|found| found.get("id")).and_then(Value::as_str) {
        Some(id) => format!("Работа {id}"),
        None => "Работа".to_string(),
    };
    if let Some((key, _)) = patch.iter().find(|(key, _)| !declared.contains(&key.as_str())) {
        if declaration.is_none() {
            return Err(Fail::new(format!("Раскрытого определения работы нет — записать ключ данных «{key}» не с чем"))
                .hint(format!("Ожидался {resolved}: его кладёт движок перед первым шагом работы, и по нему сверяется объявленный состав данных")));
        }
        let hint = if declared.is_empty() { format!("{subject} не объявляет ни одного ключа данных — добавьте data: [...] в её определение") } else { format!("Объявлены: {}", declared.join(", ")) };
        return Err(Fail::new(format!("{subject} не объявляла ключ данных «{key}»")).hint(hint));
    }

    let file = join(job_dir, "data.json");
    let mut data = Map::new();
    // Повреждённый файл даёт пустоту; значения не той формы отбрасываются поштучно.
    if let Some(Value::Object(current)) = fs::read(&file).ok().and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok()) {
        data.extend(current.into_iter().filter(|(key, value)| value.is_string() && is_data_key(key)));
    }
    for (key, value) in patch {
        data.insert(key.clone(), Value::String(value.clone()));
    }
    let text = serde_json::to_string_pretty(&Value::Object(js_key_order(data))).map_err(|error| Fail::new(error.to_string()).kind(Kind::Internal))?;
    atomic_write(Path::new(&file), &format!("{text}\n")).map_err(|error| Fail::new(format!("{error:#}")).kind(Kind::Internal))
}
