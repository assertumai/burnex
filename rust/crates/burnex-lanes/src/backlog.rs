//! Файл очереди улучшений в объёме, нужном сведению: разбор пунктов, правка
//! полей, проставление исхода под lock'ом (`domain/backlog/{parse,write,
//! splice,file,owner}.ts`).

use std::fs;
use std::io::ErrorKind;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use anyhow::Result;
use burnex_base::Fault;
use burnex_journal::atomic_write;
use indexmap::IndexMap;

use crate::lockfile::with_backlog_lock;
use crate::util::{fault, flat, is_space, length, slice, text, trim};

/// Длина причины отказа, после которой она урезается.
pub const REASON_LIMIT: usize = 500;

const KNOWN_STATUSES: &str = "todo, in_progress, done, failed";

/// Позиция поля: номер строки с нуля и значение.
#[derive(Debug, Clone, PartialEq)]
pub struct FieldPosition {
    pub line: usize,
    pub value: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct BacklogEntry {
    pub slug: String,
    pub heading_line: usize,
    /// Строка последнего поля пункта — новое поле дописывается сразу за ней.
    pub last_field_line: usize,
    pub fields: IndexMap<String, FieldPosition>,
}

impl BacklogEntry {
    pub fn field(&self, name: &str) -> Option<&str> {
        self.fields.get(name).map(|position| position.value.as_str())
    }

    pub fn status(&self) -> &str {
        self.field("status").unwrap_or_default()
    }

    /// Исход пункту уже проставлен.
    pub fn is_final(&self) -> bool {
        matches!(self.status(), "done" | "failed")
    }
}

fn has_line_break(value: &str) -> bool {
    value.contains(['\n', '\r', '\u{2028}', '\u{2029}'])
}

/// `/^##\s+(.+?)\s*$/`.
fn heading(line: &str) -> Option<&str> {
    let rest = line.strip_prefix("##")?;
    if !rest.starts_with(is_space) {
        return None;
    }
    let slug = trim(rest);
    (!slug.is_empty() && !has_line_break(slug)).then_some(slug)
}

/// `/^([a-z][a-z0-9_]*):\s*(.*)$/`.
fn field(line: &str) -> Option<(&str, &str)> {
    let (name, rest) = line.split_once(':')?;
    let mut signs = name.chars();
    if !signs.next()?.is_ascii_lowercase() || !signs.all(|sign| sign.is_ascii_lowercase() || sign.is_ascii_digit() || sign == '_') {
        return None;
    }
    let value = rest.trim_start_matches(is_space);
    (!has_line_break(value)).then_some((name, value))
}

/// `/^ {0,3}(?:```|~~~)/`.
fn fence(line: &str) -> bool {
    let body = line.trim_start_matches(' ');
    line.len() - body.len() <= 3 && (body.starts_with("```") || body.starts_with("~~~"))
}

fn is_kebab(value: &str) -> bool {
    !value.is_empty() && value.split('-').all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit()))
}

fn is_status(value: &str) -> bool {
    let mut signs = value.chars();
    signs.next().is_some_and(|first| first.is_ascii_lowercase()) && signs.all(|sign| sign.is_ascii_lowercase() || sign.is_ascii_digit() || sign == '_')
}

/// Первая причина, по которой относительный путь не годится.
fn path_problem(value: &str) -> Option<&'static str> {
    if value.starts_with('/') {
        Some("путь не может быть абсолютным")
    } else if value.split('/').any(|part| part == "..") {
        Some("путь не может выходить за корень сегментом ..")
    } else if value.contains(['*', '?']) {
        Some("путь не может содержать символы шаблона глоба (*, ?)")
    } else {
        None
    }
}

/// Перечень через запятую: первая причина отказа либо `None`.
fn list_problem(value: &str, field: &str, nominative: &str, genitive: &str, item: impl Fn(&str) -> Option<&'static str>) -> Option<String> {
    if trim(value).is_empty() {
        return Some(format!("пустое значение поля {field}"));
    }
    let mut seen: Vec<&str> = Vec::new();
    for name in value.split(',').map(trim) {
        if name.is_empty() {
            return Some(format!("пустой элемент перечня {field}"));
        }
        if seen.contains(&name) {
            return Some(format!("повтор {genitive} «{name}» в {field}"));
        }
        seen.push(name);
        if let Some(reason) = item(name) {
            return Some(format!("недопустимое {nominative} «{name}» в {field}: {reason}"));
        }
    }
    None
}

/// Проверка пункта схемой: первая ошибка в порядке полей схемы.
fn check(entry: &BacklogEntry) -> Result<(), Fault> {
    let slug = &entry.slug;
    let refuse = |message: String| Err(fault(message).at(Some(slug)));
    let suffix = |name: &str| entry.fields.get(name).map(|position| format!(" (строка {})", position.line + 1)).unwrap_or_default();
    let kebab = "должен быть слагом в kebab-case";
    if !is_kebab(slug) {
        return refuse(format!("заголовок «{slug}» не является слагом в kebab-case: очередь состоит только из пунктов"));
    }
    match entry.field("status") {
        None => return refuse(format!("пункт «{slug}»: отсутствует обязательное поле «status»")),
        Some(status) if !is_status(status) => {
            return refuse(format!("пункт «{slug}»: status «{status}» не является словом из строчных латинских букв, цифр и _ (известные движку: {KNOWN_STATUSES}){}", suffix("status")));
        }
        Some(_) => {}
    }
    for required in ["title", "why", "done_when"] {
        if entry.field(required).is_none() {
            return refuse(format!("пункт «{slug}»: отсутствует обязательное поле «{required}»"));
        }
    }
    if let Some(group) = entry.field("group").filter(|group| !is_kebab(group)) {
        return refuse(format!("пункт «{slug}»: группа «{group}» не является слагом в kebab-case{}", suffix("group")));
    }
    if let Some(track) = entry.field("track").filter(|track| !is_kebab(track)) {
        return refuse(format!("пункт «{slug}»: вес «{track}» не является слагом в kebab-case{}", suffix("track")));
    }
    if let Some(repos) = entry.field("repos")
        && let Some(reason) = list_problem(repos, "repos", "имя", "имени", path_problem)
    {
        return refuse(format!("пункт «{slug}»: поле «repos» некорректно: {reason}{}", suffix("repos")));
    }
    if let Some(needs) = entry.field("needs")
        && let Some(reason) = list_problem(needs, "needs", "слаг", "слага", |name| (!is_kebab(name)).then_some(kebab))
    {
        return refuse(format!("пункт «{slug}»: needs «{needs}» некорректно: {reason}{}", suffix("needs")));
    }
    if let Some(goal) = entry.field("goal")
        && let Some(reason) = path_problem(goal).or_else(|| trim(goal).is_empty().then_some("пустое значение поля goal"))
    {
        return refuse(format!("пункт «{slug}»: goal «{goal}» некорректно: {reason}{}", suffix("goal")));
    }
    if let Some(details) = entry.field("details")
        && let Some(reason) = list_problem(details, "details", "путь", "пути", path_problem)
    {
        return refuse(format!("пункт «{slug}»: details «{details}» некорректно: {reason}{}", suffix("details")));
    }
    Ok(())
}

/// Разбор текста очереди в пункты. Заголовок второго уровня начинает пункт,
/// всё до первого заголовка — преамбула; огороженный блок кода в преамбуле не
/// разбирается.
pub fn parse(content: &str) -> Result<Vec<BacklogEntry>, Fault> {
    let mut entries: Vec<BacklogEntry> = Vec::new();
    let mut fenced = false;
    for (index, line) in content.split('\n').enumerate() {
        if entries.is_empty() {
            if fence(line) {
                fenced = !fenced;
                continue;
            }
            if fenced {
                continue;
            }
        }
        if let Some(slug) = heading(line) {
            if entries.iter().any(|entry| entry.slug == slug) {
                return Err(fault(format!("пункт «{slug}» встречается дважды")).at(Some(slug)));
            }
            entries.push(BacklogEntry { slug: slug.to_string(), heading_line: index, last_field_line: index, fields: IndexMap::new() });
            continue;
        }
        let Some(current) = entries.last_mut() else { continue };
        if trim(line).is_empty() {
            continue;
        }
        let Some((name, value)) = field(line) else {
            return Err(fault(format!("пункт «{}», строка {}: ожидалось поле вида «ключ: значение»", current.slug, index + 1)).at(Some(&current.slug)));
        };
        current.fields.insert(name.to_string(), FieldPosition { line: index, value: trim(value).to_string() });
        current.last_field_line = index;
    }
    entries.iter().try_for_each(check)?;
    Ok(entries)
}

/// Проставить поля пункту и вернуть новый текст файла. Существующее поле
/// переписывается на месте, новое дописывается за последним полем пункта.
pub fn with_fields(content: &str, slug: &str, values: &[(&str, &str)]) -> Result<String, Fault> {
    let mut result = content.to_string();
    for (name, value) in values {
        if value.contains(['\n', '\r']) {
            return Err(fault(format!("значение поля «{name}» обязано занимать одну строку: перевод строки сделал бы очередь неразбираемой")).at(Some(name)));
        }
        let entry = parse(&result)?.into_iter().find(|candidate| candidate.slug == slug).ok_or_else(|| fault(format!("пункт «{slug}» в очереди не найден")).at(Some(slug)))?;
        let mut lines: Vec<String> = result.split('\n').map(str::to_string).collect();
        match entry.fields.get(*name) {
            None => lines.insert(entry.last_field_line + 1, format!("{name}: {value}")),
            Some(existing) => lines[existing.line] = format!("{name}: {value}"),
        }
        result = lines.join("\n");
    }
    Ok(result)
}

/// Текст без хвостовых переводов строки.
fn without_trailing_breaks(content: &str) -> &str {
    content.trim_end_matches('\n')
}

/// Файл очереди для коммита сведения: версия вершины ветки, в которой заменён
/// только блок одного пункта.
pub fn with_own_block(tip: &str, live: &str, slug: &str) -> Result<String, Fault> {
    let own = parse(live)?.into_iter().find(|entry| entry.slug == slug).ok_or_else(|| fault(format!("пункт «{slug}» в живом файле очереди не найден")).at(Some(slug)))?;
    let block: Vec<&str> = live.split('\n').skip(own.heading_line).take(own.last_field_line + 1 - own.heading_line).collect();
    let Some(at_tip) = parse(tip)?.into_iter().find(|entry| entry.slug == slug) else {
        return Ok(format!("{}\n\n{}\n", without_trailing_breaks(tip), block.join("\n")));
    };
    let mut lines: Vec<&str> = tip.split('\n').collect();
    lines.splice(at_tip.heading_line..=at_tip.last_field_line, block);
    Ok(lines.join("\n"))
}

pub fn read_backlog_file(path: &Path) -> Result<String> {
    fs::read_to_string(path).map_err(|error| {
        let message = if error.kind() == ErrorKind::NotFound { format!("Файл очереди не найден: {}", path.display()) } else { format!("Не удалось прочитать файл очереди: {error}") };
        fault(message).file(Some(&text(path))).into()
    })
}

/// Разбор с приложенным путём: разборщик сам о файле ничего не знает.
pub fn parse_backlog_file(path: &Path, content: &str) -> Result<Vec<BacklogEntry>> {
    parse(content).map_err(|error| error.file(Some(&text(path))).into())
}

/// Записать файл очереди, сохранив его исходный режим доступа.
pub fn write_backlog_file(path: &Path, content: &str) -> Result<()> {
    let mode = fs::metadata(path).ok().map(|meta| meta.permissions().mode() & 0o777);
    atomic_write(path, content).map_err(|error| fault(format!("{error:#}")).file(Some(&text(path))))?;
    if let Some(mode) = mode {
        fs::set_permissions(path, fs::Permissions::from_mode(mode))?;
    }
    Ok(())
}

/// Свести чужой текст к одной строке не длиннее предела; урезка идёт с конца.
pub fn one_line(value: &str) -> String {
    let flat = flat(value);
    if length(&flat) <= REASON_LIMIT { flat } else { format!("{}…", slice(&flat, 0, REASON_LIMIT - 1)) }
}

/// Хвост чужого вывода в одну строку, не длиннее `limit`.
pub fn tail_line(value: &str, limit: i64) -> String {
    if limit <= 1 {
        return String::new();
    }
    let (flat, limit) = (flat(value), limit as usize);
    let size = length(&flat);
    if size <= limit { flat } else { format!("…{}", slice(&flat, size - limit + 1, size)) }
}

/// Владелец-прогон по идентификатору каталога прогона.
pub fn run_owner(run_id: &str) -> String {
    format!("run:{run_id}")
}

/// Идентификатор прогона из `run:<id>`; `None`, если форма иная.
pub fn parse_run_owner(owner: &str) -> Option<&str> {
    owner.strip_prefix("run:").filter(|id| !id.is_empty() && !id.contains(is_space) && !id.contains('/'))
}

/// Исход попытки проставить пункту очереди его исход.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FinishOutcome {
    Set,
    AlreadyFinal,
    ForeignOwner,
}

/// Что сделать, встретив чужого владельца: его имя и слаг пункта.
pub type OnForeign<'a> = dyn Fn(&str, &str) + 'a;

/// Кто проставляет исход от имени прогона.
pub struct FinishOwner<'a> {
    /// Владелец пункта (`claimed_by`) — сам проставляющий либо его предок по `resume`.
    pub is_own: Box<dyn Fn(&str) -> bool + 'a>,
    /// Зовётся под lock'ом при исходе «чужой владелец»: владелец и слаг.
    pub on_foreign: Option<Box<OnForeign<'a>>>,
}

/// Чужой владелец пункта — либо `None`: владельца нет, он свой, исход уже
/// проставлен или пункта в очереди нет.
pub fn foreign_owner_of(file: &Path, command: &str, slug: &str, owner: &FinishOwner) -> Result<Option<String>> {
    with_backlog_lock(file, command, || {
        let entries = parse_backlog_file(file, &read_backlog_file(file)?)?;
        let Some(entry) = entries.iter().find(|candidate| candidate.slug == slug).filter(|entry| !entry.is_final()) else { return Ok(None) };
        Ok(entry.field("claimed_by").filter(|claimed| !(owner.is_own)(claimed)).map(str::to_string))
    })
}

/// Проставить пункту исход, если он ещё не проставлен. `foreign` получает
/// владельца, когда пункт чужой.
pub fn finish_item(file: &Path, command: &str, slug: &str, failed: Option<&str>, owner: Option<&FinishOwner>, foreign: Option<&OnForeign>) -> Result<FinishOutcome> {
    with_backlog_lock(file, command, || {
        let content = read_backlog_file(file)?;
        let entries = parse_backlog_file(file, &content)?;
        let Some(entry) = entries.iter().find(|candidate| candidate.slug == slug) else {
            return Err(fault(format!("пункт «{slug}» в очереди не найден")).file(Some(&text(file))).at(Some(slug)).into());
        };
        if entry.is_final() {
            return Ok(FinishOutcome::AlreadyFinal);
        }
        if let (Some(owner), Some(claimed)) = (owner, entry.field("claimed_by"))
            && !(owner.is_own)(claimed)
        {
            match (foreign, &owner.on_foreign) {
                (Some(report), _) => report(claimed, slug),
                (None, Some(report)) => report(claimed, slug),
                (None, None) => {}
            }
            return Ok(FinishOutcome::ForeignOwner);
        }
        let reason = failed.map(one_line);
        let values: Vec<(&str, &str)> = match &reason {
            Some(reason) => vec![("status", "failed"), ("reason", reason)],
            None => vec![("status", "done")],
        };
        let updated = with_fields(&content, slug, &values).map_err(anyhow::Error::from)?;
        write_backlog_file(file, &updated)?;
        Ok(FinishOutcome::Set)
    })
}
