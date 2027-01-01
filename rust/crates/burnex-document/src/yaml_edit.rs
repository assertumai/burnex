//! Правка файла YAML, который пишет человек: меняются только строки, чьё значение стало другим, комментарии
//! и вид остальной записи остаются. Движок на Node делает это через `Document` библиотеки `yaml`.
//!
//! Вызывающий меняет дерево значений, а текст подгоняется под него: правка идёт по строкам блочной записи.
//! Итог разбирается заново и сверяется с деревом, поэтому запись, которую построчный разбор не понял,
//! кончается отказом, а не испорченным файлом.

use serde_json::Value;

use crate::yaml_out::stringify;

/// Текст, который читается как `after` и отличается от `source` только правкой. Отказ — почему так не вышло.
pub fn edit(source: &str, after: &Value) -> Result<String, String> {
    let before: Value = yaml_serde::from_str(source).map_err(|error| error.to_string())?;
    let fits = |text: &String| yaml_serde::from_str::<Value>(text).is_ok_and(|read| alike(&read, after));
    let edited = if before.is_null() {
        let gap = if source.is_empty() || source.ends_with('\n') { "" } else { "\n" };
        Some(format!("{source}{gap}{}", stringify(after, &[])))
    } else if stringify(&before, &[]) == source {
        // Файл в том виде, в каком его печатает сам Burnex: беречь нечего, порядок ключей — у правки.
        Some(stringify(after, &[]))
    } else {
        let lines: Vec<String> = source.lines().map(str::to_string).collect();
        block(&lines, &before, after).map(|lines| lines.join("\n") + "\n")
    };
    // Без комментариев терять нечего: файл печатается заново.
    edited.filter(fits).or_else(|| Some(stringify(after, &[])).filter(|text| !source.contains('#') && fits(text))).ok_or_else(|| "запись файла не поддаётся правке по строкам".to_string())
}

/// То же значение: числа сравниваются по величине, порядок ключей не важен.
fn alike(left: &Value, right: &Value) -> bool {
    match (left, right) {
        (Value::Number(left), Value::Number(right)) => left.as_f64() == right.as_f64(),
        (Value::Array(left), Value::Array(right)) => left.len() == right.len() && left.iter().zip(right).all(|(left, right)| alike(left, right)),
        (Value::Object(left), Value::Object(right)) => left.len() == right.len() && left.iter().all(|(key, value)| right.get(key).is_some_and(|other| alike(value, other))),
        _ => left == right,
    }
}

fn is_filled(value: &Value) -> bool {
    value.as_array().is_some_and(|items| !items.is_empty()) || value.as_object().is_some_and(|fields| !fields.is_empty())
}

fn indent_of(line: &str) -> usize {
    line.len() - line.trim_start_matches(' ').len()
}

/// Пустая строка или строка-комментарий.
fn is_quiet(line: &str) -> bool {
    let text = line.trim_start();
    text.is_empty() || text.starts_with('#')
}

/// Часть блока: ключ со значением либо пункт списка.
struct Part {
    /// Строки перед частью: пустые и комментарии.
    lead: Vec<String>,
    /// Строки самой части; первая начинается с ключа или дефиса.
    lines: Vec<String>,
    /// Где в первой строке кончаются `ключ:` либо `-`.
    head: usize,
    key: String,
}

/// Ключ строки и конец `ключ:` в ней.
fn key_of(line: &str, indent: usize) -> Option<(String, usize)> {
    let text = &line[indent..];
    let end = match text.chars().next()? {
        quote @ ('"' | '\'') => {
            let mut escaped = false;
            let closing = text.char_indices().skip(1).find(|(_, unit)| {
                let closes = *unit == quote && !escaped;
                escaped = quote == '"' && *unit == '\\' && !escaped;
                closes
            })?;
            closing.0 + 1
        }
        _ => text.match_indices(':').find(|(at, _)| text[at + 1..].is_empty() || text[at + 1..].starts_with([' ', '\t']))?.0,
    };
    let colon = end + text[end..].find(':').filter(|gap| text[end..end + gap].trim().is_empty())?;
    let key = match yaml_serde::from_str::<Value>(&text[..end]).ok()? {
        Value::String(key) => key,
        Value::Number(_) | Value::Bool(_) | Value::Null => text[..end].trim().to_string(),
        _ => return None,
    };
    Some((key, indent + colon + 1))
}

/// Разобрать блок на части и строки после последней. Отступ блока — у первой его значащей строки.
fn parts_of(lines: &[String], list: bool) -> Option<(Vec<Part>, Vec<String>, usize)> {
    let indent = lines.iter().find(|line| !is_quiet(line) && *line != "---").map(|line| indent_of(line))?;
    let (mut parts, mut pending): (Vec<Part>, Vec<String>) = (Vec::new(), Vec::new());
    for line in lines {
        let own = indent_of(line);
        let dashed = line[own..].starts_with("- ") || &line[own..] == "-";
        if line.trim().is_empty() || (is_quiet(line) && own <= indent) || (parts.is_empty() && (is_quiet(line) || line == "---")) {
            pending.push(line.clone());
        } else if own > indent || (own == indent && dashed && !list) {
            let last = parts.last_mut()?;
            last.lines.append(&mut pending);
            last.lines.push(line.clone());
        } else if own == indent && dashed == list {
            let (key, head) = if list { (String::new(), indent + 1) } else { key_of(line, indent)? };
            parts.push(Part { lead: std::mem::take(&mut pending), lines: vec![line.clone()], head, key });
        } else {
            return None;
        }
    }
    Some((parts, pending, indent))
}

fn block(lines: &[String], before: &Value, after: &Value) -> Option<Vec<String>> {
    let (parts, tail, indent) = parts_of(lines, before.is_array())?;
    let mut out = match (before, after) {
        (Value::Object(before), Value::Object(after)) if !after.is_empty() => {
            let mut out = Vec::new();
            if parts.len() != before.len() {
                return None;
            }
            for (at, part) in parts.into_iter().enumerate() {
                match after.get(&part.key) {
                    Some(value) => put(&mut out, part, before, value)?,
                    None => drop_part(&mut out, part, at == 0),
                }
            }
            for (key, value) in after.iter().filter(|(key, _)| !before.contains_key(*key)) {
                out.extend(shifted(&stringify(&Value::Object([(key.clone(), value.clone())].into_iter().collect()), &[]), indent));
            }
            out
        }
        (Value::Array(before), Value::Array(after)) if !after.is_empty() => items(parts, before, after, indent)?,
        // Последний ключ убран: остаётся шапка и пустая запись.
        _ if before.is_object() && after.as_object().is_some_and(serde_json::Map::is_empty) => {
            let mut out = parts.into_iter().next()?.lead;
            out.push(format!("{}{{}}", " ".repeat(indent)));
            out
        }
        _ => return None,
    };
    out.extend(tail);
    Some(out)
}

fn put(out: &mut Vec<String>, part: Part, before: &serde_json::Map<String, Value>, after: &Value) -> Option<()> {
    let old = before.get(&part.key)?;
    out.extend(part.lead.iter().cloned());
    out.extend(if alike(old, after) { part.lines } else { rewritten(&part, old, after)? });
    Some(())
}

/// Убрать часть вместе с комментарием вплотную над ней. Комментарий в начале блока — скорее обо всём блоке: он остаётся.
fn drop_part(out: &mut Vec<String>, part: Part, first: bool) {
    let attached = if first { 0 } else { part.lead.iter().rev().take_while(|line| !line.trim().is_empty()).count() };
    out.extend(part.lead[..part.lead.len() - attached].iter().cloned());
}

/// Строка списка с тем же `id` — та же строка, даже если в ней что-то поменяли.
fn same_item(before: &Value, after: &Value) -> bool {
    alike(before, after) || before.get("id").is_some_and(|id| after.get("id") == Some(id))
}

fn items(parts: Vec<Part>, before: &[Value], after: &[Value], indent: usize) -> Option<Vec<String>> {
    if parts.len() != before.len() {
        return None;
    }
    let mut out = Vec::new();
    let mut rest = parts.into_iter().zip(before).enumerate().collect::<std::collections::VecDeque<_>>();
    for (at, item) in after.iter().enumerate() {
        let known = rest.iter().position(|(_, (_, old))| same_item(old, item));
        // Без опознанной пары на этом месте — замена, если старых строк хватает, иначе новая строка.
        let taken = known.or_else(|| (item.get("id").is_none() && rest.len() >= after.len() - at).then_some(0));
        let Some(taken) = taken else {
            out.extend(shifted(&stringify(&Value::Array(vec![item.clone()]), &[]), indent));
            continue;
        };
        for (index, (part, _)) in rest.drain(..taken) {
            drop_part(&mut out, part, index == 0);
        }
        let (_, (part, old)) = rest.pop_front()?;
        out.extend(part.lead.iter().cloned());
        out.extend(if alike(old, item) { part.lines } else { rewritten(&part, old, item)? });
    }
    for (index, (part, _)) in rest {
        drop_part(&mut out, part, index == 0);
    }
    Some(out)
}

/// Напечатанный текст с отступом блока.
fn shifted(text: &str, indent: usize) -> Vec<String> {
    text.lines().map(|line| if line.is_empty() { String::new() } else { format!("{}{line}", " ".repeat(indent)) }).collect()
}

/// Где начинается комментарий после значения: `#` после пробела, не в кавычках.
fn comment_at(text: &str) -> usize {
    let (mut quote, mut previous) = (None, ' ');
    for (at, unit) in text.char_indices() {
        match quote {
            Some(open) if unit == open && !(open == '"' && previous == '\\') => quote = None,
            None if unit == '#' && previous.is_whitespace() => return text[..at].trim_end().len(),
            // Кавычка внутри простого слова — обычный знак.
            None if (unit == '"' || unit == '\'') && (previous.is_whitespace() || "[{,:".contains(previous)) => quote = Some(unit),
            _ => {}
        }
        previous = unit;
    }
    text.trim_end().len()
}

/// Запись в строку: `{ a: 1, b: [ x ] }`, как печатает библиотека.
fn flow(value: &Value) -> String {
    match value {
        Value::Array(items) if !items.is_empty() => format!("[ {} ]", items.iter().map(flow).collect::<Vec<_>>().join(", ")),
        Value::Object(fields) if !fields.is_empty() => format!("{{ {} }}", fields.iter().map(|(key, value)| format!("{}: {}", flow(&Value::String(key.clone())), flow(value))).collect::<Vec<_>>().join(", ")),
        _ => {
            let text = stringify(value, &[]);
            let text = text.trim_end_matches('\n');
            if value.is_string() && !text.starts_with(['"', '\'']) && (text.contains(['\n', ',', '[', ']', '{', '}'])) { value.to_string() } else { text.to_string() }
        }
    }
}

/// Часть с новым значением.
fn rewritten(part: &Part, before: &Value, after: &Value) -> Option<Vec<String>> {
    let first = &part.lines[0];
    let (head, rest) = first.split_at(part.head);
    let cut = comment_at(rest);
    let (value, comment) = (rest[..cut].trim(), &rest[cut..]);
    let nested = before.is_array() == after.is_array() && is_filled(before) && is_filled(after);
    if nested && value.is_empty() {
        // Значение на следующих строках: правится только внутри него.
        return Some([first.clone()].into_iter().chain(block(&part.lines[1..], before, after)?).collect());
    }
    if nested && part.key.is_empty() && !value.starts_with(['{', '[', '&', '!', '*']) {
        // Пункт, чьё содержимое начинается в строке дефиса: на время правки дефис — отступ.
        let dash = part.head - 1;
        let mut lines = part.lines.clone();
        lines[0].replace_range(dash..part.head, " ");
        let mut lines = block(&lines, before, after)?;
        let opening = lines.first_mut()?;
        if opening.len() <= dash {
            *opening = " ".repeat(part.head);
        }
        opening.replace_range(dash..part.head, "-");
        return Some(lines);
    }
    let inline = value.starts_with(['{', '[']) && is_filled(before) && (after.is_array() || after.is_object());
    let printed = match after {
        Value::String(text) if value.starts_with('"') => Value::String(text.clone()).to_string(),
        Value::String(text) if value.starts_with('\'') && !text.contains('\n') => format!("'{}'", text.replace('\'', "''")),
        _ if inline => flow(after),
        _ => {
            // Под чужим ключом: печать сама решает, встанет значение рядом или ниже.
            let text = stringify(&Value::Object([("k".to_string(), after.clone())].into_iter().collect()), &[]);
            let mut lines = text.lines();
            let beside = lines.next()?.strip_prefix("k:")?;
            let below: Vec<String> = lines.map(str::to_string).collect();
            return Some([format!("{head}{beside}{comment}")].into_iter().chain(shifted(&below.join("\n"), part.head_indent())).collect());
        }
    };
    Some(vec![format!("{head} {printed}{comment}")])
}

impl Part {
    fn head_indent(&self) -> usize {
        indent_of(&self.lines[0])
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::edit;

    fn changed(source: &str, change: impl FnOnce(&mut Value)) -> String {
        let mut value: Value = yaml_serde::from_str(source).unwrap();
        change(&mut value);
        edit(source, &value).unwrap()
    }

    #[test]
    fn only_the_changed_lines_move() {
        let source = "# мои настройки\nversion: 1\n\n# агент\ndefaults: # по умолчанию\n  agent: \"claude\" # любимый\n  model: 'opus'\n\n  # ниже — усилие\n  effort: high\nplugins: [ a, b ]\nlimits: { calls: 3 }\n# конец\n";
        let text = changed(source, |value| {
            value["defaults"]["agent"] = json!("codex");
            value["defaults"]["model"] = json!("it's");
            value["defaults"].as_object_mut().unwrap().shift_remove("effort");
            value["plugins"] = json!(["a", "b", "c, d"]);
            value["agents"] = json!({ "fast": { "backend": "codex" } });
        });
        assert_eq!(
            text,
            "# мои настройки\nversion: 1\n\n# агент\ndefaults: # по умолчанию\n  agent: \"codex\" # любимый\n  model: 'it''s'\n\nplugins: [ a, b, \"c, d\" ]\nlimits: { calls: 3 }\nagents:\n  fast:\n    backend: codex\n# конец\n"
        );
    }

    #[test]
    fn list_rows_are_matched_by_id() {
        let source = "routes:\n# первая\n- id: a # имя\n  path: /a\n# вторая\n- id: b\n  path: /b\n\n# третья\n- path: /c\n  id: c\n";
        let text = changed(source, |value| {
            let rows = value["routes"].as_array_mut().unwrap();
            rows.remove(1);
            rows[1].as_object_mut().unwrap().shift_remove("path");
            rows[1]["nav"] = json!({ "title": "Три" });
            rows.push(json!({ "id": "d" }));
        });
        assert_eq!(text, "routes:\n# первая\n- id: a # имя\n  path: /a\n\n# третья\n- id: c\n  nav:\n    title: Три\n- id: d\n");
    }

    #[test]
    fn values_change_their_kind() {
        let source = "# о\na: 1 # один\nb:\n  - x # икс\n  - y\nc: |\n  строка\n  # не комментарий\nd:\n";
        assert_eq!(changed(source, |value| value["a"] = json!({ "z": 1 })), source.replace("a: 1 # один", "a: # один\n  z: 1"));
        assert_eq!(changed(source, |value| value["b"] = json!("z")), source.replace("b:\n  - x # икс\n  - y", "b: z"));
        assert_eq!(changed(source, |value| value["b"][0] = json!("w")), source.replace("- x # икс", "- w # икс"));
        assert_eq!(changed(source, |value| value["c"] = json!("z")), source.replace("c: |\n  строка\n  # не комментарий", "c: z"));
        assert_eq!(changed(source, |value| value["d"] = json!([1])), source.replace("d:", "d:\n  - 1"));
        assert_eq!(changed(source, |value| value["b"] = json!([])), source.replace("b:\n  - x # икс\n  - y", "b: []"));
    }

    #[test]
    fn file_of_comments_gets_the_document_below() {
        assert_eq!(edit("# пока пусто\n", &json!({ "a": 1 })).unwrap(), "# пока пусто\na: 1\n");
        assert_eq!(edit("# шапка\na: 1 # один\n", &json!({})).unwrap(), "# шапка\n{}\n");
        assert_eq!(edit("", &json!({ "a": 1 })).unwrap(), "a: 1\n");
    }

    #[test]
    fn unclear_text_is_refused_not_spoiled() {
        // Якорь: правка источника изменила бы и ссылку на него.
        let source = "a: &x\n  k: 1\nb: *x\n# к\n";
        let mut value: Value = yaml_serde::from_str(source).unwrap();
        value["a"]["k"] = json!(2);
        assert!(edit(source, &value).is_err());
        assert!(edit("{ a: 1 } # весь файл в строку\n", &json!({ "a": 2 })).is_err());
        assert_eq!(edit("{ a: 1 }\n", &json!({ "a": 2 })).unwrap(), "a: 2\n");
        assert!(edit("a: [\n", &json!({})).is_err());
    }
}
