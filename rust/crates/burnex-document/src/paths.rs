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

/// Пути файловой системы, подходящие под шаблон, по возрастанию.
pub fn glob_files(pattern: &str) -> Vec<String> {
    fn walk(dir: &str, pattern: &str, depth: Option<usize>, found: &mut Vec<String>) {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let Ok(name) = entry.file_name().into_string() else { continue };
            let path = join(&[dir, &name]);
            if crate::glob::matches_glob(&path, pattern) {
                found.push(path.clone());
            }
            if depth != Some(0) && entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                walk(&path, pattern, depth.map(|left| left - 1), found);
            }
        }
    }
    let segments: Vec<&str> = pattern.split('/').collect();
    let fixed = segments.iter().take_while(|segment| !has_wildcard(segment)).count();
    let root = match segments[..fixed].join("/") {
        root if root.is_empty() && pattern.starts_with('/') => "/".to_string(),
        root if root.is_empty() => ".".to_string(),
        root => root,
    };
    let depth = (!pattern.contains("**")).then(|| segments.len().saturating_sub(fixed + 1));
    let mut found = Vec::new();
    walk(&root, pattern, depth, &mut found);
    found.sort();
    found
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
