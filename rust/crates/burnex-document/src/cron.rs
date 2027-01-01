//! Расписание `triggers.schedule`: пять полей crontab (`*`, число, диапазон,
//! список, шаг). Имена месяцев и дней, макросы `@…` и расширения Quartz не
//! поддержаны. Правила те же, что в `src/parts/pipeline/domain/trigger/cron.ts`.
//!
//! Следующее срабатывание считается по базе часовых поясов (крейт `jiff`): минута
//! за минутой по местному времени пояса, как в движке. Минуты, которой в поясе нет
//! (переход на летнее время), расписание не видит; минута, наставшая дважды,
//! срабатывает в первый раз.

use std::collections::BTreeSet;
use std::path::Path;

use burnex_base::units::js_trim;
use serde::Serialize;

/// Разобранное выражение: допустимые значения каждого поля.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CronMask {
    pub minute: BTreeSet<u32>,
    pub hour: BTreeSet<u32>,
    pub day_of_month: BTreeSet<u32>,
    pub month: BTreeSet<u32>,
    pub day_of_week: BTreeSet<u32>,
    /// Поле задано не звёздочкой: от этого зависит, как сочетаются день месяца и день недели.
    pub day_of_month_restricted: bool,
    pub day_of_week_restricted: bool,
}

struct Field {
    name: &'static str,
    min: u32,
    max: u32,
}

const FIELDS: [Field; 5] = [
    Field { name: "минута", min: 0, max: 59 },
    Field { name: "час", min: 0, max: 23 },
    Field { name: "день месяца", min: 1, max: 31 },
    Field { name: "месяц", min: 1, max: 12 },
    Field { name: "день недели", min: 0, max: 6 },
];

fn digits(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit())
}

/// Число из цифр; слишком длинное число остаётся большим и не проходит проверку диапазона.
fn number(text: &str) -> f64 {
    text.parse().unwrap_or(f64::INFINITY)
}

fn range(text: &str) -> Option<(f64, f64)> {
    let (from, to) = text.split_once('-')?;
    (digits(from) && digits(to)).then(|| (number(from), number(to)))
}

fn parse_field(raw: &str, field: &Field) -> Result<BTreeSet<u32>, String> {
    let name = field.name;
    let mut values = BTreeSet::new();
    for part in raw.split(',') {
        if part.is_empty() {
            return Err(format!("Поле {name} содержит пустой элемент списка"));
        }
        // Шаг — это `основа/число`, где в основе нет косой черты.
        let stepped = part.rsplit_once('/').filter(|(base, step)| !base.is_empty() && !base.contains('/') && digits(step));
        let (base, step) = match stepped {
            Some((base, step)) => (base, number(step)),
            None => (part, 1.0),
        };
        if stepped.is_some() {
            if step <= 0.0 {
                return Err(format!("Шаг поля {name} должен быть положительным: {part}"));
            }
            if base != "*" && range(base).is_none() {
                return Err(format!("Шаг поля {name} поддержан только для * и диапазона a-b: {part}"));
            }
        }
        let (start, end) = if base == "*" {
            (f64::from(field.min), f64::from(field.max))
        } else if let Some((from, to)) = range(base) {
            if from > to {
                return Err(format!("Диапазон поля {name} задан в обратном порядке: {base}"));
            }
            (from, to)
        } else if digits(base) {
            (number(base), number(base))
        } else {
            return Err(format!("Неразбираемое значение поля {name}: {part}"));
        };
        if start < f64::from(field.min) || end > f64::from(field.max) {
            return Err(format!("Поле {name} допускает диапазон {}-{}, получено {part}", field.min, field.max));
        }
        let mut value = start;
        while value <= end {
            values.insert(value as u32);
            value += step;
        }
    }
    Ok(values)
}

/// Разобрать выражение из пяти полей.
pub fn parse_cron(expression: &str) -> Result<CronMask, String> {
    let trimmed = js_trim(expression);
    if trimmed.starts_with('@') {
        return Err(format!("Макросы вида {trimmed} не поддержаны — распишите пять полей явно"));
    }
    let fields: Vec<&str> = trimmed.split(|symbol: char| symbol.is_whitespace() || symbol == '\u{feff}').filter(|field| !field.is_empty()).collect();
    if fields.len() != 5 {
        return Err(format!("Ожидается 5 полей (минута час день_месяца месяц день_недели), получено {}", fields.len()));
    }
    let mut parsed = Vec::with_capacity(5);
    for (raw, field) in fields.iter().zip(&FIELDS) {
        if raw.contains(['?', 'L', '#']) {
            return Err(format!("Расширения Quartz (?, L, #) не поддержаны: поле {} содержит {raw}", field.name));
        }
        if raw.bytes().any(|byte| byte.is_ascii_alphabetic()) {
            return Err(format!("Имена месяцев и дней недели не поддержаны: поле {} содержит {raw}", field.name));
        }
        parsed.push(parse_field(raw, field)?);
    }
    let mut parsed = parsed.into_iter();
    let mut next = || parsed.next().unwrap_or_default();
    Ok(CronMask {
        minute: next(),
        hour: next(),
        day_of_month: next(),
        month: next(),
        day_of_week: next(),
        day_of_month_restricted: fields[2] != "*",
        day_of_week_restricted: fields[4] != "*",
    })
}

const MAX_DAYS_IN_MONTH: [u32; 12] = [31, 29, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];

/// Наступит ли расписание хоть когда-нибудь: `0 0 30 2 *` не наступит.
pub fn is_satisfiable(mask: &CronMask) -> bool {
    if [&mask.minute, &mask.hour, &mask.month, &mask.day_of_month, &mask.day_of_week].iter().any(|values| values.is_empty()) {
        return false;
    }
    if mask.day_of_week_restricted || !mask.day_of_month_restricted {
        return true;
    }
    mask.month.iter().any(|month| mask.day_of_month.iter().any(|day| *day <= MAX_DAYS_IN_MONTH[*month as usize - 1]))
}

/// Известен ли часовой пояс системной базе.
pub fn is_known_time_zone(name: &str) -> bool {
    if name.eq_ignore_ascii_case("utc") || name.eq_ignore_ascii_case("gmt") {
        return true;
    }
    if name.is_empty() || name.starts_with('/') || name.contains("..") || !name.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'+' | b'-' | b'/')) {
        return false;
    }
    ["/usr/share/zoneinfo", "/var/db/timezone/zoneinfo", "/usr/lib/zoneinfo"].iter().any(|root| {
        let mut dir = Path::new(root).to_path_buf();
        for segment in name.split('/') {
            let exact = dir.join(segment);
            if exact.exists() {
                dir = exact;
                continue;
            }
            // Имена поясов сверяются без учёта регистра.
            let Some(found) = std::fs::read_dir(&dir).ok().and_then(|entries| entries.flatten().find(|entry| entry.file_name().to_string_lossy().eq_ignore_ascii_case(segment))) else { return false };
            dir = found.path();
        }
        dir.is_file()
    })
}

const MINUTE_MS: i64 = 60_000;
const DAY_MS: i64 = 24 * 60 * MINUTE_MS;
/// Горизонт поиска: четыре года.
const HORIZON_MINUTES: u32 = 4 * 366 * 24 * 60;

/// Минута местного времени.
#[derive(Clone, Copy, PartialEq, Eq)]
struct LocalMinute {
    year: i16,
    month: u32,
    day: u32,
    hour: u32,
    minute: u32,
    /// День недели, воскресенье — 0.
    weekday: u32,
}

/// Минута по счёту миллисекунд, прочитанному как время UTC.
fn minute_of(naive_ms: i64) -> Option<LocalMinute> {
    let moment = jiff::tz::TimeZone::UTC.to_datetime(jiff::Timestamp::from_millisecond(naive_ms).ok()?);
    Some(LocalMinute { year: moment.year(), month: moment.month() as u32, day: moment.day() as u32, hour: moment.hour() as u32, minute: moment.minute() as u32, weekday: moment.weekday().to_sunday_zero_offset() as u32 })
}

fn offset_ms(zone: &jiff::tz::TimeZone, utc_ms: i64) -> Option<i64> {
    Some(i64::from(zone.to_offset(jiff::Timestamp::from_millisecond(utc_ms).ok()?).seconds()) * 1000)
}

/// Минута местного времени пояса в названный момент.
fn zoned_minute(zone: &jiff::tz::TimeZone, utc_ms: i64) -> Option<LocalMinute> {
    minute_of((utc_ms + offset_ms(zone, utc_ms)?).div_euclid(MINUTE_MS) * MINUTE_MS)
}

fn matches_mask(mask: &CronMask, at: &LocalMinute) -> bool {
    if !mask.minute.contains(&at.minute) || !mask.hour.contains(&at.hour) || !mask.month.contains(&at.month) {
        return false;
    }
    let (day_of_month, day_of_week) = (mask.day_of_month.contains(&at.day), mask.day_of_week.contains(&at.weekday));
    // Оба поля заданы — срабатывает любое из них, как в crontab.
    if mask.day_of_month_restricted && mask.day_of_week_restricted { day_of_month || day_of_week } else { day_of_month && day_of_week }
}

/// Момент UTC, в который в поясе настаёт местная минута `naive_ms`, позже `after_utc_ms`.
fn resolve_local_minute(zone: &jiff::tz::TimeZone, naive_ms: i64, after_utc_ms: i64) -> Option<i64> {
    let wanted = minute_of(naive_ms)?;
    let mut offsets: Vec<i64> = [naive_ms - DAY_MS, naive_ms, naive_ms + DAY_MS].iter().filter_map(|probe| offset_ms(zone, *probe)).collect();
    let refined: Vec<i64> = offsets.iter().filter_map(|offset| offset_ms(zone, naive_ms - offset)).collect();
    offsets.extend(refined);
    offsets.into_iter().map(|offset| naive_ms - offset).filter(|candidate| *candidate > after_utc_ms && zoned_minute(zone, *candidate) == Some(wanted)).min()
}

/// Ближайшее срабатывание расписания позже названного момента, в миллисекундах UTC.
pub fn next_occurrence(mask: &CronMask, timezone: &str, after_utc_ms: i64) -> Result<i64, String> {
    let unknown = || format!("Неизвестный часовой пояс: {timezone}");
    if !is_known_time_zone(timezone) {
        return Err(unknown());
    }
    let zone = jiff::tz::TimeZone::get(timezone).map_err(|_| unknown())?;
    let nothing = || "В горизонте поиска (4 года) нет ни одного момента срабатывания".to_string();
    let start = after_utc_ms + offset_ms(&zone, after_utc_ms).ok_or_else(nothing)?;
    let mut naive_ms = start.div_euclid(MINUTE_MS) * MINUTE_MS;
    for _ in 0..HORIZON_MINUTES {
        naive_ms += MINUTE_MS;
        if minute_of(naive_ms).is_some_and(|at| matches_mask(mask, &at))
            && let Some(at) = resolve_local_minute(&zone, naive_ms, after_utc_ms)
        {
            return Ok(at);
        }
    }
    Err(nothing())
}

/// Запись `triggers.schedule`, как её объявил документ.
pub struct ScheduleEntry<'a> {
    pub cron: Option<&'a str>,
    pub timezone: Option<&'a str>,
}

/// Проверенная запись расписания.
pub struct CheckedEntry {
    pub mask: CronMask,
    pub timezone: String,
    /// Пояс не объявлен: взят пояс машины.
    pub default_timezone: bool,
}

/// Отказ записи расписания: причина и поле записи, к которому она относится.
pub struct EntryFault {
    pub reason: String,
    pub at: &'static str,
}

/// Пояс машины, если запись своего не называет.
fn system_time_zone() -> String {
    jiff::tz::TimeZone::system().iana_name().unwrap_or("UTC").to_string()
}

/// Проверить запись расписания: её читают и lint, и экран расписаний.
pub fn check_schedule_entry(entry: &ScheduleEntry, index: usize) -> Result<CheckedEntry, EntryFault> {
    let Some(cron) = entry.cron.filter(|cron| !js_trim(cron).is_empty()) else { return Err(EntryFault { reason: format!("Запись расписания {index} не содержит обязательного поля cron"), at: "cron" }) };
    let mask = parse_cron(cron).map_err(|reason| EntryFault { reason: format!("Запись расписания {index}: {reason}"), at: "cron" })?;
    if let Some(timezone) = entry.timezone.filter(|timezone| !is_known_time_zone(timezone)) {
        return Err(EntryFault { reason: format!("Запись расписания {index}: неизвестный часовой пояс {timezone}"), at: "timezone" });
    }
    if !is_satisfiable(&mask) {
        return Err(EntryFault { reason: format!("Запись расписания {index}: расписание невыполнимо — такой день в этом месяце не наступает"), at: "" });
    }
    Ok(CheckedEntry { mask, timezone: entry.timezone.map_or_else(system_time_zone, str::to_string), default_timezone: entry.timezone.is_none() })
}
