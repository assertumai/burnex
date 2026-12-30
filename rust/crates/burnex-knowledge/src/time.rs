//! Моменты времени так, как их пишет и читает JavaScript: `toISOString` и
//! `Date.parse` для записей ISO-8601.

use std::sync::LazyLock;

use regress::Regex;

use crate::text::{group, regex};

pub(crate) use burnex_journal::clock::now_ms;

/// `2026-12-30T10:20:30.123Z`.
pub(crate) fn iso_millis(ms: i64) -> String {
    burnex_journal::clock::iso(ms)
}

/// ISO-8601 в UTC с точностью до секунды — форма, в которой пишется `stale_since`.
pub(crate) fn iso_seconds(ms: i64) -> String {
    format!("{}Z", &iso_millis(ms)[..19])
}

static ISO: LazyLock<Regex> = LazyLock::new(|| regex(r"^([+-]\d{6}|\d{4})(?:-(\d\d)(?:-(\d\d))?)?(?:[Tt ](\d\d):(\d\d)(?::(\d\d)(?:[.,](\d+))?)?\s*(?:([Zz])|([+-])(\d\d):?(\d\d))?)?$", ""));

/// Дни от 1970-01-01 для даты григорианского календаря; день сверх длины месяца переходит в следующий.
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year.rem_euclid(400);
    let day_of_year = (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + day - 1;
    era * 146_097 + year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year - 719_468
}

/// Местное время в момент: смещение пояса берётся у системы, как у `Date`.
fn local_to_utc_ms(year: i64, month: i64, day: i64, seconds_of_day: i64) -> Option<i64> {
    // SAFETY: `tm` — простая структура чисел, нулевое заполнение для неё допустимо; `mktime` читает и нормализует только её.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    tm.tm_year = i32::try_from(year - 1900).ok()?;
    tm.tm_mon = (month - 1) as i32;
    tm.tm_mday = day as i32;
    tm.tm_hour = (seconds_of_day / 3600) as i32;
    tm.tm_min = (seconds_of_day / 60 % 60) as i32;
    tm.tm_sec = (seconds_of_day % 60) as i32;
    tm.tm_isdst = -1;
    // SAFETY: указатель на живую локальную структуру.
    let seconds = unsafe { libc::mktime(&mut tm) };
    (seconds != -1).then_some(seconds as i64 * 1000)
}

/// `Date.parse` для записей ISO-8601: дата, дата со временем, со смещением и
/// без. Дата без времени — полночь UTC, время без смещения — местное. Прочие
/// формы, которые V8 разбирает своим запасным разборщиком («Sep 6 2026»), здесь
/// не читаются.
pub(crate) fn date_parse(text: &str) -> Option<i64> {
    let trimmed = text.trim_matches([' ', '\t', '\n', '\r']);
    let found = ISO.find(trimmed)?;
    let number = |index: usize| group(trimmed, &found, index).parse::<i64>().ok();
    let year = number(1)?;
    let month = number(2).unwrap_or(1);
    let day = number(3).unwrap_or(1);
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let has_time = found.group(4).is_some();
    let (hour, minute, second) = (number(4).unwrap_or(0), number(5).unwrap_or(0), number(6).unwrap_or(0));
    let fraction = group(trimmed, &found, 7);
    let millis: i64 = format!("{fraction:0<3}")[..3].parse().ok()?;
    if hour > 24 || minute > 59 || second > 59 || (hour == 24 && (minute, second, millis) != (0, 0, 0)) {
        return None;
    }
    let seconds_of_day = hour * 3600 + minute * 60 + second;
    let utc = days_from_civil(year, month, day) * 86_400_000 + seconds_of_day * 1000 + millis;
    if found.group(8).is_some() {
        return Some(utc);
    }
    if found.group(9).is_some() {
        let offset = (number(10)? * 60 + number(11)?) * 60_000;
        return Some(if group(trimmed, &found, 9) == "-" { utc + offset } else { utc - offset });
    }
    // Дата без времени — UTC; с пробелами вокруг её читает запасной разборщик V8, и уже как местную.
    if !has_time && trimmed.len() == text.len() {
        return Some(utc);
    }
    local_to_utc_ms(year, month, day, seconds_of_day).map(|ms| ms + millis)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Векторы сняты `Date.parse` Node 26; местные формы сверяются со смещением системы.
    #[test]
    fn iso_forms() {
        assert_eq!(date_parse("2026-09-06"), Some(1_788_652_800_000));
        assert_eq!(date_parse("2026"), Some(1_767_225_600_000));
        assert_eq!(date_parse("2026-09"), Some(1_788_220_800_000));
        assert_eq!(date_parse("2026-09-06T09:12:33+02:00"), Some(1_788_678_753_000));
        assert_eq!(date_parse("2026-09-06T09:12:33+0200"), Some(1_788_678_753_000));
        assert_eq!(date_parse("2026-09-06T09:12:33.5Z"), Some(1_788_685_953_500));
        assert_eq!(date_parse("2026-09-06T09:12:33.123456Z"), Some(1_788_685_953_123));
        assert_eq!(date_parse("2026-09-06T24:00:00Z"), Some(1_788_739_200_000));
        assert_eq!(date_parse("2026-02-30"), Some(1_772_409_600_000));
        assert_eq!(date_parse("+002026-09-06T00:00:00Z"), Some(1_788_652_800_000));
        assert_eq!(date_parse("2026-09-06t09:12:33z"), Some(1_788_685_953_000));
        assert_eq!(date_parse("2026-09-06T09Z"), None);
        assert_eq!(date_parse("20260906"), None);
        assert_eq!(date_parse("2026-09-06T09:12:60Z"), None);
        assert_eq!(date_parse("вчера"), None);
        let local = date_parse("2026-09-06T09:12").unwrap();
        assert_eq!(date_parse("2026-09-06 09:12:00"), Some(local));
        assert!((local - 1_788_685_920_000).abs() <= 14 * 3_600_000);
        assert_eq!(iso_seconds(1_788_685_953_500), "2026-09-06T09:12:33Z");
    }
}
