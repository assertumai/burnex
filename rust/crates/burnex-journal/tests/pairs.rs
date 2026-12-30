//! Парный прогон: один пайплайн ведут два исполнителя, каталоги прогонов
//! сравниваются после нормализации времени, идентификаторов, PID, длительностей
//! и хешей (что именно стирается — см. `Normalizer`). Сценарии лежат в `rust/pairs/scenarios`, агента подменяет программа
//! `rust/pairs/agent/claude`.
//!
//! Первый исполнитель — нынешний движок (`node dist/src/bin.js`). Второй задаётся
//! переменной `BURNEX_PAIR_EXECUTOR` (командная строка). Пока она не задана,
//! вторым идёт тот же движок: так проверяется само средство — прогон обязан
//! повторяться, а нормализация покрывать всё, что меняется от запуска к запуску.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::{Value, json};

fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..").canonicalize().unwrap()
}

/// Итог одного прогона: код возврата и нормализованный каталог.
struct Outcome {
    code: i32,
    snapshot: BTreeMap<String, Value>,
    console: String,
}

fn copy_dir(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap().flatten() {
        let target = to.join(entry.file_name());
        if entry.path().is_dir() { copy_dir(&entry.path(), &target) } else { fs::copy(entry.path(), target).map(drop).unwrap() }
    }
}

/// Подкаталоги проекта с файлом `git`, самые глубокие — первыми.
fn nested_repos(dir: &Path, found: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).unwrap().flatten().filter(|entry| entry.path().is_dir()) {
        nested_repos(&entry.path(), found);
        if entry.path().join("git").is_file() {
            found.push(entry.path());
        }
    }
}

/// `shared` — каталог, общий для обоих исполнителей: проект сценария лежит в нём по
/// одному и тому же пути, иначе хеш замка и ключи шагов разойдутся из-за пути файла.
fn run_scenario(executor: &[String], scenario: &Path, shared: &Path) -> Outcome {
    let work = tempfile::tempdir().unwrap();
    let root = work.path().canonicalize().unwrap();
    let (home, project) = (root.join("home"), shared.join("project"));
    if project.exists() {
        fs::remove_dir_all(&project).unwrap();
    }
    copy_dir(scenario, &project);
    fs::create_dir_all(project.join(".burnex")).unwrap();
    // Сценарий может принести конфигурацию проекта: файл `config.yml` в его каталоге.
    match fs::rename(project.join("config.yml"), project.join(".burnex/config.yml")) {
        Ok(()) => {}
        Err(_) => fs::write(project.join(".burnex/config.yml"), "version: 1\n").unwrap(),
    }
    // Правила игнорирования проекта сценарий приносит файлом `gitignore`: под своим именем они действовали бы и в этом репозитории.
    drop(fs::rename(project.join("gitignore"), project.join(".gitignore")));
    fs::create_dir_all(home.join(".burnex")).unwrap();
    // Каждый бэкенд подменён подставным агентом; настройка бэкенда без его плагина ничего не меняет.
    let agents = repo().join("rust/pairs/agent");
    // Сценарий может принести файлы каталога пользователя (`home/` → `~/.burnex`) и продолжение записи
    // бэкенда claude в его конфигурации (`home/claude.yml`): учётные данные бэкенда объявляет только она.
    let mut claude = String::new();
    if project.join("home").is_dir() {
        copy_dir(&project.join("home"), &home.join(".burnex"));
        fs::remove_dir_all(project.join("home")).unwrap();
        if let Ok(text) = fs::read_to_string(home.join(".burnex/claude.yml")) {
            claude = text;
            fs::remove_file(home.join(".burnex/claude.yml")).unwrap();
        }
    }
    let backends: String = ["claude", "codex", "cursor-agent", "copilot", "antigravity"].iter().map(|name| format!("  {name}:\n    command: {}\n{}", agents.join(name).display(), if *name == "claude" { &claude } else { "" })).collect();
    fs::write(home.join(".burnex/config.yml"), format!("version: 1\nbackends:\n{backends}")).unwrap();
    // Сценарий с файлом `git` идёт в репозитории: проект фиксируется первым коммитом.
    // Подкаталог с таким же файлом — вложенный репозиторий: он фиксируется раньше объемлющего. Время коммитов
    // закреплено: хеш вложенного коммита входит в дерево объемлющего репозитория записью gitlink.
    if scenario.join("git").exists() {
        let mut repos = Vec::new();
        nested_repos(&project, &mut repos);
        repos.push(project.clone());
        for repo in &repos {
            for args in [&["init", "-q", "-b", "main"][..], &["add", "-A"], &["-c", "user.name=pairs", "-c", "user.email=pairs@example.com", "commit", "-q", "-m", "init"]] {
                let moment = "2026-01-01T00:00:00Z";
                assert!(Command::new("git").args(args).current_dir(repo).env("GIT_AUTHOR_DATE", moment).env("GIT_COMMITTER_DATE", moment).stderr(std::process::Stdio::null()).status().unwrap().success(), "git {args:?}");
            }
        }
    }
    let args: Vec<String> = fs::read_to_string(scenario.join("args")).map(|text| text.lines().map(str::to_string).collect()).unwrap_or_default();

    // Окружение пустое и одинаковое: события журнала зависят от переменных процесса.
    let mut command = Command::new(&executor[0]);
    command.args(&executor[1..]).args(["run", "pipeline.yml"]).args(&args).current_dir(&project).env_clear().env("PATH", std::env::var_os("PATH").unwrap_or_default()).env("HOME", &home).env("LANG", "C.UTF-8");
    // Сценарий с файлом `cancel-after-ms` отменяется сигналом SIGTERM через названное время.
    let cancel_after: Option<u64> = fs::read_to_string(scenario.join("cancel-after-ms")).ok().and_then(|text| text.trim().parse().ok());
    let output = match cancel_after {
        None => command.output(),
        Some(delay) => command.stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped()).spawn().and_then(|child| {
            std::thread::sleep(std::time::Duration::from_millis(delay));
            Command::new("kill").args(["-TERM", &child.id().to_string()]).status()?;
            child.wait_with_output()
        }),
    }
    .unwrap_or_else(|error| panic!("не запущен исполнитель {executor:?}: {error}"));
    let mut console = format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));

    let runs = home.join(".burnex/runs");
    let run_dirs = || -> Vec<PathBuf> {
        fs::read_dir(&runs)
            .ok()
            .into_iter()
            .flatten()
            .flatten()
            .filter(|entry| entry.path().is_dir())
            .flat_map(|key| fs::read_dir(key.path()).into_iter().flatten().flatten())
            .map(|entry| entry.path())
            .filter(|path| path.is_dir() && !path.is_symlink())
            .collect()
    };
    let Some(mut run_dir) = run_dirs().into_iter().next() else { panic!("исполнитель {executor:?} не оставил каталога прогона:\n{console}") };
    // Сценарий с файлом `resume` возобновляется (строки файла — аргументы команды), и сравнивается
    // возобновлённый прогон. Перед возобновлением в доме появляется файл `second`: по нему шаг
    // сценария отличает второй заход от первого.
    let mut output = output;
    let mut source = None;
    if let Ok(text) = fs::read_to_string(scenario.join("resume")) {
        fs::write(home.join("second"), "").unwrap();
        // Сценарий с файлом `decide` отвечает между заходами на каждое ожидание первого прогона:
        // его процесса уже нет, и решение применит возобновление.
        if let Ok(decision) = fs::read_to_string(scenario.join("decide")) {
            let events = fs::read_to_string(run_dir.join("events.ndjson")).unwrap_or_default();
            for event in events.lines().filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok()).filter(|event| event["kind"] == "decision.awaiting") {
                fs::create_dir_all(run_dir.join("decisions")).unwrap();
                fs::write(run_dir.join("decisions").join(format!("{}.json", event["wait_id"].as_str().unwrap_or_default())), &decision).unwrap();
            }
        }
        let first = run_dir.file_name().unwrap().to_string_lossy().to_string();
        output = Command::new(&executor[0]).args(&executor[1..]).arg("resume").args(text.lines()).arg(&first).current_dir(&project).env_clear().env("PATH", std::env::var_os("PATH").unwrap_or_default()).env("HOME", &home).env("LANG", "C.UTF-8").output().unwrap();
        console = format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
        let Some(resumed) = run_dirs().into_iter().find(|dir| *dir != run_dir) else { panic!("исполнитель {executor:?} не возобновил прогон:\n{console}") };
        run_dir = resumed;
        source = Some(first);
    }
    let run_id = run_dir.file_name().unwrap().to_string_lossy().to_string();
    // Ключ проекта считается от его пути и у двух запусков во временных каталогах разный.
    let key = run_dir.parent().and_then(|dir| dir.file_name()).unwrap().to_string_lossy().to_string();
    let norm = Normalizer { source, project: project.to_string_lossy().to_string(), root: root.to_string_lossy().to_string(), run_id: run_id.clone(), short: run_id.rsplit('-').next().unwrap().to_string(), key };
    let mut snapshot = BTreeMap::new();
    collect(&run_dir, &run_dir, &norm, &mut snapshot);
    // Работы сценария с файлом `parallel` идут одновременно: порядок событий разных работ
    // от исполнителя не зависит только внутри работы, поэтому события группируются по работам.
    if scenario.join("parallel").exists()
        && let Some(Value::Array(items)) = snapshot.get_mut("events.ndjson")
    {
        for item in items.iter_mut() {
            item.as_object_mut().map(|fields| fields.remove("seq"));
        }
        items.sort_by_key(|item| item.get("job").and_then(Value::as_str).unwrap_or_default().to_string());
    }
    Outcome { code: output.status.code().unwrap_or(-1), snapshot, console }
}

struct Normalizer {
    /// Прогон, который возобновляли.
    source: Option<String>,
    project: String,
    root: String,
    run_id: String,
    short: String,
    key: String,
}

/// Поля, которые у исполнителей различаются по замыслу или от запуска к запуску.
const DROPPED: &[&str] = &["ts", "engine", "executor", "owner", "format"];
const DURATIONS: &[&str] = &["wallclock_ms", "silent_ms", "wait_ms", "actual_ms"];
/// Моменты сброса окна лимита: подставной агент отсчитывает их от своего запуска.
const MOMENTS: &[&str] = &["resets_at", "resetAt", "wake_at"];
/// Хеши считаются от вывода своей библиотеки и между исполнителями не совпадают.
const HASHES: &[&str] = &["dirty_hash", "source_commits"];

impl Normalizer {
    fn text(&self, text: &str) -> String {
        let text = self.source.as_ref().map_or_else(|| text.to_string(), |source| text.replace(source, "<source>"));
        let text = text.replace(&self.project, "<root>/project").replace(&self.root, "<root>").replace(&self.run_id, "<run>").replace(&self.short, "<run>").replace(&self.key, "<key>");
        mask_moments(&text)
    }

    fn value(&self, value: Value) -> Value {
        match value {
            Value::String(text) => Value::String(self.text(&text)),
            Value::Array(items) => Value::Array(items.into_iter().map(|item| self.value(item)).collect()),
            Value::Object(fields) => Value::Object(
                fields
                    .into_iter()
                    .filter(|(key, _)| !DROPPED.contains(&key.as_str()))
                    .map(|(key, value)| {
                        let value = match key.as_str() {
                            "pid" => json!(0),
                            key if DURATIONS.contains(&key) => json!(0),
                            key if MOMENTS.contains(&key) && value.as_f64().is_some_and(|at| at > 1_000_000_000_000.0) => json!(0),
                            // Имя ожидания решения — хеш от момента его начала.
                            "wait_id" => json!("<wait>"),
                            key if HASHES.contains(&key) && (value.is_string() || value.is_object()) => json!("<hash>"),
                            _ => self.value(value),
                        };
                        (self.text(&key), value)
                    })
                    .collect(),
            ),
            other => other,
        }
    }
}

/// Длина совпадения с образцом в начале `bytes`: `d` — цифра, `h` — шестнадцатеричный знак.
fn shaped(bytes: &[u8], shape: &[u8]) -> bool {
    bytes.len() >= shape.len()
        && shape.iter().zip(bytes).all(|(shape, byte)| match shape {
            b'd' => byte.is_ascii_digit(),
            b'h' => byte.is_ascii_hexdigit(),
            other => other == byte,
        })
}

/// Заменить моменты вида `2026-12-30T10:20:30.123Z` на `<time>`, а случайные
/// идентификаторы сессий (UUID) на `<uuid>`.
fn mask_moments(text: &str) -> String {
    const MOMENT: &[u8] = b"dddd-dd-ddTdd:dd:dd";
    const UUID: &[u8] = b"hhhhhhhh-hhhh-hhhh-hhhh-hhhhhhhhhhhh";
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut index = 0;
    while index < bytes.len() {
        if shaped(&bytes[index..], UUID) {
            out.push_str("<uuid>");
            index += UUID.len();
            continue;
        }
        if shaped(&bytes[index..], MOMENT) {
            let mut end = index + MOMENT.len();
            if bytes.get(end) == Some(&b'.') {
                end += 1;
                while bytes.get(end).is_some_and(u8::is_ascii_digit) {
                    end += 1;
                }
            }
            if bytes.get(end) == Some(&b'Z') {
                out.push_str("<time>");
                index = end + 1;
                continue;
            }
        }
        let width = text[index..].chars().next().map_or(1, char::len_utf8);
        out.push_str(&text[index..index + width]);
        index += width;
    }
    out
}

/// Момент сброса окна в сыром выводе подставного агента: `"resets_at":<миллисекунды эпохи>` → нуль.
fn mask_resets(text: &str) -> String {
    const KEY: &str = "\"resets_at\":";
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find(KEY) {
        let after = &rest[at + KEY.len()..];
        let digits = after.bytes().take_while(u8::is_ascii_digit).count();
        out.push_str(&rest[..at + KEY.len()]);
        out.push_str(if digits >= 13 { "0" } else { &after[..digits] });
        rest = &after[digits..];
    }
    out + rest
}

fn collect(run_dir: &Path, dir: &Path, norm: &Normalizer, snapshot: &mut BTreeMap<String, Value>) {
    let mut entries: Vec<PathBuf> = fs::read_dir(dir).unwrap().flatten().map(|entry| entry.path()).collect();
    entries.sort();
    for path in entries {
        let name = path.file_name().unwrap().to_string_lossy().to_string();
        let relative = norm.text(&path.strip_prefix(run_dir).unwrap().to_string_lossy());
        if path.is_dir() {
            // Якоря названы хешами дерева, рабочие деревья и снимок движка — не журнал.
            if !matches!(name.as_str(), "anchors" | "engine" | "workspace") {
                collect(run_dir, &path, norm, snapshot);
            }
            continue;
        }
        let content = fs::read(&path).unwrap();
        let text = String::from_utf8_lossy(&content);
        let value = if name.ends_with(".json") {
            // Файл выхода пишет скрипт сценария: негодный JSON сверяется как текст.
            serde_json::from_str(&text).map_or_else(|_| Value::String(norm.text(&text)), |value| norm.value(value))
        } else if name.ends_with(".ndjson") || name.ends_with(".jsonl") {
            Value::Array(text.lines().filter(|line| !line.trim().is_empty()).map(|line| norm.value(serde_json::from_str(line).unwrap())).collect())
        } else if name.ends_with(".yml") {
            // Текст YAML у исполнителей разный, значения обязаны совпасть.
            norm.value(serde_json::to_value(yaml_serde::from_str::<yaml_serde::Value>(&text).unwrap()).unwrap())
        } else {
            Value::String(mask_resets(&norm.text(&text)))
        };
        snapshot.insert(relative, value);
    }
}

fn executor(text: &str) -> Vec<String> {
    text.split_whitespace().map(str::to_string).collect()
}

#[test]
fn scenarios_give_the_same_run_directory_under_both_executors() {
    let bin = repo().join("dist/src/bin.js");
    if !bin.exists() || Command::new("node").arg("--version").output().is_err() {
        eprintln!("нет собранного dist/ или node: парные прогоны пропущены");
        return;
    }
    let first = vec!["node".to_string(), bin.to_string_lossy().to_string()];
    let second = std::env::var("BURNEX_PAIR_EXECUTOR").map(|text| executor(&text)).unwrap_or_else(|_| first.clone());

    let mut scenarios: Vec<PathBuf> = fs::read_dir(repo().join("rust/pairs/scenarios")).unwrap().flatten().map(|entry| entry.path()).filter(|path| path.is_dir()).collect();
    scenarios.sort();
    // Второй исполнитель может уметь не всё: `BURNEX_PAIR_SKIP` называет сценарии, которые ему не даются.
    let skip: Vec<String> = std::env::var("BURNEX_PAIR_SKIP").map(|text| text.split(',').map(str::to_string).collect()).unwrap_or_default();
    scenarios.retain(|path| !skip.iter().any(|name| path.file_name().is_some_and(|file| file.to_string_lossy() == *name)));
    assert!(!scenarios.is_empty());
    let mut failures = Vec::new();
    for scenario in &scenarios {
        let name = scenario.file_name().unwrap().to_string_lossy().to_string();
        let shared = tempfile::tempdir().unwrap();
        let shared = shared.path().canonicalize().unwrap();
        let (left, right) = (run_scenario(&first, scenario, &shared), run_scenario(&second, scenario, &shared));
        // Сценарий обязан быть прогоном, а не отказом разбора: иначе сравнивать нечего.
        assert!(left.snapshot.contains_key("status.json"), "{name}: прогона не было:\n{}", left.console);
        if left.code != right.code {
            failures.push(format!("{name}: код возврата {} против {}", left.code, right.code));
        }
        let files: std::collections::BTreeSet<&String> = left.snapshot.keys().chain(right.snapshot.keys()).collect();
        for file in files {
            match (left.snapshot.get(file), right.snapshot.get(file)) {
                (Some(a), Some(b)) if a == b => {}
                (Some(a), Some(b)) => failures.push(format!("{name}/{file}:\n  первый: {a}\n  второй: {b}")),
                (Some(_), None) => failures.push(format!("{name}/{file}: есть только у первого исполнителя")),
                (None, _) => failures.push(format!("{name}/{file}: есть только у второго исполнителя")),
            }
        }
        eprintln!("{name}: код {}, файлов {}", left.code, left.snapshot.len());
    }
    assert!(failures.is_empty(), "каталоги разошлись:\n{}", failures.iter().map(|text| text.chars().take(1500).collect::<String>()).collect::<Vec<_>>().join("\n"));
}

#[test]
fn moments_are_masked() {
    assert_eq!(mask_moments("с 2026-12-30T10:20:30.123Z по 2026-12-30T10:20:31Z, не 2026-12-30"), "с <time> по <time>, не 2026-12-30");
    assert_eq!(mask_moments("сессия ef1d9ce7-d73d-4547-b47b-0d243c52037f."), "сессия <uuid>.");
}
