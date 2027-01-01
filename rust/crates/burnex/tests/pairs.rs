//! Парный прогон: один пайплайн ведут два исполнителя — нынешний движок
//! (`node dist/src/bin.js`) и собранный бинарник Rust в строгом режиме. Сравнивается всё, что
//! прогон оставляет: каталоги обоих заходов, печать, коды возврата, проект, индекс git и записи
//! хранилища расхода. Сценарии лежат в `rust/pairs/scenarios`, программы агентов подменяет `rust/pairs/agent`.
//!
//! Равенства мало: две стороны могут одинаково отказать раньше нужной ветки. Поэтому каждый
//! сценарий несёт `expect.json` — исход и события, без которых он ничего не проверил.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime};

use serde::Deserialize;
use serde_json::{Value, json};

/// Сколько сценариев идёт одновременно.
const WORKERS: usize = 6;
/// Сколько ждать события, по которому сценарий отменяется.
const CANCEL_DEADLINE: Duration = Duration::from_secs(60);

fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..").canonicalize().unwrap()
}

/// Чем обязан закончиться сценарий у обоих исполнителей.
#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields, default)]
struct Expected {
    /// Код возврата последнего захода.
    code: i32,
    /// Статус прогона последнего захода (`none` — прогон создан, но состояния не записал); без него заход обязан отказать до создания прогона.
    status: Option<String>,
    /// Код возврата первого захода у сценария с возобновлением.
    first_code: Option<i32>,
    /// События последнего прогона: каждый образец — поля, которые обязаны совпасть хотя бы у одной записи.
    events: Vec<Value>,
    /// События, которых в последнем прогоне быть не должно.
    absent: Vec<Value>,
    /// Строки, которые обязана нести печать последнего захода.
    printed: Vec<String>,
    /// Файлы проекта после всех заходов: содержимое либо `null`, если файла быть не должно.
    project: BTreeMap<String, Option<String>>,
    /// Значения секретов и файлы последнего прогона, где им место: пайплайн, в который значение вписал
    /// сам автор, и объявленные выходы работы. Ни печать, ни другой файл журнала их нести не должны.
    secret: BTreeMap<String, Vec<String>>,
}

/// Исполнитель: чем запускается и как называет себя в `run.json`.
struct Executor {
    name: &'static str,
    argv: Vec<String>,
    env: Vec<(&'static str, String)>,
}

/// Что осталось после сценария.
struct Outcome {
    /// Всё сравнимое: имя → нормализованное значение.
    snapshot: BTreeMap<String, Value>,
    /// Нарушения ожидаемого исхода.
    remarks: Vec<String>,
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

/// Подготовленный дом и проект сценария.
struct Stage<'s> {
    executor: &'s Executor,
    scenario: &'s Path,
    root: PathBuf,
    home: PathBuf,
    project: PathBuf,
}

impl Stage<'_> {
    fn new<'s>(executor: &'s Executor, scenario: &'s Path, root: &Path, shared: &Path) -> Stage<'s> {
        let (home, project) = (root.join("home"), shared.join("project"));
        if project.exists() {
            fs::remove_dir_all(&project).unwrap();
        }
        copy_dir(scenario, &project);
        // Настройки средства проекту не видны.
        for own in ["expect.json", "between.sh", "person.sh"] {
            drop(fs::remove_file(project.join(own)));
        }
        fs::create_dir_all(project.join(".burnex")).unwrap();
        // Сценарий может принести конфигурацию проекта: файл `config.yml` в его каталоге.
        if fs::rename(project.join("config.yml"), project.join(".burnex/config.yml")).is_err() {
            fs::write(project.join(".burnex/config.yml"), "version: 1\n").unwrap();
        }
        // Правила игнорирования проекта сценарий приносит файлом `gitignore`: под своим именем они действовали бы и в этом репозитории.
        drop(fs::rename(project.join("gitignore"), project.join(".gitignore")));
        fs::create_dir_all(home.join(".burnex")).unwrap();
        // Каждый бэкенд подменён подставным агентом; настройка бэкенда без его плагина ничего не меняет.
        let agents = repo().join("rust/pairs/agent");
        // Сценарий может принести файлы каталога пользователя (`home/` → `~/.burnex`) и продолжения записей
        // бэкендов в его конфигурации (`home/<бэкенд>.yml`): учётные данные и тариф объявляет только она.
        if project.join("home").is_dir() {
            copy_dir(&project.join("home"), &home.join(".burnex"));
            fs::remove_dir_all(project.join("home")).unwrap();
        }
        let backend = |name: &str| {
            let own = home.join(format!(".burnex/{name}.yml"));
            let text = fs::read_to_string(&own).unwrap_or_default();
            drop(fs::remove_file(own));
            format!("  {name}:\n    command: {}\n{text}", agents.join(name).display())
        };
        let backends: String = ["claude", "codex", "cursor-agent", "copilot", "antigravity"].map(backend).concat();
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
                    assert!(Command::new("git").args(args).current_dir(repo).env("GIT_CONFIG_GLOBAL", "/dev/null").env("GIT_CONFIG_NOSYSTEM", "1").env("GIT_AUTHOR_DATE", moment).env("GIT_COMMITTER_DATE", moment).stderr(Stdio::null()).status().unwrap().success(), "git {args:?}");
                }
            }
        }
        Stage { executor, scenario, root: root.to_path_buf(), home, project }
    }

    fn setting(&self, name: &str) -> Option<String> {
        fs::read_to_string(self.scenario.join(name)).ok()
    }

    /// Окружение пустое и одинаковое: события журнала зависят от переменных процесса.
    /// Первым в PATH стоит каталог подставных программ: настоящую связку ключей сценарии не трогают.
    fn clean(&self, command: &mut Command) {
        let path = std::env::join_paths(std::iter::once(repo().join("rust/pairs/bin")).chain(std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()))).unwrap();
        command.current_dir(&self.project).env_clear().env("PATH", path).env("HOME", &self.home).env("LANG", "C.UTF-8");
    }

    /// Позвать исполнителя. `cancel_on` — чего дождаться, прежде чем послать SIGTERM.
    fn call(&self, args: &[String], cancel_on: Option<&str>) -> Output {
        let mut command = Command::new(&self.executor.argv[0]);
        command.args(&self.executor.argv[1..]).args(args);
        self.clean(&mut command);
        command.envs(self.executor.env.iter().map(|(name, value)| (*name, value)));
        // Человек, отвечающий идущему прогону: скрипт идёт рядом с командой, каталог прогонов — в RUNS.
        let mut person = self.scenario.join("person.sh").exists().then(|| {
            let mut script = Command::new("/bin/sh");
            script.arg("-e").arg(self.scenario.join("person.sh"));
            self.clean(&mut script);
            script.env("RUNS", self.home.join(".burnex/runs")).stdout(Stdio::null()).spawn().unwrap()
        });
        if let Some(person) = &mut person {
            let output = command.output().unwrap();
            drop(person.kill());
            drop(person.wait());
            return output;
        }
        let Some(trigger) = cancel_on else { return command.output().unwrap() };
        let mut child = command.stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
        let started = Instant::now();
        while !self.reached(trigger.trim()) {
            assert!(started.elapsed() < CANCEL_DEADLINE, "{}: отмена не дождалась «{}»", self.executor.name, trigger.trim());
            if child.try_wait().unwrap().is_some() && !self.reached(trigger.trim()) {
                panic!("{}: завершился раньше условия отмены «{}»:\n{}", self.executor.name, trigger.trim(), console(&child.wait_with_output().unwrap()));
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(Command::new("kill").args(["-TERM", &child.id().to_string()]).status().unwrap().success());
        child.wait_with_output().unwrap()
    }

    /// Наступило ли условие отмены: событие журнала (объект с полями) либо файл дома, который создаёт шаг.
    fn reached(&self, trigger: &str) -> bool {
        match serde_json::from_str::<Value>(trigger) {
            Ok(pattern) => self.runs().iter().any(|dir| events_of(dir).iter().any(|event| matches(event, &pattern))),
            Err(_) => self.home.join(trigger).exists(),
        }
    }

    fn runs(&self) -> Vec<PathBuf> {
        let keys = fs::read_dir(self.home.join(".burnex/runs")).into_iter().flatten().flatten().map(|entry| entry.path()).filter(|path| path.is_dir());
        keys.flat_map(|key| fs::read_dir(key).into_iter().flatten().flatten()).map(|entry| entry.path()).filter(|path| path.is_dir() && !path.is_symlink()).collect()
    }
}

/// Совпадают ли поля записи с образцом.
fn matches(event: &Value, pattern: &Value) -> bool {
    pattern.as_object().is_some_and(|fields| fields.iter().all(|(key, value)| event.get(key) == Some(value)))
}

fn events_of(run_dir: &Path) -> Vec<Value> {
    fs::read_to_string(run_dir.join("events.ndjson")).unwrap_or_default().lines().filter_map(|line| serde_json::from_str(line).ok()).collect()
}

fn console(output: &Output) -> String {
    format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr))
}

/// `shared` — каталог, общий для обоих исполнителей: проект сценария лежит в нём по
/// одному и тому же пути, иначе хеш замка и ключи шагов разойдутся из-за пути файла.
fn run_scenario(executor: &Executor, scenario: &Path, shared: &Path) -> Outcome {
    let work = tempfile::tempdir().unwrap();
    let stage = Stage::new(executor, scenario, &work.path().canonicalize().unwrap(), shared);
    let expected: Expected = serde_json::from_str(&stage.setting("expect.json").unwrap_or_else(|| panic!("{}: нет expect.json", scenario.display()))).unwrap_or_else(|error| panic!("{}/expect.json: {error}", scenario.display()));
    let lines = |text: Option<String>| -> Vec<String> { text.unwrap_or_default().lines().map(str::to_string).collect() };
    let mut remarks = Vec::new();
    let mut snapshot = BTreeMap::new();

    let mut words = vec!["run".to_string(), "pipeline.yml".to_string()];
    words.extend(lines(stage.setting("args")));
    let mut output = stage.call(&words, stage.setting("cancel-on").as_deref());
    // Решение `restart` заводит второй прогон той же командой: последний — тот, что возобновил другой.
    let mut run = stage.runs().into_iter().max_by_key(|dir| fs::read_to_string(dir.join("run.json")).is_ok_and(|text| text.contains("\"resumed_from\"")));
    let mut source = None;
    if let Some(chained) = stage.runs().into_iter().find(|dir| run.as_ref() != Some(dir)) {
        let norm = Normalizer::new(&stage, run.as_deref(), Some(&chained));
        collect(&chained, &chained, "first/", &norm, &mut snapshot);
        ungroup(scenario, "first/", &mut snapshot);
        source = Some(chained);
    }
    // Сценарий с файлом `resume` возобновляется (строки файла — аргументы команды). Перед возобновлением
    // в доме появляется файл `second`: по нему шаг сценария отличает второй заход от первого.
    if let Some(resume) = stage.setting("resume") {
        let first = run.take().unwrap_or_else(|| panic!("{}: возобновлять нечего:\n{}", executor.name, console(&output)));
        let norm = Normalizer::new(&stage, Some(&first), None);
        collect(&first, &first, "first/", &norm, &mut snapshot);
        let code = output.status.code().unwrap_or(-1);
        snapshot.insert("first/код возврата".to_string(), json!(code));
        snapshot.insert("first/печать".to_string(), norm.console(&output));
        ungroup(scenario, "first/", &mut snapshot);
        if expected.first_code != Some(code) {
            remarks.push(format!("первый заход закончился кодом {code}, ожидался {:?}:\n{}", expected.first_code, console(&output)));
        }
        fs::write(stage.home.join("second"), "").unwrap();
        // Сценарий с файлом `decide` отвечает между заходами на каждое ожидание первого прогона:
        // его процесса уже нет, и решение применит возобновление.
        if let Some(decision) = stage.setting("decide") {
            for event in events_of(&first).iter().filter(|event| event["kind"] == "decision.awaiting") {
                fs::create_dir_all(first.join("decisions")).unwrap();
                fs::write(first.join("decisions").join(format!("{}.json", event["wait_id"].as_str().unwrap_or_default())), &decision).unwrap();
            }
        }
        // Правка между заходами: скрипт идёт в каталоге проекта, каталог первого прогона — в RUN_DIR,
        // сам исполнитель — в BURNEX.
        if scenario.join("between.sh").exists() {
            let mut command = Command::new("/bin/sh");
            command.arg("-e").arg(scenario.join("between.sh"));
            stage.clean(&mut command);
            command.envs(executor.env.iter().map(|(name, value)| (*name, value))).env("BURNEX", executor.argv.join(" "));
            let done = command.env("RUN_DIR", &first).output().unwrap();
            assert!(done.status.success(), "{}: between.sh отказал:\n{}", scenario.display(), console(&done));
        }
        let mut words = vec!["resume".to_string()];
        words.extend(lines(Some(resume)));
        words.push(first.file_name().unwrap().to_string_lossy().into_owned());
        output = stage.call(&words, None);
        // Чужой прогон, который сценарий подложил между заходами, событий не ведёт.
        run = stage.runs().into_iter().find(|dir| *dir != first && dir.join("events.ndjson").exists());
        source = Some(first);
    }

    let norm = Normalizer::new(&stage, run.as_deref(), source.as_deref());
    let code = output.status.code().unwrap_or(-1);
    let printed = console(&output);
    snapshot.insert("код возврата".to_string(), json!(code));
    snapshot.insert("печать".to_string(), norm.console(&output));
    if code != expected.code {
        remarks.push(format!("код возврата {code}, ожидался {}:\n{printed}", expected.code));
    }
    remarks.extend(expected.printed.iter().filter(|line| !printed.contains(*line)).map(|line| format!("печать не несёт «{line}»:\n{printed}")));
    match (&run, &expected.status) {
        (None, None) => {}
        (Some(_), None) => remarks.push("прогон создан, а сценарий ждал отказа до его начала".to_string()),
        (None, Some(_)) => remarks.push(format!("прогона нет:\n{printed}")),
        (Some(run), Some(status)) => {
            let read = |name: &str| -> Value { serde_json::from_str(&fs::read_to_string(run.join(name)).unwrap_or_default()).unwrap_or_default() };
            // `none` — прогон брошен предстартовым отказом: состояния он не записал.
            if read("status.json")["status"].as_str().unwrap_or("none") != status {
                remarks.push(format!("статус прогона {}, ожидался {status}:\n{printed}", read("status.json")["status"]));
            }
            // Сценарий, который молча ушёл другому исполнителю, сравнивался бы сам с собой.
            let led = read("run.json")["executor"].as_str().unwrap_or("node").to_string();
            if led != executor.name {
                remarks.push(format!("прогон вёл исполнитель {led}, а не {}", executor.name));
            }
            let events = events_of(run);
            remarks.extend(expected.events.iter().filter(|pattern| !events.iter().any(|event| matches(event, pattern))).map(|pattern| format!("в журнале нет события {pattern}")));
            remarks.extend(expected.absent.iter().filter(|pattern| events.iter().any(|event| matches(event, pattern))).map(|pattern| format!("в журнале есть лишнее событие {pattern}")));
            collect(run, run, "", &norm, &mut snapshot);
            // Журнал хранит вывод и запросы: Rust не открывает его никому. Node часть файлов заводит с правами по умолчанию.
            if executor.name == "rust" {
                remarks.extend(open_to_others(run, run).into_iter().map(|path| format!("журнал открыт посторонним: {path}")));
            }
            ungroup(scenario, "", &mut snapshot);
        }
    }
    for (path, content) in &expected.project {
        let found = fs::read_to_string(stage.project.join(path)).ok();
        if found != *content {
            remarks.push(format!("файл проекта {path}: {found:?}, ожидалось {content:?}"));
        }
    }
    for (value, allowed) in &expected.secret {
        let mut found: Vec<String> = leaks(&stage.home.join(".burnex/runs"), value.as_bytes()).iter().map(|file| run.as_ref().and_then(|run| file.strip_prefix(run).ok()).unwrap_or(file).to_string_lossy().into_owned()).collect();
        found.sort();
        if found != *allowed {
            remarks.push(format!("секрет {value} найден в {found:?}, а допустим в {allowed:?}"));
        }
        if printed.contains(value) {
            remarks.push(format!("секрет {value} найден в печати"));
        }
    }
    collect_project(&stage.project, &stage.project, &norm, &mut snapshot);
    if scenario.join("git").exists() {
        let mut repos = vec![stage.project.clone()];
        nested_repos(&scenario.join(""), &mut repos);
        for repo in repos.iter().map(|repo| repo.strip_prefix(scenario).map_or(repo.clone(), |relative| stage.project.join(relative))) {
            let git = |args: &[&str]| {
                let mut command = Command::new("git");
                command.args(args);
                stage.clean(&mut command);
                norm.text(&String::from_utf8_lossy(&command.current_dir(&repo).output().unwrap().stdout))
            };
            // Хеш коммита несёт время, поэтому сверяются дерево и заголовок; у рабочих деревьев — путь и ветка.
            let mut worktrees: Vec<String> = git(&["worktree", "list", "--porcelain"]).trim().split("\n\n").map(|entry| entry.lines().filter(|line| !line.starts_with("HEAD ")).collect::<Vec<_>>().join("; ")).collect();
            worktrees.sort();
            let state = json!({
                "status": git(&["status", "--porcelain", "--untracked-files=all"]),
                "head": [git(&["rev-parse", "--abbrev-ref", "HEAD"]), git(&["log", "--format=%T %s"])],
                "refs": git(&["for-each-ref", "--format=%(refname) %(tree) %(contents:subject)"]),
                "worktrees": worktrees,
            });
            snapshot.insert(format!("git {}", norm.text(&repo.to_string_lossy())), state);
        }
    }
    snapshot.insert("usage.sqlite".to_string(), by_content(norm.value(ledger(&stage.home.join(".burnex/runs/usage.sqlite")), true)));
    Outcome { snapshot, remarks }
}

/// Файлы каталога, в которых встречается значение.
fn leaks(dir: &Path, value: &[u8]) -> Vec<PathBuf> {
    fs::read_dir(dir).unwrap().flatten().map(|entry| entry.path()).filter(|path| !path.is_symlink()).flat_map(|path| if path.is_dir() { leaks(&path, value) } else if fs::read(&path).unwrap().windows(value.len()).any(|part| part == value) { vec![path] } else { Vec::new() }).collect()
}

/// Прогоны одной секунды различаются только случайным хвостом идентификатора: порядок записей — по содержимому.
fn by_content(mut records: Value) -> Value {
    if let Some(items) = records.as_array_mut() {
        items.sort_by_key(Value::to_string);
    }
    records
}

/// Записи хранилища расхода.
fn ledger(path: &Path) -> Value {
    if !path.exists() {
        return Value::Null;
    }
    let db = rusqlite::Connection::open(path).unwrap();
    let mut query = db.prepare("SELECT record, source FROM usage_records").unwrap();
    let rows = query.query_map([], |row| Ok((row.get::<_, Option<String>>(0)?, row.get::<_, String>(1)?))).unwrap();
    rows.map(|row| row.unwrap()).map(|(record, source)| json!([source, record.map(|text| serde_json::from_str::<Value>(&text).unwrap())])).collect()
}

/// Работы сценария с файлом `parallel` идут одновременно: порядок разных работ от исполнителя
/// не зависит, порядок внутри работы — зависит. События и строки ленты группируются по работам,
/// а события участников одного хода `review` и `discuss` — ещё и по участникам.
fn ungroup(scenario: &Path, prefix: &str, snapshot: &mut BTreeMap<String, Value>) {
    if !scenario.join("parallel").exists() {
        return;
    }
    if let Some(Value::Array(items)) = snapshot.get_mut(&format!("{prefix}events.ndjson")) {
        for item in items.iter_mut() {
            item.as_object_mut().map(|fields| fields.remove("seq"));
        }
        let text = |item: &Value, key: &str| item.get(key).and_then(Value::as_str).unwrap_or_default().to_string();
        items.sort_by_key(|item| text(item, "job"));
        // Непрошедшая проверка участника имени его не несёт, но пишется в том же ходу.
        let shared = |item: &Value| item.get("participant").is_some() || item["kind"] == "expect.failed";
        for turn in items.chunk_by_mut(|left, right| shared(left) && shared(right) && left["job"] == right["job"]) {
            if turn.iter().any(|item| item.get("participant").is_some()) {
                turn.sort_by_key(|item| (text(item, "participant"), text(item, "detail")));
            }
        }
    }
    // Расход участников записан в порядке их прихода.
    if let Some(jobs) = snapshot.get_mut(&format!("{prefix}usage.json")).and_then(|usage| usage["jobs"].as_object_mut()) {
        for attempts in jobs.values_mut().filter_map(|job| job["steps"].as_object_mut()).flat_map(|steps| steps.values_mut()).filter_map(|step| step["attempts"].as_array_mut()) {
            for turn in attempts.chunk_by_mut(|left, right| left.get("participant").is_some() && right.get("participant").is_some()) {
                turn.sort_by_key(|attempt| (attempt["round"].as_i64(), attempt["participant"].to_string(), attempt["attempt"].as_i64()));
            }
        }
    }
    if let Some(Value::String(printed)) = snapshot.get_mut(&format!("{prefix}печать")).and_then(|console| console.get_mut("stdout")) {
        // Расход в строке шага — нарастающий по прогону: он зависит от того, кто кончил раньше.
        let mut lines: Vec<&str> = printed.lines().map(|line| if line.contains(" токенов, ") { line.rsplit_once(" — ").map_or(line, |(head, _)| head) } else { line }).collect();
        lines.sort_by_key(|line| line.strip_prefix("+<clock>  ").and_then(|line| line.split([':', '/']).next()).unwrap_or_default().to_string());
        *printed = lines.join("\n");
    }
}

struct Normalizer {
    /// Что заменяется в тексте, по порядку.
    names: Vec<(String, &'static str)>,
}

/// Верхние поля `run.json`, которые у исполнителей различаются по замыслу.
const MANIFEST_OWN: &[&str] = &["engine", "executor", "owner", "format"];
const DURATIONS: &[&str] = &["wallclock_ms", "silent_ms", "wait_ms", "actual_ms"];
/// Моменты сброса окна лимита: подставной агент отсчитывает их от своего запуска.
const MOMENTS: &[&str] = &["resets_at", "resetAt", "wake_at"];

impl Normalizer {
    fn new(stage: &Stage, run: Option<&Path>, source: Option<&Path>) -> Self {
        let name = |dir: &Path| dir.file_name().unwrap().to_string_lossy().into_owned();
        let mut names = vec![(stage.project.to_string_lossy().into_owned(), "<root>/project"), (stage.root.to_string_lossy().into_owned(), "<root>")];
        for (dir, mark) in [(source, "<source>"), (run, "<run>")] {
            let Some(id) = dir.map(name) else { continue };
            let short = id.rsplit('-').next().unwrap().to_string();
            names.extend([(id, mark), (short, mark)]);
        }
        // Ключ проекта считается от его пути и у двух запусков во временных каталогах разный.
        names.extend(run.or(source).and_then(Path::parent).map(|key| (name(key), "<key>")));
        Self { names }
    }

    fn text(&self, text: &str) -> String {
        mask_moments(&self.names.iter().fold(text.to_string(), |text, (from, to)| replace_word(&text, from, to)))
    }

    /// Печать: у строк хода стираются часы прогона и длительность шага.
    fn console(&self, output: &Output) -> Value {
        json!({ "stdout": mask_clock(&self.text(&String::from_utf8_lossy(&output.stdout))), "stderr": mask_clock(&self.text(&String::from_utf8_lossy(&output.stderr))) })
    }

    /// `journal` — документ пишет исполнитель: в нём обнуляются длительности и моменты. В данных
    /// пользователя (входы, выходы, артефакты) поля с теми же именами сравниваются как есть.
    fn value(&self, value: Value, journal: bool) -> Value {
        match value {
            Value::String(text) => Value::String(self.text(&text)),
            Value::Array(items) => Value::Array(items.into_iter().map(|item| self.value(item, journal)).collect()),
            // Перейдённый потолок времени несёт то, что показали часы.
            Value::Object(mut fields) if journal && fields.get("dimension").is_some_and(|dimension| dimension == "wallclock") && fields.get("used").is_some_and(|used| *used != 0) => {
                fields.insert("used".to_string(), json!(0));
                self.value(Value::Object(fields), journal)
            }
            Value::Object(fields) => Value::Object(
                fields
                    .into_iter()
                    .map(|(key, value)| {
                        let value = match key.as_str() {
                            _ if !journal => self.value(value, journal),
                            "pid" if value.is_number() => json!(0),
                            key if DURATIONS.contains(&key) && value.is_number() => json!(0),
                            key if MOMENTS.contains(&key) && value.as_f64().is_some_and(|at| at > 1_000_000_000_000.0) => json!(0),
                            // Имя ожидания решения — хеш от момента его начала.
                            "wait_id" => json!("<wait>"),
                            _ => self.value(value, journal),
                        };
                        (self.text(&key), value)
                    })
                    .collect(),
            ),
            other => other,
        }
    }
}

/// Заменить имя, стоящее отдельным словом: короткий идентификатор прогона может совпасть с куском хеша.
fn replace_word(text: &str, from: &str, to: &str) -> String {
    let mut result = String::new();
    let mut rest = text;
    while let Some(at) = rest.find(from) {
        let (before, after) = (&rest[..at], &rest[at + from.len()..]);
        let glued = |symbol: Option<char>| symbol.is_some_and(|symbol| symbol.is_ascii_alphanumeric());
        result.push_str(before);
        result.push_str(if glued(before.chars().next_back()) || glued(after.chars().next()) { from } else { to });
        rest = after;
    }
    result + rest
}

/// Часы строк хода `+0:00:07` и длительность в их конце.
fn mask_clock(text: &str) -> String {
    text.split_inclusive('\n')
        .map(|line| {
            let bytes = line.as_bytes();
            if !bytes.starts_with(b"+") || !shaped(&bytes[1..], b"d:dd:dd") {
                return line.to_string();
            }
            let rest = &line[8..];
            let body = rest.trim_end_matches('\n');
            match body.rsplit_once(", ") {
                Some((head, tail)) if tail.ends_with('s') && tail[..tail.len() - 1].bytes().all(|byte| byte.is_ascii_digit()) => format!("+<clock>{head}, <s>\n"),
                _ => format!("+<clock>{rest}"),
            }
        })
        .collect()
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

/// Файлы, чьё содержимое — данные шагов, а не записи исполнителя.
fn is_user_data(relative: &str) -> bool {
    relative.contains("artifacts/") || ["input.json", "output.json", "data.json"].iter().any(|name| relative.ends_with(name)) && !relative.contains("/judge-")
}

fn collect(run_dir: &Path, dir: &Path, prefix: &str, norm: &Normalizer, snapshot: &mut BTreeMap<String, Value>) {
    let mut entries: Vec<PathBuf> = fs::read_dir(dir).unwrap().flatten().map(|entry| entry.path()).collect();
    entries.sort();
    for path in entries {
        let name = path.file_name().unwrap().to_string_lossy().to_string();
        let relative = format!("{prefix}{}", norm.text(&path.strip_prefix(run_dir).unwrap().to_string_lossy()));
        if path.is_dir() {
            // Каталог черновиков обещан переменной `BURNEX_SCRATCH`: он есть, пока в нём что-то лежит.
            if name == "scratch" {
                snapshot.insert(format!("{relative}/"), json!("каталог"));
            }
            // Служебные файлы якорей и снимок движка — не журнал; рабочие деревья сверяются как файлы проекта.
            match name.as_str() {
                "anchors" | "engine" => {}
                "workspace" => collect_project(run_dir, &path, norm, snapshot),
                _ => collect(run_dir, &path, prefix, norm, snapshot),
            }
            continue;
        }
        let content = fs::read(&path).unwrap();
        let text = String::from_utf8_lossy(&content);
        let journal = !is_user_data(&relative);
        // Имя файла решения — хеш от момента вопроса: сверяется содержимое.
        let relative = if relative.contains("decisions/") { format!("{prefix}decisions/<wait>.json") } else { relative };
        let value = if name.ends_with(".json") {
            // Файл выхода пишет скрипт сценария: негодный JSON сверяется как текст.
            serde_json::from_str(&text).map_or_else(
                |_| Value::String(norm.text(&text)),
                |mut value: Value| {
                    if let Some(fields) = value.as_object_mut().filter(|_| name == "run.json") {
                        fields.retain(|key, _| !MANIFEST_OWN.contains(&key.as_str()));
                    }
                    norm.value(value, journal)
                },
            )
        } else if name.ends_with(".ndjson") || name.ends_with(".jsonl") {
            let line = |line: &str| -> Value {
                let mut value: Value = serde_json::from_str(line).unwrap();
                value.as_object_mut().map(|fields| fields.remove("ts"));
                norm.value(value, journal)
            };
            Value::Array(text.lines().filter(|line| !line.trim().is_empty()).map(line).collect())
        } else if name.ends_with(".yml") {
            // Текст YAML у исполнителей разный, значения обязаны совпасть.
            norm.value(serde_json::to_value(yaml_serde::from_str::<yaml_serde::Value>(&text).unwrap()).unwrap(), journal)
        } else {
            Value::String(mask_resets(&norm.text(&text)))
        };
        snapshot.insert(relative, value);
    }
}

fn mode_of(path: &Path) -> u32 {
    fs::symlink_metadata(path).unwrap().permissions().mode() & 0o7777
}

/// Каталоги и файлы журнала, доступные кому-то, кроме владельца. То, что кладут сами шаги, не в счёт.
fn open_to_others(run_dir: &Path, dir: &Path) -> Vec<String> {
    let mut found = Vec::new();
    for path in fs::read_dir(dir).unwrap().flatten().map(|entry| entry.path()).filter(|path| !path.is_symlink()) {
        let relative = path.strip_prefix(run_dir).unwrap().to_string_lossy().into_owned();
        if ["workspace", "artifacts", "scratch", "anchors", "engine"].iter().any(|own| relative.split('/').any(|part| part == *own)) {
            continue;
        }
        // Данные шага, файлы подставного агента и то, что шаги положили в корень каталога прогона.
        let foreign = is_user_data(&relative) || relative.contains("/stub-") || dir == run_dir && !["jobs", "decisions"].contains(&&*relative) && !relative.contains('.');
        if foreign || dir == run_dir && relative.ends_with(".md") {
            continue;
        }
        if mode_of(&path) & 0o077 != 0 {
            found.push(relative);
        }
        if path.is_dir() {
            found.extend(open_to_others(run_dir, &path));
        }
    }
    found
}

/// Файлы рабочего дерева после прогона: содержимое, у ссылки — её цель.
fn collect_project(base: &Path, dir: &Path, norm: &Normalizer, snapshot: &mut BTreeMap<String, Value>) {
    for entry in fs::read_dir(dir).unwrap().flatten() {
        let path = entry.path();
        if entry.file_name() == ".git" {
            continue;
        }
        let relative = format!("дерево/{}", norm.text(&path.strip_prefix(base).unwrap().to_string_lossy()));
        if path.is_symlink() {
            snapshot.insert(relative, json!(format!("-> {}", norm.text(&fs::read_link(&path).unwrap().to_string_lossy()))));
        } else if path.is_dir() {
            collect_project(base, &path, norm, snapshot);
        } else {
            snapshot.insert(format!("права {relative}"), json!(format!("{:o}", mode_of(&path))));
            snapshot.insert(relative, json!(mask_resets(&norm.text(&String::from_utf8_lossy(&fs::read(&path).unwrap())))));
        }
    }
}

/// Самое позднее изменение файлов с названным расширением.
fn newest(dir: &Path, extension: &str) -> SystemTime {
    fs::read_dir(dir).unwrap().flatten().map(|entry| {
        let path = entry.path();
        if path.is_dir() {
            newest(&path, extension)
        } else if path.extension().is_some_and(|found| found == extension) {
            entry.metadata().unwrap().modified().unwrap()
        } else {
            SystemTime::UNIX_EPOCH
        }
    }).max().unwrap_or(SystemTime::UNIX_EPOCH)
}

fn compare(name: &str, scenario: &Path, executors: &[Executor; 2]) -> Vec<String> {
    let shared = tempfile::tempdir().unwrap();
    let shared = shared.path().canonicalize().unwrap();
    let [left, right] = [&executors[0], &executors[1]].map(|executor| run_scenario(executor, scenario, &shared));
    let mut failures: Vec<String> = [(&executors[0], &left), (&executors[1], &right)].into_iter().flat_map(|(executor, outcome)| outcome.remarks.iter().map(move |remark| format!("{name} [{}]: {remark}", executor.name))).collect();
    let files: BTreeSet<&String> = left.snapshot.keys().chain(right.snapshot.keys()).collect();
    for file in files {
        match (left.snapshot.get(file), right.snapshot.get(file)) {
            (Some(a), Some(b)) if a == b => {}
            (Some(a), Some(b)) => failures.push(format!("{name}/{file}:\n{}", difference(a, b))),
            (Some(_), None) => failures.push(format!("{name}/{file}: есть только у node")),
            (None, _) => failures.push(format!("{name}/{file}: есть только у rust")),
        }
    }
    failures
}

/// Первые разошедшиеся места двух значений.
fn difference(left: &Value, right: &Value) -> String {
    fn visit(at: &str, left: &Value, right: &Value, found: &mut Vec<String>) {
        match (left, right) {
            (a, b) if a == b => {}
            (Value::Object(a), Value::Object(b)) => {
                for key in a.keys().chain(b.keys().filter(|key| !a.contains_key(*key))) {
                    visit(&format!("{at}.{key}"), a.get(key).unwrap_or(&Value::Null), b.get(key).unwrap_or(&Value::Null), found);
                }
            }
            (Value::Array(a), Value::Array(b)) => {
                for index in 0..a.len().max(b.len()) {
                    visit(&format!("{at}[{index}]"), a.get(index).unwrap_or(&Value::Null), b.get(index).unwrap_or(&Value::Null), found);
                }
            }
            (a, b) => found.push(format!("  {at}\n    node: {a}\n    rust: {b}")),
        }
    }
    let mut found = Vec::new();
    visit("", left, right, &mut found);
    found.truncate(4);
    found.join("\n")
}

#[test]
fn scenarios_give_the_same_run_under_both_executors() {
    let bin = repo().join("dist/src/bin.js");
    assert!(bin.exists(), "нет собранного движка {}: выполните npm ci и npm run build", bin.display());
    assert!(newest(&repo().join("dist/src"), "js") >= newest(&repo().join("src"), "ts"), "dist/ старше src/: выполните npm run build");
    let bin = bin.to_string_lossy().into_owned();
    let executors = [
        Executor { name: "node", argv: vec!["node".to_string(), bin.clone()], env: Vec::new() },
        Executor { name: "rust", argv: vec![env!("CARGO_BIN_EXE_burnex").to_string()], env: vec![("BURNEX_EXECUTOR", "rust".to_string()), ("BURNEX_NODE_BIN", bin)] },
    ];
    let mut scenarios: Vec<(String, PathBuf)> = fs::read_dir(repo().join("rust/pairs/scenarios")).unwrap().flatten().filter(|entry| entry.path().is_dir()).map(|entry| (entry.file_name().to_string_lossy().into_owned(), entry.path())).collect();
    scenarios.sort();
    // Отладка одного сценария: перечень имён через запятую. Имя, которого нет, — ошибка, а не пустой набор.
    if let Ok(only) = std::env::var("BURNEX_PAIR_ONLY") {
        let only: Vec<&str> = only.split(',').collect();
        scenarios.retain(|(name, _)| only.contains(&name.as_str()));
        assert_eq!(scenarios.len(), only.len(), "BURNEX_PAIR_ONLY называет несуществующий сценарий");
    }
    assert!(!scenarios.is_empty());
    let (queue, failures) = (Mutex::new(scenarios.iter()), Mutex::new(Vec::new()));
    std::thread::scope(|scope| {
        for _ in 0..WORKERS {
            scope.spawn(|| {
                loop {
                    let Some((name, path)) = queue.lock().unwrap().next() else { break };
                    let found = std::panic::catch_unwind(|| compare(name, path, &executors)).unwrap_or_else(|_| vec![format!("{name}: средство сравнения остановилось, причина выше")]);
                    eprintln!("{name}: {}", if found.is_empty() { "совпал" } else { "РАЗОШЁЛСЯ" });
                    failures.lock().unwrap().extend(found);
                }
            });
        }
    });
    let mut failures = failures.into_inner().unwrap();
    failures.sort();
    assert!(failures.is_empty(), "прогоны разошлись:\n{}", failures.iter().map(|text| text.chars().take(2500).collect::<String>()).collect::<Vec<_>>().join("\n"));
}

#[test]
fn moments_are_masked() {
    assert_eq!(mask_moments("с 2026-12-30T10:20:30.123Z по 2026-12-30T10:20:31Z, не 2026-12-30"), "с <time> по <time>, не 2026-12-30");
    assert_eq!(mask_moments("сессия ef1d9ce7-d73d-4547-b47b-0d243c52037f."), "сессия <uuid>.");
}
