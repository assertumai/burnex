//! Пути строками по правилам `node:path` (POSIX): раскрытие сверяется с
//! TypeScript по значению, а `PathBuf` не убирает `.` и `..`.

/// `path.normalize`: без `.`, пустых сегментов и разрешимых `..`.
pub fn normalize(path: &str) -> String {
    if path.is_empty() {
        return ".".to_string();
    }
    let absolute = path.starts_with('/');
    let trailing = path.ends_with('/');
    let mut out: Vec<&str> = Vec::new();
    for segment in path.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                if out.last().is_some_and(|last| *last != "..") {
                    out.pop();
                } else if !absolute {
                    out.push("..");
                }
            }
            other => out.push(other),
        }
    }
    let mut joined = out.join("/");
    if joined.is_empty() && !absolute {
        joined.push('.');
    }
    if trailing && !joined.is_empty() && joined != "." {
        joined.push('/');
    }
    if absolute { format!("/{joined}") } else if trailing && joined == "." { "./".to_string() } else { joined }
}

/// `path.join`.
pub fn join(parts: &[&str]) -> String {
    let joined = parts.iter().filter(|part| !part.is_empty()).copied().collect::<Vec<_>>().join("/");
    normalize(&joined)
}

pub fn is_absolute(path: &str) -> bool {
    path.starts_with('/')
}

/// `path.resolve(base, value)` при абсолютном `base`: без хвостового разделителя.
pub fn resolve(base: &str, value: &str) -> String {
    let joined = if is_absolute(value) { normalize(value) } else { normalize(&format!("{base}/{value}")) };
    if joined.len() > 1 { joined.trim_end_matches('/').to_string() } else { joined }
}

/// `path.dirname`.
pub fn dirname(path: &str) -> String {
    let trimmed = if path.len() > 1 { path.trim_end_matches('/') } else { path };
    match trimmed.rfind('/') {
        None => ".".to_string(),
        Some(0) => "/".to_string(),
        Some(index) => trimmed[..index].trim_end_matches('/').to_string().pipe_nonempty(),
    }
}

trait NonEmpty {
    fn pipe_nonempty(self) -> String;
}

impl NonEmpty for String {
    fn pipe_nonempty(self) -> String {
        if self.is_empty() { "/".to_string() } else { self }
    }
}

/// `path.basename`.
pub fn basename(path: &str) -> &str {
    let trimmed = if path.len() > 1 { path.trim_end_matches('/') } else { path };
    trimmed.rsplit('/').next().unwrap_or(trimmed)
}

/// `path.extname`: от последней точки имени; имя из одной ведущей точки расширения не имеет.
pub fn extname(path: &str) -> &str {
    let name = basename(path);
    match name.rfind('.') {
        Some(index) if index > 0 && name != ".." => &name[index..],
        _ => "",
    }
}

/// Развернуть `~` в начале пути.
pub fn expand_home(input: &str, home: &str) -> String {
    match input.strip_prefix('~') {
        Some("") => home.to_string(),
        Some(rest) if rest.starts_with('/') => join(&[home, &rest[1..]]),
        _ => input.to_string(),
    }
}

/// `path.relative` для двух абсолютных путей.
pub fn relative(from: &str, to: &str) -> String {
    let (from, to) = (resolve("/", from), resolve("/", to));
    let left: Vec<&str> = from.split('/').filter(|part| !part.is_empty()).collect();
    let right: Vec<&str> = to.split('/').filter(|part| !part.is_empty()).collect();
    let shared = left.iter().zip(&right).take_while(|(one, other)| one == other).count();
    let mut parts: Vec<&str> = vec![".."; left.len() - shared];
    parts.extend(&right[shared..]);
    parts.join("/")
}

/// Есть ли в пути знаки шаблона.
pub fn has_wildcard(path: &str) -> bool {
    path.contains(['*', '?', '['])
}

/// Закрывающая скобка к открывающей на месте `at` с учётом вложенных.
fn closing(chars: &[char], at: usize, (open, close): (char, char)) -> Option<usize> {
    let mut depth = 0;
    for (index, char) in chars.iter().enumerate().skip(at) {
        if *char == open {
            depth += 1;
        } else if *char == close {
            depth -= 1;
            if depth == 0 {
                return Some(index);
            }
        }
    }
    None
}

/// Части между разделителями верхнего уровня скобок.
fn split_outside(chars: &[char], separator: char, (open, close): (char, char)) -> Vec<String> {
    let (mut parts, mut depth) = (vec![String::new()], 0);
    for char in chars {
        depth += i32::from(*char == open) - i32::from(*char == close);
        if *char == separator && depth == 0 {
            parts.push(String::new());
        } else {
            parts.last_mut().expect("часть есть всегда").push(*char);
        }
    }
    parts
}

/// Раскрыть перечисления `{a,b}` и ряды `{1..3}`; скобки без них — обычные знаки.
fn expand_braces(pattern: &str) -> Vec<String> {
    const BRACES: (char, char) = ('{', '}');
    let chars: Vec<char> = pattern.chars().collect();
    for start in (0..chars.len()).filter(|index| chars[*index] == '{') {
        let Some(end) = closing(&chars, start, BRACES) else { continue };
        let inner = &chars[start + 1..end];
        let mut options = split_outside(inner, ',', BRACES);
        if options.len() == 1 {
            let text: String = inner.iter().collect();
            let Some((first, last)) = text.split_once("..").and_then(|(first, last)| Some((first.parse::<i64>().ok()?, last.parse::<i64>().ok()?))) else { continue };
            options = if first <= last { (first..=last).map(|number| number.to_string()).collect() } else { (last..=first).rev().map(|number| number.to_string()).collect() };
        }
        let (head, tail): (String, String) = (chars[..start].iter().collect(), chars[end + 1..].iter().collect());
        let tails = expand_braces(&tail);
        return options.iter().flat_map(|option| expand_braces(option)).flat_map(|option| tails.iter().map(|tail| format!("{head}{option}{tail}")).collect::<Vec<_>>()).collect();
    }
    vec![pattern.to_string()]
}

/// Класс `[…]` на месте `at`: запись регулярного выражения и место за ним; незакрытая скобка — обычный знак.
fn char_class(chars: &[char], at: usize) -> Option<(String, usize)> {
    let mut index = at + 1;
    let negated = matches!(chars.get(index), Some('!' | '^'));
    index += usize::from(negated);
    let first = index;
    let mut source = String::new();
    loop {
        match *chars.get(index)? {
            ']' if index > first => break,
            '[' if chars.get(index + 1) == Some(&':') => {
                let end = (index + 2..chars.len()).find(|end| chars[*end] == ':' && chars.get(end + 1) == Some(&']'))?;
                source.push_str(match chars[index + 2..end].iter().collect::<String>().as_str() {
                    "alnum" => "\\p{L}\\p{Nl}\\p{Nd}",
                    "alpha" => "\\p{L}\\p{Nl}",
                    "digit" => "\\p{Nd}",
                    "lower" => "\\p{Ll}",
                    "upper" => "\\p{Lu}",
                    "punct" => "\\p{P}",
                    "space" => "\\p{Z}\\t\\r\\n\\v\\f",
                    "word" => "\\p{L}\\p{Nl}\\p{Nd}\\p{Pc}",
                    "xdigit" => "A-Fa-f0-9",
                    _ => return None,
                });
                index = end + 2;
                continue;
            }
            '-' if index > first && chars.get(index + 1).is_some_and(|next| *next != ']') => source.push('-'),
            char => {
                if "\\[]^-".contains(char) {
                    source.push('\\');
                }
                source.push(char);
            }
        }
        index += 1;
    }
    Some((format!("[{}{source}]", if negated { "^" } else { "" }), index + 1))
}

/// Имя в шаблоне как регулярное выражение: `*`, `?`, классы и группы `@(a|b)`.
fn name_source(chars: &[char]) -> String {
    const PARENS: (char, char) = ('(', ')');
    let mut source = String::new();
    let mut index = 0;
    while index < chars.len() {
        let char = chars[index];
        if "?*+@!".contains(char) && chars.get(index + 1) == Some(&'(')
            && let Some(end) = closing(chars, index + 1, PARENS)
        {
            let options = split_outside(&chars[index + 2..end], '|', PARENS).iter().map(|option| name_source(&option.chars().collect::<Vec<_>>())).collect::<Vec<_>>().join("|");
            if char == '!' {
                let rest = name_source(&chars[end + 1..]);
                return format!("{source}(?:(?!(?:{options}){rest}$).*?){rest}");
            }
            source.push_str(&format!("(?:{options}){}", if char == '@' { String::new() } else { char.to_string() }));
            index = end + 1;
            continue;
        }
        if char == '['
            && let Some((class, next)) = char_class(chars, index)
        {
            source.push_str(&class);
            index = next;
            continue;
        }
        match char {
            '*' => source.push_str(".*"),
            '?' => source.push('.'),
            _ => {
                if ".+^${}()|[]\\/".contains(char) {
                    source.push('\\');
                }
                source.push(char);
            }
        }
        index += 1;
    }
    source
}

/// Пути файловой системы, подходящие под шаблон, по возрастанию — как `globSync` у Node: перечисления
/// `{a,b}`, классы `[a-z]`, `**` — любая глубина без ссылок на каталоги. Имя с точки шаблон выбирает, только
/// назвав точку сам, а на macOS регистр не различается. Относительный шаблон считается от `cwd`
/// и даёт относительные пути.
pub fn glob_files(pattern: &str, cwd: &str) -> Vec<String> {
    fn names(dir: &str) -> Vec<(String, std::fs::FileType)> {
        std::fs::read_dir(dir).into_iter().flatten().flatten().filter_map(|entry| Some((entry.file_name().into_string().ok()?, entry.file_type().ok()?))).collect()
    }
    fn walk(at: &str, parts: &[&str], real: &dyn Fn(&str) -> String, found: &mut std::collections::BTreeSet<String>) {
        let Some((part, rest)) = parts.split_first() else {
            if std::fs::symlink_metadata(real(at)).is_ok() {
                found.insert(at.to_string());
            }
            return;
        };
        let below = |name: &str| if at.is_empty() { name.to_string() } else { join(&[at, name]) };
        if *part == "**" {
            walk(if at.is_empty() && rest.is_empty() { "." } else { at }, rest, real, found);
            for (name, kind) in names(&real(at)).into_iter().filter(|(name, _)| !name.starts_with('.')) {
                if kind.is_dir() {
                    walk(&below(&name), parts, real, found);
                } else if rest.is_empty() {
                    found.insert(below(&name));
                }
            }
        } else if part.is_empty() || !has_wildcard(part) && !part.contains('(') {
            // Пустая часть — косая черта в конце: шаблон просит каталог.
            if !part.is_empty() {
                walk(&below(part), rest, real, found);
            } else if std::path::Path::new(&real(at)).is_dir() {
                walk(at, rest, real, found);
            }
        } else if let Ok(regex) = regress::Regex::with_flags(&format!("^(?:{})$", name_source(&part.chars().collect::<Vec<_>>())), if cfg!(target_os = "macos") { "ius" } else { "us" }) {
            for (name, _) in names(&real(at)).iter().filter(|(name, _)| (!name.starts_with('.') || part.starts_with('.')) && regex.find(name).is_some()) {
                walk(&below(name), rest, real, found);
            }
        }
    }
    let real = |path: &str| resolve(cwd, path);
    let mut found = std::collections::BTreeSet::new();
    for pattern in expand_braces(pattern) {
        let (root, parts) = pattern.strip_prefix('/').map_or(("", pattern.as_str()), |rest| ("/", rest));
        walk(root, &parts.split('/').collect::<Vec<_>>(), &real, &mut found);
    }
    found.into_iter().collect()
}

/// Прочитать файл текстом; отказ — словами Node, чтобы сообщения совпадали с прежним движком.
pub fn read_text(path: &str) -> Result<String, String> {
    std::fs::read_to_string(path).map_err(|error| match error.kind() {
        std::io::ErrorKind::NotFound => format!("ENOENT: no such file or directory, open '{path}'"),
        std::io::ErrorKind::IsADirectory => "EISDIR: illegal operation on a directory, read".to_string(),
        std::io::ErrorKind::PermissionDenied => format!("EACCES: permission denied, open '{path}'"),
        _ => error.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Ожидания сняты с `globSync` Node 26.
    #[test]
    fn a_pattern_selects_the_same_files_as_in_node() {
        let root = std::env::temp_dir().join(format!("burnex-glob-{}", std::process::id()));
        for file in ["a.md", "c.txt", ".hid.md", "x[1].md", "d/e.md", "d/f.ts", "d/.g/h.md", "d/i/j.md", "k{l}.md", "1.md", "ab.md"] {
            let path = root.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "").unwrap();
        }
        let cwd = root.to_string_lossy().into_owned();
        for (pattern, expected) in [
            ("[a-c]*", vec!["a.md", "ab.md", "c.txt"]),
            ("[!a]*.md", vec!["1.md", "k{l}.md", "x[1].md"]),
            ("x[[]1].md", vec!["x[1].md"]),
            ("[[:digit:]].md", vec!["1.md"]),
            ("{a,c}.*", vec!["a.md", "c.txt"]),
            ("{{a,1},c}.*", vec!["1.md", "a.md", "c.txt"]),
            ("{d/,}[ae]*.md", vec!["a.md", "ab.md", "d/e.md"]),
            ("*{1..2}.md", vec!["1.md"]),
            ("k{l}.*", vec!["k{l}.md"]),
            ("{a}*", vec![]),
            ("*{a", vec![]),
            ("[a", vec![]),
            ("d/**/*.{md,ts}", vec!["d/e.md", "d/f.ts", "d/i/j.md"]),
            ("**/[hj].md", vec!["d/i/j.md"]),
            ("d/**", vec!["d", "d/e.md", "d/f.ts", "d/i", "d/i/j.md"]),
            ("{.hid,a}*", vec![".hid.md", "a.md", "ab.md"]),
            (".*", vec![".hid.md"]),
            ("+(a|b).*", vec!["a.md", "ab.md"]),
            ("!(a).md", vec!["1.md", "ab.md", "k{l}.md", "x[1].md"]),
            ("d/../[a].md", vec!["a.md"]),
            ("*/", vec!["d"]),
        ] {
            assert_eq!(glob_files(pattern, &cwd), expected, "{pattern}");
        }
        std::fs::remove_dir_all(root).unwrap();
    }
}
