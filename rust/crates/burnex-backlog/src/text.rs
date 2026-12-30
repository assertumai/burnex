//! Отказ очереди и мелочи JavaScript, от которых зависит текст: пробелы `\s`,
//! длина строки в единицах UTF-16, пути так, как их складывает `node:path`.

use std::fmt;
use std::io;

/// Чем отказ отличается для вызывающего.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Plain,
    /// Файла нет (`ENOENT`): экрану очереди это не беда.
    Missing,
    /// Очередь занята другим писателем: запрос верен, повторить можно.
    LockTimeout,
    /// Не отказ движка, а неожиданность (`внутренняя ошибка` у Node).
    Internal,
    /// Не отказ вовсе: вызов, который этот движок исполнить не берётся, ведёт Node.
    Defer,
}

/// Отказ, который читает человек, — `BurnexError` движка Node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fail {
    pub message: String,
    pub file: Option<String>,
    pub at: Option<String>,
    pub hint: Option<String>,
    pub kind: Kind,
}

pub type Res<T> = Result<T, Fail>;

impl Fail {
    pub fn new(message: impl Into<String>) -> Self {
        Self { message: message.into(), file: None, at: None, hint: None, kind: Kind::Plain }
    }

    pub fn at(mut self, at: &str) -> Self {
        self.at = Some(at.to_string());
        self
    }

    pub fn file(mut self, file: &str) -> Self {
        self.file = Some(file.to_string());
        self
    }

    pub fn hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = Some(hint.into());
        self
    }

    pub fn kind(mut self, kind: Kind) -> Self {
        self.kind = kind;
        self
    }

    /// Расположение одной строкой, как `BurnexError.location()`.
    pub fn location(&self) -> Option<String> {
        match (&self.file, &self.at) {
            (Some(file), Some(at)) => Some(format!("{file}: {at}")),
            (file, at) => file.clone().or_else(|| at.clone()),
        }
    }

    /// Строки диагностики, как их печатает `reportError`.
    pub fn report(&self) -> Vec<String> {
        if self.kind == Kind::Internal {
            return vec![format!("внутренняя ошибка: {}", self.message)];
        }
        let mut lines = vec![format!("ошибка: {}", self.message)];
        if let Some(location) = self.location() {
            lines.push(format!("  где: {location}"));
        }
        if let Some(hint) = &self.hint {
            lines.push(format!("  {hint}"));
        }
        lines
    }
}

impl fmt::Display for Fail {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(out, "{}", self.message)
    }
}

impl std::error::Error for Fail {}

impl From<burnex_base::Fault> for Fail {
    fn from(fault: burnex_base::Fault) -> Self {
        Self { message: fault.message, file: fault.file, at: fault.at, hint: fault.hint, kind: Kind::Plain }
    }
}

/// Пробел по правилу `\s` регулярных выражений JavaScript.
pub fn is_space(symbol: char) -> bool {
    matches!(symbol, '\t' | '\n' | '\u{b}' | '\u{c}' | '\r' | ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'..='\u{200a}' | '\u{2028}' | '\u{2029}' | '\u{202f}' | '\u{205f}' | '\u{3000}' | '\u{feff}')
}

/// Конец строки, которого не берёт точка регулярного выражения.
pub fn is_line_end(symbol: char) -> bool {
    matches!(symbol, '\n' | '\r' | '\u{2028}' | '\u{2029}')
}

/// `String.prototype.trim`.
pub fn trim(text: &str) -> &str {
    text.trim_matches(is_space)
}

/// Слаг в kebab-case: `^[a-z0-9]+(?:-[a-z0-9]+)*$`.
pub fn is_kebab(text: &str) -> bool {
    !text.is_empty() && text.split('-').all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit()))
}

/// Слово статуса: `^[a-z][a-z0-9_]*$`.
pub fn is_status_word(text: &str) -> bool {
    text.as_bytes().first().is_some_and(u8::is_ascii_lowercase) && text.bytes().all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
}

/// Длина строки, как её считает JavaScript.
pub fn utf16_len(text: &str) -> usize {
    text.chars().map(char::len_utf16).sum()
}

/// Все пробельные участки — одним пробелом, края срезаны: `replace(/\s+/gu, ' ').trim()`.
pub fn flatten(value: &str) -> String {
    value.split(is_space).filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" ")
}

/// Сообщение ошибки файловой операции в том виде, в каком его даёт Node.
pub fn node_io_message(error: &io::Error, call: &str, path: &str) -> String {
    let (code, text) = match error.raw_os_error() {
        Some(libc::ENOENT) => ("ENOENT", "no such file or directory"),
        Some(libc::EACCES) => ("EACCES", "permission denied"),
        Some(libc::EISDIR) => return "EISDIR: illegal operation on a directory, read".to_string(),
        Some(libc::ENOTDIR) => ("ENOTDIR", "not a directory"),
        Some(libc::EEXIST) => ("EEXIST", "file already exists"),
        Some(libc::EPERM) => ("EPERM", "operation not permitted"),
        Some(libc::EROFS) => ("EROFS", "read-only file system"),
        Some(libc::ENOSPC) => ("ENOSPC", "no space left on device"),
        _ => return format!("{error}, {call} '{path}'"),
    };
    format!("{code}: {text}, {call} '{path}'")
}

/// Прочитать текст, как `readFileSync(path, 'utf8')`: негодные байты — знаком замены.
pub fn read_text(path: &str) -> io::Result<String> {
    Ok(String::from_utf8_lossy(&std::fs::read(path)?).into_owned())
}

/// Абсолютный путь без `.`, `..` и повторных разделителей.
pub fn normalize(path: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            part => parts.push(part),
        }
    }
    format!("/{}", parts.join("/"))
}

/// `path.resolve(base, path)` при абсолютном `base`.
pub fn resolve(base: &str, path: &str) -> String {
    if path.starts_with('/') { normalize(path) } else { normalize(&format!("{base}/{path}")) }
}

/// `path.join` для абсолютного начала.
pub fn join(base: &str, rest: &str) -> String {
    normalize(&format!("{base}/{rest}"))
}

/// `path.dirname` нормализованного абсолютного пути.
pub fn dirname(path: &str) -> &str {
    match path.rfind('/') {
        Some(0) | None => "/",
        Some(index) => &path[..index],
    }
}

pub fn basename(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// `path.relative` двух нормализованных абсолютных путей.
pub fn relative(from: &str, to: &str) -> String {
    let from: Vec<&str> = from.split('/').filter(|part| !part.is_empty()).collect();
    let to: Vec<&str> = to.split('/').filter(|part| !part.is_empty()).collect();
    let common = from.iter().zip(&to).take_while(|(left, right)| left == right).count();
    let mut parts: Vec<&str> = vec![".."; from.len() - common];
    parts.extend(&to[common..]);
    parts.join("/")
}
