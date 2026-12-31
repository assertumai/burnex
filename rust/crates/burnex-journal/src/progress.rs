//! Строка ленты хода прогона для одного события журнала. Перенос
//! `commands/progress.ts`: событие плюс снимок расхода даёт ноль или одну
//! строку обычного текста, без управляющих последовательностей.

use std::collections::HashMap;

use burnex_base::units::{format_duration, format_money, format_tokens, js_number, js_round};
use serde_json::Value;

/// Накопленный расход прогона на момент события.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct UsageSnapshot {
    pub tokens: f64,
    pub cost_micro_usd: Option<f64>,
    /// Источник суммы: `reported`, `catalog` или `mixed`.
    pub cost_source: Option<String>,
    pub elapsed_ms: f64,
    pub cost_unreported_attempts: f64,
}

/// Наибольшая длина чужого текста в строке, в единицах UTF-16.
const DETAIL_LIMIT: usize = 200;

const ESC: char = '\u{1b}';

fn js_space(symbol: char) -> bool {
    matches!(symbol, '\t' | '\n' | '\u{b}' | '\u{c}' | '\r' | ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'..='\u{200a}' | '\u{2028}' | '\u{2029}' | '\u{202f}' | '\u{205f}' | '\u{3000}' | '\u{feff}')
}

/// Убрать последовательности, начинающиеся с ESC: `length` отвечает, сколько знаков
/// занимает последовательность с этого места, если она здесь есть.
fn strip(text: &[char], length: impl Fn(&[char]) -> Option<usize>) -> Vec<char> {
    let mut kept = Vec::with_capacity(text.len());
    let mut at = 0;
    while at < text.len() {
        match (text[at] == ESC).then(|| length(&text[at..])).flatten() {
            Some(skip) => at += skip,
            None => {
                kept.push(text[at]);
                at += 1;
            }
        }
    }
    kept
}

/// Чужой текст в одну строку: без управляющих последовательностей и переводов строк, с обрезкой.
pub fn inline(text: &str) -> String {
    let symbols: Vec<char> = text.chars().collect();
    // OSC: ESC ] … до BEL либо ESC \.
    let symbols = strip(&symbols, |rest| {
        if rest.get(1) != Some(&']') {
            return None;
        }
        (2..rest.len()).find_map(|at| match rest[at] {
            '\u{7}' => Some(at + 1),
            ESC if rest.get(at + 1) == Some(&'\\') => Some(at + 2),
            _ => None,
        })
    });
    // CSI: ESC [ параметры, промежуточные байты, завершающий байт.
    let symbols = strip(&symbols, |rest| {
        if rest.get(1) != Some(&'[') {
            return None;
        }
        let mut at = 2;
        while rest.get(at).is_some_and(|symbol| symbol.is_ascii_digit() || matches!(symbol, ';' | ':' | '?')) {
            at += 1;
        }
        while rest.get(at).is_some_and(|symbol| (' '..='/').contains(symbol)) {
            at += 1;
        }
        rest.get(at).is_some_and(|symbol| ('@'..='~').contains(symbol)).then_some(at + 1)
    });
    // Короткая последовательность: ESC и один знак.
    let symbols = strip(&symbols, |rest| rest.get(1).is_some_and(|symbol| ('@'..='_').contains(symbol)).then_some(2));
    let mut flattened = String::new();
    let mut gap = false;
    for symbol in symbols {
        if symbol.is_control() || js_space(symbol) {
            gap = true;
            continue;
        }
        if gap && !flattened.is_empty() {
            flattened.push(' ');
        }
        gap = false;
        flattened.push(symbol);
    }
    let units: Vec<u16> = flattened.encode_utf16().collect();
    if units.len() <= DETAIL_LIMIT { flattened } else { format!("{}…", String::from_utf16_lossy(&units[..DETAIL_LIMIT])) }
}

/// Время от старта прогона: `+ч:мм:сс`.
pub fn format_elapsed(ms: f64) -> String {
    let total = js_round(ms / 1000.0).max(0.0) as u64;
    format!("+{}:{:02}:{:02}", total / 3600, total % 3600 / 60, total % 60)
}

fn text<'a>(event: &'a Value, key: &str) -> &'a str {
    event[key].as_str().unwrap_or_default()
}

fn number(event: &Value, key: &str) -> f64 {
    event[key].as_f64().unwrap_or_default()
}

fn shown(event: &Value, key: &str) -> String {
    js_number(number(event, key))
}

/// Хвост строки с деталью события: пусто, если детали нет или она пуста после очистки.
fn detail(event: &Value, key: &str) -> String {
    match event[key].as_str().map(inline) {
        Some(text) if !text.is_empty() => format!(" — {text}"),
        _ => String::new(),
    }
}

fn step_address(event: &Value) -> String {
    format!("{}/{}", text(event, "job"), text(event, "step"))
}

/// Адрес события бюджета: шаг, иначе работа, иначе прогон.
fn budget_address(event: &Value) -> String {
    match (event["job"].as_str(), event["step"].as_str()) {
        (Some(job), Some(step)) => format!("{job}/{step}"),
        (Some(job), None) => job.to_string(),
        _ => "прогон".to_string(),
    }
}

/// Величины бюджетного события в единицах его измерения.
fn budget_amounts(event: &Value) -> String {
    let (used, limit) = (number(event, "used"), number(event, "limit"));
    match event["dimension"].as_str() {
        Some("tokens") => format!("передано {} трафика при потолке {}", format_tokens(used), format_tokens(limit)),
        Some("cost") => format!("потрачено {} при потолке {}", format_money(used), format_money(limit)),
        Some("wallclock") => format!("прошло {} при потолке {}", format_duration(used), format_duration(limit)),
        Some("rate_limit") => format!("окно лимитов израсходовано на {}% при потолке {}%", js_number(used), js_number(limit)),
        _ => format!("{}/{}", js_number(used), js_number(limit)),
    }
}

/// Накопленный расход рядом со строкой исхода шага; прочерк на месте несообщённой цены.
fn budget_suffix(usage: &UsageSnapshot) -> String {
    let cost = match usage.cost_micro_usd {
        None => "—".to_string(),
        Some(cost) => format!("{}{}", if matches!(usage.cost_source.as_deref(), Some("catalog" | "mixed")) { "≈" } else { "" }, format_money(cost)),
    };
    let unreported = if usage.cost_micro_usd.is_some() && usage.cost_unreported_attempts > 0.0 { format!(" ({} без цены)", js_number(usage.cost_unreported_attempts)) } else { String::new() };
    format!("{} токенов, {cost}{unreported}, {}", format_tokens(usage.tokens), format_duration(usage.elapsed_ms))
}

/// Строка ленты для события — или `None`, если вид события не печатается.
/// `elapsed_ms` — время от `run.started` до события; `loop_limits` — предел проходов цикла по его имени.
pub fn render_line(event: &Value, usage: &UsageSnapshot, elapsed_ms: f64, loop_limits: &HashMap<String, f64>) -> Option<String> {
    let (address, line) = match text(event, "kind") {
        "run.started" => ("прогон".to_string(), format!("начат — {}", inline(text(event, "pipeline")))),
        "engine.pinned" => ("движок".to_string(), format!("снят снимок — {} → {}", inline(text(event, "root")), inline(text(event, "path")))),
        "run.finished" => ("прогон".to_string(), format!("{} (код {})", text(event, "status"), shown(event, "exit_code"))),
        "job.started" => (text(event, "job").to_string(), "работа начата".to_string()),
        "job.finished" => (text(event, "job").to_string(), format!("работа {}{}", text(event, "status"), detail(event, "reason"))),
        "job.errored" => (text(event, "job").to_string(), format!("работа прервана ошибкой{}", detail(event, "detail"))),
        "step.started" => (step_address(event), format!("шаг начат (попытка {})", shown(event, "attempt"))),
        "step.finished" => (step_address(event), format!("шаг {} (попытка {}){} — {}", text(event, "status"), shown(event, "attempt"), detail(event, "reason"), budget_suffix(usage))),
        "step.stalled" => (step_address(event), format!("тишина {}с", js_number(js_round(number(event, "silent_ms") / 1000.0)))),
        "step.action" => (step_address(event), format!("внешнее действие {} записано, не совершено", shown(event, "n"))),
        "job.attempt.started" => (text(event, "job").to_string(), format!("попытка работы {} начата", shown(event, "attempt"))),
        "job.attempt.finished" => (text(event, "job").to_string(), format!("попытка работы {} {}{}", shown(event, "attempt"), text(event, "status"), detail(event, "reason"))),
        "iteration.started" => (text(event, "job").to_string(), format!("итерация {} начата", shown(event, "iteration"))),
        "iteration.finished" => {
            (text(event, "job").to_string(), format!("итерация {} {}{}", shown(event, "iteration"), if event["passed"] == true { "пройдена" } else { "не пройдена" }, detail(event, "reason")))
        }
        "loop.pass.started" => {
            let limit = loop_limits.get(text(event, "loop")).map(|limit| format!(" из {}", js_number(*limit))).unwrap_or_default();
            (text(event, "loop").to_string(), format!("проход {}{limit} начат", shown(event, "iteration")))
        }
        "loop.pass.finished" => (text(event, "loop").to_string(), format!("проход {}: {}", shown(event, "iteration"), if event["continue"] == true { "продолжение" } else { "выход" })),
        "loop.finished" => (text(event, "loop").to_string(), format!("цикл {} → {} (проходов: {}){}", text(event, "verdict"), text(event, "status"), shown(event, "iterations"), detail(event, "reason"))),
        "expect.failed" => (step_address(event), format!("предикат {} не прошёл (попытка {}){}", inline(text(event, "predicate")), shown(event, "attempt"), detail(event, "detail"))),
        "budget.warning" => (budget_address(event), format!("бюджет: предупреждение — {}: {}", inline(text(event, "scope")), budget_amounts(event))),
        "budget.exceeded" => (budget_address(event), format!("бюджет исчерпан — {}: {}", inline(text(event, "scope")), budget_amounts(event))),
        "budget.waiting" => (budget_address(event), format!("бюджет: сон до сброса окна ({})", format_duration(number(event, "wait_ms")))),
        "budget.resumed" => (budget_address(event), format!("бюджет: пробуждение ({})", format_duration(number(event, "actual_ms")))),
        "budget.cost_unpriced" => (
            step_address(event),
            format!(
                "предупреждение: у {} бэкенда {}, модель {}, не будет цены ни от бэкенда, ни из каталога — budget.cost этот вызов не проверяет",
                if event["judge"] == true { "судьи шага" } else { "вызова" },
                inline(text(event, "backend")),
                event["model"].as_str().map_or_else(|| "по умолчанию CLI".to_string(), inline),
            ),
        ),
        "backend.refused" => (step_address(event), format!("бэкенд отказал ({}){}", text(event, "class"), detail(event, "message"))),
        "permission.denied" => (step_address(event), format!("отказ в разрешении: {}{}", inline(text(event, "tool")), detail(event, "detail"))),
        _ => return None,
    };
    Some(format!("{}  {address}: {line}", format_elapsed(elapsed_ms)))
}
