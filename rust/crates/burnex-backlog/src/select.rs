//! Отбор свободных пунктов (`select.ts`), зависимости `needs` (`needs.ts`),
//! владелец взятого пункта (`owner.ts`) и материалы пункта (`refs.ts`).

use std::collections::{HashMap, HashSet};

use crate::parse::Entry;
use crate::text::{Fail, Res, is_space, resolve};

pub const DEFAULT_STALE_HOURS: f64 = 6.0;

/// Отметка вместо статуса в перечне невыполненных зависимостей, когда пункта нет вовсе.
pub const MISSING_STATUS: &str = "нет в очереди";

/// Что известно о владельце: жив, мёртв или судить о нём нечем.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OwnerState {
    Alive,
    Dead,
    Unknown,
}

/// Идентификатор прогона из `run:<id>`; `None`, если форма иная. Идентификатор
/// годится для имени каталога: непустой, без пробелов и `/`.
pub fn parse_run_owner(owner: &str) -> Option<&str> {
    let id = owner.strip_prefix("run:")?;
    (!id.is_empty() && !id.contains(|symbol| is_space(symbol) || symbol == '/')).then_some(id)
}

/// Владелец-прогон по идентификатору каталога прогона.
pub fn run_owner(run_id: &str) -> String {
    format!("run:{run_id}")
}

/// Материалы пункта — `goal`, затем `details` в объявленном порядке.
pub fn refs_of(entry: &Entry) -> Vec<&str> {
    entry.data.goal.iter().chain(entry.data.details.iter().flatten()).map(String::as_str).collect()
}

/// Пути материалов пункта, не называющие существующий обычный файл. Каталог тоже «нет».
pub fn missing_refs(entry: &Entry, queue_dir: &str) -> Vec<String> {
    refs_of(entry).into_iter().filter(|path| !std::fs::metadata(resolve(queue_dir, path)).is_ok_and(|meta| meta.is_file())).map(str::to_string).collect()
}

/// Статусы пунктов по слагу: очередь приоритетнее архива.
pub fn statuses(entries: &[Entry], archived: &[Entry]) -> HashMap<String, String> {
    archived.iter().chain(entries).map(|entry| (entry.slug.clone(), entry.data.status.clone())).collect()
}

/// Объявил ли хоть один пункт зависимости — иначе архив читать незачем.
pub fn declares_needs(entries: &[Entry]) -> bool {
    entries.iter().any(|entry| !entry.needs().is_empty())
}

/// Проверка связей: каждая зависимость названа пунктом очереди либо архива, и
/// цикла нет. Обход идёт по пунктам очереди; рёбра в архивные пункты не продолжаются.
pub fn check_needs(entries: &[Entry], archived: &[Entry]) -> Res<()> {
    fn visit<'a>(entry: &'a Entry, queue: &HashMap<&str, &'a Entry>, archived: &HashSet<&str>, finished: &mut HashSet<&'a str>, path: &mut Vec<&'a str>) -> Res<()> {
        path.push(&entry.slug);
        for need in entry.needs() {
            let Some(target) = queue.get(need.as_str()) else {
                if archived.contains(need.as_str()) {
                    continue;
                }
                return Err(Fail::new(format!("пункт «{}»: зависимость «{need}» не найдена ни в очереди, ни в архиве", entry.slug)).at(&entry.slug));
            };
            if let Some(on_path) = path.iter().position(|slug| slug == need) {
                let cycle: Vec<&str> = path[on_path..].iter().copied().chain([need.as_str()]).collect();
                return Err(Fail::new(format!("циклическая зависимость пунктов: {}", cycle.join(" → "))).at(need));
            }
            if !finished.contains(need.as_str()) {
                visit(target, queue, archived, finished, path)?;
            }
        }
        path.pop();
        finished.insert(&entry.slug);
        Ok(())
    }

    let queue: HashMap<&str, &Entry> = entries.iter().map(|entry| (entry.slug.as_str(), entry)).collect();
    let archived: HashSet<&str> = archived.iter().map(|entry| entry.slug.as_str()).collect();
    let mut finished = HashSet::new();
    let mut path = Vec::new();
    for entry in entries {
        if !finished.contains(entry.slug.as_str()) {
            visit(entry, &queue, &archived, &mut finished, &mut path)?;
        }
    }
    Ok(())
}

/// Выполнены ли зависимости пункта: выполняет зависимость только статус ровно `done`.
pub fn needs_met(entry: &Entry, statuses: &HashMap<String, String>) -> bool {
    entry.needs().iter().all(|slug| statuses.get(slug).is_some_and(|status| status == "done"))
}

/// Невыполненные зависимости пункта со статусами.
pub fn unmet_needs<'a>(entry: &'a Entry, statuses: &'a HashMap<String, String>) -> Vec<(&'a str, &'a str)> {
    entry.needs().iter().map(|slug| (slug.as_str(), statuses.get(slug).map_or(MISSING_STATUS, String::as_str))).filter(|(_, status)| *status != "done").collect()
}

/// Момент `started_at`, как его понимает `Date.parse`, в записях, которые ставят движок и
/// человек: одна дата либо дата и время, с поясом или по местным часам. `None` — момента нет.
pub fn parse_moment(text: &str) -> Option<i64> {
    let digits = |part: &str, length: usize| (part.len() == length && part.bytes().all(|byte| byte.is_ascii_digit())).then(|| part.parse::<i64>().ok()).flatten();
    let (date, time) = match text.split_once(['T', ' ']) {
        Some((date, time)) => (date, time),
        // Только дата — полночь UTC.
        None => (text, "00:00:00.000Z"),
    };
    let mut parts = date.split('-');
    let (year, month, day) = (digits(parts.next()?, 4)?, digits(parts.next()?, 2)?, digits(parts.next()?, 2)?);
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let month_days = [31, if leap { 29 } else { 28 }, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    if parts.next().is_some() || !(1..=12).contains(&month) || day < 1 || day > month_days[month as usize - 1] {
        return None;
    }
    // Смещение от UTC; без пояса время местное.
    let (clock, offset_ms) = match (time.strip_suffix('Z'), time.rfind(['+', '-'])) {
        (Some(clock), _) => (clock, Some(0)),
        (None, Some(index)) => {
            let (hours, minutes) = time[index + 1..].split_once(':')?;
            let sign = if time[index..].starts_with('-') { -1 } else { 1 };
            (&time[..index], Some(sign * (digits(hours, 2)? * 60 + digits(minutes, 2)?) * 60_000))
        }
        (None, None) => (time, None),
    };
    let (clock, millis) = match clock.split_once('.') {
        Some((clock, millis)) => (clock, digits(millis, 3)?),
        None => (clock, 0),
    };
    let mut parts = clock.split(':');
    let (hour, minute) = (digits(parts.next()?, 2)?, digits(parts.next()?, 2)?);
    let second = match parts.next() {
        Some(second) => digits(second, 2)?,
        None => 0,
    };
    if parts.next().is_some() || hour > 23 || minute > 59 || second > 59 {
        return None;
    }
    let naive = burnex_journal::clock::parse_iso(&format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{millis:03}Z"))?;
    match offset_ms {
        Some(offset_ms) => Some(naive - offset_ms),
        None => {
            let local = jiff::tz::TimeZone::UTC.to_datetime(jiff::Timestamp::from_millisecond(naive).ok()?);
            Some(jiff::tz::TimeZone::system().to_ambiguous_timestamp(local).compatible().ok()?.as_millisecond())
        }
    }
}

/// Отбор с его часами и судом о владельцах. Судья — готовые ответы по строке
/// `claimed_by`; владелец без ответа — «не судим».
pub struct Selection<'a> {
    pub now_ms: i64,
    pub stale_ms: f64,
    pub owners: Option<&'a HashMap<String, OwnerState>>,
}

impl Selection<'_> {
    /// Свободен ли пункт для взятия в работу: `todo`; `in_progress` мёртвого
    /// владельца; `in_progress` без владельца (или с несудимым) старше порога.
    pub fn is_free(&self, entry: &Entry) -> bool {
        match entry.data.status.as_str() {
            "todo" => return true,
            "in_progress" => {}
            _ => return false,
        }
        if let (Some(owner), Some(owners)) = (&entry.data.claimed_by, self.owners) {
            match owners.get(owner).copied().unwrap_or(OwnerState::Unknown) {
                OwnerState::Dead => return true,
                OwnerState::Alive => return false,
                OwnerState::Unknown => {}
            }
        }
        let Some(started) = entry.data.started_at.as_deref().filter(|started| !started.is_empty()) else { return true };
        // Момент, который не разбирается, пункта не держит.
        parse_moment(started).is_none_or(|started_ms| (self.now_ms - started_ms) as f64 >= self.stale_ms)
    }

    /// Держит ли пункт свою группу занятой: только `in_progress` и не протухший.
    fn is_busy(&self, entry: &Entry) -> bool {
        entry.data.status == "in_progress" && !self.is_free(entry)
    }

    /// Отобрать до `slots` пунктов, по одному на действующую группу: сперва
    /// зависшие, затем `todo` сверху вниз. `only` называет единственного
    /// кандидата; `statuses` включает зависимости; пункт с отсутствующим
    /// материалом пропускается и сообщается через `on_skipped`.
    pub fn select<'e>(&self, entries: &'e [Entry], slots: usize, only: Option<&str>, statuses: Option<&HashMap<String, String>>, queue_dir: &str, mut on_skipped: impl FnMut(&Entry, &[String])) -> Vec<&'e Entry> {
        let mut busy: HashSet<&str> = entries.iter().filter(|entry| self.is_busy(entry)).map(Entry::group).collect();
        let mut ordered: Vec<&Entry> = entries.iter().collect();
        ordered.sort_by_key(|entry| u8::from(entry.data.status != "in_progress"));

        let mut chosen: Vec<&Entry> = Vec::new();
        for entry in ordered.into_iter().filter(|entry| only.is_none_or(|only| entry.slug == only)) {
            if chosen.len() >= slots {
                break;
            }
            if !self.is_free(entry) || statuses.is_some_and(|statuses| !needs_met(entry, statuses)) {
                continue;
            }
            let missing = missing_refs(entry, queue_dir);
            if !missing.is_empty() {
                on_skipped(entry, &missing);
                continue;
            }
            if busy.insert(entry.group()) {
                chosen.push(entry);
            }
        }
        chosen
    }
}
