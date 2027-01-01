//! Мелочи, общие для модулей: отказ с местом, пути как у `node:path`, строки
//! как у JavaScript (длина в единицах UTF-16, пробельные знаки `\s`).

use std::path::{Component, Path, PathBuf};

use anyhow::Error;
use burnex_base::Fault;

/// Отказ, который движок выпускает осознанно (`BurnexError`): код возврата 2.
pub(crate) fn fault(message: impl Into<String>) -> Fault {
    Fault::new(message)
}

/// Осознанный отказ внутри ошибки — либо `None`, если это отказ git или системы.
pub(crate) fn as_fault(error: &Error) -> Option<&Fault> {
    error.downcast_ref::<Fault>()
}

/// Текст ошибки, как `error.message` в Node: у осознанного отказа — без места и подсказки.
pub(crate) fn message_of(error: &Error) -> String {
    as_fault(error).map_or_else(|| error.to_string(), |fault| fault.message.clone())
}

/// Путь строкой.
pub(crate) fn text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// `path.resolve(base, path)`: абсолютный путь без `.` и `..`, диск не читается.
pub(crate) fn resolve(base: &Path, path: impl AsRef<Path>) -> PathBuf {
    let joined = base.join(path);
    let mut parts: Vec<Component> = Vec::new();
    for part in joined.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                if matches!(parts.last(), Some(Component::Normal(_))) {
                    parts.pop();
                }
            }
            other => parts.push(other),
        }
    }
    parts.iter().collect()
}

/// `path.relative(from, to)` для двух абсолютных путей.
pub(crate) fn relative(from: &Path, to: &Path) -> String {
    let (from, to) = (resolve(Path::new("/"), from), resolve(Path::new("/"), to));
    let from: Vec<Component> = from.components().collect();
    let to: Vec<Component> = to.components().collect();
    let common = from.iter().zip(&to).take_while(|(left, right)| left == right).count();
    let mut parts: Vec<String> = vec!["..".to_string(); from.len() - common];
    parts.extend(to[common..].iter().map(|part| part.as_os_str().to_string_lossy().into_owned()));
    parts.join("/")
}

/// Путь с разрешёнными ссылками; нечитаемый остаётся как есть.
pub(crate) fn real(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

/// Пробельный знак по правилам `\s` JavaScript.
pub(crate) fn is_space(sign: char) -> bool {
    matches!(sign, '\t' | '\n' | '\u{b}' | '\u{c}' | '\r' | ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'..='\u{200a}' | '\u{2028}' | '\u{2029}' | '\u{202f}' | '\u{205f}' | '\u{3000}' | '\u{feff}')
}

/// `String.prototype.trim`.
pub(crate) fn trim(value: &str) -> &str {
    value.trim_matches(is_space)
}

/// Длина строки в единицах UTF-16 — `length` в JavaScript.
pub(crate) fn length(value: &str) -> usize {
    value.encode_utf16().count()
}

/// `value.slice(from, to)` в единицах UTF-16.
pub(crate) fn slice(value: &str, from: usize, to: usize) -> String {
    let units: Vec<u16> = value.encode_utf16().collect();
    let to = to.min(units.len());
    String::from_utf16_lossy(&units[from.min(to)..to])
}

/// `value.replace(/\s+/gu, ' ').trim()`.
pub(crate) fn flat(value: &str) -> String {
    value.split(is_space).filter(|word| !word.is_empty()).collect::<Vec<_>>().join(" ")
}

/// Случайный идентификатор в форме UUID четвёртой версии.
pub(crate) fn uuid() -> String {
    let mut bytes = [0u8; 16];
    // Отказ источника случайности оставляет нули: имя каталога всё равно годно.
    let _ = getrandom::fill(&mut bytes);
    bytes[6] = bytes[6] & 0x0f | 0x40;
    bytes[8] = bytes[8] & 0x3f | 0x80;
    let hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    format!("{}-{}-{}-{}-{}", &hex[..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..])
}
