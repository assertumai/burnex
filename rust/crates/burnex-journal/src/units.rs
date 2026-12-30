//! Величины в выводе команд: те же правила, что в `src/kernel/units.ts`, знак в знак.

/// Число так, как его печатает JavaScript: целое без дробной части.
pub fn js_number(value: f64) -> String {
    if value.fract() == 0.0 && value.abs() < 1e21 { format!("{value:.0}") } else { value.to_string() }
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
