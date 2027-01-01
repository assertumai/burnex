//! Печать строки YAML так, как это делает библиотека `yaml` с настройками по
//! умолчанию (`stringify(value)`, ширина строки 80): шапку единицы знания пишут
//! оба движка, и текст файла обязан совпадать. Перенесены `stringifyString` и
//! `foldFlowLines` для значения отображения и элемента списка — ключей,
//! потоковых коллекций и комментариев шапка не содержит.

use std::collections::HashSet;
use std::sync::LazyLock;

use regress::Regex;
use serde_json::Value;

use crate::text::{group, regex, replace_all, utf16_len};

const LINE_WIDTH: isize = 80;
const MIN_CONTENT_WIDTH: isize = 20;

/// Где стоит строка: отступ продолжения и длина уже напечатанного начала строки.
pub(crate) struct Place<'a> {
    pub indent: &'a str,
    /// `ключ: ` перед значением; у элемента списка не задано.
    pub indent_at_start: Option<usize>,
}

#[derive(Clone, Copy, PartialEq)]
enum Fold {
    Flow,
    Block,
    Quoted,
}

static NOT_PLAIN: LazyLock<Regex> = LazyLock::new(|| regex(r#"^[\n\t ,[\]{}#&*!|>'"%@`]|^[?-]$|^[?-][ \t]|[\n:][ \t]|[ \t]\n|[\n\t ]#|[\n\t :]$"#, ""));
static CONTROL: LazyLock<Regex> = LazyLock::new(|| regex(r"[\x00-\x08\x0b-\x1f\x7f-\x9f]", ""));
/// Прочитался бы текст без кавычек как не-строка: null, логическое, число.
static OTHER_TYPE: LazyLock<Regex> = LazyLock::new(|| {
    regex(
        r"^(?:~|[Nn]ull|NULL)?$|^(?:[Tt]rue|TRUE|[Ff]alse|FALSE)$|^0o[0-7]+$|^[-+]?[0-9]+$|^0x[0-9a-fA-F]+$|^(?:[-+]?\.(?:inf|Inf|INF)|\.nan|\.NaN|\.NAN)$|^[-+]?(?:\.[0-9]+|[0-9]+(?:\.[0-9]*)?)[eE][-+]?[0-9]+$|^[-+]?(?:\.[0-9]+|[0-9]+\.[0-9]*)$",
        "",
    )
});
static SPACE_AT_BREAK: LazyLock<Regex> = LazyLock::new(|| regex(r"[ \t]\n|\n[ \t]", ""));
static NEWLINES: LazyLock<Regex> = LazyLock::new(|| regex(r"\n+", ""));
static BLANK_TAIL: LazyLock<Regex> = LazyLock::new(|| regex(r"\n[\t ]+$", ""));
static DOCUMENT_MARKER: LazyLock<Regex> = LazyLock::new(|| regex(r"^(%|---|\.\.\.)", "m"));
static BLOCK_END_NEWLINES: LazyLock<Regex> = LazyLock::new(|| regex(r"(^|(?<!\n))\n+(?!\n|$)", ""));
static MORE_INDENTED: LazyLock<Regex> = LazyLock::new(|| regex(r"(?:^|\n)([\t ].*)(?:([\n\t ]*)\n(?![\n\t ]))?", ""));

/// Строка значением отображения или элементом списка.
pub(crate) fn string(value: &str, place: &Place) -> String {
    if CONTROL.find(value).is_some() {
        return double_quoted(value, place);
    }
    plain(value, place)
}

fn plain(value: &str, place: &Place) -> String {
    let multiline = value.contains('\n');
    if NOT_PLAIN.find(value).is_some() {
        return if multiline { block(value, place) } else { quoted(value, place) };
    }
    if multiline {
        return block(value, place);
    }
    if OTHER_TYPE.find(value).is_some() {
        return quoted(value, place);
    }
    fold(value, place.indent, Fold::Flow, place.indent_at_start, &mut false)
}

fn quoted(value: &str, place: &Place) -> String {
    if value.contains('"') && !value.contains('\'') { single_quoted(value, place) } else { double_quoted(value, place) }
}

fn own_indent<'a>(value: &str, place: &Place<'a>) -> &'a str {
    if place.indent.is_empty() && DOCUMENT_MARKER.find(value).is_some() { "  " } else { place.indent }
}

/// Строка в одинарных кавычках. Так пишется закрепление якоря: тип скаляра не
/// должен зависеть от того, какие символы выпали в дайджест.
pub(crate) fn single_quoted(value: &str, place: &Place) -> String {
    if SPACE_AT_BREAK.find(value).is_some() {
        return double_quoted(value, place);
    }
    let indent = own_indent(value, place);
    let doubled = value.replace('\'', "''");
    let body = replace_all(&NEWLINES, &doubled, |found| format!("{}\n{indent}", &doubled[found.range()]));
    fold(&format!("'{body}'"), indent, Fold::Flow, place.indent_at_start, &mut false)
}

fn double_quoted(value: &str, place: &Place) -> String {
    let json: Vec<char> = Value::String(value.to_string()).to_string().chars().collect();
    let json_length = json.iter().map(|symbol| symbol.len_utf16()).sum::<usize>();
    let indent = own_indent(value, place);
    let at = |index: usize| json.get(index).copied();
    let slice = |from: usize, to: usize| json[from.min(json.len())..to.min(json.len())].iter().collect::<String>();
    let mut out = String::new();
    let mut start = 0;
    let mut i = 0;
    while i < json.len() {
        let mut ch = json[i];
        if ch == ' ' && at(i + 1) == Some('\\') && at(i + 2) == Some('n') {
            // Пробел перед переводом строки экранируется, иначе его съест перенос.
            out.push_str(&slice(start, i));
            out.push_str("\\ ");
            i += 1;
            start = i;
            ch = '\\';
        }
        if ch == '\\' {
            match at(i + 1) {
                Some('u') => {
                    out.push_str(&slice(start, i));
                    let code = slice(i + 2, i + 6);
                    match code.as_str() {
                        "0000" => out.push_str("\\0"),
                        "0007" => out.push_str("\\a"),
                        "000b" => out.push_str("\\v"),
                        "001b" => out.push_str("\\e"),
                        "0085" => out.push_str("\\N"),
                        "00a0" => out.push_str("\\_"),
                        "2028" => out.push_str("\\L"),
                        "2029" => out.push_str("\\P"),
                        _ if code.starts_with("00") => out.push_str(&format!("\\x{}", &code[2..])),
                        _ => out.push_str(&slice(i, i + 6)),
                    }
                    i += 5;
                    start = i + 1;
                }
                Some('n') => {
                    if at(i + 2) == Some('"') || json_length < 40 {
                        i += 1;
                    } else {
                        // Первый перевод строки съест перенос.
                        out.push_str(&slice(start, i));
                        out.push_str("\n\n");
                        while at(i + 2) == Some('\\') && at(i + 3) == Some('n') && at(i + 4) != Some('"') {
                            out.push('\n');
                            i += 2;
                        }
                        out.push_str(indent);
                        if at(i + 2) == Some(' ') {
                            out.push('\\');
                        }
                        i += 1;
                        start = i + 1;
                    }
                }
                _ => i += 1,
            }
        }
        i += 1;
    }
    let text = if start == 0 { json.iter().collect() } else { out + &slice(start, json.len()) };
    fold(&text, indent, Fold::Quoted, place.indent_at_start, &mut false)
}

/// Есть ли строка длиннее предела.
fn line_length_over_limit(text: &str, indent_length: usize) -> bool {
    let units: Vec<u16> = text.encode_utf16().collect();
    let limit = LINE_WIDTH as usize - indent_length;
    if units.len() <= limit {
        return false;
    }
    let mut start = 0;
    for (index, unit) in units.iter().enumerate() {
        if *unit == b'\n' as u16 {
            if index - start > limit {
                return true;
            }
            start = index + 1;
            if units.len() - start <= limit {
                return false;
            }
        }
    }
    true
}

/// Блок `|` или `>`: текст с отступом; хвостовые пробелы решают знак после индикатора.
fn block(text: &str, place: &Place) -> String {
    // Блок не может кончаться строкой из одних пробелов.
    if BLANK_TAIL.find(text).is_some() {
        return quoted(text, place);
    }
    let indent = own_indent(text, place);
    let literal = !line_length_over_limit(text, indent.len());
    let chars: Vec<char> = text.chars().collect();
    let end_start = chars.len() - chars.iter().rev().take_while(|symbol| matches!(symbol, '\n' | '\t' | ' ')).count();
    let mut end: String = chars[end_start..].iter().collect();
    let chomp = match end.find('\n') {
        None => "-",
        Some(position) if end_start == 0 || position != end.len() - 1 => "+",
        Some(_) => "",
    };
    let mut value: String = chars[..end_start].iter().collect();
    if !end.is_empty() {
        if end.ends_with('\n') {
            end.pop();
        }
        end = replace_all(&BLOCK_END_NEWLINES, &end, |found| format!("{}{indent}", &end[found.range()]));
    }
    let body: Vec<char> = value.chars().collect();
    let (mut start_with_space, mut start_end, mut newline_at) = (false, 0, None::<usize>);
    while start_end < body.len() {
        match body[start_end] {
            ' ' => start_with_space = true,
            '\n' => newline_at = Some(start_end),
            _ => break,
        }
        start_end += 1;
    }
    let cut = newline_at.map_or(0, |position| position + 1);
    let mut start: String = body[..cut].iter().collect();
    if !start.is_empty() {
        value = body[cut..].iter().collect();
        start = replace_all(&NEWLINES, &start, |found| format!("{}{indent}", &start[found.range()]));
    }
    let indent_size = if indent.is_empty() { "1" } else { "2" };
    let header = format!("{}{chomp}", if start_with_space { indent_size } else { "" });
    if !literal {
        let doubled = replace_all(&NEWLINES, &value, |found| format!("\n{}", &value[found.range()]));
        let kept = replace_all(&MORE_INDENTED, &doubled, |found| format!("{}{}", group(&doubled, found, 1), group(&doubled, found, 2)));
        let folded_value = replace_all(&NEWLINES, &kept, |found| format!("{}{indent}", &kept[found.range()]));
        let mut overflow = false;
        let folded = fold(&format!("{start}{folded_value}{end}"), indent, Fold::Block, Some(indent.len()), &mut overflow);
        if !overflow {
            return format!(">{header}\n{indent}{folded}");
        }
    }
    let value = replace_all(&NEWLINES, &value, |found| format!("{}{indent}", &value[found.range()]));
    format!("|{header}\n{indent}{start}{value}{end}")
}

/// Индекс последнего перевода строки в блоке с большим отступом; `i + 1` — начало строки.
fn consume_more_indented_lines(text: &[u16], mut i: isize, indent: isize) -> isize {
    let at = |index: isize| if index < 0 { None } else { text.get(index as usize).copied() };
    let blank = |unit: Option<u16>| matches!(unit, Some(0x20 | 0x09));
    let mut end = i;
    let mut start = i + 1;
    let mut ch = at(start);
    while blank(ch) {
        if i < start + indent {
            i += 1;
            ch = at(i);
        } else {
            loop {
                i += 1;
                ch = at(i);
                if ch.is_none() || ch == Some(0x0a) {
                    break;
                }
            }
            end = i;
            start = i + 1;
            ch = at(start);
        }
    }
    end
}

/// Уложить текст в ширину строки, перенося по пробелам; в кавычках — и по экранированию.
fn fold(source: &str, indent: &str, mode: Fold, indent_at_start: Option<usize>, overflowed: &mut bool) -> String {
    let text: Vec<u16> = source.encode_utf16().collect();
    let length = text.len() as isize;
    let indent_length = utf16_len(indent) as isize;
    let end_step = (1 + MIN_CONTENT_WIDTH).max(1 + LINE_WIDTH - indent_length);
    if length <= end_step {
        return source.to_string();
    }
    let at = |index: isize| if index < 0 { None } else { text.get(index as usize).copied() };
    let (space, tab, newline, backslash) = (0x20u16, 0x09u16, 0x0au16, 0x5cu16);
    let is_gap = |unit: Option<u16>| matches!(unit, Some(0x20 | 0x09 | 0x0a));
    let mut folds: Vec<isize> = Vec::new();
    let mut escaped_folds: HashSet<isize> = HashSet::new();
    let mut end = LINE_WIDTH - indent_length;
    if let Some(at_start) = indent_at_start {
        let at_start = at_start as isize;
        if at_start > LINE_WIDTH - MIN_CONTENT_WIDTH.max(2) {
            folds.push(0);
        } else {
            end = LINE_WIDTH - at_start;
        }
    }
    let mut split: Option<isize> = None;
    let mut prev: Option<u16> = None;
    let mut overflow = false;
    let mut i: isize = -1;
    let (mut esc_start, mut esc_end) = (-1isize, -1isize);
    if mode == Fold::Block {
        i = consume_more_indented_lines(&text, i, indent_length);
        if i != -1 {
            end = i + end_step;
        }
    }
    loop {
        i += 1;
        let Some(first) = at(i) else { break };
        let mut ch = Some(first);
        if mode == Fold::Quoted && first == backslash {
            esc_start = i;
            i += match at(i + 1) {
                Some(0x78) => 3,
                Some(0x75) => 5,
                Some(0x55) => 9,
                _ => 1,
            };
            esc_end = i;
        }
        if first == newline {
            if mode == Fold::Block {
                i = consume_more_indented_lines(&text, i, indent_length);
            }
            end = i + indent_length + end_step;
            split = None;
        } else {
            if first == space && prev.is_some() && !is_gap(prev) {
                // Пробел между непробельными можно заменить переносом с отступом.
                let next = at(i + 1);
                if next.is_some() && !is_gap(next) {
                    split = Some(i);
                }
            }
            if i >= end {
                if let Some(position) = split.filter(|position| *position != 0) {
                    folds.push(position);
                    end = position + end_step;
                    split = None;
                } else if mode == Fold::Quoted {
                    // Пробелы в конце строки могут выйти за ширину.
                    while prev == Some(space) || prev == Some(tab) {
                        prev = ch;
                        i += 1;
                        ch = at(i);
                        overflow = true;
                    }
                    // Место под экранированный перенос, не разрывая предыдущее экранирование.
                    let j = if i > esc_end + 1 { i - 2 } else { esc_start - 1 };
                    if escaped_folds.contains(&j) {
                        return source.to_string();
                    }
                    folds.push(j);
                    escaped_folds.insert(j);
                    end = j + end_step;
                    split = None;
                } else {
                    overflow = true;
                }
            }
        }
        prev = ch;
    }
    if overflow {
        *overflowed = true;
    }
    if folds.is_empty() {
        return source.to_string();
    }
    let slice = |from: isize, to: isize| {
        let (from, to) = (from.clamp(0, length) as usize, to.clamp(0, length) as usize);
        if from >= to { String::new() } else { String::from_utf16_lossy(&text[from..to]) }
    };
    let mut out = slice(0, folds[0]);
    for (index, position) in folds.iter().enumerate() {
        let until = folds.get(index + 1).copied().filter(|next| *next != 0).unwrap_or(length);
        if *position == 0 {
            out = format!("\n{indent}{}", slice(0, until));
        } else {
            if mode == Fold::Quoted && escaped_folds.contains(position) {
                out.push_str(&slice(*position, position + 1));
                out.push('\\');
            }
            out.push_str(&format!("\n{indent}{}", slice(position + 1, until)));
        }
    }
    out
}
