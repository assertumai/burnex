//! Величины: разбор из документа и показ в выводе команд. Те же правила, что в
//! `src/kernel/units.ts`, знак в знак; общие векторы — `rust/vectors/units.json`.

use crate::Fault;

/// Число так, как его печатает JavaScript (`String(число)`): кратчайшая запись,
/// от 1e21 и ниже 1e-6 — с порядком, ноль без знака.
pub fn js_number(value: f64) -> String {
    if value.is_nan() {
        return "NaN".to_string();
    }
    if value == 0.0 {
        return "0".to_string();
    }
    let sign = if value < 0.0 { "-" } else { "" };
    if value.is_infinite() {
        return format!("{sign}Infinity");
    }
    // Кратчайшая запись, читаемая обратно в то же число: значащие цифры и порядок.
    let shortest = format!("{:e}", value.abs());
    // Из двух одинаково коротких записей JavaScript берёт ближнюю, на точной половине — чётную; Rust — верхнюю.
    let places = shortest.split('e').next().unwrap_or_default().len().saturating_sub(2);
    let nearest = format!("{:.places$e}", value.abs());
    let shortest = if nearest.parse() == Ok(value.abs()) { nearest } else { shortest };
    let (mantissa, exponent) = shortest.split_once('e').unwrap_or((&shortest, "0"));
    let digits: String = mantissa.chars().filter(char::is_ascii_digit).collect();
    let point = exponent.parse::<i32>().unwrap_or(0) + 1;
    let count = digits.len() as i32;
    let body = if (count..=21).contains(&point) {
        format!("{digits}{}", "0".repeat((point - count) as usize))
    } else if (1..=21).contains(&point) {
        format!("{}.{}", &digits[..point as usize], &digits[point as usize..])
    } else if (-5..=0).contains(&point) {
        format!("0.{}{digits}", "0".repeat(-point as usize))
    } else {
        let tail = if count > 1 { format!(".{}", &digits[1..]) } else { String::new() };
        format!("{}{tail}e{}{}", &digits[..1], if point > 0 { "+" } else { "-" }, (point - 1).abs())
    };
    format!("{sign}{body}")
}

/// `Number.prototype.toFixed`: точное десятичное значение числа, половина округляется от нуля.
/// Форматирование Rust на точной половине уходит к чётному, поэтому округление ведётся
/// по точной десятичной записи числа.
pub fn to_fixed(value: f64, digits: usize) -> String {
    // 80 знаков хватает, чтобы запись величин журнала (не меньше 1e-9) была точной.
    let exact = format!("{:.80}", value.abs());
    let (whole, fraction) = exact.split_once('.').unwrap_or((&exact, ""));
    let mut scaled: u128 = format!("{whole}{}", &fraction[..digits]).parse().unwrap_or(0);
    if fraction.as_bytes()[digits] >= b'5' {
        scaled += 1;
    }
    let text = format!("{scaled:0>width$}", width = digits + 1);
    let (whole, fraction) = text.split_at(text.len() - digits);
    let sign = if value < 0.0 && scaled != 0 { "-" } else { "" };
    if digits == 0 { format!("{sign}{whole}") } else { format!("{sign}{whole}.{fraction}") }
}

/// `Number(строка)`: пустая строка — ноль, допустимы `0x`, `0o`, `0b` и
/// `Infinity` со знаком; всё прочее, что не десятичная запись, — NaN.
pub fn js_to_number(text: &str) -> f64 {
    let text = js_trim(text);
    if text.is_empty() {
        return 0.0;
    }
    for (prefix, radix) in [("0x", 16), ("0X", 16), ("0o", 8), ("0O", 8), ("0b", 2), ("0B", 2)] {
        if let Some(digits) = text.strip_prefix(prefix) {
            let valid = !digits.is_empty() && digits.chars().all(|symbol| symbol.is_digit(radix));
            return if valid { digits.chars().fold(0.0, |sum, symbol| sum * f64::from(radix) + f64::from(symbol.to_digit(radix).unwrap_or(0))) } else { f64::NAN };
        }
    }
    let unsigned = text.strip_prefix(['+', '-']).unwrap_or(text);
    if unsigned == "Infinity" {
        return if text.starts_with('-') { f64::NEG_INFINITY } else { f64::INFINITY };
    }
    // Десятичная запись: цифры, необязательная точка, необязательный порядок.
    let (mantissa, exponent) = match unsigned.split_once(['e', 'E']) {
        Some((mantissa, exponent)) => (mantissa, Some(exponent.strip_prefix(['+', '-']).unwrap_or(exponent))),
        None => (unsigned, None),
    };
    let digits = |part: &str| part.bytes().all(|byte| byte.is_ascii_digit());
    let (whole, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let shaped = digits(whole) && digits(fraction) && !(whole.is_empty() && fraction.is_empty()) && exponent.is_none_or(|exponent| !exponent.is_empty() && digits(exponent));
    if shaped { text.parse().unwrap_or(f64::NAN) } else { f64::NAN }
}

/// Число значением JSON: целое пишется целым, как в JSON из JavaScript.
pub fn json_number(value: f64) -> serde_json::Value {
    if value.fract() == 0.0 && value.abs() < 9e15 { serde_json::Value::from(value as i64) } else { serde_json::Value::from(value) }
}

/// `Math.round`: половина округляется к плюс бесконечности.
pub fn js_round(value: f64) -> f64 {
    (value + 0.5).floor()
}

pub fn format_money(micro_usd: f64) -> String {
    let usd = micro_usd / 1_000_000.0;
    format!("${}", to_fixed(usd, if usd.abs() >= 1.0 { 2 } else { 4 }))
}

/// Доллары журнала в подписи: `formatMoney(Math.round(usd * 1_000_000))`.
pub fn format_usd(usd: f64) -> String {
    format_money(js_round(usd * 1_000_000.0))
}

pub fn format_tokens(value: f64) -> String {
    for (factor, suffix) in [(1_000_000.0, "M"), (1_000.0, "k")] {
        if value >= factor {
            let scaled = value / factor;
            return format!("{}{suffix}", if scaled.fract() == 0.0 { js_number(scaled) } else { to_fixed(scaled, 1) });
        }
    }
    js_number(value)
}

pub fn format_duration(ms: f64) -> String {
    for (factor, suffix) in [(86_400_000.0, "d"), (3_600_000.0, "h"), (60_000.0, "m"), (1_000.0, "s")] {
        if ms >= factor && ms % factor == 0.0 {
            return format!("{}{suffix}", js_number(ms / factor));
        }
    }
    format!("{}s", js_number(js_round(ms / 1000.0)))
}

const BYTE_UNITS: [&str; 4] = ["Б", "КБ", "МБ", "ГБ"];

pub fn format_bytes(bytes: f64) -> String {
    let (mut value, mut unit) = (bytes, 0);
    while value >= 1024.0 && unit < BYTE_UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    let rounded = if unit == 0 { value } else { js_round(value * 10.0) / 10.0 };
    format!("{} {}", if rounded.fract() == 0.0 { js_number(rounded) } else { to_fixed(rounded, 1) }, BYTE_UNITS[unit])
}

/// Величина из документа: строка с суффиксом или голое число.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Amount<'a> {
    Text(&'a str),
    Number(f64),
}

impl<'a> Amount<'a> {
    /// Строка или число JSON; значение другого вида величиной не является.
    pub fn of(value: &'a serde_json::Value) -> Option<Self> {
        match value {
            serde_json::Value::String(text) => Some(Self::Text(text)),
            serde_json::Value::Number(number) => number.as_f64().map(Self::Number),
            _ => None,
        }
    }

    fn shown(&self) -> String {
        match self {
            Self::Text(text) => text.to_string(),
            Self::Number(number) => js_number(*number),
        }
    }
}

/// Пробелы так, как их срезает `String.prototype.trim`.
pub fn js_trim(text: &str) -> &str {
    text.trim_matches(|symbol: char| symbol.is_whitespace() || symbol == '\u{feff}')
}

fn fail(message: String, hint: &str, at: Option<&str>, source: Option<&str>) -> Fault {
    let hint = match source {
        Some(source) => format!("{hint}. Значение получено из {source}"),
        None => hint.to_string(),
    };
    Fault::new(message).hint(hint).at(at)
}

/// Разбор по образцу `^(\d+(?:\.\d+)?)([a-zA-Z]*)$`: число и буквенный суффикс.
fn number_and_suffix(text: &str) -> Option<(f64, &str)> {
    let digits = text.bytes().take_while(u8::is_ascii_digit).count();
    let mut end = digits;
    if digits > 0 && text.as_bytes().get(digits) == Some(&b'.') {
        let fraction = text[digits + 1..].bytes().take_while(u8::is_ascii_digit).count();
        if fraction > 0 {
            end = digits + 1 + fraction;
        }
    }
    let suffix = &text[end..];
    (digits > 0 && suffix.bytes().all(|byte| byte.is_ascii_alphabetic())).then(|| (text[..end].parse().unwrap_or(f64::NAN), suffix))
}

pub fn parse_tokens(input: Amount, at: Option<&str>) -> Result<f64, Fault> {
    let text = match input {
        Amount::Number(number) if !number.is_finite() || number < 0.0 => {
            return Err(fail(format!("Величина в токенах должна быть неотрицательным числом, получено {}", input.shown()), "Например: 500k, 1.5M, 200000", at, None));
        }
        Amount::Number(number) => return Ok(js_round(number)),
        Amount::Text(text) => text,
    };
    let Some((amount, suffix)) = number_and_suffix(js_trim(text)) else {
        return Err(fail(
            format!("Не удалось разобрать величину в токенах: {text}"),
            "Ожидается число с необязательным суффиксом k или M, например 500k или 1.5M",
            at,
            None,
        ));
    };
    match suffix {
        "" => Ok(js_round(amount)),
        "k" => Ok(js_round(amount * 1_000.0)),
        "M" => Ok(js_round(amount * 1_000_000.0)),
        _ => {
            let hint = if matches!(suffix.to_lowercase().as_str(), "k" | "m") {
                "Регистр различается: k — тысячи, M — миллионы. Строчная m означает минуты и в токенах недопустима."
            } else {
                "Допустимые суффиксы: k (тысячи), M (миллионы)"
            };
            Err(fail(format!("Неизвестный суффикс величины в токенах: {suffix}"), hint, at, None))
        }
    }
}

/// Длительность в миллисекундах. Голое число — секунды.
pub fn parse_duration(input: Amount, at: Option<&str>) -> Result<f64, Fault> {
    let text = match input {
        Amount::Number(number) if !number.is_finite() || number < 0.0 => {
            return Err(fail(format!("Длительность должна быть неотрицательным числом, получено {}", input.shown()), "Например: 30s, 5m, 2h, 30d", at, None));
        }
        Amount::Number(number) => return Ok(js_round(number * 1_000.0)),
        Amount::Text(text) => text,
    };
    let Some((amount, suffix)) = number_and_suffix(js_trim(text)) else {
        return Err(fail(format!("Не удалось разобрать длительность: {text}"), "Ожидается число с суффиксом s, m, h или d, например 30m", at, None));
    };
    let multiplier = match suffix {
        "" | "s" => 1_000.0,
        "m" => 60_000.0,
        "h" => 3_600_000.0,
        "d" => 86_400_000.0,
        _ => {
            let hint = if suffix == "M" { "Регистр различается: m — минуты, M — миллионы и применимо только к токенам." } else { "Допустимые суффиксы: s, m, h, d" };
            return Err(fail(format!("Неизвестный суффикс длительности: {suffix}"), hint, at, None));
        }
    };
    Ok(js_round(amount * multiplier))
}

/// Деньги в микродолларах.
pub fn parse_money(input: Amount, at: Option<&str>) -> Result<f64, Fault> {
    let text = match input {
        Amount::Number(number) if !number.is_finite() || number < 0.0 => {
            return Err(fail(format!("Денежная величина должна быть неотрицательным числом, получено {}", input.shown()), "Например: 12, 12.5, \"$12.50\"", at, None));
        }
        Amount::Number(number) => return Ok(js_round(number * 1_000_000.0)),
        Amount::Text(text) => text,
    };
    let trimmed = js_trim(text);
    let body = js_trim(trimmed.strip_prefix('$').unwrap_or(trimmed));
    match number_and_suffix(body) {
        Some((amount, "")) => Ok(js_round(amount * 1_000_000.0)),
        _ => Err(fail(
            format!("Не удалось разобрать денежную величину: {text}"),
            "Ожидается число долларов с необязательным знаком $, например 12.50 или \"$12.50\". Иная валюта не поддерживается.",
            at,
            None,
        )),
    }
}

fn all_digits(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit())
}

/// Целый положительный счётчик.
pub fn parse_count(input: Amount, at: Option<&str>, source: Option<&str>) -> Result<f64, Fault> {
    let text = match input {
        Amount::Number(number) if number.fract() != 0.0 || !number.is_finite() || number <= 0.0 => {
            return Err(fail(format!("Счётчик должен быть целым положительным числом, получено {}", input.shown()), "Например: 1, 4, 20", at, source));
        }
        Amount::Number(number) => return Ok(number),
        Amount::Text(text) => text,
    };
    let trimmed = js_trim(text);
    if !all_digits(trimmed) {
        let with_suffix = number_and_suffix(trimmed).is_some_and(|(_, suffix)| !suffix.is_empty());
        let hint = if with_suffix { "Счётчик не принимает суффиксов величин, например k или M" } else { "Ожидается целое положительное число, например 1, 4 или 20" };
        return Err(fail(format!("Не удалось разобрать счётчик: {text}"), hint, at, source));
    }
    let value: f64 = trimmed.parse().unwrap_or(f64::NAN);
    if value <= 0.0 {
        return Err(fail(format!("Счётчик должен быть положительным числом, получено {text}"), "Например: 1, 4, 20", at, source));
    }
    Ok(value)
}

pub fn parse_percent(input: Amount, at: Option<&str>, source: Option<&str>) -> Result<f64, Fault> {
    let out_of_range = |shown: String| fail(format!("Процент должен быть числом от 0 до 100, получено {shown}"), "Например: 0, 50, 87.5", at, source);
    let text = match input {
        Amount::Number(number) if !number.is_finite() || !(0.0..=100.0).contains(&number) => return Err(out_of_range(input.shown())),
        Amount::Number(number) => return Ok(number),
        Amount::Text(text) => text,
    };
    match number_and_suffix(js_trim(text)) {
        Some((value, "")) if (0.0..=100.0).contains(&value) => Ok(value),
        Some((_, "")) => Err(out_of_range(text.to_string())),
        _ => Err(fail(format!("Не удалось разобрать процент: {text}"), "Ожидается число от 0 до 100, например 50 или 87.5", at, source)),
    }
}

pub fn parse_exit_code(input: Amount, at: Option<&str>, source: Option<&str>) -> Result<f64, Fault> {
    let text = match input {
        Amount::Number(number) if number.fract() != 0.0 || !number.is_finite() => {
            return Err(fail(format!("Код возврата должен быть целым числом, получено {}", input.shown()), "Например: 0, 1, -1", at, source));
        }
        Amount::Number(number) => return Ok(number),
        Amount::Text(text) => text,
    };
    let trimmed = js_trim(text);
    if !all_digits(trimmed.strip_prefix('-').unwrap_or(trimmed)) {
        return Err(fail(format!("Не удалось разобрать код возврата: {text}"), "Ожидается целое число, например 0, 1 или -1", at, source));
    }
    Ok(trimmed.parse().unwrap_or(f64::NAN))
}

/// Строки столбцами: ширина столбца — длина самой длинной ячейки, последняя ячейка не добивается.
pub fn format_columns(rows: &[Vec<String>]) -> Vec<String> {
    // Длина как у строк JavaScript: в единицах UTF-16.
    let width = |cell: &str| cell.encode_utf16().count();
    let mut widths: Vec<usize> = Vec::new();
    for row in rows {
        for (index, cell) in row.iter().enumerate() {
            if widths.len() <= index {
                widths.push(0);
            }
            widths[index] = widths[index].max(width(cell));
        }
    }
    rows.iter()
        .map(|row| {
            let cells: Vec<String> = row
                .iter()
                .enumerate()
                .map(|(index, cell)| if index + 1 == row.len() { cell.clone() } else { format!("{cell}{}", " ".repeat(widths[index] - width(cell))) })
                .collect();
            cells.join("  ").trim_end().to_string()
        })
        .collect()
}

/// Число документа. В JSON целое пишется без дробной части, как в JavaScript.
#[derive(Debug, Clone, Copy, PartialEq, PartialOrd, Default)]
pub struct Num(pub f64);

impl serde::Serialize for Num {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        json_number(self.0).serialize(serializer)
    }
}

impl<'de> serde::Deserialize<'de> for Num {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        f64::deserialize(deserializer).map(Num)
    }
}

impl From<f64> for Num {
    fn from(value: f64) -> Self {
        Num(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_are_printed_as_javascript_prints_them() {
        assert_eq!(format_tokens(999.0), "999");
        assert_eq!(format_tokens(1000.0), "1k");
        // 1.25 — точная половина: JavaScript округляет вверх.
        assert_eq!(format_tokens(1250.0), "1.3k");
        // 1.15 в двоичном виде чуть меньше половины.
        assert_eq!(format_tokens(1150.0), "1.1k");
        // 26.95 чуть меньше половины, хотя умножение на 20 даёт ровно 539.
        assert_eq!(format_tokens(26_950.0), "26.9k");
        assert_eq!(to_fixed(0.0, 2), "0.00");
        assert_eq!(to_fixed(-1.005, 2), "-1.00");
        assert_eq!(to_fixed(999.95, 1), "1000.0");
        assert_eq!(format_tokens(2_500_000.0), "2.5M");
        assert_eq!(format_money(1_234_567.0), "$1.23");
        assert_eq!(format_money(12_345.0), "$0.0123");
        assert_eq!(format_usd(0.5), "$0.5000");
        assert_eq!(format_duration(120_000.0), "2m");
        assert_eq!(format_duration(61_500.0), "62s");
        assert_eq!(format_duration(0.0), "0s");
    }

    #[test]
    fn columns_are_aligned_and_trailing_space_is_dropped() {
        let rows = vec![vec!["  а".to_string(), "успех".to_string(), String::new()], vec!["  длинная".to_string(), "отказ".to_string(), "причина".to_string()]];
        assert_eq!(format_columns(&rows), vec!["  а        успех", "  длинная  отказ  причина"]);
    }
}

#[cfg(test)]
mod js_number_tests {
    use super::js_number;

    #[test]
    fn a_tie_goes_to_the_even_digit() {
        assert_eq!(js_number(1_798_820_551_294.0 + 0.406_25), "1798820551294.4062");
        assert_eq!(js_number(5e-324), "5e-324");
        assert_eq!(js_number(0.1), "0.1");
        assert_eq!(js_number(100.0), "100");
    }
}
