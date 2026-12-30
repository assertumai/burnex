//! Расписание `triggers.schedule`: пять полей crontab (`*`, число, диапазон,
//! список, шаг). Имена месяцев и дней, макросы `@…` и расширения Quartz не
//! поддержаны. Правила те же, что в `src/parts/pipeline/domain/trigger/cron.ts`.
//!
//! Поиск следующего срабатывания требует базы часовых поясов и переносится
//! вместе с расписаниями (этап Р6).

use std::collections::BTreeSet;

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
