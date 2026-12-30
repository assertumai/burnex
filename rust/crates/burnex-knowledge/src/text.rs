//! Строки так, как их видит JavaScript: длина и срезы в единицах UTF-16,
//! порядок по единицам UTF-16, пробельные символы `trim`, замена по образцу.

use std::cmp::Ordering;

use regress::{Match, Regex};

/// Образец ECMAScript. Образцы — константы кода, поэтому отказ сборки — дефект.
pub(crate) fn regex(pattern: &str, flags: &str) -> Regex {
    Regex::with_flags(pattern, flags).unwrap_or_else(|error| panic!("образец {pattern}: {error}"))
}

/// `text.replace(/…/g, …)`.
pub(crate) fn replace_all(re: &Regex, text: &str, with: impl Fn(&Match) -> String) -> String {
    let mut out = String::new();
    let mut last = 0;
    for found in re.find_iter(text) {
        out.push_str(&text[last..found.start()]);
        out.push_str(&with(&found));
        last = found.end();
    }
    out.push_str(&text[last..]);
    out
}

/// Группа совпадения; несовпавшая — пустая строка, как `$1` у JavaScript.
pub(crate) fn group<'a>(text: &'a str, found: &Match, index: usize) -> &'a str {
    found.group(index).map_or("", |range| &text[range])
}

pub(crate) fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

/// `text.slice(0, limit)`.
pub(crate) fn utf16_head(text: &str, limit: usize) -> String {
    if text.len() <= limit {
        return text.to_string();
    }
    let units: Vec<u16> = text.encode_utf16().take(limit).collect();
    String::from_utf16_lossy(&units)
}

/// Порядок строк, которым сортирует `Array.prototype.sort` и сравнивает `<`.
pub(crate) fn js_cmp(left: &str, right: &str) -> Ordering {
    left.encode_utf16().cmp(right.encode_utf16())
}

fn is_js_space(symbol: char) -> bool {
    matches!(symbol, '\t' | '\n' | '\u{b}' | '\u{c}' | '\r' | ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'..='\u{200a}' | '\u{2028}' | '\u{2029}' | '\u{202f}' | '\u{205f}' | '\u{3000}' | '\u{feff}')
}

pub(crate) fn js_trim(text: &str) -> &str {
    text.trim_matches(is_js_space)
}

pub(crate) fn js_trim_end(text: &str) -> &str {
    text.trim_end_matches(is_js_space)
}

/// Оценка размера текста: четыре знака ASCII либо два прочих на единицу.
pub fn estimate_tokens(text: &str) -> f64 {
    let ascii = text.chars().filter(char::is_ascii).count() as f64;
    let other = text.chars().count() as f64 - ascii;
    (ascii / 4.0 + other / 2.0).ceil()
}

/// Текст файла, как `readFileSync(path, 'utf8')`: негодные байты заменяются.
pub(crate) fn read_text(path: &std::path::Path) -> std::io::Result<String> {
    Ok(String::from_utf8_lossy(&std::fs::read(path)?).into_owned())
}

/// Код ошибки чтения именем Node: `ENOENT`, `EISDIR`…
pub(crate) fn errno_name(error: &std::io::Error) -> String {
    match error.raw_os_error() {
        Some(libc::ENOENT) => "ENOENT".into(),
        Some(libc::EISDIR) => "EISDIR".into(),
        Some(libc::EACCES) => "EACCES".into(),
        Some(libc::EPERM) => "EPERM".into(),
        Some(libc::ENOTDIR) => "ENOTDIR".into(),
        Some(libc::ELOOP) => "ELOOP".into(),
        Some(libc::ENAMETOOLONG) => "ENAMETOOLONG".into(),
        Some(libc::EMFILE) => "EMFILE".into(),
        Some(libc::EIO) => "EIO".into(),
        Some(code) => format!("E{code}"),
        None => error.to_string(),
    }
}

/// Сообщение отказа чтения словами Node: `ENOENT: no such file or directory, open '<путь>'`.
pub(crate) fn node_read_error(error: &std::io::Error, path: &str) -> String {
    match error.raw_os_error() {
        Some(libc::ENOENT) => format!("ENOENT: no such file or directory, open '{path}'"),
        Some(libc::EISDIR) => "EISDIR: illegal operation on a directory, read".to_string(),
        Some(libc::EACCES) => format!("EACCES: permission denied, open '{path}'"),
        Some(libc::ENOTDIR) => format!("ENOTDIR: not a directory, open '{path}'"),
        _ => format!("{}: {error}, open '{path}'", errno_name(error)),
    }
}

/// Ключи объекта в порядке JavaScript: сначала номера по возрастанию, затем остальные как вставлены.
pub(crate) fn js_key_order(keys: Vec<String>) -> Vec<String> {
    let index = |key: &str| key.parse::<u32>().ok().filter(|number| number.to_string() == key && *number != u32::MAX);
    let mut numbers: Vec<(u32, String)> = keys.iter().filter_map(|key| index(key).map(|number| (number, key.clone()))).collect();
    numbers.sort();
    numbers.into_iter().map(|(_, key)| key).chain(keys.into_iter().filter(|key| index(key).is_none())).collect()
}
