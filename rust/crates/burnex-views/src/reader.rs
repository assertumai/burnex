//! Мягкое чтение каталога прогона для витрины: диагноз вместо отказа.
//! Правила те же, что в `src/parts/pipeline/run/journal/reader.ts`.

use std::fs;
use std::path::{Path, PathBuf};

use burnex_journal::alive::is_process_alive;
use burnex_journal::{JOURNAL_FORMAT, RunManifest, RunStatus, StatusValue, UsageReport, clock, probe_format};
use serde::de::DeserializeOwned;
use serde_json::{Map, Number, Value, json};

/// Число так, как его напишет `JSON.stringify`: целое без дробной части.
pub fn num(value: &Number) -> Value {
    burnex_base::units::json_number(value.as_f64().unwrap_or(0.0))
}

pub fn float(value: &Number) -> f64 {
    value.as_f64().unwrap_or(0.0)
}

/// Значение типа журнала как JSON.
pub fn plain<T: serde::Serialize>(value: &T) -> Value {
    serde_json::to_value(value).unwrap_or(Value::Null)
}

/// Положить необязательное поле.
pub fn put(map: &mut Map<String, Value>, key: &str, value: Option<Value>) {
    if let Some(value) = value {
        map.insert(key.to_string(), value);
    }
}

/// `Date.parse` для строк журнала; нечитаемая строка — `None` (NaN у Node).
pub fn date_ms(text: &str) -> Option<i64> {
    clock::parse_iso(text)
}

/// Сегмент раскладки: ни разделителя, ни шага вверх.
pub fn is_safe_segment(value: &str) -> bool {
    !value.is_empty() && !value.contains("..") && !value.contains('/') && !value.contains('\\')
}

/// Адрес прогона `<ключ проекта>/<прогон>`.
pub fn parse_run_address(value: Option<&str>) -> Option<(String, String)> {
    let parts: Vec<&str> = value?.split('/').filter(|part| !part.is_empty()).collect();
    match parts[..] {
        [key, run_id] if is_safe_segment(key) && is_safe_segment(run_id) => Some((key.to_string(), run_id.to_string())),
        _ => None,
    }
}

/// Раскладка каталога одного прогона.
#[derive(Debug, Clone)]
pub struct Paths {
    pub runs_root: PathBuf,
    pub key: String,
    pub run_id: String,
    pub dir: PathBuf,
}

impl Paths {
    pub fn new(runs_root: &Path, key: &str, run_id: &str) -> Self {
        Self { runs_root: runs_root.to_path_buf(), key: key.to_string(), run_id: run_id.to_string(), dir: runs_root.join(key).join(run_id) }
    }

    pub fn manifest(&self) -> PathBuf {
        self.dir.join("run.json")
    }

    pub fn status(&self) -> PathBuf {
        self.dir.join("status.json")
    }

    pub fn usage(&self) -> PathBuf {
        self.dir.join("usage.json")
    }

    pub fn lock(&self) -> PathBuf {
        self.dir.join("pipeline.lock.yml")
    }

    pub fn jobs(&self) -> PathBuf {
        self.dir.join("jobs")
    }

    pub fn artifacts(&self) -> PathBuf {
        self.dir.join("artifacts")
    }
}

/// Итог мягкого чтения документа: данные и диагноз (оба могут быть сразу —
/// журнал новее читателя, но разобрался).
pub struct Soft<T> {
    pub data: Option<T>,
    pub problem: Option<Value>,
}

impl<T> Soft<T> {
    /// Диагноз, о котором стоит говорить: отсутствие файла бедой не считается.
    pub fn told(&self) -> Option<Value> {
        self.problem.clone().filter(|problem| problem["kind"] != "missing")
    }

    pub fn missing(&self) -> bool {
        self.problem.as_ref().is_some_and(|problem| problem["kind"] == "missing")
    }
}

fn problem(kind: &str, file: &str, at: Option<String>, detail: String, journal_format: Option<i64>) -> Value {
    let mut out = Map::new();
    out.insert("kind".into(), json!(kind));
    out.insert("file".into(), json!(file));
    put(&mut out, "at", at.map(Value::from));
    out.insert("detail".into(), json!(detail));
    put(&mut out, "journalFormat", journal_format.map(Value::from));
    out.insert("readerFormat".into(), json!(JOURNAL_FORMAT));
    Value::Object(out)
}

/// Путь `jobs[2].steps[0]` записью читателя Node: `jobs.2.steps.0`.
fn dotted(path: &serde_path_to_error::Path) -> Option<String> {
    let text: Vec<String> = path
        .iter()
        .filter_map(|segment| match segment {
            serde_path_to_error::Segment::Seq { index } => Some(index.to_string()),
            serde_path_to_error::Segment::Map { key } => Some(key.clone()),
            serde_path_to_error::Segment::Enum { variant } => Some(variant.clone()),
            serde_path_to_error::Segment::Unknown => None,
        })
        .collect();
    (!text.is_empty()).then(|| text.join("."))
}

/// Диагноз документа журнала. Вид беды и файл — как у Node; текст причины при
/// отказе схемы свой (у Node его даёт zod), кроме незнакомого ключа.
fn diagnose<T: DeserializeOwned>(path: &Path, name: &str, journal_format: Option<i64>) -> Soft<T> {
    if !path.exists() {
        return Soft { data: None, problem: Some(problem("missing", name, None, "файл не найден".into(), None)) };
    }
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) => return Soft { data: None, problem: Some(problem("malformed", name, None, format!("не удалось прочитать: {error}"), None)) },
    };
    let raw: Value = match serde_json::from_str(&text) {
        Ok(raw) => raw,
        Err(error) => return Soft { data: None, problem: Some(problem("malformed", name, None, format!("документ не разбирается как JSON: {error}"), None)) },
    };
    match serde_path_to_error::deserialize::<_, T>(raw) {
        Ok(data) => {
            let skew = journal_format.filter(|format| *format > JOURNAL_FORMAT).map(|format| {
                problem("version-skew", name, None, format!("версия формата журнала {format} новее версии читателя {JOURNAL_FORMAT}"), Some(format))
            });
            Soft { data: Some(data), problem: skew }
        }
        Err(error) => {
            let message = error.inner().to_string();
            let unknown = message.strip_prefix("unknown field `").and_then(|rest| rest.split_once('`')).map(|(key, _)| key.to_string());
            let at = dotted(error.path());
            let failure = match unknown {
                Some(key) => {
                    // Путь разбора кончается самим ключом; место замечания — объект, где он лежит.
                    let at = at.and_then(|at| match at.rsplit_once('.') {
                        Some((parent, last)) if last == key => Some(parent.to_string()),
                        None if at == key => None,
                        _ => Some(at),
                    });
                    let kind = if journal_format.is_some_and(|format| format < JOURNAL_FORMAT) { "legacy-journal" } else { "version-skew" };
                    problem(kind, name, at, format!("неизвестный ключ {key}"), journal_format)
                }
                None => {
                    // Пропущенный обязательный ключ: место замечания — сам ключ, как у Node.
                    let missing = message.strip_prefix("missing field `").and_then(|rest| rest.split_once('`')).map(|(key, _)| key);
                    let at = match (at, missing) {
                        (Some(at), Some(key)) => Some(format!("{at}.{key}")),
                        (None, Some(key)) => Some(key.to_string()),
                        (at, None) => at,
                    };
                    problem("malformed", name, at, message, journal_format)
                }
            };
            Soft { data: None, problem: Some(failure) }
        }
    }
}

pub fn read_manifest_soft(paths: &Paths) -> Soft<RunManifest> {
    diagnose(&paths.manifest(), "run.json", probe_format(&paths.manifest()))
}

pub fn read_status_soft(paths: &Paths) -> Soft<RunStatus> {
    diagnose(&paths.status(), "status.json", probe_format(&paths.manifest()))
}

pub fn read_usage_soft(paths: &Paths) -> Soft<UsageReport> {
    diagnose(&paths.usage(), "usage.json", probe_format(&paths.manifest()))
}

/// Прогон жив: состояние `running` и живой процесс с PID из манифеста.
pub fn is_run_alive(paths: &Paths) -> bool {
    let Some(status) = read_status_soft(paths).data else { return false };
    if status.status != StatusValue::Running {
        return false;
    }
    let Some(manifest) = read_manifest_soft(paths).data else { return false };
    let Some(pid) = manifest.pid.as_ref().and_then(Number::as_i64) else { return false };
    is_process_alive(pid as i32, date_ms(&manifest.started_at))
}

fn is_dir(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|meta| meta.is_dir())
}

/// Имена каталога по возрастанию (порядок кодовых единиц UTF-16 у Node и
/// байтовый здесь совпадают на именах журнала).
pub fn dir_names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir).into_iter().flatten().flatten().filter_map(|entry| entry.file_name().into_string().ok()).collect();
    names.sort();
    names
}

/// Проекты корня прогонов: каталоги и пути из `projects.json`.
pub fn list_projects(runs_root: &Path) -> Vec<(String, Option<String>)> {
    let index: Value = fs::read_to_string(runs_root.join("projects.json")).ok().and_then(|text| serde_json::from_str(&text).ok()).unwrap_or(Value::Null);
    dir_names(runs_root)
        .into_iter()
        .filter(|name| is_dir(&runs_root.join(name)))
        .map(|key| {
            let path = index.get(&key).and_then(|entry| entry.get("path")).and_then(Value::as_str).map(str::to_string);
            (key, path)
        })
        .collect()
}

/// Проекты, которые показывает витрина: реестр добавленных, а без него — все.
pub fn shown_projects(runs_root: &Path) -> Vec<(String, Option<String>)> {
    let registry: Option<Value> = fs::read_to_string(runs_root.join("added-projects.json")).ok().and_then(|text| serde_json::from_str(&text).ok());
    let Some(Value::Object(registry)) = registry else { return list_projects(runs_root) };
    let mut shown: Vec<(String, Option<String>)> =
        registry.iter().filter_map(|(key, entry)| Some((key.clone(), Some(entry.get("path")?.as_str()?.to_string())))).collect();
    shown.sort();
    shown
}

/// Прогоны проекта, новейшие первыми. Ссылка прогоном не считается: удаление прошло бы по ней в чужой каталог.
pub fn list_runs(runs_root: &Path, key: &str) -> Vec<String> {
    let dir = runs_root.join(key);
    let mut runs: Vec<String> = dir_names(&dir).into_iter().filter(|name| name != "latest" && fs::symlink_metadata(dir.join(name)).is_ok_and(|meta| meta.is_dir())).collect();
    runs.reverse();
    runs
}

/// Число из имени `<слово><цифры>`.
fn numbered(name: &str, prefix: &str) -> Option<u64> {
    let rest = name.strip_prefix(prefix)?;
    (!rest.is_empty() && rest.bytes().all(|byte| byte.is_ascii_digit())).then(|| rest.parse().ok())?
}

fn numbers(dir: &Path, prefix: &str) -> Vec<u64> {
    let mut found: Vec<u64> = dir_names(dir).iter().filter_map(|name| numbered(name, prefix)).collect();
    found.sort_unstable();
    found
}

/// Проходы цикла, чьи каталоги есть у работы, по возрастанию.
pub fn list_loop_passes(paths: &Paths, job: &str) -> Vec<u64> {
    numbers(&paths.jobs().join(job).join("steps"), "pass-")
}

/// Каталог шага: без указания прохода — последний проход; попытка работы и
/// итерация — последние.
pub fn find_step_dir(paths: &Paths, job: &str, step: &str, pass: Option<u64>) -> Option<PathBuf> {
    let mut dir = paths.jobs().join(job).join("steps");
    if !dir.exists() {
        return None;
    }
    let passes = numbers(&dir, "pass-");
    if !passes.is_empty() {
        let wanted = pass.or(passes.last().copied())?;
        if !passes.contains(&wanted) {
            return None;
        }
        dir = dir.join(format!("pass-{wanted}"));
    }
    for prefix in ["attempt-", "iter-"] {
        if let Some(last) = numbers(&dir, prefix).last() {
            dir = dir.join(format!("{prefix}{last}"));
            if !dir.exists() {
                return None;
            }
        }
    }
    // Порядок перебора — порядок каталога у Node; одноимённых шагов в каталоге нет.
    fs::read_dir(&dir).ok()?.flatten().find_map(|entry| {
        let name = entry.file_name().into_string().ok()?;
        let (index, id) = name.split_once('-')?;
        (id == step && !index.is_empty() && index.bytes().all(|byte| byte.is_ascii_digit())).then(|| entry.path())
    })
}

/// JSON журнала: нечитаемый файл — `None`.
pub fn read_json(path: &Path) -> Option<Value> {
    serde_json::from_str(&fs::read_to_string(path).ok()?).ok()
}
