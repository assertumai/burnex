//! Очередь на экранах: вид очереди по проектам (`ui/backlog.ts`, ответ
//! `GET /api/backlog`) и правки с доски (`ui/screens/scrum/server.ts`:
//! `POST /api/backlog/move`, `/api/backlog/item`, `/api/board/columns`).
//! Функции принимают корень прогонов и тело запроса, возвращают код и JSON
//! ответа. Правки ждут lock очереди, блокируя поток: серверу их звать с
//! потока для блокирующей работы.

use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};

use crate::board::{BOARD_FILE, ColumnSpec, default_columns, is_droppable, read_board_columns, type_name, with_column, write_board_columns};
use crate::edit::{move_between, move_within, with_fields, with_status, without_fields};
use crate::file::{parse_backlog_file, read_backlog_file, write_backlog_file};
use crate::lock::{Held, LockWait, backlog_lock_path, hostname, is_abandoned, read_owner, with_backlog_lock};
use crate::parse::Entry;
use crate::select::{check_needs, declares_needs, parse_run_owner};
use crate::text::{Fail, Kind, Res, is_status_word, join, trim};

const TASKS_FILE: &str = "backlog.md";
const ARCHIVE_FILE: &str = "archived.md";

/// Проект витрины: ключ и путь корня из указателя (без записи в нём — без пути).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectRef {
    pub key: String,
    pub path: Option<String>,
}

/// Проекты, которые показывает витрина (`shownProjects`): добавленные
/// пользователем (`added-projects.json`), а пока реестра нет — все каталоги
/// корня прогонов с путями из `projects.json`.
pub fn shown_projects(runs_root: &Path) -> Vec<ProjectRef> {
    let read = |name: &str| fs::read(runs_root.join(name)).ok().and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok());
    if let Some(Value::Object(registry)) = read("added-projects.json") {
        let mut projects: Vec<ProjectRef> = registry.iter().filter_map(|(key, entry)| Some(ProjectRef { key: key.clone(), path: Some(entry.get("path")?.as_str()?.to_string()) })).collect();
        projects.sort_by(|left, right| left.key.cmp(&right.key));
        return projects;
    }
    let index = read("projects.json").unwrap_or(Value::Null);
    let Ok(entries) = fs::read_dir(runs_root) else { return Vec::new() };
    let mut keys: Vec<String> = entries.flatten().filter(|entry| fs::metadata(entry.path()).is_ok_and(|meta| meta.is_dir())).filter_map(|entry| entry.file_name().into_string().ok()).collect();
    keys.sort();
    keys.into_iter().map(|key| ProjectRef { path: index.get(&key).and_then(|entry| entry.get("path")).and_then(Value::as_str).map(str::to_string), key }).collect()
}

/// Файл очереди в корне проекта — путём, каким его складывает `path.join`.
fn under(project_path: &str, name: &str) -> String {
    if project_path.starts_with('/') { join(project_path, name) } else { format!("{project_path}/{name}") }
}

/// Через сколько запасной путь lock'а (git не ответил) спрашивается у git снова.
const LOCK_PATH_RETRY: Duration = Duration::from_secs(30);

/// Пути lock'а по пути проекта: общий каталог git за жизнь процесса не меняется,
/// а запасной `.backlog.lock` рядом с файлом помнится лишь до повторного вопроса.
static LOCK_PATHS: Mutex<Option<HashMap<String, LockPath>>> = Mutex::new(None);

/// Путь lock'а и момент, после которого его надо спросить заново.
type LockPath = (String, Option<Instant>);

fn lock_path_of(project_path: &str) -> String {
    let mut cache = LOCK_PATHS.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let cache = cache.get_or_insert_with(HashMap::new);
    if let Some((path, retry_at)) = cache.get(project_path)
        && retry_at.is_none_or(|retry_at| Instant::now() < retry_at)
    {
        return path.clone();
    }
    let path = backlog_lock_path(&under(project_path, TASKS_FILE));
    let fallback = path.ends_with("/.backlog.lock");
    cache.insert(project_path.to_string(), (path.clone(), fallback.then(|| Instant::now() + LOCK_PATH_RETRY)));
    path
}

/// Состояние lock-файла очереди проекта: свободен, занят (кем) или нечитаем.
pub fn read_backlog_lock(project_path: &str) -> Value {
    let path = lock_path_of(project_path);
    match read_owner(&path) {
        Held::Free => json!({ "state": "free" }),
        Held::Unreadable => json!({ "state": "unreadable", "path": path }),
        Held::Owner(owner) => json!({
            "state": "held",
            "command": owner.command,
            "pid": burnex_base::units::json_number(owner.pid),
            "host": owner.host,
            "acquiredAt": owner.acquired_at,
            // Та же машина, процесса нет: следующий писатель снимет lock сам.
            "abandoned": is_abandoned(&owner),
            // Владелец на другой машине: его не проверить, снимает человек.
            "foreignHost": owner.host != hostname(),
            "path": path,
        }),
    }
}

fn item_view(entry: &Entry, source_file: &str) -> Value {
    let mut view = Map::new();
    let mut set = |key: &str, value: Value| view.insert(key.to_string(), value);
    set("slug", json!(entry.slug));
    set("status", json!(entry.data.status));
    set("title", json!(entry.data.title));
    set("why", json!(entry.data.why));
    set("doneWhen", json!(entry.data.done_when));
    set("group", json!(entry.group()));
    set("track", json!(entry.data.track.as_deref().unwrap_or("")));
    set("needs", json!(entry.needs()));
    if let Some(started_at) = &entry.data.started_at {
        set("startedAt", json!(started_at));
    }
    if let Some(reason) = &entry.data.reason {
        set("reason", json!(reason));
    }
    if let Some(claimed_by) = &entry.data.claimed_by {
        set("claimedBy", json!(claimed_by));
        // Правило формы владельца браузеру не отдаётся: разбирает его движок.
        if let Some(run_id) = parse_run_owner(claimed_by) {
            set("ownerRunId", json!(run_id));
        }
    }
    set("sourceFile", json!(source_file));
    Value::Object(view)
}

fn failure(error: &Fail, source_file: &str) -> Value {
    match &error.at {
        Some(at) => json!({ "sourceFile": source_file, "error": error.message, "errorAt": at }),
        None => json!({ "sourceFile": source_file, "error": error.message }),
    }
}

/// Вид очереди улучшений по проектам (`buildBacklog`): пункты `backlog.md`, затем
/// `archived.md`, отказы разбора по файлам, раскладка колонок и блокировка.
/// Проект без пути и проект без обоих файлов в вид не попадают.
pub fn backlog_overview(projects: &[ProjectRef], generated_at: &str) -> Value {
    let mut views = Vec::new();
    for project in projects {
        let Some(path) = &project.path else { continue };
        let mut items = Vec::new();
        let mut failures = Vec::new();
        let mut any_file_present = false;
        for source_file in [TASKS_FILE, ARCHIVE_FILE] {
            let file = under(path, source_file);
            let parsed = match read_backlog_file(&file) {
                Ok(text) => parse_backlog_file(&file, &text),
                Err(error) if error.kind == Kind::Missing => continue,
                Err(error) => Err(error),
            };
            any_file_present = true;
            match parsed {
                Ok(entries) => items.extend(entries.iter().map(|entry| item_view(entry, source_file))),
                Err(error) => failures.push(failure(&error, source_file)),
            }
        }
        if !any_file_present {
            continue;
        }
        // Сломанная раскладка не гасит доску: колонки встают встроенные, а отказ
        // виден рядом с отказами файлов очереди.
        let columns = read_board_columns(path).unwrap_or_else(|error| {
            failures.push(failure(&error, BOARD_FILE));
            default_columns()
        });
        views.push(json!({
            "projectKey": project.key,
            "projectPath": path,
            "items": items,
            "failures": failures,
            "columns": columns.iter().map(ColumnSpec::to_value).collect::<Vec<_>>(),
            "lock": read_backlog_lock(path),
        }));
    }
    json!({ "projects": views, "generatedAt": generated_at })
}

/// Ответ маршрута: код HTTP и тело JSON.
#[derive(Debug, Clone, PartialEq)]
pub struct Reply {
    pub status: u16,
    pub body: Value,
}

fn refuse(status: u16, error: impl Into<String>) -> Reply {
    Reply { status, body: json!({ "error": error.into() }) }
}

fn done() -> Reply {
    Reply { status: 200, body: json!({ "ok": true }) }
}

/// Тело запроса объектом; первое замечание схемы — текстом, каким его даёт zod.
fn body_object(body: &str) -> Result<Map<String, Value>, Reply> {
    let raw: Value = serde_json::from_str(if body.is_empty() { "{}" } else { body }).map_err(|_| refuse(400, "Request body is not valid JSON"))?;
    match raw {
        Value::Object(fields) => Ok(fields),
        other => Err(mismatch(format!("Invalid input: expected object, received {}", type_name(Some(&other))))),
    }
}

fn mismatch(issue: String) -> Reply {
    refuse(400, format!("Request body does not match the format: {issue}"))
}

/// Строковое поле схемы: обязательное либо нет, непустое либо любое.
fn text_field<'a>(fields: &'a Map<String, Value>, name: &str, required: bool, non_empty: bool) -> Result<Option<&'a str>, String> {
    match fields.get(name) {
        None if !required => Ok(None),
        Some(Value::String(value)) if non_empty && value.is_empty() => Err("Too small: expected string to have >=1 characters".to_string()),
        Some(Value::String(value)) => Ok(Some(value)),
        other => Err(format!("Invalid input: expected string, received {}", type_name(other))),
    }
}

/// Лишние ключи строгой схемы — последним замечанием своего уровня.
fn strict(fields: &Map<String, Value>, known: &[&str]) -> Result<(), String> {
    let unknown: Vec<String> = fields.keys().filter(|key| !known.contains(&key.as_str())).map(|key| format!("\"{key}\"")).collect();
    match unknown.len() {
        0 => Ok(()),
        1 => Err(format!("Unrecognized key: {}", unknown[0])),
        _ => Err(format!("Unrecognized keys: {}", unknown.join(", "))),
    }
}

fn project_path(runs_root: &Path, key: &str) -> Result<String, Reply> {
    shown_projects(runs_root).into_iter().find(|project| project.key == key).and_then(|project| project.path).ok_or_else(|| refuse(400, format!("Project {key} is unknown to the projects.json index")))
}

/// Отсутствующий файл — пустой текст, а не отказ: архив заводится первым же переносом.
fn read_or_empty(file: &str) -> Res<String> {
    if Path::new(file).exists() { read_backlog_file(file) } else { Ok(String::new()) }
}

fn holds_slug(file: &str, text: &str, slug: &str) -> Res<bool> {
    Ok(!text.is_empty() && parse_backlog_file(file, text)?.iter().any(|entry| entry.slug == slug))
}

/// Ответ на отказ правки: занятая очередь — 409 (повторить можно), отказ
/// движка — 400 с местом, неожиданность — 500.
fn refusal(error: Fail, unexpected: &str, with_place: bool) -> Reply {
    match (error.kind, &error.at) {
        (Kind::LockTimeout, _) => refuse(409, error.message),
        (Kind::Internal, _) => refuse(500, format!("{unexpected}: {}", error.message)),
        (_, Some(at)) if with_place => Reply { status: 400, body: json!({ "error": error.message, "at": at }) },
        _ => refuse(400, error.message),
    }
}

fn not_found(slug: &str) -> Reply {
    refuse(404, format!("Item {slug} not found in {TASKS_FILE} or {ARCHIVE_FILE}"))
}

/// `POST /api/backlog/move`: перенести пункт в колонку `column` проекта
/// `project`, поставив перед пунктом `before` (без него — в конец). Колонка
/// `archive` — файл `archived.md`: перенос в архив статус пункта не трогает.
pub fn move_item(runs_root: &Path, body: &str, wait: LockWait) -> Reply {
    let fields = match body_object(body) {
        Ok(fields) => fields,
        Err(reply) => return reply,
    };
    let parsed = (|| {
        let project = text_field(&fields, "project", true, true)?.unwrap_or_default();
        let slug = text_field(&fields, "slug", true, true)?.unwrap_or_default();
        let column = text_field(&fields, "column", true, false)?.unwrap_or_default();
        if !is_status_word(column) {
            return Err("column is not a status word".to_string());
        }
        let before = text_field(&fields, "before", false, true)?;
        strict(&fields, &["project", "slug", "column", "before"])?;
        Ok((project, slug, column, before))
    })();
    let (project, slug, column, before) = match parsed {
        Ok(parsed) => parsed,
        Err(issue) => return mismatch(issue),
    };

    // Взятие в работу — дело запуска, а не доски: `backlog pick` проставляет и
    // `in_progress`, и `started_at` одним вызовом.
    if column == "in_progress" {
        return refuse(400, "An item is moved into progress by launching a pipeline (backlog pick), not by dragging it on the board");
    }
    let project = match project_path(runs_root, project) {
        Ok(path) => path,
        Err(reply) => return reply,
    };
    let tasks_file = under(&project, TASKS_FILE);
    let archive_file = under(&project, ARCHIVE_FILE);

    let moved = (|| {
        // Писать статус, под который на доске нет колонки, доска не вправе.
        if !read_board_columns(&project)?.iter().any(|entry| entry.id == column) || !is_droppable(column) {
            return Ok(Err(refuse(400, format!("Column {column} does not exist on the project board ({BOARD_FILE})"))));
        }
        // Один захват на оба файла: перенос читает и правит пару.
        let found = with_backlog_lock(&tasks_file, "ui scrum move", wait, || {
            let tasks_text = read_or_empty(&tasks_file)?;
            let archive_text = read_or_empty(&archive_file)?;
            let in_tasks = holds_slug(&tasks_file, &tasks_text, slug)?;
            let in_archive = holds_slug(&archive_file, &archive_text, slug)?;
            if !in_tasks && !in_archive {
                return Ok(false);
            }
            let to_archive = column == "archive";
            let stamped = |text: String| if to_archive { Ok(text) } else { with_status(&text, slug, column) };
            let (from_file, from_text) = if in_tasks { (&tasks_file, &tasks_text) } else { (&archive_file, &archive_text) };
            let (to_file, to_text) = if to_archive { (&archive_file, &archive_text) } else { (&tasks_file, &tasks_text) };

            if from_file == to_file {
                // Статус проставляется после перестановки: порядок строк уже окончательный.
                return write_backlog_file(from_file, &stamped(move_within(from_text, slug, before, from_file)?)?).map(|()| true);
            }
            let (from_next, to_next) = move_between(from_text, to_text, slug, before, from_file, to_file)?;
            // Граф `needs` проверяется по паре файлов, какой она станет: пункт,
            // вернувшийся из архива, приносит зависимости, которых никто не проверял.
            let (next_tasks, next_archive) = if to_archive { (&from_next, &to_next) } else { (&to_next, &from_next) };
            let tasks = parse_backlog_file(&tasks_file, next_tasks)?;
            if declares_needs(&tasks) {
                check_needs(&tasks, &parse_backlog_file(&archive_file, next_archive)?)?;
            }
            // Источник пишется вторым: пункт, задвоенный на мгновение, виден
            // дважды, а пропавший из обоих файлов не виден нигде.
            write_backlog_file(to_file, &stamped(to_next)?)?;
            write_backlog_file(from_file, &from_next)?;
            Ok(true)
        })?;
        Ok(Ok(found))
    })();
    match moved {
        Ok(Ok(true)) => done(),
        Ok(Ok(false)) => not_found(slug),
        Ok(Err(reply)) => reply,
        Err(error) => refusal(error, "Could not move the item", true),
    }
}

/// Поля пункта, которые правит панель деталей: обязательные и необязательные.
const REQUIRED_FIELDS: [&str; 3] = ["title", "why", "done_when"];
const OPTIONAL_FIELDS: [&str; 4] = ["group", "track", "repos", "needs"];

/// `POST /api/backlog/item`: правка полей пункта, где бы он ни лежал — в
/// очереди либо в архиве. Пустое значение необязательного поля убирает само
/// поле; пустое значение обязательного — отказ. Записывается только текст,
/// прошедший разбор целиком.
pub fn edit_item(runs_root: &Path, body: &str, wait: LockWait) -> Reply {
    let fields = match body_object(body) {
        Ok(fields) => fields,
        Err(reply) => return reply,
    };
    let names: Vec<&str> = REQUIRED_FIELDS.into_iter().chain(OPTIONAL_FIELDS).collect();
    let parsed = (|| {
        let project = text_field(&fields, "project", true, true)?.unwrap_or_default();
        let slug = text_field(&fields, "slug", true, true)?.unwrap_or_default();
        let Some(Value::Object(values)) = fields.get("fields") else {
            return Err(format!("Invalid input: expected object, received {}", type_name(fields.get("fields"))));
        };
        let mut edits = Vec::new();
        for name in &names {
            if let Some(value) = text_field(values, name, false, false)? {
                edits.push((*name, trim(value)));
            }
        }
        strict(values, &names)?;
        strict(&fields, &["project", "slug", "fields"])?;
        Ok((project, slug, edits))
    })();
    let (project, slug, edits) = match parsed {
        Ok(parsed) => parsed,
        Err(issue) => return mismatch(issue),
    };
    let project = match project_path(runs_root, project) {
        Ok(path) => path,
        Err(reply) => return reply,
    };

    if let Some((name, _)) = edits.iter().find(|(name, value)| value.is_empty() && REQUIRED_FIELDS.contains(name)) {
        return refuse(400, format!("Field “{name}” is required and cannot be empty"));
    }
    let set: Vec<(&str, &str)> = edits.iter().copied().filter(|(_, value)| !value.is_empty()).collect();
    let remove: Vec<&str> = edits.iter().filter(|(_, value)| value.is_empty()).map(|(name, _)| *name).collect();
    if edits.is_empty() {
        return refuse(400, "No fields to edit were named");
    }
    let tasks_file = under(&project, TASKS_FILE);
    let archive_file = under(&project, ARCHIVE_FILE);

    let edited = with_backlog_lock(&tasks_file, "ui scrum edit", wait, || {
        let tasks_text = read_or_empty(&tasks_file)?;
        let in_tasks = holds_slug(&tasks_file, &tasks_text, slug)?;
        let (file, text) = if in_tasks { (&tasks_file, tasks_text) } else { (&archive_file, read_or_empty(&archive_file)?) };
        if !holds_slug(file, &text, slug)? {
            return Ok(false);
        }
        let edited = without_fields(&with_fields(&text, slug, &set)?, slug, &remove)?;
        // Разбор всего файла заново — проверка перед записью.
        let entries = parse_backlog_file(file, &edited)?;
        // Связи `needs` проверяются тем же правилом, что у `list` и `pick`;
        // архивные пункты своих зависимостей не проверяют.
        if in_tasks && declares_needs(&entries) {
            check_needs(&entries, &parse_backlog_file(&archive_file, &read_or_empty(&archive_file)?)?)?;
        }
        write_backlog_file(file, &edited).map(|()| true)
    });
    match edited {
        Ok(true) => done(),
        Ok(false) => not_found(slug),
        Err(error) => refusal(error, "Could not write the item", true),
    }
}

/// Место новой колонки: целое неотрицательное число.
fn index_field(fields: &Map<String, Value>) -> Result<u64, String> {
    const SAFE: f64 = 9_007_199_254_740_991.0;
    let Some(Value::Number(number)) = fields.get("index") else {
        return Err(format!("Invalid input: expected number, received {}", type_name(fields.get("index"))));
    };
    let value = number.as_f64().unwrap_or(f64::NAN);
    if value.fract() != 0.0 {
        Err("Invalid input: expected int, received number".to_string())
    } else if value > SAFE {
        Err("Too big: expected int to be <=9007199254740991".to_string())
    } else if value < -SAFE {
        Err("Too small: expected int to be >=-9007199254740991".to_string())
    } else if value < 0.0 {
        Err("Too small: expected number to be >=0".to_string())
    } else {
        Ok(value as u64)
    }
}

/// `POST /api/board/columns`: завести колонку под статус `id` на месте `index`
/// (0 — самая левая). Пишет всю раскладку в `.burnex/board.yml`.
pub fn add_column(runs_root: &Path, body: &str) -> Reply {
    let fields = match body_object(body) {
        Ok(fields) => fields,
        Err(reply) => return reply,
    };
    let parsed = (|| {
        let project = text_field(&fields, "project", true, true)?.unwrap_or_default();
        let id = text_field(&fields, "id", true, false)?.unwrap_or_default();
        if !is_status_word(id) {
            return Err("status must be a word of lowercase latin letters, digits and _".to_string());
        }
        let title = text_field(&fields, "title", false, false)?.map(trim).filter(|title| !title.is_empty());
        let index = index_field(&fields)?;
        strict(&fields, &["project", "id", "title", "index"])?;
        Ok((project, id, title, index))
    })();
    let (project, id, title, index) = match parsed {
        Ok(parsed) => parsed,
        Err(issue) => return mismatch(issue),
    };
    let project = match project_path(runs_root, project) {
        Ok(path) => path,
        Err(reply) => return reply,
    };

    let column = ColumnSpec { id: id.to_string(), title: title.map(str::to_string) };
    let written = read_board_columns(&project).and_then(|columns| match with_column(&columns, column, index) {
        Ok(next) => write_board_columns(&project, &next).map(|()| None),
        Err(problem) => Ok(Some(refuse(400, format!("Column not added: {problem}")))),
    });
    match written {
        Ok(None) => done(),
        Ok(Some(reply)) => reply,
        Err(error) => refusal(error, "Could not write the board columns", false),
    }
}
