//! Контекст шага агента: файлы и тексты, которые движок кладёт в запрос перед словами шага.
//! Перенос `domain/context/assemble.ts`.

use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};

use anyhow::Result;
use burnex_base::Fault;
use burnex_base::units::format_tokens;
use burnex_document::model::{ContextEntry, KnowledgeSelector};
use burnex_knowledge::{KnowledgeSource, Selector};
use serde_json::{Value, json};

/// Что собрать.
pub struct Sources<'a> {
    pub workspace: &'a Path,
    /// Уровни по порядку: имя уровня и его записи.
    pub levels: Vec<(String, &'a [ContextEntry])>,
    /// Выходы работ выше по графу: путь артефакта и его текст.
    pub upstream: Vec<(String, String)>,
    pub exclude: &'a [String],
    pub deny: &'a [String],
    pub inline_threshold: f64,
    pub max_tokens: f64,
    /// Предел выдержки движка, когда она есть в контексте.
    pub note_max_tokens: Option<f64>,
    /// Источник знания работы, если практика памяти объявлена.
    pub knowledge: Option<&'a dyn KnowledgeSource>,
}

/// Собранный контекст: текст для запроса и записи отчёта `context.json`.
pub struct Assembled {
    pub text: String,
    pub entries: Vec<Value>,
    pub total_tokens: f64,
}

/// Что сборка сообщает по ходу, до своего итога или отказа.
pub enum Note<'n> {
    /// Файл не попал в контекст по запрету: путь и сработавший шаблон.
    Denied(&'n str, &'n str),
    /// Файл переведён из вставки в ссылку ради предела: путь и размер.
    Downgraded(&'n str, f64),
}

struct Item {
    origin: String,
    origins: Vec<String>,
    /// Путь файла; у текста его нет.
    path: Option<String>,
    /// Идентификатор единицы знания, если запись пришла от источника: отчёт называет её им.
    knowledge_id: Option<String>,
    content: String,
    tokens: f64,
    pinned: bool,
    inline: bool,
}

impl Item {
    /// Сколько записи стоит в запросе: вставка — её текст, ссылка — строка с путём.
    fn cost(&self) -> f64 {
        if self.inline { self.tokens } else { estimate_tokens(self.path.as_deref().unwrap_or_default()) + 8.0 }
    }
}

/// Оценка размера текста: четыре знака ASCII либо два прочих на единицу.
pub(crate) fn estimate_tokens(text: &str) -> f64 {
    let ascii = text.chars().filter(char::is_ascii).count() as f64;
    let other = text.chars().count() as f64 - ascii;
    (ascii / 4.0 + other / 2.0).ceil()
}

/// Класс `[…]` шаблона как класс регулярного выражения и число его знаков. Незакрытая скобка — просто знак.
fn class(rest: &[char]) -> Option<(String, usize)> {
    let negated = matches!(rest.get(1), Some('!' | '^'));
    let start = 1 + usize::from(negated);
    // `]` сразу после открытия — знак класса, а не его конец.
    let end = start + 1 + rest.get(start + 1..)?.iter().position(|symbol| *symbol == ']')?;
    let inner: String = rest[start..end].iter().flat_map(|symbol| ['[', ']', '\\', '^'].contains(symbol).then_some('\\').into_iter().chain([*symbol])).collect();
    Some((format!("(?!/)[{}{inner}]", if negated { "^" } else { "" }), end + 1))
}

/// Развернуть перечисления `{a,b}` шаблона, вложенные тоже. Скобки без запятой — просто знаки.
fn braces(pattern: &str) -> Vec<String> {
    for (open, _) in pattern.match_indices('{') {
        let (mut depth, mut cuts) = (0, vec![open]);
        for (index, symbol) in pattern[open..].char_indices().map(|(index, symbol)| (open + index, symbol)) {
            match symbol {
                '{' => depth += 1,
                '}' => depth -= 1,
                ',' if depth == 1 => cuts.push(index),
                _ => {}
            }
            if depth == 0 {
                cuts.push(index);
                break;
            }
        }
        if depth == 0 && cuts.len() > 2 {
            let (head, tail) = (&pattern[..open], &pattern[cuts[cuts.len() - 1] + 1..]);
            return cuts.windows(2).flat_map(|pair| braces(&format!("{head}{}{tail}", &pattern[pair[0] + 1..pair[1]]))).collect();
        }
    }
    vec![pattern.to_string()]
}

/// Есть ли в шаблоне диапазон `{1..3}`: его сборка не раскрывает.
pub fn has_range(pattern: &str) -> bool {
    is_pattern(pattern) && pattern.split('{').skip(1).any(|rest| rest.split(['}', ',', '{']).next().is_some_and(|inner| inner.contains("..") && !inner.contains('/')))
}

/// Шаблон путей как регулярное выражение: `**/` — любые каталоги, `*` и `?` не переходят границу каталога.
/// `files` — правила выбора файлов: класс `[…]` и, на macOS, имена без учёта регистра; шаблоны запретов их не знают.
fn glob(pattern: &str, files: bool) -> Option<regress::Regex> {
    let chars: Vec<char> = pattern.chars().collect();
    let mut source = String::from("^");
    let mut index = 0;
    while index < chars.len() {
        match chars[index] {
            '*' if chars.get(index + 1) == Some(&'*') => {
                let slash = chars.get(index + 2) == Some(&'/');
                source.push_str(if slash { "(?:.*/)?" } else { ".*" });
                index += if slash { 2 } else { 1 };
            }
            '*' => source.push_str("[^/]*"),
            '?' => source.push_str("[^/]"),
            '[' if files && let Some((text, length)) = class(&chars[index..]) => {
                source.push_str(&text);
                index += length - 1;
            }
            other => {
                if ".+^${}()|[]\\".contains(other) {
                    source.push('\\');
                }
                source.push(other);
            }
        }
        index += 1;
    }
    source.push('$');
    regress::Regex::with_flags(&source, if files && cfg!(target_os = "macos") { "i" } else { "" }).ok()
}

/// Первый шаблон, под который подходит путь.
fn matching<'p>(path: &str, patterns: &'p [String]) -> Option<&'p String> {
    let normalized = path.replace('\\', "/");
    let normalized = normalized.strip_prefix("./").unwrap_or(&normalized);
    patterns.iter().find(|pattern| glob(pattern, false).is_some_and(|regex| regex.find(normalized).is_some()))
}

/// Путь без `.` и `..`: файл, названный двумя способами, считается одним.
fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

/// Есть ли в шаблоне знаки подстановки.
pub(crate) fn is_pattern(path: &str) -> bool {
    path.contains(['*', '?', '['])
}

/// Файлы рабочего дерева под запись: путь как есть либо всё, что выбирает шаблон.
fn expand(pattern: &str, workspace: &Path) -> Vec<PathBuf> {
    if !is_pattern(pattern) {
        return vec![normalize(&workspace.join(pattern))];
    }
    let mut found: Vec<PathBuf> = braces(pattern).iter().flat_map(|pattern| select(pattern, workspace)).collect();
    found.sort_by(|left, right| left.to_string_lossy().cmp(&right.to_string_lossy()));
    found.dedup();
    found
}

/// Файлы под шаблон без перечислений. Имена с точки в начале шаблон не выбирает, как и у движка.
fn select(pattern: &str, workspace: &Path) -> Vec<PathBuf> {
    if !is_pattern(pattern) {
        return Some(normalize(&workspace.join(pattern))).filter(|path| path.is_file()).into_iter().collect();
    }
    // Обход идёт от постоянной части шаблона: она может лежать вне рабочего дерева и называть каталоги с точки.
    let parts: Vec<&str> = pattern.split('/').collect();
    let fixed = parts.iter().take_while(|part| !is_pattern(part)).count();
    let base = normalize(&workspace.join(if pattern.starts_with('/') && fixed == 1 { "/".to_string() } else { parts[..fixed].join("/") }));
    let Some(regex) = glob(&parts[fixed..].join("/"), true) else { return Vec::new() };
    let mut found = Vec::new();
    let mut pending = vec![base.clone()];
    while let Some(dir) = pending.pop() {
        for entry in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            if entry.file_name().to_string_lossy().starts_with('.') {
                continue;
            }
            let path = entry.path();
            match std::fs::metadata(&path) {
                Ok(meta) if meta.is_dir() && !entry.file_type().is_ok_and(|kind| kind.is_symlink()) => pending.push(path),
                Ok(meta) if meta.is_file() => {
                    let relative = path.strip_prefix(&base).unwrap_or(&path).to_string_lossy().replace('\\', "/");
                    if regex.find(&relative).is_some() {
                        found.push(path);
                    }
                }
                _ => {}
            }
        }
    }
    found
}

/// Как запись объявила файл: 2 — вставить всегда, 1 — вставить, если невелик, 0 — сослаться.
fn strength(mode: &str, tokens: f64, inline_threshold: f64) -> u8 {
    match mode {
        "inline" => 2,
        "reference" => 0,
        _ => u8::from(tokens <= inline_threshold),
    }
}

/// Пути материалов из файла записи пункта: `goal`, затем `details`.
pub fn item_ref_paths(record: &str, workspace: &Path) -> Result<Vec<PathBuf>, Fault> {
    let file = workspace.join(record);
    let refused = |message: String| Err(Fault::new(message).file(Some(&normalize(&file).to_string_lossy())));
    let Some(value) = std::fs::read_to_string(&file).ok().and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok()) else {
        return refused(format!("Запись item_refs не прочитана или не разобрана: {record}"));
    };
    let Some(fields) = value.as_object() else { return refused(format!("Запись item_refs не является JSON-объектом: {record}")) };
    let goal = match fields.get("goal") {
        None => None,
        Some(serde_json::Value::String(goal)) => Some(goal.as_str()),
        Some(_) => return refused(format!("Запись item_refs {record}: goal должен быть строкой")),
    };
    let details: Vec<&str> = match fields.get("details") {
        None => Vec::new(),
        Some(serde_json::Value::Array(items)) if items.iter().all(serde_json::Value::is_string) => items.iter().filter_map(serde_json::Value::as_str).collect(),
        Some(_) => return refused(format!("Запись item_refs {record}: details должен быть перечнем строк")),
    };
    goal.into_iter()
        .chain(details)
        .filter(|path| !path.is_empty())
        .map(|path| {
            if Path::new(path).is_absolute() || path.split('/').any(|segment| segment == "..") {
                refused(format!("Запись item_refs {record}: путь «{path}» абсолютный или выходит за корень сегментом .."))?;
            }
            let absolute = workspace.join(path);
            if !absolute.is_file() {
                return Err(Fault::new(format!("Файл, названный записью item_refs, не найден: {path}")).file(Some(&normalize(&absolute).to_string_lossy())).hint(format!("Запись {record}; пути отсчитываются от рабочей директории шага")));
            }
            Ok(absolute)
        })
        .collect()
}

/// Повторное объявление записи: уровень дописывается, способ передачи поднимается только более сильным объявлением.
fn merge(existing: &mut Item, origin: &str, mode: &str, inline_threshold: f64) {
    if !existing.origins.iter().any(|known| known == origin) {
        existing.origins.push(origin.to_string());
    }
    let declared = strength(mode, existing.tokens, inline_threshold);
    if declared > if existing.inline { 1 + u8::from(existing.pinned) } else { 0 } {
        existing.pinned = declared == 2;
        existing.inline = declared != 0;
    }
}

/// Путь относительно рабочего дерева; путь вне его называется как есть.
fn relative_to(path: &Path, workspace: &Path) -> String {
    path.strip_prefix(workspace).ok().filter(|rest| !rest.as_os_str().is_empty()).map_or_else(|| path.to_string_lossy().into_owned(), |rest| rest.to_string_lossy().replace('\\', "/"))
}

/// Отказ сборки причиной шага: одно сообщение, без места и подсказки.
pub(crate) fn worded(error: anyhow::Error) -> anyhow::Error {
    match error.downcast_ref::<Fault>() {
        Some(fault) => anyhow::anyhow!("{}", fault.message),
        None => error,
    }
}

/// Запись знания: отобранное источником проходит запрет, порог вставки, общий предел и склейку,
/// как файловая запись. `context_exclude` к знанию не применяется: он исключает пути, а знание объявлено селектором.
fn knowledge(selector: &KnowledgeSelector, budget: Option<f64>, origin: &str, sources: &Sources, items: &mut Vec<Item>, denied_keys: &mut HashSet<PathBuf>, note: &mut dyn FnMut(Note) -> Result<()>) -> Result<()> {
    let Some(source) = sources.knowledge else { return Err(Fault::new("Запись контекста knowledge объявлена без источника знания").hint("Объявите project.knowledge в .burnex/config.yml").into()) };
    let selector = match selector {
        KnowledgeSelector::Index => Selector::Index,
        KnowledgeSelector::Scope { scope } => Selector::Scope { scope: scope.clone(), budget },
        KnowledgeSelector::Id { id } => Selector::Id { id: id.clone(), budget },
    };
    for entry in source.select(&selector)? {
        let Some(path) = &entry.path else {
            // Знание без файла склеивается по идентификатору: оглавление, объявленное на двух уровнях, уходит агенту один раз.
            if let Some(existing) = items.iter_mut().find(|item| item.path.is_none() && item.knowledge_id.as_deref() == Some(entry.id.as_str())) {
                merge(existing, origin, "auto", sources.inline_threshold);
                continue;
            }
            items.push(Item { origin: origin.to_string(), origins: vec![origin.to_string()], path: None, knowledge_id: Some(entry.id), content: entry.text.unwrap_or_default(), tokens: entry.tokens, pinned: true, inline: true });
            continue;
        };
        let absolute = normalize(&sources.workspace.join(path));
        let relative = relative_to(&absolute, sources.workspace);
        if let Some(pattern) = matching(&relative, sources.deny) {
            if denied_keys.insert(absolute.clone()) {
                note(Note::Denied(&relative, pattern))?;
            }
            continue;
        }
        if let Some(existing) = items.iter_mut().find(|item| item.path.as_deref() == Some(relative.as_str())) {
            merge(existing, origin, "auto", sources.inline_threshold);
            continue;
        }
        let Ok(content) = std::fs::read_to_string(&absolute) else { return Err(Fault::new(format!("Источник знания назвал нечитаемый файл: {relative}")).file(Some(&absolute.to_string_lossy())).into()) };
        let tokens = estimate_tokens(&content);
        items.push(Item { origin: origin.to_string(), origins: vec![origin.to_string()], path: Some(relative), knowledge_id: Some(entry.id), content, tokens, pinned: false, inline: tokens <= sources.inline_threshold });
    }
    Ok(())
}

pub fn assemble(sources: &Sources, note: &mut dyn FnMut(Note) -> Result<()>) -> Result<Assembled> {
    let mut items: Vec<Item> = Vec::new();
    let mut denied_keys: HashSet<PathBuf> = HashSet::new();
    for (path, content) in &sources.upstream {
        if items.iter().any(|item| item.path.as_deref() == Some(path.as_str())) {
            continue;
        }
        items.push(Item { origin: "upstream".to_string(), origins: vec!["upstream".to_string()], path: Some(path.clone()), knowledge_id: None, content: content.clone(), tokens: estimate_tokens(content), pinned: false, inline: true });
    }
    for (origin, entries) in &sources.levels {
        for entry in *entries {
            let (paths, mode) = match entry {
                ContextEntry::Text { text } => {
                    items.push(Item { origin: origin.clone(), origins: vec![origin.clone()], path: None, knowledge_id: None, content: text.clone(), tokens: estimate_tokens(text), pinned: true, inline: true });
                    continue;
                }
                ContextEntry::Path { path: pattern, mode, required } => {
                    let paths = expand(pattern, sources.workspace);
                    if *required == Some(true) && paths.is_empty() {
                        return Err(Fault::new(format!("Обязательная запись контекста не дала ни одного файла: {pattern}")).hint("Запись объявлена required: true — проверьте путь или снимите требование").into());
                    }
                    (paths, mode.as_str())
                }
                // Каждый путь записи пункта идёт дальше, как файл записи `path`.
                ContextEntry::ItemRefs { path, mode } => (item_ref_paths(path, sources.workspace)?, mode.as_str()),
                ContextEntry::Knowledge { selector, budget } => {
                    knowledge(selector, budget.map(|budget| budget.0), origin, sources, &mut items, &mut denied_keys, note)?;
                    continue;
                }
            };
            for path in paths {
                // Путь вне рабочего дерева называется как есть.
                let relative = relative_to(&path, sources.workspace);
                if let Some(pattern) = matching(&relative, sources.deny) {
                    if denied_keys.insert(path.clone()) {
                        note(Note::Denied(&relative, pattern))?;
                    }
                    continue;
                }
                // Контекст профиля `context_exclude` шага не снимает.
                if !origin.starts_with("profile:") && matching(&relative, sources.exclude).is_some() {
                    continue;
                }
                // Файл, объявленный на нескольких уровнях, входит один раз, по самому сильному объявлению.
                if let Some(existing) = items.iter_mut().find(|item| item.path.as_deref() == Some(relative.as_str())) {
                    merge(existing, origin, mode, sources.inline_threshold);
                    continue;
                }
                let Ok(content) = std::fs::read_to_string(&path) else { return Err(Fault::new(format!("Не удалось прочитать файл контекста: {relative}")).file(Some(&path.to_string_lossy())).into()) };
                let tokens = estimate_tokens(&content);
                let declared = strength(mode, tokens, sources.inline_threshold);
                items.push(Item { origin: origin.clone(), origins: vec![origin.clone()], path: Some(relative), knowledge_id: None, content, tokens, pinned: declared == 2, inline: declared != 0 });
            }
        }
    }

    // Заведомо противоречивая настройка ловится раньше настоящего размера.
    if let Some(note) = sources.note_max_tokens.filter(|note| sources.max_tokens < *note) {
        return Err(Fault::new(format!("Предел контекста шага меньше предела выдержки: {} против {}", format_tokens(sources.max_tokens), format_tokens(note))).hint("Поднимите context_max_tokens или снизьте context.note_max_tokens").into());
    }
    // Предел: сначала в ссылки уходят самые большие вставки, не закреплённые объявлением.
    let total = |items: &[Item]| items.iter().map(Item::cost).sum::<f64>();
    if total(&items) > sources.max_tokens {
        let mut order: Vec<usize> = (0..items.len()).filter(|index| items[*index].inline && !items[*index].pinned && items[*index].path.is_some()).collect();
        order.sort_by(|left, right| items[*right].tokens.total_cmp(&items[*left].tokens));
        for index in order {
            items[index].inline = false;
            note(Note::Downgraded(items[index].path.as_deref().unwrap_or_default(), items[index].tokens))?;
            if total(&items) <= sources.max_tokens {
                break;
            }
        }
        if total(&items) > sources.max_tokens {
            let over = format!("Контекст шага превышает предел: {} против {}", format_tokens(total(&items)), format_tokens(sources.max_tokens));
            items.sort_by(|left, right| right.tokens.total_cmp(&left.tokens));
            let biggest: Vec<String> = items.iter().take(3).map(|item| format!("{} ({})", item.path.as_deref().unwrap_or("текст"), format_tokens(item.tokens))).collect();
            return Err(Fault::new(over).hint(format!("Крупнейшие записи: {}. Поднимите context_max_tokens или сузьте контекст", biggest.join(", "))).into());
        }
    }

    let mut blocks: Vec<String> = Vec::new();
    let mut last_origin = None;
    for item in &items {
        if last_origin != Some(&item.origin) {
            blocks.push(format!("## {}", match item.origin.as_str() {
                "upstream" => "Результаты предыдущих работ".to_string(),
                "pipeline" => "Контекст пайплайна".to_string(),
                "job" => "Контекст работы".to_string(),
                origin => origin.strip_prefix("profile:").map_or_else(|| "Контекст шага".to_string(), |name| format!("Контекст профиля {name}")),
            }));
            last_origin = Some(&item.origin);
        }
        blocks.push(match &item.path {
            None => item.content.trim_end().to_string(),
            Some(path) if !item.inline => format!("Файл {path} — прочитай сам, если понадобится."),
            Some(path) => format!("### {path}\n\n{}", item.content.trim_end()),
        });
    }
    let text = if blocks.is_empty() { String::new() } else { format!("{}\n\nРабочая директория: {}\n", blocks.join("\n\n"), sources.workspace.display()) };
    let entries = items
        .iter()
        .map(|item| {
            let mut entry = json!({ "origin": item.origin, "kind": if item.knowledge_id.is_some() { "knowledge" } else if item.path.is_some() { "path" } else { "text" } });
            if let Some(id) = &item.knowledge_id {
                entry["id"] = json!(id);
            }
            if let Some(path) = &item.path {
                entry["path"] = json!(path);
            }
            entry["mode"] = json!(if item.inline { "inline" } else { "reference" });
            entry["tokens"] = json!(burnex_base::units::Num(item.cost()));
            if item.origins.len() > 1 {
                entry["declared_in"] = json!(item.origins);
            }
            entry
        })
        .collect();
    Ok(Assembled { text, entries, total_tokens: total(&items) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_are_estimated_and_globs_stay_inside_a_directory() {
        assert_eq!(estimate_tokens("abcde"), 2.0);
        assert_eq!(estimate_tokens("привет"), 3.0);
        let matches = |pattern: &str, path: &str| glob(pattern, true).unwrap().find(path).is_some();
        assert!(matches("docs/*.md", "docs/a.md"));
        assert!(!matches("docs/*.md", "docs/deep/a.md"));
        assert!(matches("docs/**/*.md", "docs/a.md"));
        assert!(matches("docs/**/*.md", "docs/deep/a.md"));
        assert!(matches("secret/**", "secret/key.md"));
        assert!(!matches("a.b", "aXb"));
        assert!(matches("[ab]*.md", "b1.md") && !matches("[ab]*.md", "c.md"));
        assert!(matches("[!a-c].md", "d.md") && !matches("[!a-c].md", "b.md") && !matches("a[!b]c", "a/c"));
        assert!(matches("[]x].md", "].md") && matches("[x", "[x"));
        assert_eq!(braces("d/{a,b{1,2}}/*.md"), ["d/a/*.md", "d/b1/*.md", "d/b2/*.md"]);
        assert_eq!(braces("{a}/{b,}/*"), ["{a}/b/*", "{a}//*"]);
        assert!(has_range("{1..3}/*") && !has_range("{../a,b}/*") && !has_range("{a,b}*"));
    }
}
