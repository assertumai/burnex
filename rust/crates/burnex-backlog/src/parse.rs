//! Разбор текста очереди в пункты — без ввода-вывода (`parse.ts`, `schema.ts`).
//! Заголовок второго уровня начинает пункт, всё до первого заголовка — преамбула;
//! пустые строки внутри пункта пропускаются, прочие разбираются как «ключ: значение».

use indexmap::IndexMap;
use serde_json::{Value, json};

use crate::text::{Fail, Res, is_kebab, is_line_end, is_space, is_status_word, trim};

/// Состояния пункта, смысл которых знает движок.
pub const BACKLOG_STATUSES: [&str; 4] = ["todo", "in_progress", "done", "failed"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldPosition {
    /// Номер строки в тексте, с нуля.
    pub line: usize,
    pub value: String,
}

/// Поля пункта, проверенные схемой.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Item {
    pub status: String,
    pub title: String,
    pub why: String,
    pub done_when: String,
    pub group: Option<String>,
    pub track: Option<String>,
    pub started_at: Option<String>,
    pub claimed_by: Option<String>,
    pub reason: Option<String>,
    pub repos: Option<Vec<String>>,
    pub needs: Option<Vec<String>>,
    pub goal: Option<String>,
    pub details: Option<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub slug: String,
    pub heading_line: usize,
    /// Строка последнего поля пункта — новое поле дописывается сразу за ней.
    pub last_field_line: usize,
    pub fields: IndexMap<String, FieldPosition>,
    pub data: Item,
}

impl Entry {
    /// Действующая группа пункта: объявленное значение `group` либо слаг пункта.
    pub fn group(&self) -> &str {
        self.data.group.as_deref().unwrap_or(&self.slug)
    }

    pub fn needs(&self) -> &[String] {
        self.data.needs.as_deref().unwrap_or_default()
    }

    /// Публикуемая запись пункта — форма, которую видят `list` и `pick`.
    pub fn record(&self) -> Value {
        json!({
            "slug": self.slug,
            "title": self.data.title,
            "why": self.data.why,
            "done_when": self.data.done_when,
            "group": self.group(),
            "track": self.data.track.as_deref().unwrap_or(""),
            "repos": self.data.repos.as_deref().unwrap_or_default(),
            "needs": self.needs(),
            "goal": self.data.goal.as_deref().unwrap_or(""),
            "details": self.data.details.as_deref().unwrap_or_default(),
        })
    }
}

struct RawEntry {
    slug: String,
    heading_line: usize,
    last_field_line: usize,
    fields: IndexMap<String, FieldPosition>,
}

/// Слаг заголовка: `^##\s+(.+?)\s*$`.
fn heading(line: &str) -> Option<&str> {
    let rest = line.strip_prefix("##")?;
    if !rest.starts_with(is_space) {
        return None;
    }
    let name = trim(rest);
    if !name.is_empty() {
        return (!name.contains(is_line_end)).then_some(name);
    }
    // Одни пробелы: образец отдаёт последний из них, если это не конец строки.
    let (index, symbol) = rest.char_indices().skip(1).filter(|(_, symbol)| !is_line_end(*symbol)).last()?;
    Some(&rest[index..index + symbol.len_utf8()])
}

/// Поле: `^([a-z][a-z0-9_]*):\s*(.*)$`.
fn field(line: &str) -> Option<(&str, &str)> {
    let (name, rest) = line.split_once(':')?;
    if !is_status_word(name) {
        return None;
    }
    let value = rest.trim_start_matches(is_space);
    (!value.contains(is_line_end)).then(|| (name, trim(value)))
}

/// Огораживание блока кода: ``` либо ~~~, до трёх пробелов отступа.
fn is_fence(line: &str) -> bool {
    let body = line.trim_start_matches(' ');
    line.len() - body.len() <= 3 && (body.starts_with("```") || body.starts_with("~~~"))
}

pub fn parse(text: &str) -> Res<Vec<Entry>> {
    let mut raw: Vec<RawEntry> = Vec::new();
    let mut fenced = false;

    for (index, line) in text.split('\n').enumerate() {
        // Огороженный блок кода в преамбуле не разбирается: пример пункта во
        // вводном тексте не имеет права стать пунктом.
        if raw.is_empty() {
            if is_fence(line) {
                fenced = !fenced;
                continue;
            }
            if fenced {
                continue;
            }
        }

        if let Some(slug) = heading(line) {
            if raw.iter().any(|entry| entry.slug == slug) {
                return Err(Fail::new(format!("пункт «{slug}» встречается дважды")).at(slug));
            }
            raw.push(RawEntry { slug: slug.to_string(), heading_line: index, last_field_line: index, fields: IndexMap::new() });
            continue;
        }

        let Some(current) = raw.last_mut() else { continue };
        if trim(line).is_empty() {
            continue;
        }
        let Some((name, value)) = field(line) else {
            return Err(Fail::new(format!("пункт «{}», строка {}: ожидалось поле вида «ключ: значение»", current.slug, index + 1)).at(&current.slug));
        };
        current.fields.insert(name.to_string(), FieldPosition { line: index, value: value.to_string() });
        current.last_field_line = index;
    }

    raw.into_iter().map(to_entry).collect()
}

/// Изъян относительного пути (`RelativePathSchema`).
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

fn slug_problem(value: &str) -> Option<&'static str> {
    (!is_kebab(value)).then_some("должен быть слагом в kebab-case")
}

/// Перечень через запятую: обрезка пробелов, отказ на пустое значение, пустой элемент и повтор.
fn comma_list(value: &str, field: &str, nominative: &str, genitive: &str, problem: fn(&str) -> Option<&'static str>) -> Result<Vec<String>, String> {
    if trim(value).is_empty() {
        return Err(format!("пустое значение поля {field}"));
    }
    let names: Vec<String> = value.split(',').map(|part| trim(part).to_string()).collect();
    for (index, name) in names.iter().enumerate() {
        if name.is_empty() {
            return Err(format!("пустой элемент перечня {field}"));
        }
        if names[..index].contains(name) {
            return Err(format!("повтор {genitive} «{name}» в {field}"));
        }
        if let Some(reason) = problem(name) {
            return Err(format!("недопустимое {nominative} «{name}» в {field}: {reason}"));
        }
    }
    Ok(names)
}

fn to_entry(raw: RawEntry) -> Res<Entry> {
    let slug = &raw.slug;
    let value = |name: &str| raw.fields.get(name).map(|position| position.value.as_str());
    // Где позиция известна (поле разобрано на конкретной строке) — номер строки.
    let suffix = |name: &str| raw.fields.get(name).map(|position| format!(" (строка {})", position.line + 1)).unwrap_or_default();
    let fail = |message: String| Fail::new(message).at(slug);
    let required = |name: &str| value(name).map(str::to_string).ok_or_else(|| fail(format!("пункт «{slug}»: отсутствует обязательное поле «{name}»")));

    // Поле `slug` под заголовком перекрывает слаг заголовка в проверяемой записи.
    if !is_kebab(value("slug").unwrap_or(slug)) {
        return Err(fail(format!("заголовок «{slug}» не является слагом в kebab-case: очередь состоит только из пунктов")));
    }
    let status = required("status")?;
    if !is_status_word(&status) {
        return Err(fail(format!(
            "пункт «{slug}»: status «{status}» не является словом из строчных латинских букв, цифр и _ (известные движку: {}){}",
            BACKLOG_STATUSES.join(", "),
            suffix("status")
        )));
    }
    let title = required("title")?;
    let why = required("why")?;
    let done_when = required("done_when")?;
    if let Some(group) = value("group").filter(|group| !is_kebab(group)) {
        return Err(fail(format!("пункт «{slug}»: группа «{group}» не является слагом в kebab-case{}", suffix("group"))));
    }
    if let Some(track) = value("track").filter(|track| !is_kebab(track)) {
        return Err(fail(format!("пункт «{slug}»: вес «{track}» не является слагом в kebab-case{}", suffix("track"))));
    }
    let repos = match value("repos").map(|repos| comma_list(repos, "repos", "имя", "имени", path_problem)) {
        Some(Err(reason)) => return Err(fail(format!("пункт «{slug}»: поле «repos» некорректно: {reason}{}", suffix("repos")))),
        other => other.and_then(Result::ok),
    };
    let listed = |name: &str, list: Option<Result<Vec<String>, String>>| match list {
        Some(Err(reason)) => Err(fail(format!("пункт «{slug}»: {name} «{}» некорректно: {reason}{}", value(name).unwrap_or_default(), suffix(name)))),
        other => Ok(other.and_then(Result::ok)),
    };
    let needs = listed("needs", value("needs").map(|needs| comma_list(needs, "needs", "слаг", "слага", slug_problem)))?;
    // Пустой `goal` отклоняется так же, как пустой `details`: иначе строка
    // `goal:` без значения разбиралась бы в путь к самому каталогу очереди.
    if let Some(goal) = value("goal")
        && let Some(reason) = path_problem(goal).or_else(|| trim(goal).is_empty().then_some("пустое значение поля goal"))
    {
        return Err(fail(format!("пункт «{slug}»: goal «{goal}» некорректно: {reason}{}", suffix("goal"))));
    }
    let details = listed("details", value("details").map(|details| comma_list(details, "details", "путь", "пути", path_problem)))?;

    let optional = |name: &str| value(name).map(str::to_string);
    let data = Item {
        status,
        title,
        why,
        done_when,
        group: optional("group"),
        track: optional("track"),
        started_at: optional("started_at"),
        claimed_by: optional("claimed_by"),
        reason: optional("reason"),
        repos,
        needs,
        goal: optional("goal"),
        details,
    };
    Ok(Entry { slug: raw.slug, heading_line: raw.heading_line, last_field_line: raw.last_field_line, fields: raw.fields, data })
}
