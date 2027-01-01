//! Выдержка о непройденной проверке предыдущей итерации `until`, уложенная в предел размера.
//! Перенос `run/iterationNote.ts`: каркас записи не усекается, вывод предикатов режется с начала.

use serde_json::Value;

use crate::context::estimate_tokens;

const HEADER: &str = "# Проверка предыдущей итерации не прошла";
const CLOSING: &str = "Это та же работа, следующий заход. Почини причину.";
/// Доля меньше этой показывает только пометку об усечении и обрывок в пару слов.
const MIN_DETAIL_TOKENS: f64 = 4.0;

/// Что усечение убрало из выдержки.
pub(crate) struct Truncation {
    pub original_tokens: f64,
    pub final_tokens: f64,
}

struct Item {
    prefix: String,
    detail: String,
}

fn render(items: &[(&str, &str)], omitted: usize) -> String {
    let mut lines: Vec<String> = items.iter().map(|(prefix, detail)| format!("{prefix}{detail}")).collect();
    if omitted > 0 {
        lines.push(format!("- […ещё непрошедших предикатов: {omitted}…]"));
    }
    [vec![HEADER.to_string(), String::new()], lines, vec![String::new(), CLOSING.to_string()]].concat().join("\n")
}

fn count_lines(text: &str) -> usize {
    text.split('\n').count()
}

/// Наибольший хвост строки, укладывающийся в предел: конец важнее начала.
fn suffix_within(text: &str, budget: f64) -> String {
    // Знаки считаются единицами UTF-16, как у движка.
    let units: Vec<u16> = text.encode_utf16().collect();
    let (mut ascii, mut other, mut start) = (0.0, 0.0, units.len());
    for index in (0..units.len()).rev() {
        let is_ascii = units[index] < 128;
        let (next_ascii, next_other) = (ascii + f64::from(u8::from(is_ascii)), other + f64::from(u8::from(!is_ascii)));
        if (next_ascii / 4.0 + next_other / 2.0).ceil() > budget {
            break;
        }
        (ascii, other, start) = (next_ascii, next_other, index);
    }
    String::from_utf16_lossy(&units[start..])
}

fn marker(dropped: usize, cut_line: bool) -> String {
    if cut_line { format!("[…отброшено строк: {dropped}, начало строки обрезано…]") } else { format!("[…отброшено строк: {dropped}…]") }
}

/// Место, которое пометка заберёт у доли предиката, по худшему случаю.
fn marker_tokens(detail: &str) -> f64 {
    estimate_tokens(&format!("{}\n", marker(count_lines(detail), true)))
}

/// Уложить вывод одного предиката в его долю: строки отбрасываются с начала.
fn truncate_detail(detail: &str, budget: f64) -> String {
    let lines: Vec<&str> = detail.split('\n').collect();
    let content_budget = (budget - marker_tokens(detail)).max(0.0);
    let mut kept: Vec<String> = Vec::new();
    let mut used = 0.0;
    let mut dropped = lines.len();
    for (index, line) in lines.iter().enumerate().rev() {
        let tokens = if kept.is_empty() { estimate_tokens(line) } else { estimate_tokens(&format!("{line}\n")) };
        if used + tokens > content_budget {
            break;
        }
        kept.insert(0, (*line).to_string());
        used += tokens;
        dropped = index;
    }
    let mut cut_line = false;
    if kept.is_empty() {
        // Даже последняя строка одна не влезает: усекается сама, с сохранением своего конца.
        kept = vec![suffix_within(lines[lines.len() - 1], content_budget)];
        dropped = lines.len() - 1;
        cut_line = true;
    }
    format!("{}\n{}", marker(dropped, cut_line), kept.join("\n"))
}

/// Поделить бюджет: кому нужно меньше доли, получает свою потребность, излишек уходит остальным.
fn fair_shares(needs: &[f64], budget: f64) -> Vec<f64> {
    let mut shares = vec![0.0; needs.len()];
    let mut order: Vec<usize> = (0..needs.len()).collect();
    order.sort_by(|left, right| needs[*left].total_cmp(&needs[*right]));
    let (mut remaining, mut count) = (budget, needs.len() as f64);
    for index in order {
        let give = needs[index].min((remaining / count).floor());
        shares[index] = give;
        remaining -= give;
        count -= 1.0;
    }
    shares
}

/// Показать столько предикатов, скольким достаётся читаемая доля; остальные свернуть в одну строку.
fn layout(items: &[Item], limit: f64) -> Option<String> {
    for shown in (1..=items.len()).rev() {
        let kept = &items[..shown];
        let omitted = items.len() - shown;
        let skeleton = estimate_tokens(&render(&kept.iter().map(|item| (item.prefix.as_str(), "")).collect::<Vec<_>>(), omitted));
        if skeleton >= limit {
            continue;
        }
        let needs: Vec<f64> = kept.iter().map(|item| estimate_tokens(&item.detail)).collect();
        let shares = fair_shares(&needs, limit - skeleton);
        let readable = kept.iter().enumerate().all(|(index, item)| needs[index] <= shares[index] || shares[index] >= marker_tokens(&item.detail) + MIN_DETAIL_TOKENS);
        if !readable {
            continue;
        }
        let details: Vec<String> = kept.iter().enumerate().map(|(index, item)| if needs[index] <= shares[index] { item.detail.clone() } else { truncate_detail(&item.detail, shares[index]) }).collect();
        return Some(render(&kept.iter().zip(&details).map(|(item, detail)| (item.prefix.as_str(), detail.as_str())).collect::<Vec<_>>(), omitted));
    }
    None
}

/// Выдержка о непрошедших жёстких проверках прошлой итерации; `None` — таких не было.
pub(crate) fn iteration_note(previous: &[Value], limit: f64) -> Option<(String, Option<Truncation>)> {
    let items: Vec<Item> = previous
        .iter()
        .filter(|result| result["passed"] == false && result["hard"] == true)
        .map(|result| Item { prefix: format!("- `{}`: ", result["predicate"].as_str().unwrap_or_default()), detail: result["detail"].as_str().unwrap_or("не пройдена").to_string() })
        .collect();
    if items.is_empty() {
        return None;
    }
    let full = render(&items.iter().map(|item| (item.prefix.as_str(), item.detail.as_str())).collect::<Vec<_>>(), 0);
    let original_tokens = estimate_tokens(&full);
    if original_tokens <= limit {
        return Some((full, None));
    }
    let mut text = layout(&items, limit).unwrap_or_else(|| render(&[], items.len()));
    // Последний рубеж: в предел не влезает даже каркас — текст режется по хвосту.
    if estimate_tokens(&text) > limit {
        text = suffix_within(&text, limit);
    }
    let final_tokens = estimate_tokens(&text);
    Some((text, Some(Truncation { original_tokens, final_tokens })))
}

/// Запись о прерывании для продолжаемого диалога: шаг не забраковали, его оборвала отмена.
pub(crate) const INTERRUPTED: &str = "# Прошлая попытка прервана

Диалог этого шага продолжается: предыдущая попытка была прервана сигналом отмены, а не отказом проверки — работу не забраковали.

Вызов инструмента мог оборваться на середине. Сверьте состояние рабочего дерева, прежде чем продолжать: файл мог быть записан наполовину, либо результат вызова не дошёл до этого диалога.

Протокол попыток прошлого прогона сюда не переносится.";

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_short_note_is_kept_whole_and_a_long_one_keeps_its_tail() {
        let failed = [json!({ "predicate": "cmd", "passed": false, "hard": true, "detail": "упало" }), json!({ "predicate": "x", "passed": true, "hard": true })];
        let (text, truncation) = iteration_note(&failed, 2000.0).unwrap();
        assert_eq!(text, "# Проверка предыдущей итерации не прошла\n\n- `cmd`: упало\n\nЭто та же работа, следующий заход. Почини причину.");
        assert!(truncation.is_none());
        let long: String = (0..400).map(|line| format!("строка {line}\n")).collect();
        let failed = [json!({ "predicate": "cmd", "passed": false, "hard": true, "detail": long.trim_end() })];
        let (text, truncation) = iteration_note(&failed, 200.0).unwrap();
        assert!(estimate_tokens(&text) <= 200.0);
        assert!(text.contains("строка 399") && text.contains("[…отброшено строк:"));
        assert!(truncation.is_some_and(|cut| cut.original_tokens > 200.0 && cut.final_tokens <= 200.0));
        assert!(iteration_note(&[json!({ "predicate": "x", "passed": true, "hard": true })], 10.0).is_none());
    }
}
