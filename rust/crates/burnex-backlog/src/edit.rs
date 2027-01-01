//! Правка текста очереди без ввода-вывода: поля пункта (`write.ts`), перенос
//! пункта внутри файла и между файлами (`move.ts`), блок пункта для коммита
//! сведения (`splice.ts`). На входе содержимое, на выходе новое содержимое;
//! правится ровно тот кусок строк, который занимает пункт.

use crate::parse::{Entry, parse};
use crate::text::{Fail, Res, trim};

fn find(text: &str, slug: &str) -> Res<Entry> {
    parse(text)?.into_iter().find(|entry| entry.slug == slug).ok_or_else(|| Fail::new(format!("пункт «{slug}» в очереди не найден")).at(slug))
}

/// Значение поля обязано занимать ровно одну строку: перевод строки в значении
/// сделал бы неразбираемой всю очередь, а не один пункт.
fn assert_single_line(name: &str, value: &str) -> Res<()> {
    if !value.contains(['\n', '\r']) {
        return Ok(());
    }
    Err(Fail::new(format!("значение поля «{name}» обязано занимать одну строку: перевод строки сделал бы очередь неразбираемой")).at(name))
}

/// Проставить поля пункту. Существующее поле переписывается на месте, новое
/// дописывается за последним полем пункта.
pub fn with_fields(text: &str, slug: &str, values: &[(&str, &str)]) -> Res<String> {
    let mut result = text.to_string();
    for (name, value) in values {
        assert_single_line(name, value)?;
        let entry = find(&result, slug)?;
        let mut lines: Vec<String> = result.split('\n').map(str::to_string).collect();
        let line = format!("{name}: {value}");
        match entry.fields.get(*name) {
            Some(existing) => lines[existing.line] = line,
            None => lines.insert(entry.last_field_line + 1, line),
        }
        result = lines.join("\n");
    }
    Ok(result)
}

/// Убрать поля у пункта. Отсутствующее поле — не отказ.
pub fn without_fields(text: &str, slug: &str, names: &[&str]) -> Res<String> {
    let mut result = text.to_string();
    for name in names {
        let entry = find(&result, slug)?;
        let Some(existing) = entry.fields.get(*name) else { continue };
        let mut lines: Vec<&str> = result.split('\n').collect();
        lines.remove(existing.line);
        result = lines.join("\n");
    }
    Ok(result)
}

/// Вставить новый пункт: сразу за пунктом `after` либо в конец. Остальной текст не трогается.
pub fn insert_item(text: &str, slug: &str, fields: &[(&str, &str)], after: Option<&str>) -> Res<String> {
    assert_single_line("slug", slug)?;
    let mut block = vec![String::new(), format!("## {slug}"), String::new()];
    for (name, value) in fields {
        assert_single_line(name, value)?;
        block.push(format!("{name}: {value}"));
    }
    let Some(after) = after else {
        return Ok(format!("{}\n{}\n", text.trim_end_matches('\n'), block.join("\n")));
    };
    let entry = find(text, after)?;
    let mut lines: Vec<String> = text.split('\n').map(str::to_string).collect();
    lines.splice(entry.last_field_line + 1..entry.last_field_line + 1, block);
    Ok(lines.join("\n"))
}

/// Проставить пункту статус — тем же приёмом, что и прочие правки полей.
pub fn with_status(text: &str, slug: &str, status: &str) -> Res<String> {
    with_fields(text, slug, &[("status", status)])
}

fn index_of(entries: &[Entry], slug: &str, file: &str) -> Res<usize> {
    entries.iter().position(|entry| entry.slug == slug).ok_or_else(|| Fail::new(format!("пункт «{slug}» в очереди не найден")).file(file).at(slug))
}

/// Хвостовые пустые строки не принадлежат пункту: они — разделитель, и его ставит вставка.
fn trim_trailing_blank<'a>(lines: &'a [&'a str]) -> &'a [&'a str] {
    let end = lines.iter().rposition(|line| !trim(line).is_empty()).map_or(0, |last| last + 1);
    &lines[..end]
}

/// Вставить строки пункта перед пунктом `before`, а при его отсутствии — в конец
/// файла. Разделитель — одна пустая строка, и ставится он всегда.
fn insert_block(text: &str, block: &[&str], before: Option<&str>, file: &str) -> Res<String> {
    let lines: Vec<&str> = text.split('\n').collect();
    let entries = parse(text)?;
    let body = trim_trailing_blank(block);
    if body.is_empty() {
        return Err(Fail::new("перенос пустого пункта").file(file));
    }
    let Some(before) = before else {
        // Пустой файл-получатель не получает ведущей пустой строки: разделять там нечего.
        let tail = trim_trailing_blank(&lines);
        let mut out: Vec<&str> = tail.to_vec();
        if !tail.is_empty() {
            out.push("");
        }
        out.extend(body);
        out.push("");
        return Ok(out.join("\n"));
    };
    let at = entries[index_of(&entries, before, file)?].heading_line;
    let mut out: Vec<&str> = lines[..at].to_vec();
    out.extend(body);
    out.push("");
    out.extend(&lines[at..]);
    Ok(out.join("\n"))
}

/// Вырезать строки пункта — от заголовка до заголовка следующего либо до конца
/// файла, — вернув оставшийся текст и вырезанное.
fn cut_block(text: &str, slug: &str, file: &str) -> Res<(String, Vec<String>)> {
    let lines: Vec<&str> = text.split('\n').collect();
    let entries = parse(text)?;
    let index = index_of(&entries, slug, file)?;
    let start = entries[index].heading_line;
    let end = entries.get(index + 1).map_or(lines.len(), |next| next.heading_line);
    let rest: Vec<&str> = lines[..start].iter().chain(&lines[end..]).copied().collect();
    Ok((rest.join("\n"), lines[start..end].iter().map(|line| line.to_string()).collect()))
}

/// Переставить пункт внутри одного файла: перед `before` либо в конец.
/// Перестановка пункта перед самим собой — не отказ, а ничего.
pub fn move_within(text: &str, slug: &str, before: Option<&str>, file: &str) -> Res<String> {
    if before == Some(slug) {
        return Ok(text.to_string());
    }
    let (rest, block) = cut_block(text, slug, file)?;
    let block: Vec<&str> = block.iter().map(String::as_str).collect();
    insert_block(&rest, &block, before, file)
}

/// Перенести пункт из одного файла очереди в другой: новые содержимое источника и получателя.
pub fn move_between(from_text: &str, to_text: &str, slug: &str, before: Option<&str>, from_file: &str, to_file: &str) -> Res<(String, String)> {
    let (rest, block) = cut_block(from_text, slug, from_file)?;
    let block: Vec<&str> = block.iter().map(String::as_str).collect();
    Ok((rest, insert_block(to_text, &block, before, to_file)?))
}

/// Файл очереди для коммита сведения: версия вершины ветки, в которой заменён
/// только блок одного пункта (от заголовка до последнего поля).
pub fn with_own_block(tip_text: &str, live_text: &str, slug: &str) -> Res<String> {
    let live = parse(live_text)?.into_iter().find(|entry| entry.slug == slug).ok_or_else(|| Fail::new(format!("пункт «{slug}» в живом файле очереди не найден")).at(slug))?;
    let live_lines: Vec<&str> = live_text.split('\n').collect();
    let block = &live_lines[live.heading_line..=live.last_field_line];

    let Some(tip) = parse(tip_text)?.into_iter().find(|entry| entry.slug == slug) else {
        // Пункта нет в вершине — блок дописывается в конец.
        return Ok(format!("{}\n\n{}\n", tip_text.trim_end_matches('\n'), block.join("\n")));
    };
    let mut lines: Vec<&str> = tip_text.split('\n').collect();
    lines.splice(tip.heading_line..=tip.last_field_line, block.iter().copied());
    Ok(lines.join("\n"))
}
