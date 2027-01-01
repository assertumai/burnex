//! Шаблоны: по пути файла (`*`, `**`, `?`) и по имени переменной (`*`).
//! Правила те же, что у регулярных выражений из `domain/context/glob.ts` и
//! `compileNameGlob`: сравнение идёт по единицам UTF-16, «любой символ» не
//! покрывает перевод строки.

/// Звено шаблона.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Link {
    Unit(u16),
    /// `[^/]`.
    OneInSegment,
    /// `[^/]*`.
    Segment,
    /// `.*`.
    Any,
    /// `(?:.*/)?`.
    Folders,
}

const SLASH: u16 = b'/' as u16;

/// Перевод строки, которого не покрывает точка регулярного выражения.
fn is_line_end(unit: u16) -> bool {
    matches!(unit, 0x0a | 0x0d | 0x2028 | 0x2029)
}

fn matches(links: &[Link], text: &[u16]) -> bool {
    let Some((first, rest)) = links.split_first() else { return text.is_empty() };
    match first {
        Link::Unit(unit) => text.first() == Some(unit) && matches(rest, &text[1..]),
        Link::OneInSegment => text.first().is_some_and(|unit| *unit != SLASH) && matches(rest, &text[1..]),
        Link::Segment => (0..=text.len()).take_while(|taken| *taken == 0 || text[taken - 1] != SLASH).any(|taken| matches(rest, &text[taken..])),
        Link::Any => (0..=text.len()).take_while(|taken| *taken == 0 || !is_line_end(text[taken - 1])).any(|taken| matches(rest, &text[taken..])),
        Link::Folders => {
            matches(rest, text)
                || (0..text.len()).take_while(|before| *before == 0 || !is_line_end(text[before - 1])).any(|before| text[before] == SLASH && matches(rest, &text[before + 1..]))
        }
    }
}

fn path_links(pattern: &str) -> Vec<Link> {
    let units: Vec<u16> = pattern.encode_utf16().collect();
    let (star, question) = (b'*' as u16, b'?' as u16);
    let mut links = Vec::with_capacity(units.len());
    let mut index = 0;
    while index < units.len() {
        let unit = units[index];
        if unit == star && units.get(index + 1) == Some(&star) {
            let folders = units.get(index + 2) == Some(&SLASH);
            links.push(if folders { Link::Folders } else { Link::Any });
            index += if folders { 3 } else { 2 };
            continue;
        }
        links.push(match unit {
            unit if unit == star => Link::Segment,
            unit if unit == question => Link::OneInSegment,
            unit => Link::Unit(unit),
        });
        index += 1;
    }
    links
}

/// Путь в виде, в котором его сравнивают: прямые косые черты, без ведущего `./`.
fn normalize(path: &str) -> Vec<u16> {
    let slashed = path.replace('\\', "/");
    slashed.strip_prefix("./").unwrap_or(&slashed).encode_utf16().collect()
}

/// Подходит ли путь под шаблон. `*` не пересекает границу каталога, `**` пересекает.
pub fn matches_glob(path: &str, pattern: &str) -> bool {
    matches(&path_links(pattern), &normalize(path))
}

/// Первый шаблон, под который подходит путь.
pub fn matches_any_glob<'a>(path: &str, patterns: &'a [String]) -> Option<&'a str> {
    let normalized = normalize(path);
    patterns.iter().find(|pattern| matches(&path_links(pattern), &normalized)).map(String::as_str)
}

/// Подходит ли имя переменной под шаблон: `*` покрывает любую последовательность символов.
pub fn matches_name_glob(name: &str, pattern: &str) -> bool {
    let links: Vec<Link> = pattern.encode_utf16().map(|unit| if unit == b'*' as u16 { Link::Any } else { Link::Unit(unit) }).collect();
    matches(&links, &name.encode_utf16().collect::<Vec<u16>>())
}
