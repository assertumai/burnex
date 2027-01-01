//! Команда `migrate-stepcast`: отсылки на прежнее имя движка в проекте и доме. Только чтение.

use std::fs;
use std::path::Path;

use anyhow::Result;
use burnex_base::cli::{CONFIG_ERROR, parse};
use burnex_document::config::resolve::home_root;
use burnex_document::paths::{relative, resolve};
use indexmap::IndexMap;
use regress::Regex;
use serde::Serialize;
use serde_json::{Value, json};

#[derive(Serialize)]
struct Finding {
    /// Файл или каталог относительно корня проекта; `~` — домашний каталог.
    #[serde(rename = "where")]
    place: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    line: Option<usize>,
    found: String,
    fix: String,
}

const CLI_COMMANDS: &str = "run|resume|diff|decide|propose|widgets|apply|lint|status|logs|config|schema|plugins|package|gc|init|context|up|down|update|usage|backlog|knowledge|data|merge-lanes|assert-clean|project|migrate-stepcast";

/// Отсылка и её замена; `$1` — первая группа образца.
const RULES: [(&str, &str); 10] = [
    (r"\bSTEPCAST_([A-Z0-9_]+)", "BURNEX_$1"),
    (r"ai\.stepcast\.daemon", "ai.burnex.daemon"),
    (r"node_modules\/stepcast\b", "node_modules/burnex"),
    (r"@stepcast\/(slots|ui)\b", "@burnex/$1"),
    (r"(?<![\w@./-])stepcast\/(plugin|pipeline|step|backends)\b", "burnex/$1"),
    (r"\bstepcast:([a-z][a-z0-9-]*)", "burnex:$1"),
    (r"Bash\(stepcast\b", "Bash(burnex"),
    (r"(?<![\w./-])stepcast (?=(?:COMMANDS)\b)", "burnex "),
    (r#"(?<![\w-])\.stepcast(?=[\/\\'"`\s)]|$)"#, ".burnex"),
    (r"(?<![\w./-])stepcast\.yml\b", "burnex.yml"),
];

const TEXT_EXTENSIONS: [&str; 26] = [
    "yml", "yaml", "md", "txt", "json", "mjs", "cjs", "js", "ts", "tsx", "jsx", "sh", "bash", "zsh", "env", "toml", "ini", "cfg", "py", "rb", "gitignore", "plist", "xml",
    // Имена без расширения.
    "Makefile", "Dockerfile", "README",
];
const SKIPPED_DIRS: [&str; 7] = ["node_modules", "dist", "build", "out", "target", "coverage", "proposals"];
/// Скрытые каталоги, которые всё же читаются: кабинет и правила агентов. Остальные — чужие или служебные.
const READ_HIDDEN_DIRS: [&str; 5] = [".burnex", ".stepcast", ".agents", ".github", ".cursor"];
const MAX_FILE_BYTES: u64 = 1_000_000;

/// Вложенный репозиторий git — другой проект со своим переносом; архив openspec — история, которую не правят.
fn is_foreign_dir(dir: &Path, name: &str) -> bool {
    (name.starts_with('.') && !READ_HIDDEN_DIRS.contains(&name)) || SKIPPED_DIRS.contains(&name) || (name == "archive" && dir.ends_with("openspec/changes")) || dir.join(name).join(".git").exists()
}

fn is_text_file(name: &str) -> bool {
    match name.rsplit_once('.') {
        Some((_, extension)) => TEXT_EXTENSIONS[..23].contains(&extension),
        None => TEXT_EXTENSIONS[23..].contains(&name),
    }
}

fn rules() -> Result<Vec<(Regex, &'static str)>> {
    RULES.iter().map(|(pattern, fix)| Ok((Regex::new(&pattern.replace("COMMANDS", CLI_COMMANDS))?, *fix))).collect()
}

fn scan_text(root: &str, path: &Path, rules: &[(Regex, &str)], out: &mut Vec<Finding>) -> Result<()> {
    if fs::metadata(path).map_or(true, |meta| meta.len() > MAX_FILE_BYTES) {
        return Ok(());
    }
    let text = String::from_utf8_lossy(&fs::read(path)?).into_owned();
    if !text.contains("stepcast") && !text.contains("STEPCAST") {
        return Ok(());
    }
    let place = relative(root, &path.to_string_lossy());
    for (index, line) in text.split('\n').enumerate() {
        for (pattern, fix) in rules {
            for found in pattern.find_iter(line) {
                let group = found.group(1).map_or("", |range| &line[range]);
                out.push(Finding { place: place.clone(), line: Some(index + 1), found: line[found.range()].to_string(), fix: format!("→ {}", fix.replace("$1", group)) });
            }
        }
    }
    Ok(())
}

/// Кабинет и пайплайн проекта под прежними именами.
fn layout(root: &Path, out: &mut Vec<Finding>) {
    if root.join(".stepcast").exists() {
        let fix = if root.join(".burnex").exists() { "рядом уже есть .burnex/ — перенесите содержимое в него и удалите .stepcast/" } else { "git mv .stepcast .burnex" };
        out.push(Finding { place: ".stepcast/".to_string(), line: None, found: "кабинет проекта под прежним именем".to_string(), fix: fix.to_string() });
    }
    if root.join("stepcast.yml").exists() {
        let fix = if root.join("burnex.yml").exists() { "рядом уже есть burnex.yml — объедините и удалите stepcast.yml" } else { "git mv stepcast.yml burnex.yml" };
        out.push(Finding { place: "stepcast.yml".to_string(), line: None, found: "пайплайн по умолчанию под прежним именем".to_string(), fix: fix.to_string() });
    }
}

fn project(root: &str) -> Result<Vec<Finding>> {
    let rules = rules()?;
    let mut out = Vec::new();
    layout(Path::new(root), &mut out);
    let mut stack = vec![Path::new(root).to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else { continue };
        let mut entries: Vec<_> = entries.flatten().collect();
        entries.sort_by_key(fs::DirEntry::file_name);
        for entry in entries {
            let Ok(kind) = entry.file_type() else { continue };
            let name = entry.file_name().to_string_lossy().into_owned();
            if kind.is_dir() && !is_foreign_dir(&dir, &name) {
                stack.push(entry.path());
            } else if kind.is_file() && is_text_file(&name) {
                scan_text(root, &entry.path(), &rules, &mut out)?;
            }
        }
    }
    Ok(out)
}

fn home(user_home: &Path) -> Vec<Finding> {
    let mut out = Vec::new();
    if fs::symlink_metadata(user_home.join(".stepcast")).is_ok_and(|meta| meta.is_dir()) && !user_home.join(".burnex").exists() {
        let fix = "перенесёт сам install.sh, burnex up или burnex update (переименование + ссылка на прежнем месте)";
        out.push(Finding { place: "~/.stepcast".to_string(), line: None, found: "домашний каталог под прежним именем".to_string(), fix: fix.to_string() });
    }
    // Нечитаемый паспорт — забота `burnex update`, не этой проверки.
    let path = home_root(user_home).join("install.json");
    let passport = fs::read_to_string(&path).ok().and_then(|text| serde_json::from_str::<Value>(&text).ok()).unwrap_or_default();
    if passport["method"] == "npm" && passport["package"] == "stepcast" {
        let (path, from) = (path.to_string_lossy(), user_home.to_string_lossy());
        let inside = relative(&from, &path);
        let place = if inside.starts_with("..") { path.into_owned() } else { format!("~/{inside}") };
        out.push(Finding { place, line: None, found: "\"package\": \"stepcast\"".to_string(), fix: "→ \"package\": \"burnex\" — иначе burnex update поставит пакет под прежним именем".to_string() });
    }
    out
}

pub fn run(args: &[String], cwd: &Path) -> Result<i32> {
    let args = parse("migrate-stepcast", args)?;
    let root = resolve(&cwd.to_string_lossy(), args.positional(0).unwrap_or("."));
    let mut all = project(&root)?;
    let in_project = all.len();
    all.extend(home(&crate::checks::user_home()));
    let code = if all.is_empty() { 0 } else { CONFIG_ERROR };

    if args.on("json") {
        println!("{}", serde_json::to_string_pretty(&json!({ "root": root, "findings": all }))?);
        return Ok(code);
    }
    if all.is_empty() {
        println!("ok: отсылок на stepcast в {root} нет");
        return Ok(code);
    }
    if args.on("files") {
        // С чего начинать в большом проекте, где построчный перечень — тысячи строк.
        let mut counts: IndexMap<&str, usize> = IndexMap::new();
        all.iter().for_each(|finding| *counts.entry(&finding.place).or_default() += 1);
        counts.sort_by(|left, left_count, right, right_count| right_count.cmp(left_count).then_with(|| burnex_shellviews::packages::locale_compare(left, right)));
        counts.iter().for_each(|(place, count)| println!("{place}: {count}"));
    } else {
        for Finding { place, line, found, fix } in &all {
            println!("{place}{}: {found} {fix}", line.map(|line| format!(":{line}")).unwrap_or_default());
        }
    }
    let in_home = all.len() - in_project;
    println!("{root}: отсылок на stepcast {in_project}{}", if in_home == 0 { String::new() } else { format!(", домашний каталог {in_home}") });
    println!("Прежние имена движок читает ещё один выпуск; правьте по подсказкам выше, порядок — docs/release.md, «Переход со stepcast».");
    Ok(code)
}
