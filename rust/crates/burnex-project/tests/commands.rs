//! Команды `init` и `project repos`: тот же stdout, stderr, код выхода и те же
//! файлы, что у движка на Node. Команду Rust исполняет этот же файл, запущенный
//! дочерним процессом (`BURNEX_PROJECT_CHILD`): так перехватывается её вывод.

mod common;

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use common::{repo, root, write};
use serde_json::{Value, json};

/// Код, которым дочерний процесс сообщает «вызов ведёт движок».
const FOREIGN: i32 = 99;

type Outcome = (String, String, i32);

fn spawn(mut command: Command, home: &Path, cwd: &Path, stdin: Option<&str>) -> Outcome {
    command.current_dir(cwd).env_clear().env("PATH", std::env::var_os("PATH").unwrap()).env("HOME", home).env("LANG", "C.UTF-8");
    if command.get_program() != "node" {
        command.env("BURNEX_PROJECT_CHILD", "1");
    }
    command.stdin(if stdin.is_some() { Stdio::piped() } else { Stdio::null() }).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = command.spawn().unwrap();
    if let Some(text) = stdin {
        child.stdin.take().unwrap().write_all(text.as_bytes()).unwrap();
    }
    let output = child.wait_with_output().unwrap();
    (String::from_utf8_lossy(&output.stdout).into_owned(), String::from_utf8_lossy(&output.stderr).into_owned(), output.status.code().unwrap_or(-1))
}

fn node(home: &Path, cwd: &Path, args: &[&str], stdin: Option<&str>) -> Outcome {
    let mut command = Command::new("node");
    command.arg(repo().join("dist/src/bin.js")).args(args);
    spawn(command, home, cwd, stdin)
}

fn rust(home: &Path, cwd: &Path, args: &[&str], stdin: Option<&str>) -> Outcome {
    let mut command = Command::new(std::env::current_exe().unwrap());
    command.args(args);
    spawn(command, home, cwd, stdin)
}

/// Все файлы каталога: путь от корня → содержимое.
fn snapshot(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    fn walk(dir: &Path, base: &Path, found: &mut BTreeMap<PathBuf, Vec<u8>>) {
        for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                found.insert(path.strip_prefix(base).unwrap().join(""), Vec::new());
                walk(&path, base, found);
            } else {
                found.insert(path.strip_prefix(base).unwrap().to_path_buf(), fs::read(&path).unwrap());
            }
        }
    }
    let mut found = BTreeMap::new();
    walk(dir, dir, &mut found);
    found
}

fn restore(dir: &Path, files: &BTreeMap<PathBuf, Vec<u8>>) {
    fs::remove_dir_all(dir).unwrap();
    fs::create_dir_all(dir).unwrap();
    for (path, bytes) in files {
        if path.to_string_lossy().ends_with('/') {
            fs::create_dir_all(dir.join(path)).unwrap();
        } else {
            fs::create_dir_all(dir.join(path).parent().unwrap()).unwrap();
            fs::write(dir.join(path), bytes).unwrap();
        }
    }
}

/// Команда у Node и у Rust с одного и того же состояния каталога: сверяются вывод, код и файлы.
/// Каталог остаётся в состоянии после команды. `false` — Rust отдал вызов Node.
fn both(home: &Path, cwd: &Path, args: &[&str], stdin: Option<&str>) -> bool {
    let before = snapshot(cwd);
    let expected = node(home, cwd, args, stdin);
    let after = snapshot(cwd);
    restore(cwd, &before);
    let actual = rust(home, cwd, args, stdin);
    if actual.2 == FOREIGN {
        assert_eq!(snapshot(cwd), before, "{args:?}: отданный вызов не должен трогать файлы");
        restore(cwd, &after);
        return false;
    }
    assert_eq!(actual, expected, "{args:?}");
    assert_eq!(snapshot(cwd), after, "{args:?}: файлы");
    true
}

fn init(base: &Path, home: &Path) {
    let cwd = base.join("init");
    fs::create_dir_all(&cwd).unwrap();
    let led: Vec<bool> = [vec!["init"], vec!["init"], vec!["init", "--force"], vec!["init", "--force=false"]].iter().map(|args| both(home, &cwd, args, None)).collect();
    assert_eq!(led, [true; 4]);

    // `.gitignore`: без перевода строки в конце, уже со строкой, пустой.
    for (index, ignore) in ["node_modules", "a\n  .burnex/proposals/  \nb\n", ""].iter().enumerate() {
        let cwd = base.join(format!("ignore-{index}"));
        write(&cwd.join(".gitignore"), ignore);
        assert!(both(home, &cwd, &["init"], None));
    }

    // Практика памяти: развёртывание, повтор, занятые пути, существующая конфигурация, прежнее имя кабинета.
    let cwd = base.join("knowledge");
    fs::create_dir_all(&cwd).unwrap();
    for args in [vec!["init", "--knowledge", "fs"], vec!["init", "--knowledge=fs"], vec!["init", "--knowledge", "fs", "--force"], vec!["init", "--knowledge", "cmd"]] {
        assert!(both(home, &cwd, &args, None), "{args:?}");
    }
    for (index, config) in ["version: 1\nproject:\n  check: make\n", "project:\n\n   knowledge:\n    provider: fs\n", "# knowledge: позже\nversion: 1\n"].iter().enumerate() {
        let cwd = base.join(format!("config-{index}"));
        write(&cwd.join(if index == 0 { ".stepcast/config.yml" } else { ".burnex/config.yml" }), config);
        assert!(both(home, &cwd, &["init", "--knowledge", "fs"], None));
        assert!(both(home, &cwd, &["init", "--knowledge", "fs", "--force"], None));
    }
    // Ошибку в аргументах печатает движок.
    for args in [vec!["init", "лишнее"], vec!["init", "--help"], vec!["init", "--knowledge"], vec!["init", "--force=да"]] {
        assert!(!both(home, &base.join("init"), &args, None), "{args:?}");
    }
}

fn record(slug: &str, repos: &[&str]) -> Value {
    json!({ "details": [], "slug": slug, "title": "т", "why": "з", "done_when": "к", "group": slug, "track": "", "repos": repos, "needs": [], "goal": "" })
}

fn lane(slug: &str, repos: &[&str]) -> Value {
    json!({ "item": record(slug, repos), "filled": true, "slug": slug, "title": "т", "group": slug, "track": "" })
}

const ROOT_CONFIG: &str = "project:\n  check: npm run check\n  tools: [node, git]\n  spec:\n    dir: openspec/changes\n    rules: openspec/rules.md\n    tool: openspec\n    check: openspec validate \"$SPEC_CHANGE\" --strict\n";
const NESTED: &str = "  nested_repos:\n    - dir: backend\n      check: \"./gradlew check\"\n      tools: [java, git]\n      spec:\n        dir: docs/changes\n        rules: docs/spec-rules.md\n        tool: openspec\n        check: make spec-check\n    - web\n";

fn project(base: &Path, home: &Path) {
    let empty = json!({ "filled": false, "slug": "", "title": "", "group": "", "track": "", "item": null });
    let documents = [
        json!({ "lanes": { "b": lane("root-item", &[]), "2": lane("nested", &["backend"]), "a": empty, "1": lane("dot", &["."]) } }),
        json!({ "lanes": {} }),
        json!({ "lanes": { "a": lane("two", &["backend", "web"]) } }),
        json!({ "lanes": { "a": lane("bare", &["web"]) } }),
        json!({ "lanes": { "a": lane("ghost", &["nowhere"]) } }),
        json!({ "lanes": { "a": { "filled": true } } }),
        json!({ "lanes": { "a": lane("x", &[]) }, "extra": 1 }),
        json!({ "lanes": { "a": { "filled": "yes", "slug": "", "title": "", "group": "", "track": "", "item": null } } }),
        json!({ "lanes": { "a": { "filled": false, "slug": "", "title": "", "group": "", "track": "", "item": { "slug": 5 } } } }),
        json!([1, 2]),
    ];
    for (name, config) in [("full", format!("{ROOT_CONFIG}{NESTED}")), ("root", ROOT_CONFIG.to_string()), ("partial", "project:\n  check: make\n  nested_repos: [web]\n".to_string()), ("none", String::new())] {
        let cwd = base.join(name);
        fs::create_dir_all(cwd.join(".git")).unwrap();
        fs::create_dir_all(cwd.join("deep/dir")).unwrap();
        if !config.is_empty() {
            write(&cwd.join(".burnex/config.yml"), &config);
        }
        for (index, document) in documents.iter().enumerate() {
            let text = document.to_string();
            assert!(both(home, &cwd.join("deep/dir"), &["project", "repos"], Some(&text)), "{name}: {text}");
            write(&cwd.join("lanes.json"), &text);
            assert!(both(home, &cwd.join("deep"), &["project", "repos", "--file", "../lanes.json"], None), "{name}: файл {index}");
        }
        for stdin in ["", "  \n"] {
            assert!(both(home, &cwd, &["project", "repos"], Some(stdin)));
        }
        assert!(both(home, &cwd, &["project", "list"], None));
        assert!(both(home, &cwd, &["project"], None));
    }
    // Негодный JSON из стандартного ввода: код и первая часть сообщения те же, причина разбора — своими словами.
    let cwd = base.join("full");
    let (expected, actual) = (node(home, &cwd, &["project", "repos"], Some("{ нет")), rust(home, &cwd, &["project", "repos"], Some("{ нет")));
    assert_eq!((&actual.0, actual.2), (&expected.0, expected.2));
    assert!(actual.1.starts_with("ошибка: Документ дорожек не разбирается как JSON: ") && expected.1.starts_with("ошибка: Документ дорожек не разбирается как JSON: "), "{actual:?} {expected:?}");
    // Негодный JSON в файле, отсутствующий файл, ошибка в аргументах, чужой плагин — у движка.
    write(&cwd.join("bad.json"), "{ нет");
    for args in [vec!["project", "repos", "--file", "bad.json"], vec!["project", "repos", "--file", "absent.json"], vec!["project", "repos", "лишнее"], vec!["project", "repos", "--nope"]] {
        assert!(!both(home, &cwd, &args, None), "{args:?}");
    }
    write(&cwd.join(".burnex/config.yml"), "plugins:\n  - ./mine.mjs\n");
    assert!(!both(home, &cwd, &["project", "repos"], Some("{}")));
}

fn main() {
    if std::env::var_os("BURNEX_PROJECT_CHILD").is_some() {
        let args: Vec<String> = std::env::args().skip(1).collect();
        let home = PathBuf::from(std::env::var_os("HOME").unwrap());
        let cwd = std::env::current_dir().unwrap();
        let code = burnex_project::run(&args[0], &args[1..], &cwd, &home.join(".burnex")).unwrap();
        std::process::exit(code.unwrap_or(FOREIGN));
    }
    let dir = tempfile::tempdir().unwrap();
    let base = root(&dir);
    let home = base.join("home");
    fs::create_dir_all(&home).unwrap();
    init(&base, &home);
    println!("init: совпадает с Node");
    project(&base, &home);
    println!("project repos: совпадает с Node");
}
