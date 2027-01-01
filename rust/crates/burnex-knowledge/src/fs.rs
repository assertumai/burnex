//! Встроенный источник знания: каталог файлов Markdown с шапкой YAML
//! (`src/parts/pipeline/domain/knowledge/fs.ts`).
//!
//! Оглавление производно от шапок; три независимых предела — на записи единиц
//! в оглавлении, на записи каталогов практики спецификации и на тело одной
//! единицы; устаревшее инвалидируется (`status: superseded`), а не удаляется.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::LazyLock;

use anyhow::Result;
use burnex_base::Fault;
use burnex_base::units::{format_tokens, js_number};
use burnex_document::glob::matches_glob;
use burnex_document::paths;
use regress::Regex;
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::text::{errno_name, estimate_tokens, group, js_cmp, js_trim, read_text, regex, utf16_head, utf16_len};
use crate::time::{date_parse, iso_seconds, now_ms};
use crate::types::{CheckResponse, ClearedAnchor, DatedAnchor, Entry, IndexEntry, KnowledgeSource, Level, Problem, Recorded, Selector, WriteRequest, WriteResponse, is_valid_id};
use crate::yaml;

#[derive(Debug, Clone)]
struct Anchor {
    path: String,
    /// Дайджест содержимого пути на момент записи.
    hash: Option<String>,
    /// Якорь прежней формы: несёт `rev` и не несёт `hash`.
    legacy_rev: bool,
    /// Момент, когда расхождение по этому якорю впервые обнаружено.
    stale_since: Option<i64>,
    /// `stale_since` объявлен, но моментом времени не читается.
    stale_since_invalid: bool,
    /// Поддаётся ли отображение этого якоря точечной правке `stale_since`.
    datable: bool,
}

/// Единица знания, прочитанная из файла.
#[derive(Debug, Clone)]
pub struct Unit {
    /// Путь файла относительно корня репозитория.
    pub file: String,
    pub id: String,
    pub title: String,
    pub scope: Vec<String>,
    anchors: Vec<Anchor>,
    pub superseded: bool,
    pub body: String,
}

#[derive(Debug, Clone)]
pub struct FsSourceOptions {
    /// Корень репозитория: все пути источника относительны ему.
    pub root: String,
    /// Каталог знания, `project.knowledge.dir`.
    pub dir: String,
    /// Каталог документов практики спецификации, если она объявлена.
    pub spec_dir: Option<String>,
    /// Предел на записи единиц знания в оглавлении.
    pub index_max_tokens: f64,
    /// Предел на записи каталогов практики спецификации в оглавлении.
    pub spec_index_max_tokens: f64,
    /// Предел на тело одной единицы знания.
    pub unit_max_tokens: f64,
    pub stale_after_ms: f64,
    /// Момент отсчёта просрочки; без него — текущее время.
    pub now: Option<i64>,
}

pub struct FsKnowledgeSource {
    options: FsSourceOptions,
}

static UNIT: LazyLock<Regex> = LazyLock::new(|| regex(r"^---\r?\n([\s\S]*?)\r?\n---\r?\n?([\s\S]*)$", ""));
static HEAD_BOUNDARY: LazyLock<Regex> = LazyLock::new(|| regex(r"^(---\r?\n)([\s\S]*?)(\r?\n---\r?\n?[\s\S]*)$", ""));
static STATUS_LINE: LazyLock<Regex> = LazyLock::new(|| regex(r"^status:.*$", "m"));
static LINE_BREAK: LazyLock<Regex> = LazyLock::new(|| regex(r"\r?\n", ""));
static ANCHORS_KEY: LazyLock<Regex> = LazyLock::new(|| regex(r"^anchors:\s*$", ""));
static DASH: LazyLock<Regex> = LazyLock::new(|| regex(r"^\s*-(\s|$)", ""));
static DASH_ITEM: LazyLock<Regex> = LazyLock::new(|| regex(r"^( *)-\s?(.*)$", ""));
static FLOW_PATH: LazyLock<Regex> = LazyLock::new(|| regex(r"path:\s*([^,}\s]+)", ""));
static PATH_FIELD: LazyLock<Regex> = LazyLock::new(|| regex(r"^path:\s*(.*)$", ""));
static STALE_SINCE_FIELD: LazyLock<Regex> = LazyLock::new(|| regex(r"^\s*stale_since:", ""));
static CLIP_TAIL: LazyLock<Regex> = LazyLock::new(|| regex(r"[,;:—-]+$", ""));

/// Оговорка про записи каталогов в оглавлении, уезжающем в контекст шага: у них
/// область печатается, но селектором не является.
const SPEC_ID_ONLY: &str = "Записи spec:… запрашиваются только по идентификатору: область у них называет место в дереве, отбор по области их не возвращает.";

fn exists(path: &str) -> bool {
    std::fs::metadata(path).is_ok()
}

/// Форма дайджеста закрепления: sha256 по байтам файла, первые 16 шестнадцатеричных, только строчные.
fn is_hash(text: &str) -> bool {
    text.len() == 16 && text.bytes().all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// Причина, по которой байтов у существующего пути не взять, — словами.
fn describe_read_failure(error: &std::io::Error) -> String {
    match error.raw_os_error() {
        Some(libc::EISDIR) => "путь — каталог, а не файл".into(),
        Some(libc::EACCES | libc::EPERM) => "нет прав на чтение".into(),
        _ => errno_name(error),
    }
}

/// Дайджест содержимого пути либо причина, по которой его не посчитать.
fn read_content_hash(absolute: &str) -> Result<String, String> {
    match std::fs::read(absolute) {
        Ok(bytes) => Ok(Sha256::digest(&bytes).iter().map(|byte| format!("{byte:02x}")).collect::<String>()[..16].to_string()),
        Err(error) => Err(describe_read_failure(&error)),
    }
}

/// Отказ чтения, который прежний движок не предвидел: печатается как внутренняя ошибка словами Node.
fn unforeseen(error: &std::io::Error, path: &str) -> anyhow::Error {
    anyhow::anyhow!("Error: {}", burnex_base::io_message(error, "open", path))
}

fn read_file(absolute: &str) -> Result<String> {
    read_text(Path::new(absolute)).map_err(|error| unforeseen(&error, absolute))
}

/// Имена, которые находит `globSync('**/*.md')` Node: скрытые имена и каталоги
/// по ссылке не обходятся, под шаблон подходит и каталог, и битая ссылка; на
/// macOS расширение сравнивается без учёта регистра.
fn markdown_files(root: &str) -> Vec<String> {
    fn walk(dir: &Path, prefix: &str, found: &mut Vec<String>) {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let Ok(name) = entry.file_name().into_string() else { continue };
            if name.starts_with('.') {
                continue;
            }
            let relative = if prefix.is_empty() { name.clone() } else { format!("{prefix}/{name}") };
            let extension = name.len() >= 3 && name.is_char_boundary(name.len() - 3) && {
                let tail = &name[name.len() - 3..];
                if cfg!(target_os = "macos") { tail.eq_ignore_ascii_case(".md") } else { tail == ".md" }
            };
            if extension {
                found.push(relative.clone());
            }
            if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                walk(&entry.path(), &relative, found);
            }
        }
    }
    let mut found = Vec::new();
    walk(Path::new(root), "", &mut found);
    found.sort_by(|left, right| js_cmp(left, right));
    found
}

/// Каталоги верхнего уровня, как `globSync('*/')`: настоящие, не скрытые.
fn child_dirs(root: &str) -> Vec<String> {
    let mut found: Vec<String> = std::fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| !name.starts_with('.'))
        .collect();
    found.sort_by(|left, right| js_cmp(left, right));
    found
}

/// Строка одной записи оглавления — общая для полного и усечённого текста.
fn render_entry_line(entry: &IndexEntry) -> String {
    let scope = if entry.scope.is_empty() { String::new() } else { format!("  ·  {}", entry.scope.join(", ")) };
    format!("{} — {}{scope}", entry.id, entry.title)
}

/// Текст производной части оглавления — то, чем её меряют и нарушение
/// `spec-index-overflow`, и укладка отбора.
fn render_spec_section(entries: &[IndexEntry]) -> String {
    entries.iter().map(render_entry_line).collect::<Vec<_>>().join("\n")
}

fn compare_by_id(left: &IndexEntry, right: &IndexEntry) -> std::cmp::Ordering {
    js_cmp(&left.id, &right.id)
}

/// Оглавление в том виде, в каком его отдаёт глагол `index`: список целиком, без усечения.
pub fn render_index(entries: &[IndexEntry]) -> String {
    if entries.is_empty() {
        return "Знание репозитория пусто.".to_string();
    }
    let mut lines = vec!["Известное по проекту. Тела здесь нет — запрашивайте по идентификатору.".to_string(), String::new()];
    lines.extend(entries.iter().map(render_entry_line));
    lines.join("\n")
}

fn literal_prefix(pattern: &str) -> String {
    let slashed = pattern.replace('\\', "/");
    let normalized = slashed.strip_prefix("./").unwrap_or(&slashed);
    let head = normalized.find(['*', '?', '[']).map_or(normalized, |stop| &normalized[..stop]);
    head.trim_end_matches('/').to_string()
}

fn is_prefix_path(head: &str, path: &str) -> bool {
    path == head || path.starts_with(&format!("{head}/"))
}

/// Пересечение двух шаблонов: сравниваются их дословные приставки — то, что
/// стоит до первого символа шаблона. Шаблоны пересекаются, когда одна приставка
/// является началом другой по границе сегмента.
pub fn globs_intersect(left: &str, right: &str) -> bool {
    if matches_glob(left, right) || matches_glob(right, left) {
        return true;
    }
    let (a, b) = (literal_prefix(left), literal_prefix(right));
    if a.is_empty() || b.is_empty() {
        return true;
    }
    is_prefix_path(&a, &b) || is_prefix_path(&b, &a)
}

fn scopes_intersect(own: &[String], asked: &[String]) -> bool {
    own.iter().any(|own| asked.iter().any(|asked| globs_intersect(own, asked)))
}

/// Отмена единицы точечной правкой шапки: строка `status` меняется на
/// `superseded`, остальное остаётся байт в байт прежним.
fn with_superseded_status(text: &str, file: &str) -> Result<String> {
    let Some(found) = HEAD_BOUNDARY.find(text) else {
        return Err(Fault::new(format!("Единица знания без шапки: {file}")).file(Some(file)).into());
    };
    let (open, header, rest) = (group(text, &found, 1), group(text, &found, 2), group(text, &found, 3));
    let next_header = match STATUS_LINE.find(header) {
        Some(line) => format!("{}status: superseded{}", &header[..line.start()], &header[line.end()..]),
        None => format!("{header}\nstatus: superseded"),
    };
    Ok(format!("{open}{next_header}{rest}"))
}

/// Требуемая правка одного якоря: без момента — «удалить строку».
struct StaleSinceEdit {
    id: String,
    anchor_path: String,
    stale_since: Option<String>,
}

/// Один элемент списка `anchors:`, найденный построчным разбором шапки.
struct AnchorItem {
    path_value: Option<String>,
    /// Индекс первой строки элемента (с дефисом).
    start: usize,
    /// Индекс строки, следующей за последней строкой элемента.
    end: usize,
    /// Годится ли элемент для точечной правки: блочное отображение, не поток.
    editable: bool,
    /// Отступ вложенных полей — колонка, с которой пишется новая строка `stale_since`.
    field_indent: usize,
    stale_since_line: Option<usize>,
}

fn indent_of(line: &str) -> usize {
    line.bytes().take_while(|byte| *byte == b' ').count()
}

fn unquote(value: &str) -> String {
    let trimmed = js_trim(value);
    let chars: Vec<char> = trimmed.chars().collect();
    if chars.len() >= 2 && ((chars[0] == '"' && chars[chars.len() - 1] == '"') || (chars[0] == '\'' && chars[chars.len() - 1] == '\'')) {
        return chars[1..chars.len() - 1].iter().collect();
    }
    trimmed.to_string()
}

fn header_lines(header: &str) -> Vec<String> {
    let mut lines = Vec::new();
    let mut last = 0;
    for found in LINE_BREAK.find_iter(header) {
        lines.push(header[last..found.start()].to_string());
        last = found.end();
    }
    lines.push(header[last..].to_string());
    lines
}

/// Разбор списка `anchors:` на отдельные элементы, построчно. Понимает ровно ту
/// раскладку, которую пишет `write`: блочное отображение вида `- path: …` с
/// полями тем же отступом. Всё прочее размечается непригодным к правке.
fn parse_anchor_items(lines: &[String], anchors_index: usize) -> Vec<AnchorItem> {
    let anchors_indent = indent_of(&lines[anchors_index]);
    let mut cursor = anchors_index + 1;
    while cursor < lines.len() && js_trim(&lines[cursor]).is_empty() {
        cursor += 1;
    }
    if cursor >= lines.len() {
        return Vec::new();
    }
    let list_indent = indent_of(&lines[cursor]);
    if list_indent <= anchors_indent || DASH.find(&lines[cursor]).is_none() {
        return Vec::new();
    }
    let mut items = Vec::new();
    let mut i = cursor;
    while i < lines.len() {
        let line = &lines[i];
        if js_trim(line).is_empty() {
            i += 1;
            continue;
        }
        let line_indent = indent_of(line);
        if line_indent <= anchors_indent || line_indent != list_indent || DASH.find(line).is_none() {
            break;
        }
        let Some(dash) = DASH_ITEM.find(line) else { break };
        let dash_indent = group(line, &dash, 1).len();
        let rest = js_trim(group(line, &dash, 2));

        let mut end = i + 1;
        while end < lines.len() && !js_trim(&lines[end]).is_empty() && indent_of(&lines[end]) > list_indent {
            end += 1;
        }

        let mut path_value = None;
        let mut editable = false;
        let mut field_indent = dash_indent + 2;
        if rest.starts_with('{') || rest.starts_with('[') {
            // Поток точечно не правится; путь достаётся, чтобы назвать якорь неудавшейся правкой.
            path_value = FLOW_PATH.find(rest).map(|found| unquote(group(rest, &found, 1)));
        } else if rest.is_empty() {
            if let Some(field_line) = lines.get(i + 1)
                && indent_of(field_line) > list_indent
            {
                field_indent = indent_of(field_line);
                let field = &field_line[field_indent..];
                if let Some(found) = PATH_FIELD.find(field) {
                    path_value = Some(unquote(group(field, &found, 1)));
                    editable = true;
                }
            }
        } else if let Some(found) = PATH_FIELD.find(rest) {
            path_value = Some(unquote(group(rest, &found, 1)));
            editable = true;
        } else if !rest.contains(':') {
            // Голый скаляр — якорь без закрепления; отображением он не является.
            path_value = Some(unquote(rest));
        }

        let mut stale_since_line = None;
        if editable {
            for (j, field_line) in lines.iter().enumerate().take(end).skip(i + 1) {
                if indent_of(field_line) != field_indent {
                    // Не плоское отображение — безопаснее промолчать, чем гадать, куда вписывать поле.
                    editable = false;
                    break;
                }
                if STALE_SINCE_FIELD.find(field_line).is_some() {
                    stale_since_line = Some(j);
                }
            }
        }
        items.push(AnchorItem { path_value, start: i, end, editable, field_indent, stale_since_line });
        i = end;
    }
    items
}

/// Точечная правка `stale_since` во всех задетых якорях одной единицы: строка
/// вписывается, заменяется или удаляется, остальное остаётся прежним. Якорь,
/// чьё отображение правке не поддаётся, попадает в список неудавшихся.
fn apply_stale_since_edits(text: &str, edits: &[StaleSinceEdit]) -> (String, Vec<String>) {
    let Some(found) = HEAD_BOUNDARY.find(text) else {
        return (text.to_string(), edits.iter().map(|edit| edit.anchor_path.clone()).collect());
    };
    let (open, header, rest) = (group(text, &found, 1), group(text, &found, 2), group(text, &found, 3));
    let line_ending = if header.contains("\r\n") { "\r\n" } else { "\n" };
    let mut lines = header_lines(header);
    let items = match lines.iter().position(|line| ANCHORS_KEY.find(line).is_some()) {
        Some(index) => parse_anchor_items(&lines, index),
        None => Vec::new(),
    };
    let item_of = |path: &str| items.iter().find(|item| item.path_value.as_deref() == Some(path));
    // Снизу вверх: правка более раннего элемента не сдвигает индексы уже обработанных.
    let mut order: Vec<&StaleSinceEdit> = edits.iter().collect();
    order.sort_by_key(|edit| std::cmp::Reverse(item_of(&edit.anchor_path).map_or(-1, |item| item.start as i64)));

    let mut failed = Vec::new();
    for edit in order {
        let Some(item) = item_of(&edit.anchor_path).filter(|item| item.editable) else {
            failed.push(edit.anchor_path.clone());
            continue;
        };
        let indent = " ".repeat(item.field_indent);
        match (&edit.stale_since, item.stale_since_line) {
            (None, Some(line)) => {
                lines.remove(line);
            }
            (None, None) => {}
            (Some(since), Some(line)) => lines[line] = format!("{indent}stale_since: {since}"),
            (Some(since), None) => lines.insert(item.end, format!("{indent}stale_since: {since}")),
        }
    }
    (format!("{open}{}{rest}", lines.join(line_ending)), failed)
}

/// Название типа значения для отказа разбора.
fn describe_type(value: &Value) -> &'static str {
    match value {
        Value::Null => "пусто",
        Value::Array(_) => "список",
        Value::Object(_) => "отображение",
        Value::Number(_) => "число",
        Value::Bool(_) => "логическое значение",
        Value::String(_) => "string",
    }
}

fn require_field(value: Option<&Value>, name: &str, file: &str) -> Result<String, Fault> {
    let missing = || Fault::new(format!("Шапка единицы знания без {name}: {file}")).file(Some(file)).at(Some(name));
    match value {
        None => Err(missing()),
        Some(Value::String(text)) if js_trim(text).is_empty() => Err(missing()),
        Some(Value::String(text)) => Ok(text.clone()),
        Some(other) => {
            Err(Fault::new(format!("Поле {name} единицы знания — строка: {file}")).file(Some(file)).at(Some(name)).hint(format!("Значение поля {name} — {}", describe_type(other))))
        }
    }
}

fn to_string_list(value: Option<&Value>, name: &str, file: &str) -> Result<Vec<String>, Fault> {
    let refuse = |hint: String| Fault::new(format!("Поле {name} единицы знания — список строк: {file}")).file(Some(file)).at(Some(name)).hint(hint);
    match value {
        None => Ok(Vec::new()),
        Some(Value::Array(items)) => items
            .iter()
            .map(|item| match item {
                Value::String(text) => Ok(text.clone()),
                other => Err(refuse(format!("Элемент списка {name} — {}", describe_type(other)))),
            })
            .collect(),
        Some(other) => Err(refuse(format!("Значение поля {name} — {}", describe_type(other)))),
    }
}

/// Исходный текст скаляра `hash` по номеру якоря в списке. Нужен потому, что
/// типизация YAML — потеря: дайджест из одних цифр приходит числом.
mod hash_source {
    use std::collections::HashMap;
    use std::fmt;

    use serde::de::{Deserialize, Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};

    /// Скаляр своим текстом; не скаляр — ничего.
    struct Scalar(Option<String>);

    impl<'de> Deserialize<'de> for Scalar {
        fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
            struct Seen;
            impl<'de> Visitor<'de> for Seen {
                type Value = Scalar;
                fn expecting(&self, out: &mut fmt::Formatter) -> fmt::Result {
                    out.write_str("значение")
                }
                fn visit_str<E>(self, text: &str) -> Result<Scalar, E> {
                    Ok(Scalar(Some(text.to_string())))
                }
            }
            deserializer.deserialize_str(Seen)
        }
    }

    /// Элемент списка якорей: у отображения берётся текст поля `hash`.
    struct Item(Option<String>);

    impl<'de> Deserialize<'de> for Item {
        fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
            struct Seen;
            impl<'de> Visitor<'de> for Seen {
                type Value = Item;
                fn expecting(&self, out: &mut fmt::Formatter) -> fmt::Result {
                    out.write_str("якорь")
                }
                fn visit_bool<E>(self, _: bool) -> Result<Item, E> {
                    Ok(Item(None))
                }
                fn visit_i64<E>(self, _: i64) -> Result<Item, E> {
                    Ok(Item(None))
                }
                fn visit_u64<E>(self, _: u64) -> Result<Item, E> {
                    Ok(Item(None))
                }
                fn visit_f64<E>(self, _: f64) -> Result<Item, E> {
                    Ok(Item(None))
                }
                fn visit_str<E>(self, _: &str) -> Result<Item, E> {
                    Ok(Item(None))
                }
                fn visit_unit<E>(self) -> Result<Item, E> {
                    Ok(Item(None))
                }
                fn visit_seq<A: SeqAccess<'de>>(self, mut items: A) -> Result<Item, A::Error> {
                    while items.next_element::<IgnoredAny>()?.is_some() {}
                    Ok(Item(None))
                }
                fn visit_map<A: MapAccess<'de>>(self, mut fields: A) -> Result<Item, A::Error> {
                    let mut hash = None;
                    while let Some(key) = fields.next_key::<Scalar>()? {
                        if key.0.as_deref() == Some("hash") {
                            hash = fields.next_value::<Scalar>()?.0;
                        } else {
                            fields.next_value::<IgnoredAny>()?;
                        }
                    }
                    Ok(Item(hash))
                }
            }
            deserializer.deserialize_any(Seen)
        }
    }

    struct Head(HashMap<usize, String>);

    impl<'de> Deserialize<'de> for Head {
        fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
            struct Seen;
            impl<'de> Visitor<'de> for Seen {
                type Value = Head;
                fn expecting(&self, out: &mut fmt::Formatter) -> fmt::Result {
                    out.write_str("шапка")
                }
                fn visit_map<A: MapAccess<'de>>(self, mut fields: A) -> Result<Head, A::Error> {
                    let mut sources = HashMap::new();
                    while let Some(key) = fields.next_key::<Scalar>()? {
                        if key.0.as_deref() == Some("anchors") {
                            for (index, item) in fields.next_value::<Vec<Item>>()?.into_iter().enumerate() {
                                if let Some(source) = item.0 {
                                    sources.insert(index, source);
                                }
                            }
                        } else {
                            fields.next_value::<IgnoredAny>()?;
                        }
                    }
                    Ok(Head(sources))
                }
            }
            deserializer.deserialize_map(Seen)
        }
    }

    pub(super) fn read(header: &str) -> HashMap<usize, String> {
        yaml_serde::from_str::<Head>(header).map(|head| head.0).unwrap_or_default()
    }
}

/// Момент обнаружения расхождения из шапки: непригодное значение — пометка порчи, а не отказ разбора.
fn to_stale_since(value: Option<&Value>) -> (Option<i64>, bool) {
    match value {
        None => (None, false),
        Some(Value::String(text)) => match date_parse(text) {
            Some(moment) => (Some(moment), false),
            None => (None, true),
        },
        Some(_) => (None, true),
    }
}

/// Закрепление якоря из шапки: строка как есть, число — своим исходным текстом, прочее — отказ.
fn to_hash(value: Option<&Value>, source: Option<&String>, file: &str) -> Result<Option<String>, Fault> {
    match value {
        None => Ok(None),
        Some(Value::String(text)) => Ok(Some(text.clone())),
        Some(Value::Number(number)) => Ok(Some(source.cloned().unwrap_or_else(|| js_number(number.as_f64().unwrap_or(f64::NAN))))),
        Some(other) => Err(Fault::new(format!("Закрепление якоря единицы знания — строка: {file}")).file(Some(file)).at(Some("anchors.hash")).hint(format!("Значение поля hash — {}", describe_type(other)))),
    }
}

fn to_anchors(value: Option<&Value>, file: &str, datable: &HashSet<String>, hash_sources: &HashMap<usize, String>) -> Result<Vec<Anchor>, Fault> {
    let items = match value {
        None => return Ok(Vec::new()),
        Some(Value::Array(items)) => items,
        Some(_) => return Err(Fault::new(format!("Поле anchors единицы знания — список: {file}")).file(Some(file)).at(Some("anchors"))),
    };
    items
        .iter()
        .enumerate()
        .map(|(index, item)| {
            // Строковая форма — якорь без закрепления: путь обязан существовать, но устаревание по нему не считается.
            if let Value::String(path) = item {
                return Ok(Anchor { path: path.clone(), hash: None, legacy_rev: false, stale_since: None, stale_since_invalid: false, datable: datable.contains(path) });
            }
            if let Value::Object(raw) = item
                && let Some(Value::String(path)) = raw.get("path")
            {
                let (stale_since, stale_since_invalid) = to_stale_since(raw.get("stale_since"));
                let hash = to_hash(raw.get("hash"), hash_sources.get(&index), file)?;
                return Ok(Anchor { path: path.clone(), legacy_rev: hash.is_none() && raw.contains_key("rev"), hash, stale_since, stale_since_invalid, datable: datable.contains(path) });
            }
            Err(Fault::new(format!("Якорь единицы знания без пути: {file}")).file(Some(file)).at(Some("anchors")))
        })
        .collect()
}

/// Пути тех якорей шапки, чьё отображение поддаётся точечной правке `stale_since`.
fn datable_anchor_paths(header: &str) -> HashSet<String> {
    let lines = header_lines(header);
    let Some(index) = lines.iter().position(|line| ANCHORS_KEY.find(line).is_some()) else { return HashSet::new() };
    parse_anchor_items(&lines, index).into_iter().filter(|item| item.editable).filter_map(|item| item.path_value).collect()
}

/// Разбор единицы знания. Неполная шапка — отказ, а не молчаливый пропуск.
pub fn parse_unit(text: &str, file: &str) -> Result<Unit, Fault> {
    let Some(found) = UNIT.find(text) else {
        return Err(Fault::new(format!("Единица знания без шапки: {file}")).file(Some(file)).hint("Шапка YAML между строками --- обязательна: id, title, scope, status"));
    };
    let (header, body) = (group(text, &found, 1), group(text, &found, 2));
    let head: Value = match yaml_serde::from_str(header) {
        Ok(head) => head,
        Err(_) if js_trim(header).is_empty() => Value::Null,
        Err(_) => return Err(Fault::new(format!("Шапка единицы знания не разбирается как YAML: {file}")).file(Some(file))),
    };
    let empty = serde_json::Map::new();
    let raw = match &head {
        Value::Object(fields) => fields,
        // Список в JavaScript — тоже объект, только без нужных полей.
        Value::Array(_) => &empty,
        _ => return Err(Fault::new(format!("Шапка единицы знания пуста: {file}")).file(Some(file))),
    };
    let id = require_field(raw.get("id"), "id", file)?;
    let title = require_field(raw.get("title"), "title", file)?;
    let superseded = match raw.get("status") {
        None => false,
        Some(Value::String(status)) if status == "active" => false,
        Some(Value::String(status)) if status == "superseded" => true,
        Some(_) => return Err(Fault::new(format!("Неизвестный status единицы знания: {file}")).file(Some(file)).hint("Допустимы active и superseded")),
    };
    let scope = to_string_list(raw.get("scope"), "scope", file)?;
    let anchors = to_anchors(raw.get("anchors"), file, &datable_anchor_paths(header), &hash_source::read(header))?;
    Ok(Unit { file: file.to_string(), id, title, scope, anchors, superseded, body: js_trim(body).to_string() })
}

/// Обрезка по границе слова: строка оглавления — заголовок, а не начало абзаца.
fn clip(text: &str, limit: usize) -> String {
    if utf16_len(text) <= limit {
        return text.to_string();
    }
    let head = utf16_head(text, limit);
    let cut = match head.rfind(' ') {
        Some(space) if utf16_len(&head[..space]) > limit / 2 => &head[..space],
        _ => head.as_str(),
    };
    let end = CLIP_TAIL.find(cut).map_or(cut.len(), |tail| tail.start());
    format!("{}…", &cut[..end])
}

/// Заголовок каталога изменения: первая содержательная строка его документов.
fn describe_spec_dir(dir: &str) -> Result<Option<String>> {
    for name in ["proposal.md", "README.md", "spec.md", "design.md"] {
        let path = paths::join(&[dir, name]);
        if !exists(&path) {
            continue;
        }
        let head = utf16_head(&read_file(&path)?, 2000);
        for line in head.split('\n') {
            let trimmed = js_trim(line);
            if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with("<!--") {
                continue;
            }
            return Ok(Some(clip(trimmed, 80)));
        }
    }
    Ok(None)
}

/// Файл, задетый одной записью: что в нём было и что станет. Без прежнего
/// состояния файла не было вовсе, и откат его удаляет.
struct TouchedFile {
    absolute: String,
    previous: Option<String>,
    next: String,
}

fn write_file(path: &str, text: &str) -> Result<()> {
    std::fs::write(path, text).map_err(|error| anyhow::anyhow!("Error: {}: {error}, open '{path}'", errno_name(&error)))
}

impl FsKnowledgeSource {
    pub fn new(options: FsSourceOptions) -> Self {
        Self { options }
    }

    fn resolve(&self, path: &str) -> String {
        paths::resolve(&self.options.root, path)
    }

    /// Единицы знания в порядке пути: обход файловой системы сам по себе не упорядочен.
    pub fn units(&self) -> Result<Vec<Unit>> {
        let root = self.resolve(&self.options.dir);
        if !exists(&root) {
            return Ok(Vec::new());
        }
        let mut units = Vec::new();
        for relative_file in markdown_files(&root) {
            let absolute = paths::join(&[&root, &relative_file]);
            let file = paths::relative(&self.options.root, &absolute);
            units.push(parse_unit(&read_file(&absolute)?, &file)?);
        }
        Ok(units)
    }

    /// Записи оглавления по единицам знания — часть, которую держит дисциплина памяти.
    fn unit_entries(&self) -> Result<Vec<IndexEntry>> {
        Ok(self.units()?.into_iter().filter(|unit| !unit.superseded).map(|unit| IndexEntry { id: unit.id, title: unit.title, scope: unit.scope }).collect())
    }

    /// Документы практики спецификации — одной записью на каталог изменения, а не на файл.
    fn spec_entries(&self) -> Result<Vec<IndexEntry>> {
        let Some(spec_dir) = &self.options.spec_dir else { return Ok(Vec::new()) };
        let root = self.resolve(spec_dir);
        if !exists(&root) {
            return Ok(Vec::new());
        }
        let mut entries = Vec::new();
        for slug in child_dirs(&root) {
            // Каталог без единого документа документом не является.
            let Some(title) = describe_spec_dir(&paths::join(&[&root, &slug]))? else { continue };
            entries.push(IndexEntry { id: format!("spec:{slug}"), title, scope: vec![format!("{}/**", paths::join(&[spec_dir, &slug]))] });
        }
        Ok(entries)
    }

    /// Хвост усечённой производной части: чего в списке нет и где лежит полный.
    fn spec_tail_line(&self, hidden: usize) -> String {
        format!("… не показано ещё {hidden} записей каталогов практики спецификации в {} — полный список: burnex knowledge index", self.options.spec_dir.as_deref().unwrap_or_default())
    }

    /// Сколько записей каталогов помещается в `spec_index_max_tokens`. Мера та
    /// же, что у нарушения `spec-index-overflow`: токены целого текста секции.
    fn fit_spec_entries(&self, entries: &[IndexEntry]) -> usize {
        let limit = self.options.spec_index_max_tokens;
        if estimate_tokens(&render_spec_section(entries)) <= limit {
            return entries.len();
        }
        // Место под хвостовую строку резервируется до укладки, по наибольшему возможному числу скрытых записей.
        let budget = limit - estimate_tokens(&format!("\n{}", self.spec_tail_line(entries.len())));
        let mut shown = 0;
        for count in 1..=entries.len() {
            if estimate_tokens(&render_spec_section(&entries[..count])) > budget {
                break;
            }
            shown = count;
        }
        shown
    }

    /// Оглавление для контекста агентского шага: записи единиц знания полностью,
    /// записи каталогов практики спецификации — в пределах `spec_index_max_tokens`.
    fn render_context_index(&self) -> Result<String> {
        let unit_entries = self.unit_entries()?;
        let spec_entries = self.spec_entries()?;
        if unit_entries.is_empty() && spec_entries.is_empty() {
            return Ok("Знание репозитория пусто.".to_string());
        }
        let shown = self.fit_spec_entries(&spec_entries);
        let hidden = spec_entries.len() - shown;
        let mut merged: Vec<IndexEntry> = unit_entries.into_iter().chain(spec_entries.into_iter().take(shown)).collect();
        merged.sort_by(compare_by_id);
        let mut lines = vec!["Известное по проекту. Тела здесь нет — запрашивайте по идентификатору.".to_string()];
        if shown > 0 {
            lines.push(SPEC_ID_ONLY.to_string());
        }
        lines.push(String::new());
        lines.extend(merged.iter().map(render_entry_line));
        if hidden > 0 {
            lines.push(self.spec_tail_line(hidden));
        }
        Ok(lines.join("\n"))
    }

    /// Отбор по имени, разворачивающий запись каталога `spec:<слаг>` в записи
    /// ответа — по одной на каждый документ Markdown внутри него.
    fn spec_document_entries(&self, id: &str, known: &[IndexEntry]) -> Result<Vec<Entry>> {
        let Some(spec_dir) = &self.options.spec_dir else { return Ok(Vec::new()) };
        if !known.iter().any(|entry| entry.id == id) {
            return Ok(Vec::new());
        }
        let slug = id.strip_prefix("spec:").unwrap_or(id);
        let dir = paths::join(&[&self.resolve(spec_dir), slug]);
        let mut entries = Vec::new();
        for relative_file in markdown_files(&dir) {
            let absolute = paths::join(&[&dir, &relative_file]);
            let path = paths::relative(&self.options.root, &absolute);
            let text = read_text(Path::new(&absolute)).map_err(|error| Fault::new(format!("Документ каталога практики спецификации не читается: {path}")).file(Some(&path)).hint(describe_read_failure(&error)))?;
            entries.push(Entry { id: id.to_string(), title: relative_file, path: Some(path), text: None, tokens: estimate_tokens(&text) });
        }
        Ok(entries)
    }
}

fn unit_entry(unit: &Unit) -> Entry {
    Entry { id: unit.id.clone(), title: unit.title.clone(), path: Some(unit.file.clone()), text: None, tokens: estimate_tokens(&unit.body) }
}

impl KnowledgeSource for FsKnowledgeSource {
    fn index(&self) -> Result<Vec<IndexEntry>> {
        let mut entries = self.unit_entries()?;
        entries.extend(self.spec_entries()?);
        // Порядок — по идентификатору: он попадает в промпт, а промпт обязан быть воспроизводимым.
        entries.sort_by(compare_by_id);
        Ok(entries)
    }

    fn select(&self, selector: &Selector) -> Result<Vec<Entry>> {
        let (picked, budget) = match selector {
            Selector::Index => {
                let text = self.render_context_index()?;
                let tokens = estimate_tokens(&text);
                return Ok(vec![Entry { id: "index".into(), title: "Оглавление знания".into(), path: None, text: Some(text), tokens }]);
            }
            Selector::Id { id, budget } => {
                let units = self.units()?;
                let mut picked = Vec::new();
                let mut asked: HashSet<&str> = HashSet::new();
                // Перечень каталогов снимается не больше раза на вызов и только при нужде.
                let mut spec_index: Option<Vec<IndexEntry>> = None;
                for id in id {
                    if !asked.insert(id.as_str()) {
                        continue;
                    }
                    // Поимённый запрос достаёт и инвалидированное; столкновение имён решается в пользу единицы знания.
                    if let Some(unit) = units.iter().find(|candidate| candidate.id == *id) {
                        picked.push(unit_entry(unit));
                        continue;
                    }
                    if spec_index.is_none() {
                        spec_index = Some(self.spec_entries()?);
                    }
                    let documents = self.spec_document_entries(id, spec_index.as_deref().unwrap_or_default())?;
                    if documents.is_empty() {
                        return Err(Fault::new(format!("Единица знания не найдена: {id}")).hint("Проверьте идентификатор по оглавлению: burnex knowledge index").into());
                    }
                    picked.extend(documents);
                }
                (picked, *budget)
            }
            Selector::Scope { scope, budget } => {
                let mut picked: Vec<Entry> = self.units()?.iter().filter(|unit| !unit.superseded && scopes_intersect(&unit.scope, scope)).map(unit_entry).collect();
                picked.sort_by(|left, right| js_cmp(&left.id, &right.id));
                (picked, *budget)
            }
        };
        let mut entries: Vec<Entry> = Vec::new();
        let mut spent = 0.0;
        for candidate in picked {
            // Предел режет по границе записи, а не по середине текста.
            if budget.is_some_and(|budget| spent + candidate.tokens > budget) && !entries.is_empty() {
                continue;
            }
            spent += candidate.tokens;
            entries.push(candidate);
        }
        Ok(entries)
    }

    fn check(&self, record: bool) -> Result<CheckResponse> {
        let mut problems: Vec<Problem> = Vec::new();
        let units = self.units()?;
        let now = self.options.now.unwrap_or_else(now_ms);
        let mut seen: HashMap<&str, &Unit> = HashMap::new();
        // Правки дат — по файлу, в порядке первого появления файла.
        let mut edits: Vec<(String, Vec<StaleSinceEdit>)> = Vec::new();
        let mut schedule = |file: &str, edit: StaleSinceEdit| match edits.iter_mut().find(|(name, _)| name == file) {
            Some((_, list)) => list.push(edit),
            None => edits.push((file.to_string(), vec![edit])),
        };
        let undatable = |unit: &Unit, anchor: &Anchor| {
            Problem::new(Some(&unit.id), "anchor-not-datable", Level::Yellow, format!("Отображение якоря не поддаётся точечной правке, момент обнаружения не датируется: {}#{}", unit.file, anchor.path))
        };

        for unit in &units {
            if let Some(twin) = seen.get(unit.id.as_str()) {
                problems.push(Problem::new(Some(&unit.id), "duplicate-id", Level::Red, format!("Идентификатор занят: {} и {}", twin.file, unit.file)));
            }
            seen.insert(&unit.id, unit);

            // Отменённое не проверяется ни по якорям, ни по телу: требовать от инвалидированного оставаться верным значит выталкивать к удалению.
            if unit.superseded {
                continue;
            }
            let body_tokens = estimate_tokens(&unit.body);
            if body_tokens > self.options.unit_max_tokens {
                problems.push(Problem::new(
                    Some(&unit.id),
                    "unit-too-large",
                    Level::Red,
                    format!("Тело единицы {}: {} против предела {} (unit_max_tokens)", unit.id, format_tokens(body_tokens), format_tokens(self.options.unit_max_tokens)),
                ));
            }

            for anchor in &unit.anchors {
                // Испорченная дата — свойство самой шапки, а не исхода сравнения.
                if anchor.stale_since_invalid {
                    problems.push(Problem::new(
                        Some(&unit.id),
                        "anchor-bad-since",
                        Level::Yellow,
                        format!("Момент обнаружения не читается как ISO-8601, расхождение считается недатированным: {}#{}", unit.file, anchor.path),
                    ));
                }
                let absolute = self.resolve(&anchor.path);
                if !exists(&absolute) {
                    problems.push(Problem::new(Some(&unit.id), "missing-anchor", Level::Red, format!("Якорь указывает в пустоту: {}", anchor.path)));
                    continue;
                }
                // Якорь прежней формы: жёлтым, а не молчанием и не сравнением с историей.
                if anchor.legacy_rev {
                    problems.push(Problem::new(Some(&unit.id), "anchor-legacy-rev", Level::Yellow, format!("Якорь закреплён ревизией прежней формы, перезапишите единицу: {}#{}", unit.file, anchor.path)));
                    continue;
                }
                let Some(hash) = &anchor.hash else { continue };
                // Форма закрепления проверяется до сравнения содержимого: опечатка неотличима от дрейфа.
                if !is_hash(hash) {
                    problems.push(Problem::new(Some(&unit.id), "anchor-bad-hash", Level::Yellow, format!("Закрепление не похоже на дайджест содержимого, устаревание не проверено: {}@{hash}", anchor.path)));
                    continue;
                }
                let current = match read_content_hash(&absolute) {
                    Ok(current) => current,
                    Err(reason) => {
                        problems.push(Problem::new(Some(&unit.id), "anchor-unreadable", Level::Yellow, format!("Содержимое пути якоря не читается, устаревание не проверено: {} ({reason})", anchor.path)));
                        continue;
                    }
                };
                if current == *hash {
                    // Расхождения больше нет: оставленная дата сделала бы следующее расхождение красным в момент возникновения.
                    if anchor.stale_since.is_some() || anchor.stale_since_invalid {
                        if !anchor.datable {
                            problems.push(undatable(unit, anchor));
                        } else if record {
                            schedule(&unit.file, StaleSinceEdit { id: unit.id.clone(), anchor_path: anchor.path.clone(), stale_since: None });
                        }
                    }
                    continue;
                }
                // Расхождение подтверждено. Уровень считается от момента, когда его впервые увидели.
                let stale_since = if anchor.stale_since_invalid { None } else { anchor.stale_since };
                let overdue = stale_since.is_some_and(|since| (now - since) as f64 > self.options.stale_after_ms);
                let detail = match stale_since {
                    None => format!("Содержимое разошлось с закреплением: {}@{hash}", anchor.path),
                    Some(since) if overdue => format!("Устарело дольше объявленного срока (известно с {}): {}@{hash}", iso_seconds(since), anchor.path),
                    Some(since) => format!("Задето позже зафиксированного (известно с {}): {}@{hash}", iso_seconds(since), anchor.path),
                };
                problems.push(Problem::new(Some(&unit.id), "stale-anchor", if overdue { Level::Red } else { Level::Yellow }, detail));
                // Дату ставит первый акт датирования, увидевший расхождение без даты.
                if stale_since.is_none() {
                    if !anchor.datable {
                        problems.push(undatable(unit, anchor));
                    } else if record {
                        schedule(&unit.file, StaleSinceEdit { id: unit.id.clone(), anchor_path: anchor.path.clone(), stale_since: Some(iso_seconds(now)) });
                    }
                }
            }
        }

        // Одинаковый заголовок при пересекающейся области — почти всегда вторая запись того же утверждения.
        let active: Vec<&Unit> = units.iter().filter(|unit| !unit.superseded).collect();
        for (index, left) in active.iter().enumerate() {
            for right in &active[index + 1..] {
                if left.title == right.title && scopes_intersect(&left.scope, &right.scope) {
                    problems.push(Problem::new(Some(&left.id), "duplicate-title", Level::Yellow, format!("Тот же заголовок при пересекающейся области: {}", right.id)));
                }
            }
        }

        // Единицы знания и производная часть меряются раздельно.
        let units_tokens = estimate_tokens(&render_index(&self.unit_entries()?));
        if units_tokens > self.options.index_max_tokens {
            problems.push(Problem::new(
                None,
                "index-overflow",
                Level::Yellow,
                format!("Единицы знания в оглавлении: {} против предела {} (index_max_tokens) — слейте единицы знания", format_tokens(units_tokens), format_tokens(self.options.index_max_tokens)),
            ));
        }
        let spec_entries = self.spec_entries()?;
        let spec_tokens = estimate_tokens(&render_spec_section(&spec_entries));
        if spec_tokens > self.options.spec_index_max_tokens {
            problems.push(Problem::new(
                None,
                "spec-index-overflow",
                Level::Yellow,
                format!(
                    "Каталоги практики спецификации в оглавлении: {} записей, {} против предела {} (spec_index_max_tokens)",
                    spec_entries.len(),
                    format_tokens(spec_tokens),
                    format_tokens(self.options.spec_index_max_tokens)
                ),
            ));
        }

        // Запись — после того, как нарушения посчитаны: датирование не влияет на исход этого же вызова.
        let mut recorded = Recorded::default();
        if record {
            for (file, file_edits) in &edits {
                let absolute = self.resolve(file);
                let before = read_file(&absolute)?;
                let (after, failed) = apply_stale_since_edits(&before, file_edits);
                if after != before {
                    write_file(&absolute, &after)?;
                }
                for edit in file_edits {
                    if failed.contains(&edit.anchor_path) {
                        problems.push(Problem::new(
                            Some(&edit.id),
                            "anchor-not-datable",
                            Level::Yellow,
                            format!("Отображение якоря не поддаётся точечной правке, момент обнаружения не датируется: {file}#{}", edit.anchor_path),
                        ));
                    } else if let Some(since) = &edit.stale_since {
                        recorded.dated.push(DatedAnchor { id: edit.id.clone(), path: edit.anchor_path.clone(), since: since.clone() });
                    } else {
                        recorded.cleared.push(ClearedAnchor { id: edit.id.clone(), path: edit.anchor_path.clone() });
                    }
                }
            }
        }

        Ok(CheckResponse { ok: !problems.iter().any(|problem| problem.level == Level::Red), problems, recorded: record.then_some(recorded) })
    }

    fn write(&self, request: &WriteRequest) -> Result<WriteResponse> {
        // Второй раз после схемы: здесь идентификатор превращается в путь, а источник зовут и мимо CLI.
        if !is_valid_id(&request.id) {
            return Err(Fault::new(format!("Недопустимый идентификатор единицы знания: {}", request.id))
                .at(Some("id"))
                .hint("Допустимы буквы, цифры, точка, дефис и подчёркивание; путь не является идентификатором")
                .into());
        }
        let no_supersedes = Vec::new();
        let supersedes = request.supersedes.as_ref().unwrap_or(&no_supersedes);
        let file = paths::join(&[&self.options.dir, &format!("{}.md", request.id)]);
        let absolute = self.resolve(&file);

        // Самоотмена, ссылка в пустоту и совпадение путей проверяются раньше, чем тронут первый файл.
        let mut problems = Vec::new();
        if supersedes.contains(&request.id) {
            problems.push(Problem::new(Some(&request.id), "supersedes-self", Level::Red, format!("Единица не может отменять сама себя полем supersedes: {}", request.id)));
        }
        let units = self.units()?;
        // При занятом идентификаторе действует последняя единица, как у `Map`.
        let unit_of = |id: &str| units.iter().rev().find(|unit| unit.id == id);
        for id in supersedes {
            if *id == request.id {
                continue;
            }
            let Some(target) = unit_of(id) else {
                problems.push(Problem::new(Some(id), "supersedes-missing", Level::Red, format!("supersedes называет единицу, которой в каталоге знания нет: {id}")));
                continue;
            };
            // Имя файла единицы не обязано совпадать с её идентификатором: запись метила бы в тот же файл двумя содержимыми.
            if self.resolve(&target.file) == absolute {
                problems.push(Problem::new(Some(id), "supersedes-same-file", Level::Red, format!("supersedes называет единицу, лежащую в файле записываемой: {id} в {}", target.file)));
            }
        }

        // Закрепления считаются до первой правки дерева: путь, байтов у которого не взять, — отказ с причиной.
        let mut anchors: Vec<(&str, Option<String>)> = Vec::new();
        for path in &request.anchors {
            let anchor_absolute = self.resolve(path);
            if !exists(&anchor_absolute) {
                // Якорь остаётся без закрепления, а проверка ниже отклонит запись красным `missing-anchor`.
                anchors.push((path, None));
                continue;
            }
            match read_content_hash(&anchor_absolute) {
                Ok(hash) => anchors.push((path, Some(hash))),
                Err(reason) => {
                    problems.push(Problem::new(Some(&request.id), "anchor-unreadable", Level::Red, format!("Содержимое пути якоря не читается, закреплять нечего: {path} ({reason})")));
                    anchors.push((path, None));
                }
            }
        }
        if !problems.is_empty() {
            return Ok(WriteResponse { ok: false, path: None, problems });
        }

        // Уже отменённые не трогаются: отмена идемпотентна.
        let mut targets: Vec<&Unit> = Vec::new();
        for id in supersedes {
            if let Some(target) = unit_of(id).filter(|target| !target.superseded)
                && !targets.iter().any(|known| known.id == *id)
            {
                targets.push(target);
            }
        }

        let text = format!("---\n{}---\n\n{}\n", render_head(request, &anchors), crate::text::js_trim_end(&request.body));

        // Задетые файлы — одним списком: по нему идут и запись, и откат.
        let mut touched = vec![TouchedFile { previous: if exists(&absolute) { Some(read_file(&absolute)?) } else { None }, absolute, next: text }];
        for target in targets {
            let target_absolute = self.resolve(&target.file);
            let previous = read_file(&target_absolute)?;
            let next = with_superseded_status(&previous, &target.file)?;
            touched.push(TouchedFile { absolute: target_absolute, previous: Some(previous), next });
        }
        for item in &touched {
            let dir = paths::dirname(&item.absolute);
            std::fs::create_dir_all(&dir).map_err(|error| anyhow::anyhow!("Error: {}: {error}, mkdir '{dir}'", errno_name(&error)))?;
            write_file(&item.absolute, &item.next)?;
        }

        let verdict = self.check(false)?;
        if !verdict.ok {
            // Откат до состояния «как было» — по каждому задетому файлу.
            for item in &touched {
                match &item.previous {
                    None => {
                        let _ = std::fs::remove_file(&item.absolute);
                    }
                    Some(previous) => write_file(&item.absolute, previous)?,
                }
            }
            return Ok(WriteResponse { ok: false, path: None, problems: verdict.problems.into_iter().filter(|problem| problem.level == Level::Red).collect() });
        }
        Ok(WriteResponse { ok: true, path: Some(file), problems: verdict.problems })
    }
}

/// Шапка записываемой единицы — тем же текстом, каким её печатает `yaml`.
fn render_head(request: &WriteRequest, anchors: &[(&str, Option<String>)]) -> String {
    let value = |key: &str, text: &str| format!("{key}: {}\n", yaml::string(text, &yaml::Place { indent: "  ", indent_at_start: Some(key.len() + 2) }));
    let items = |key: &str, items: &[String]| {
        if items.is_empty() {
            return format!("{key}: []\n");
        }
        let lines: String = items.iter().map(|item| format!("  - {}\n", yaml::string(item, &yaml::Place { indent: "    ", indent_at_start: None }))).collect();
        format!("{key}:\n{lines}")
    };
    let mut head = value("id", &request.id);
    head.push_str(&value("title", &request.title));
    head.push_str(&items("scope", &request.scope));
    if !anchors.is_empty() {
        head.push_str("anchors:\n");
        for (path, hash) in anchors {
            head.push_str(&format!("  - path: {}\n", yaml::string(path, &yaml::Place { indent: "      ", indent_at_start: Some(6) })));
            if let Some(hash) = hash {
                // Закавыченным: тип скаляра не должен зависеть от того, какие символы выпали в дайджест.
                head.push_str(&format!("    hash: {}\n", yaml::single_quoted(hash, &yaml::Place { indent: "      ", indent_at_start: Some(6) })));
            }
        }
    }
    head.push_str(&value("status", request.status.as_deref().unwrap_or("active")));
    if let Some(supersedes) = &request.supersedes {
        head.push_str(&items("supersedes", supersedes));
    }
    head
}
