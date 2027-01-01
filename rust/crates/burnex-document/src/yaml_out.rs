//! Печать дерева значений в YAML так, как это делает библиотека `yaml`
//! (`stringify(value, { lineWidth: 0 })`): тот же выбор между простой строкой,
//! кавычками и блоком, те же отступы и якоря. Замок прогона пишут оба движка,
//! а хеш пайплайна берётся от текста, поэтому текст обязан совпадать.

use std::collections::HashMap;

use burnex_base::units::js_number;
use serde_json::Value;

/// Какие объекты общие: путь в дереве → номер группы.
struct Anchors {
    group_of: HashMap<String, usize>,
    names: HashMap<usize, String>,
    seen: Vec<bool>,
}

/// Напечатать дерево. `shared` — группы путей (JSON Pointer), по которым лежит
/// один и тот же объект: первый получает якорь, остальные — ссылку на него.
pub fn stringify(value: &Value, shared: &[Vec<String>]) -> String {
    let mut anchors = Anchors { group_of: HashMap::new(), names: HashMap::new(), seen: vec![false; shared.len()] };
    for (group, paths) in shared.iter().enumerate() {
        for path in paths {
            anchors.group_of.insert(path.clone(), group);
        }
    }
    // Имена якорей раздаются в порядке, в котором обход встречает повтор.
    name_anchors(value, &mut String::new(), &mut anchors);
    anchors.seen.iter_mut().for_each(|seen| *seen = false);
    let mut out = node(value, "", &mut String::new(), &mut anchors);
    out.push('\n');
    out
}

fn escape_pointer(key: &str) -> String {
    key.replace('~', "~0").replace('/', "~1")
}

fn children(value: &Value) -> Vec<(String, &Value)> {
    match value {
        Value::Array(items) => items.iter().enumerate().map(|(index, item)| (index.to_string(), item)).collect(),
        Value::Object(fields) => fields.iter().map(|(key, item)| (escape_pointer(key), item)).collect(),
        _ => Vec::new(),
    }
}

fn name_anchors(value: &Value, path: &mut String, anchors: &mut Anchors) {
    if let Some(&group) = anchors.group_of.get(path.as_str()) {
        if anchors.seen[group] {
            if !anchors.names.contains_key(&group) {
                let name = format!("a{}", anchors.names.len() + 1);
                anchors.names.insert(group, name);
            }
            return;
        }
        anchors.seen[group] = true;
    }
    for (key, child) in children(value) {
        let length = path.len();
        path.push('/');
        path.push_str(&key);
        name_anchors(child, path, anchors);
        path.truncate(length);
    }
}

fn is_collection(value: &Value) -> bool {
    value.is_array() || value.is_object()
}

/// Значение с якорем или ссылкой, если объект общий.
fn node(value: &Value, indent: &str, path: &mut String, anchors: &mut Anchors) -> String {
    let mut props = None;
    if is_collection(value)
        && let Some(&group) = anchors.group_of.get(path.as_str())
        && let Some(name) = anchors.names.get(&group).cloned()
    {
        if anchors.seen[group] {
            return format!("*{name}");
        }
        anchors.seen[group] = true;
        props = Some(format!("&{name}"));
    }
    let text = match value {
        Value::Null => "null".to_string(),
        Value::Bool(flag) => flag.to_string(),
        Value::Number(number) => js_number(number.as_f64().unwrap_or(f64::NAN)),
        Value::String(text) => string(text, indent, false),
        Value::Array(items) if items.is_empty() => "[]".to_string(),
        Value::Object(fields) if fields.is_empty() => "{}".to_string(),
        Value::Array(items) => {
            let item_indent = format!("{indent}  ");
            let lines: Vec<String> = items
                .iter()
                .enumerate()
                .map(|(index, item)| {
                    let length = path.len();
                    path.push_str(&format!("/{index}"));
                    let line = format!("- {}", node(item, &item_indent, path, anchors));
                    path.truncate(length);
                    line
                })
                .collect();
            lines.join(&format!("\n{indent}"))
        }
        Value::Object(fields) => {
            let lines: Vec<String> = fields
                .iter()
                .map(|(key, item)| {
                    let length = path.len();
                    path.push('/');
                    path.push_str(&escape_pointer(key));
                    let line = pair(key, item, indent, path, anchors);
                    path.truncate(length);
                    line
                })
                .collect();
            lines.join(&format!("\n{indent}"))
        }
    };
    match props {
        None => text,
        Some(props) if text.starts_with('{') || text.starts_with('[') => format!("{props} {text}"),
        Some(props) => format!("{props}\n{indent}{text}"),
    }
}

fn pair(key: &str, value: &Value, indent: &str, path: &mut String, anchors: &mut Anchors) -> String {
    let inner = format!("{indent}  ");
    let key = string(key, &inner, true);
    let text = node(value, &inner, path, anchors);
    let first = text.chars().next();
    let separator = if is_collection(value) && first != Some('*') {
        let multiline = text.contains('\n');
        let empty = children(value).is_empty();
        // Строка с якорем остаётся рядом с ключом, само содержимое — ниже.
        let props_line = multiline && first == Some('&') && text.find(' ').is_none_or(|space| text.find('\n').is_some_and(|line| line < space));
        if (multiline || !empty) && !props_line { format!("\n{inner}") } else { " ".to_string() }
    } else if text.is_empty() || first == Some('\n') {
        String::new()
    } else {
        " ".to_string()
    };
    format!("{key}:{separator}{text}")
}

/// Прочитался бы текст без кавычек как не-строка: пусто, null, логическое, число.
fn reads_as_other(text: &str) -> bool {
    let digits = |part: &str| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit());
    let unsigned = text.strip_prefix(['-', '+']).unwrap_or(text);
    if matches!(text, "" | "~" | "null" | "Null" | "NULL" | "true" | "True" | "TRUE" | "false" | "False" | "FALSE" | ".nan" | ".NaN" | ".NAN") || matches!(unsigned, ".inf" | ".Inf" | ".INF") {
        return true;
    }
    if text.strip_prefix("0o").is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|byte| (b'0'..=b'7').contains(&byte))) || text.strip_prefix("0x").is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|byte| byte.is_ascii_hexdigit())) {
        return true;
    }
    if digits(unsigned) {
        return true;
    }
    // Дробное: `.5`, `1.`, `1.5`; с порядком: мантисса и `e±N`.
    let fraction = |part: &str| match part.split_once('.') {
        Some((whole, rest)) => (whole.is_empty() && digits(rest)) || (digits(whole) && (rest.is_empty() || digits(rest))),
        None => false,
    };
    if fraction(unsigned) {
        return true;
    }
    match unsigned.split_once(['e', 'E']) {
        Some((mantissa, exponent)) => (fraction(mantissa) || digits(mantissa)) && digits(exponent.strip_prefix(['-', '+']).unwrap_or(exponent)),
        None => false,
    }
}

/// Нельзя оставить без кавычек: индикатор в начале, `: `, ` #`, пробел в конце.
fn needs_quoting(text: &str) -> bool {
    let chars: Vec<char> = text.chars().collect();
    let Some(&first) = chars.first() else { return false };
    if "\n\t ,[]{}#&*!|>'\"%@`".contains(first) {
        return true;
    }
    if matches!(first, '?' | '-') && (chars.len() == 1 || matches!(chars[1], ' ' | '\t')) {
        return true;
    }
    if matches!(chars[chars.len() - 1], '\n' | '\t' | ' ' | ':') {
        return true;
    }
    chars.windows(2).any(|pair| (matches!(pair[0], '\n' | ':') && matches!(pair[1], ' ' | '\t')) || (matches!(pair[0], ' ' | '\t') && pair[1] == '\n') || (matches!(pair[0], '\n' | '\t' | ' ') && pair[1] == '#'))
}

fn string(text: &str, indent: &str, key: bool) -> String {
    // Управляющие символы — только в двойных кавычках.
    if text.chars().any(|ch| matches!(ch as u32, 0x00..=0x08 | 0x0b..=0x1f | 0x7f..=0x9f)) {
        return double_quoted(text, indent, key);
    }
    let multiline = text.contains('\n');
    if key && multiline {
        return quoted(text, indent, key);
    }
    if needs_quoting(text) {
        return if key || !multiline { quoted(text, indent, key) } else { block(text, indent, key) };
    }
    if !key && multiline {
        return block(text, indent, key);
    }
    if reads_as_other(text) {
        return quoted(text, indent, key);
    }
    text.to_string()
}

fn quoted(text: &str, indent: &str, key: bool) -> String {
    if text.contains('"') && !text.contains('\'') { single_quoted(text, indent, key) } else { double_quoted(text, indent, key) }
}

/// После каждой череды переводов строки — `extra`.
fn after_newlines(text: &str, extra: &str) -> String {
    let mut out = String::new();
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        out.push(ch);
        if ch == '\n' && chars.peek() != Some(&'\n') {
            out.push_str(extra);
        }
    }
    out
}

fn single_quoted(text: &str, indent: &str, key: bool) -> String {
    let chars: Vec<char> = text.chars().collect();
    let space_at_break = chars.windows(2).any(|pair| (matches!(pair[0], ' ' | '\t') && pair[1] == '\n') || (pair[0] == '\n' && matches!(pair[1], ' ' | '\t')));
    if (key && text.contains('\n')) || space_at_break {
        return double_quoted(text, indent, key);
    }
    format!("'{}'", after_newlines(&text.replace('\'', "''"), &format!("\n{indent}")))
}

fn double_quoted(text: &str, indent: &str, key: bool) -> String {
    let json: Vec<char> = Value::String(text.to_string()).to_string().chars().collect();
    let at = |index: usize| json.get(index).copied();
    let slice = |from: usize, to: usize| json[from..to.min(json.len())].iter().collect::<String>();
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
                        _ if code.starts_with("00") => out.push_str(&format!("\\x{}", &code[2..])),
                        _ => out.push_str(&slice(i, i + 6)),
                    }
                    i += 5;
                    start = i + 1;
                }
                Some('n') => {
                    if key || at(i + 2) == Some('"') || json.len() < 40 {
                        i += 1;
                    } else {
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
    if start == 0 { json.iter().collect() } else { out + &slice(start, json.len()) }
}

/// Блок `|`: текст как есть, с отступом; хвостовые пробелы решают знак после `|`.
fn block(text: &str, indent: &str, key: bool) -> String {
    let chars: Vec<char> = text.chars().collect();
    // Блок не может кончаться строкой из одних пробелов.
    let trailing_blank = {
        let tail = chars.iter().rev().take_while(|ch| matches!(ch, ' ' | '\t')).count();
        tail > 0 && chars.len() > tail && chars[chars.len() - tail - 1] == '\n'
    };
    if trailing_blank {
        return quoted(text, indent, key);
    }
    let end_start = chars.len() - chars.iter().rev().take_while(|ch| matches!(ch, '\n' | '\t' | ' ')).count();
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
        // Отступ — после череды переводов строки, за которой ещё что-то есть.
        let mut marked = String::new();
        let tail: Vec<char> = end.chars().collect();
        for (index, ch) in tail.iter().enumerate() {
            marked.push(*ch);
            if *ch == '\n' && tail.get(index + 1).is_some_and(|next| *next != '\n') {
                marked.push_str(indent);
            }
        }
        end = marked;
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
        start = after_newlines(&start, indent);
    }
    let header = format!("{}{chomp}", if start_with_space { "2" } else { "" });
    format!("|{header}\n{indent}{start}{}{end}", after_newlines(&value, indent))
}
