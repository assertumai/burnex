//! Доска очереди: раскладка колонок (`scrumView.ts`), её файл `.burnex/board.yml`
//! (`boardFile.ts`) и виды экранов «Бэклог» и «Доска» (`backlogView.ts`,
//! `scrumView.ts`) — чистыми функциями над JSON, который ходит между сервером и страницей.

use std::fs;
use std::path::Path;

use indexmap::IndexMap;
use serde_json::{Map, Value, json};

use crate::parse::BACKLOG_STATUSES;
use crate::text::{Fail, Kind, Res, is_status_word, node_io_message, read_text};

/// Встроенные колонки доски: три состояния формата очереди и архив — не
/// состояние, а файл `archived.md`.
pub const SCRUM_COLUMNS: [&str; 4] = ["todo", "in_progress", "done", "archive"];

/// Путь файла раскладки относительно корня проекта — им же отказ подписывается на экранах.
pub const BOARD_FILE: &str = ".burnex/board.yml";

const ARCHIVE_COLUMN: &str = "archive";
const ARCHIVE_FILE: &str = "archived.md";

/// Колонка в раскладке проекта: имя статуса (либо `archive`) и необязательное название.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ColumnSpec {
    pub id: String,
    pub title: Option<String>,
}

impl ColumnSpec {
    pub fn to_value(&self) -> Value {
        match &self.title {
            Some(title) => json!({ "id": self.id, "title": title }),
            None => json!({ "id": self.id }),
        }
    }
}

pub fn default_columns() -> Vec<ColumnSpec> {
    SCRUM_COLUMNS.iter().map(|id| ColumnSpec { id: id.to_string(), title: None }).collect()
}

fn builtin_title(id: &str) -> Option<&'static str> {
    Some(match id {
        "todo" => "To do",
        "in_progress" => "In progress",
        "done" => "Done",
        "archive" => "Archive",
        _ => return None,
    })
}

pub fn column_title(id: &str, title: Option<&str>) -> String {
    title.filter(|title| !title.is_empty()).or_else(|| builtin_title(id)).unwrap_or(id).to_string()
}

/// Колонка, в которую доска вправе перенести карточку: в работу переводит запуск пайплайна, а не перенос.
pub fn is_droppable(id: &str) -> bool {
    id != "in_progress"
}

/// Изъян раскладки колонок либо `None`, если раскладка годна.
pub fn columns_problem(columns: &[ColumnSpec]) -> Option<String> {
    for (index, column) in columns.iter().enumerate() {
        if !is_status_word(&column.id) {
            return Some(format!("column “{}” must be a word of lowercase latin letters, digits and _", column.id));
        }
        if columns[..index].iter().any(|seen| seen.id == column.id) {
            return Some(format!("column “{}” is declared twice", column.id));
        }
    }
    let missing: Vec<&str> = SCRUM_COLUMNS.into_iter().filter(|id| !columns.iter().any(|column| column.id == *id)).collect();
    (!missing.is_empty()).then(|| format!("built-in columns missing: {}", missing.join(", ")))
}

/// Раскладка с новой колонкой на месте `index` (0 — самой левой). Отказ — текст причины.
pub fn with_column(columns: &[ColumnSpec], column: ColumnSpec, index: u64) -> Result<Vec<ColumnSpec>, String> {
    if column.id == ARCHIVE_COLUMN {
        return Err("the name archive is taken by the archive column".to_string());
    }
    if index > columns.len() as u64 {
        return Err(format!("position {index} is outside a board of {} columns", columns.len()));
    }
    let mut next = columns.to_vec();
    next.insert(index as usize, column);
    match columns_problem(&next) {
        Some(problem) => Err(problem),
        None => Ok(next),
    }
}

/// Колонка, в которой пункт виден, либо `None`, когда колонки под его статус нет.
/// Файл решает раньше статуса; `failed` без собственной колонки показывается в `done`.
pub fn column_of<'a>(status: &'a str, source_file: &str, column_ids: &[&str]) -> Option<&'a str> {
    if source_file == ARCHIVE_FILE {
        return Some(ARCHIVE_COLUMN);
    }
    // Статус `archive` в `backlog.md` колонкой архива не является: архив — файл.
    if status != ARCHIVE_COLUMN && column_ids.contains(&status) {
        return Some(status);
    }
    (status == "failed" && column_ids.contains(&"done")).then_some("done")
}

/// Слаг, перед которым встанет карточка, брошенная на место `index` в колонке.
/// Бросок в конец колонки отвечает «перед тем, что идёт в файле за последним
/// пунктом колонки»; пустая колонка — в конец файла (`None`).
pub fn insertion_before<'a>(file_order: &'a [String], column_slugs: &'a [String], index: usize) -> Option<&'a str> {
    if let Some(at) = column_slugs.get(index) {
        return Some(at);
    }
    let last = column_slugs.last()?;
    let after = file_order.iter().position(|slug| slug == last)? + 1;
    file_order.get(after).map(String::as_str)
}

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or_default()
}

fn list<'a>(value: &'a Value, key: &str) -> &'a [Value] {
    value.get(key).and_then(Value::as_array).map_or(&[], Vec::as_slice)
}

/// Значения фильтра с текущим выбором внутри, даже если данные его уже не содержат.
fn with_current_option(mut options: Vec<Value>, current: Option<&str>, label: impl Fn(&str) -> String) -> Vec<Value> {
    if let Some(current) = current
        && !options.iter().any(|option| text(option, "value") == current)
    {
        options.push(json!({ "value": current, "label": label(current) }));
    }
    options
}

fn project_options(sections: &[Value]) -> Vec<Value> {
    sections.iter().map(|section| json!({ "value": text(section, "projectKey"), "label": text(section, "projectPath") })).collect()
}

/// Вид экрана «Бэклог»: пункты, отобранные по `filters` (`status`, `project`),
/// пронумерованные местом в файле своего проекта и упорядоченные (`asc` либо
/// `desc`) разделами по проекту.
pub fn view_backlog(sections: &[Value], status: Option<&str>, project: Option<&str>, descending: bool) -> Value {
    let options = with_current_option(project_options(sections), project, str::to_string);
    let in_scope: Vec<&Value> = sections.iter().filter(|section| project.is_none_or(|project| text(section, "projectKey") == project)).collect();

    // Числа по статусам считаются по пунктам, прошедшим остальные фильтры; статус
    // вне известных получает своё значение вслед за ними, в порядке первого появления.
    let mut counts: IndexMap<&str, u64> = BACKLOG_STATUSES.iter().map(|status| (*status, 0)).collect();
    for section in &in_scope {
        for item in list(section, "items") {
            *counts.entry(text(item, "status")).or_default() += 1;
        }
    }
    let total: usize = sections.iter().map(|section| list(section, "items").len()).sum();

    let mut shown = 0;
    let mut views = Vec::new();
    for section in in_scope {
        let failures = list(section, "failures");
        let items = list(section, "items");
        let mut numbered: Vec<Value> = items.iter().enumerate().filter(|(_, item)| status.is_none_or(|status| text(item, "status") == status)).map(|(index, item)| json!({ "planNumber": index + 1, "item": item })).collect();
        // Раздел без отказов, в котором отбор по статусу ничего не оставил,
        // прячется; отказ сам по себе причина раздел не прятать.
        if numbered.is_empty() && failures.is_empty() && (status.is_some() || !items.is_empty()) {
            continue;
        }
        if descending {
            numbered.reverse();
        }
        shown += numbered.len();
        views.push(json!({ "projectKey": text(section, "projectKey"), "projectPath": text(section, "projectPath"), "failures": failures, "items": numbered }));
    }

    json!({
        "sections": views,
        "statusCounts": counts.iter().map(|(status, count)| json!({ "status": status, "count": count })).collect::<Vec<_>>(),
        "projectOptions": options,
        "shown": shown,
        "total": total,
    })
}

/// Доска одного проекта: выбранного либо первого. Пункты раскладываются по
/// колонкам проекта; статусы без колонки показываются отдельно.
pub fn view_board(projects: &[Value], selected: Option<&str>) -> Value {
    let current = projects.iter().find(|project| selected.is_some_and(|selected| text(project, "projectKey") == selected)).or(projects.first());
    let items = current.map_or(&[][..], |project| list(project, "items"));
    let default_specs: Vec<Value> = default_columns().iter().map(ColumnSpec::to_value).collect();
    let specs: &[Value] = current.and_then(|project| project.get("columns")).and_then(Value::as_array).map_or(&default_specs, Vec::as_slice);
    let ids: Vec<&str> = specs.iter().map(|spec| text(spec, "id")).collect();
    fn column<'a>(item: &'a Value, ids: &[&str]) -> Option<&'a str> {
        column_of(text(item, "status"), text(item, "sourceFile"), ids)
    }

    let columns: Vec<Value> = specs
        .iter()
        .map(|spec| {
            let id = text(spec, "id");
            json!({ "id": id, "title": column_title(id, spec.get("title").and_then(Value::as_str)), "items": items.iter().filter(|item| column(item, &ids) == Some(id)).collect::<Vec<_>>() })
        })
        .collect();
    let mut unplaced: IndexMap<&str, Vec<&Value>> = IndexMap::new();
    for item in items.iter().filter(|item| column(item, &ids).is_none()) {
        unplaced.entry(text(item, "status")).or_default().push(item);
    }
    let order = |archived: bool| items.iter().filter(|item| (text(item, "sourceFile") == ARCHIVE_FILE) == archived).map(|item| text(item, "slug")).collect::<Vec<_>>();

    json!({
        "projectKey": current.map_or("", |project| text(project, "projectKey")),
        "projectPath": current.map_or("", |project| text(project, "projectPath")),
        "projectOptions": with_current_option(project_options(projects), selected, |value| format!("{value} (queue not visible)")),
        "columns": columns,
        "columnSpecs": specs,
        "unplaced": unplaced.iter().map(|(status, entries)| json!({ "status": status, "items": entries })).collect::<Vec<_>>(),
        "failures": current.map_or(&[][..], |project| list(project, "failures")),
        "tasksOrder": order(false),
        "archiveOrder": order(true),
    })
}

/// Имя типа значения, каким его называет zod.
pub(crate) fn type_name(value: Option<&Value>) -> &'static str {
    match value {
        None => "undefined",
        Some(Value::Null) => "null",
        Some(Value::Bool(_)) => "boolean",
        Some(Value::Number(_)) => "number",
        Some(Value::String(_)) => "string",
        Some(Value::Array(_)) => "array",
        Some(Value::Object(_)) => "object",
    }
}

/// Замечание схемы файла раскладки: путь, текст и называет ли оно лишний ключ.
struct Issue {
    path: Vec<String>,
    message: String,
    unknown_key: bool,
}

fn unknown_keys(map: &Map<String, Value>, known: &[&str], path: &[String], issues: &mut Vec<Issue>) {
    let keys: Vec<&str> = map.keys().map(String::as_str).filter(|key| !known.contains(key)).collect();
    if !keys.is_empty() {
        let noun = if keys.len() == 1 { "неизвестный ключ" } else { "неизвестные ключи" };
        issues.push(Issue { path: path.to_vec(), message: format!("{noun} {}", keys.join(", ")), unknown_key: true });
    }
}

/// Замечания схемы `{ columns: [{ id, title? }] }` в том порядке, в каком их выдаёт zod.
fn schema_issues(raw: &Value) -> Vec<Issue> {
    let mut issues = Vec::new();
    let invalid = |path: &[String], expected: &str, value: Option<&Value>| Issue { path: path.to_vec(), message: format!("Invalid input: expected {expected}, received {}", type_name(value)), unknown_key: false };
    let Value::Object(document) = raw else { return vec![invalid(&[], "object", Some(raw))] };
    let columns_path = vec!["columns".to_string()];
    match document.get("columns") {
        Some(Value::Array(columns)) => {
            for (index, column) in columns.iter().enumerate() {
                let path = [columns_path.clone(), vec![index.to_string()]].concat();
                let Value::Object(fields) = column else {
                    issues.push(invalid(&path, "object", Some(column)));
                    continue;
                };
                for (name, required) in [("id", true), ("title", false)] {
                    let field_path = [path.clone(), vec![name.to_string()]].concat();
                    match fields.get(name) {
                        None if !required => {}
                        Some(Value::String(value)) if value.is_empty() => issues.push(Issue { path: field_path, message: "Too small: expected string to have >=1 characters".to_string(), unknown_key: false }),
                        Some(Value::String(_)) => {}
                        other => issues.push(invalid(&field_path, "string", other)),
                    }
                }
                unknown_keys(fields, &["id", "title"], &path, &mut issues);
            }
        }
        other => issues.push(invalid(&columns_path, "array", other)),
    }
    unknown_keys(document, &["columns"], &[], &mut issues);
    issues
}

/// Раскладка колонок проекта; без файла — встроенная.
pub fn read_board_columns(project_root: &str) -> Res<Vec<ColumnSpec>> {
    let path = Path::new(project_root).join(BOARD_FILE).to_string_lossy().into_owned();
    if !Path::new(&path).exists() {
        return Ok(default_columns());
    }
    let invalid_yaml = |reason: String| Fail::new(format!("Board columns file is not valid YAML: {reason}")).file(&path);
    let text = read_text(&path).map_err(|error| invalid_yaml(node_io_message(&error, "open", &path)))?;
    let raw: Value = yaml_serde::from_str(&text).map_err(|error| invalid_yaml(error.to_string()))?;

    // Отказ объясняет замечание о лишнем ключе, затем — самое глубокое по пути;
    // при равенстве побеждает первое.
    let mut best: Option<Issue> = None;
    for issue in schema_issues(&raw) {
        let better = best.as_ref().is_none_or(|best| (issue.unknown_key, issue.path.len()) > (best.unknown_key, best.path.len()));
        if better {
            best = Some(issue);
        }
    }
    if let Some(issue) = best {
        let fail = Fail::new(format!("Board columns file does not match the format: {}", issue.message)).file(&path);
        return Err(if issue.path.is_empty() { fail } else { fail.at(&issue.path.join(".")) });
    }

    let columns: Vec<ColumnSpec> = raw["columns"].as_array().into_iter().flatten().map(|column| ColumnSpec { id: column["id"].as_str().unwrap_or_default().to_string(), title: column["title"].as_str().map(str::to_string) }).collect();
    match columns_problem(&columns) {
        Some(problem) => Err(Fail::new(format!("Board columns file: {problem}")).file(&path)),
        None => Ok(columns),
    }
}

/// Перенос длинного значения по ширине 80, как `foldFlowLines` библиотеки
/// `yaml`: строка рвётся на пробеле между словами, а в двойных кавычках, где
/// такого пробела нет, — где придётся, с экранированием перевода строки.
fn fold(text: &str, indent: &str, quoted: bool, indent_at_start: usize) -> String {
    const LINE_WIDTH: usize = 80;
    const MIN_CONTENT_WIDTH: usize = 20;
    let chars: Vec<char> = text.chars().collect();
    let at = |index: i64| usize::try_from(index).ok().and_then(|index| chars.get(index)).copied();
    let end_step = (1 + MIN_CONTENT_WIDTH).max(1 + LINE_WIDTH.saturating_sub(indent.len())) as i64;
    if chars.len() as i64 <= end_step {
        return text.to_string();
    }
    let mut folds: Vec<i64> = Vec::new();
    let mut escaped_folds: Vec<i64> = Vec::new();
    let mut end = (LINE_WIDTH - indent.len()) as i64;
    if indent_at_start > LINE_WIDTH - MIN_CONTENT_WIDTH {
        folds.push(0);
    } else {
        end = (LINE_WIDTH - indent_at_start) as i64;
    }
    let (mut split, mut prev): (Option<i64>, Option<char>) = (None, None);
    let (mut i, mut escape_start, mut escape_end) = (-1i64, -1i64, -1i64);
    loop {
        i += 1;
        let Some(mut ch) = at(i) else { break };
        if quoted && ch == '\\' {
            escape_start = i;
            i += match at(i + 1) {
                Some('x') => 3,
                Some('u') => 5,
                Some('U') => 9,
                _ => 1,
            };
            escape_end = i;
        }
        if ch == '\n' {
            end = i + indent.len() as i64 + end_step;
            split = None;
        } else {
            let between = |symbol: Option<char>| symbol.is_some_and(|symbol| !matches!(symbol, ' ' | '\n' | '\t'));
            // Пробел между словами можно заменить переводом строки с отступом.
            if ch == ' ' && between(prev) && between(at(i + 1)) {
                split = Some(i);
            }
            if i >= end {
                if let Some(at_split) = split.take() {
                    folds.push(at_split);
                    end = at_split + end_step;
                } else if quoted {
                    // Пробелы в конце строки могут выйти за ширину.
                    while matches!(prev, Some(' ' | '\t')) {
                        prev = Some(ch);
                        i += 1;
                        match at(i) {
                            Some(next) => ch = next,
                            None => break,
                        }
                    }
                    // Место под экранированный перевод строки, не разрывая предыдущий экран.
                    let j = if i > escape_end + 1 { i - 2 } else { escape_start - 1 };
                    if escaped_folds.contains(&j) {
                        return text.to_string();
                    }
                    folds.push(j);
                    escaped_folds.push(j);
                    end = j + end_step;
                }
            }
        }
        prev = Some(ch);
    }
    let Some(first) = folds.first() else { return text.to_string() };
    let slice = |from: i64, to: i64| chars[from.max(0) as usize..(to.max(0) as usize).min(chars.len())].iter().collect::<String>();
    let mut out = slice(0, *first);
    for (index, fold) in folds.iter().enumerate() {
        let end = folds.get(index + 1).copied().filter(|next| *next != 0).unwrap_or(chars.len() as i64);
        if *fold == 0 {
            out = format!("\n{indent}{}", slice(0, end));
        } else {
            if quoted && escaped_folds.contains(fold) {
                out.push_str(&format!("{}\\", slice(*fold, fold + 1)));
            }
            out.push_str(&format!("\n{indent}{}", slice(fold + 1, end)));
        }
    }
    out
}

/// Текст файла раскладки, каким его печатает `yaml` с шириной строки по
/// умолчанию: длинное название переносится.
fn board_document(columns: &[ColumnSpec]) -> String {
    const TITLE: &str = "    title: ";
    let document = json!({ "columns": columns.iter().map(ColumnSpec::to_value).collect::<Vec<_>>() });
    let text = burnex_document::yaml_out::stringify(&document, &[]);
    let lines: Vec<String> = text
        .split('\n')
        .map(|line| match line.strip_prefix(TITLE) {
            Some(value) if !value.starts_with(['|', '>']) => format!("{TITLE}{}", fold(value, "      ", value.starts_with('"'), "title:".len() + 1)),
            _ => line.to_string(),
        })
        .collect();
    lines.join("\n")
}

/// Записать раскладку целиком — через временный файл: наблюдатель очереди
/// перечитывает её на каждом такте.
pub fn write_board_columns(project_root: &str, columns: &[ColumnSpec]) -> Res<()> {
    if let Some(problem) = columns_problem(columns) {
        return Err(Fail::new(format!("Column layout not written: {problem}")));
    }
    let path = Path::new(project_root).join(BOARD_FILE);
    let shown = path.to_string_lossy().into_owned();
    let internal = |error: std::io::Error, call: &str, path: &str| Fail::new(node_io_message(&error, call, path)).kind(Kind::Internal);
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|error| internal(error, "mkdir", &dir.to_string_lossy()))?;
    }
    let temporary = format!("{shown}.{}.tmp", std::process::id());
    fs::write(&temporary, board_document(columns)).map_err(|error| internal(error, "open", &temporary))?;
    fs::rename(&temporary, &path).map_err(|error| internal(error, "rename", &temporary))
}
