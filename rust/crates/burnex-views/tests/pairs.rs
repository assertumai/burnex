//! Парная сверка моделей экранов: прогоны создаёт нынешний движок
//! (`node dist/src/bin.js`) на сценариях `rust/pairs/scenarios` в доме во
//! временном каталоге, ответы маршрутов даёт сервер интерфейса Node
//! (`tests/reference.mjs`), и каждый ответ сравнивается с ответом функций крейта
//! на том же каталоге — знак в знак, с порядком ключей.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use burnex_views::Query;
use serde_json::{Value, json};

fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..").canonicalize().unwrap()
}

fn copy_dir(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap().flatten() {
        let target = to.join(entry.file_name());
        if entry.path().is_dir() { copy_dir(&entry.path(), &target) } else { fs::copy(entry.path(), target).map(drop).unwrap() }
    }
}

/// Дом во временном каталоге и проекты сценариев рядом с ним.
struct World {
    root: PathBuf,
    home: PathBuf,
}

impl World {
    fn new(root: &Path) -> World {
        let root = root.canonicalize().unwrap();
        let home = root.join("home");
        fs::create_dir_all(home.join(".burnex")).unwrap();
        let agents = repo().join("rust/pairs/agent");
        let backends: String = ["claude", "codex", "cursor-agent", "copilot", "antigravity"].iter().map(|name| format!("  {name}:\n    command: {}\n", agents.join(name).display())).collect();
        fs::write(home.join(".burnex/config.yml"), format!("version: 1\nbackends:\n{backends}")).unwrap();
        World { root, home }
    }

    fn runs_root(&self) -> PathBuf {
        self.home.join(".burnex/runs")
    }

    /// Команда движка-эталона: пустое окружение, дом — временный.
    fn engine(&self, project: &Path) -> Command {
        let mut command = Command::new("node");
        command.arg(repo().join("dist/src/bin.js")).current_dir(project).env_clear().env("PATH", std::env::var_os("PATH").unwrap_or_default()).env("HOME", &self.home).env("LANG", "C.UTF-8");
        command.stdout(Stdio::null()).stderr(Stdio::null());
        command
    }

    /// Проект сценария; запуск — отдельно: живой прогон ждать нельзя.
    fn project(&self, scenario: &str) -> (PathBuf, Vec<String>) {
        let source = repo().join("rust/pairs/scenarios").join(scenario);
        let project = self.root.join(scenario).join("project");
        copy_dir(&source, &project);
        fs::create_dir_all(project.join(".burnex")).unwrap();
        if fs::rename(project.join("config.yml"), project.join(".burnex/config.yml")).is_err() {
            fs::write(project.join(".burnex/config.yml"), "version: 1\n").unwrap();
        }
        if source.join("git").exists() {
            for args in [&["init", "-q", "-b", "main"][..], &["add", "-A"], &["-c", "user.name=pairs", "-c", "user.email=pairs@example.com", "commit", "-q", "-m", "init"]] {
                assert!(Command::new("git").args(args).current_dir(&project).status().unwrap().success(), "git {args:?}");
            }
        }
        let args = fs::read_to_string(source.join("args")).map(|text| text.lines().map(str::to_string).collect()).unwrap_or_default();
        (project, args)
    }

    /// Прогнать сценарий до конца, с возобновлением, если сценарий его просит.
    fn run(&self, scenario: &str) {
        let before = self.addresses();
        let (project, args) = self.project(scenario);
        self.engine(&project).args(["run", "pipeline.yml"]).args(&args).status().unwrap();
        if let Ok(text) = fs::read_to_string(project.join("resume")) {
            fs::write(self.home.join("second"), "").unwrap();
            let first = self.addresses().into_iter().find(|address| !before.contains(address)).unwrap_or_else(|| panic!("сценарий {scenario} не оставил прогона"));
            self.engine(&project).arg("resume").args(text.lines()).arg(first.split('/').nth(1).unwrap()).status().unwrap();
            fs::remove_file(self.home.join("second")).unwrap();
        }
    }

    /// Запустить сценарий и не ждать конца.
    fn start(&self, scenario: &str) -> Child {
        let (project, args) = self.project(scenario);
        self.engine(&project).args(["run", "pipeline.yml"]).args(&args).spawn().unwrap()
    }

    /// Адреса прогонов `<проект>/<прогон>`.
    fn addresses(&self) -> Vec<String> {
        let mut out = Vec::new();
        for key in fs::read_dir(self.runs_root()).into_iter().flatten().flatten().filter(|entry| entry.path().is_dir()) {
            for run in fs::read_dir(key.path()).into_iter().flatten().flatten().filter(|entry| entry.path().is_dir() && !entry.path().is_symlink()) {
                out.push(format!("{}/{}", key.file_name().to_string_lossy(), run.file_name().to_string_lossy()));
            }
        }
        out.sort();
        out
    }

    /// Ответы сервера Node на запросы, со временем процесса `now_ms`.
    fn reference(&self, requests: &[String], now_ms: i64) -> Vec<Value> {
        let (asked, answered) = (self.root.join("requests.json"), self.root.join("replies.json"));
        fs::write(&asked, serde_json::to_string(requests).unwrap()).unwrap();
        let script = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/reference.mjs");
        let output = Command::new("node")
            .arg(script)
            .arg(repo().join("dist"))
            .arg(self.runs_root())
            .arg(&self.home)
            .arg(now_ms.to_string())
            .args([&asked, &answered])
            .current_dir(&self.root)
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("HOME", &self.home)
            .env("LANG", "C.UTF-8")
            .output()
            .unwrap();
        assert!(output.status.success(), "эталон не отработал: {}", String::from_utf8_lossy(&output.stderr));
        serde_json::from_str(&fs::read_to_string(answered).unwrap()).unwrap()
    }
}

/// Раскодировать часть строки запроса, как `URLSearchParams`.
fn decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'+' => out.push(b' '),
            b'%' if index + 2 < bytes.len() && u8::from_str_radix(&text[index + 1..index + 3], 16).is_ok() => {
                out.push(u8::from_str_radix(&text[index + 1..index + 3], 16).unwrap());
                index += 2;
            }
            byte => out.push(byte),
        }
        index += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn encode(text: &str) -> String {
    text.bytes().map(|byte| if byte.is_ascii_alphanumeric() || b"-_.~/".contains(&byte) { (byte as char).to_string() } else { format!("%{byte:02X}") }).collect()
}

/// Ответ крейта на запрос в том же виде, что у эталона: `{ code, body }`.
fn mine(runs_root: &Path, request: &str, now_ms: i64) -> Value {
    let (path, query_text) = request.split_once('?').unwrap_or((request, ""));
    let query: Vec<(String, String)> = query_text.split('&').filter(|pair| !pair.is_empty()).map(|pair| pair.split_once('=').unwrap_or((pair, ""))).map(|(key, value)| (decode(key), decode(value))).collect();
    let query: &Query = &query;
    let reply = match path {
        "/api/overview" => burnex_views::overview(runs_root, now_ms),
        "/api/run" => burnex_views::run(runs_root, query),
        "/api/file" => burnex_views::file(runs_root, query),
        "/api/step-output" => burnex_views::step_output(runs_root, query),
        "/api/review-feed" => burnex_views::review_feed(runs_root, query),
        "/api/discuss-feed" => burnex_views::discuss_feed(runs_root, query),
        "/api/runs" => burnex_views::runs(runs_root, query, now_ms),
        "/api/usage" => burnex_views::usage(runs_root, query, now_ms),
        "/api/usage-records" => burnex_views::usage_records(runs_root, query, now_ms),
        other => panic!("незнакомый маршрут {other}"),
    };
    match reply {
        Ok(body) => json!({ "code": 200, "body": body }),
        Err((code, message)) => json!({ "code": code, "body": burnex_views::error_body(path, &message) }),
    }
}

/// Место первого различия двух значений; порядок ключей объекта тоже сравнивается.
fn difference(left: &Value, right: &Value, at: &str) -> Option<String> {
    match (left, right) {
        (Value::Object(a), Value::Object(b)) => {
            let (keys_a, keys_b): (Vec<_>, Vec<_>) = (a.keys().collect(), b.keys().collect());
            if keys_a != keys_b {
                return Some(format!("{at}: ключи {keys_a:?} против {keys_b:?}"));
            }
            // Текст отказа схемы у Node пишет zod, здесь — serde: у замечания `malformed`
            // сверяются вид, файл и место, но не текст.
            let reworded = |key: &str| key == "detail" && a.get("kind").and_then(Value::as_str) == Some("malformed") && a.contains_key("readerFormat");
            a.iter().filter(|(key, _)| !reworded(key)).find_map(|(key, value)| difference(value, &b[key], &format!("{at}.{key}")))
        }
        (Value::Array(a), Value::Array(b)) => {
            if a.len() != b.len() {
                return Some(format!("{at}: длина {} против {}: {left} против {right}", a.len(), b.len()));
            }
            a.iter().zip(b).enumerate().find_map(|(index, (x, y))| difference(x, y, &format!("{at}[{index}]")))
        }
        // Целое и дробное число у serde_json не равны: `1` и `1.0` — разные ответы.
        _ if left == right => None,
        _ => Some(format!("{at}: {left} против {right}")),
    }
}

/// Запросы ко всему, что есть в корне прогонов: общие экраны, каждый прогон, каждый шаг и его файлы.
fn requests(world: &World) -> Vec<String> {
    let runs_root = world.runs_root();
    let addresses = world.addresses();
    let mut out: Vec<String> = ["/api/overview", "/api/runs", "/api/runs?trait=failed", "/api/runs?trait=abandoned", "/api/runs?trait=abandoned&trait=failed&older-than=0s", "/api/runs?older-than=1h", "/api/runs?older-than=0s", "/api/usage", "/api/usage?days=1", "/api/usage?days=30", "/api/usage-records", "/api/usage-records?trait=failed", "/api/usage-records?older-than=0s", "/api/usage-records?older-than=2d"]
        .iter()
        .map(|text| (*text).to_string())
        .collect();
    let listed: String = addresses.iter().map(|address| format!("run={}&", encode(address))).collect();
    out.push(format!("/api/runs?{listed}run=nokey/norun"));
    for address in &addresses {
        let (key, run_id) = address.split_once('/').unwrap();
        let run = encode(address);
        out.push(format!("/api/run?run={run}"));
        out.push(format!("/api/runs?project={key}"));
        out.push(format!("/api/runs?project={key}&trait=failed"));
        out.push(format!("/api/usage-records?project={key}"));
        out.push(format!("/api/file?run={run}&path=run.json"));
        out.push(format!("/api/file?run={run}&path=events.ndjson&side=head"));
        out.push(format!("/api/file?run={run}&path=..%2F{run_id}%2Fstatus.json"));
        out.push(format!("/api/file?run={run}&path=..%2Fusage.sqlite"));
        out.push(format!("/api/file?run={run}&path=%2Fetc%2Fhosts"));
        out.push(format!("/api/file?run={run}&path=jobs"));
        let snapshot = burnex_views::run(&runs_root, &[("run".to_string(), address.clone())]).unwrap();
        for job in snapshot["jobs"].as_array().unwrap() {
            let job_id = job["id"].as_str().unwrap();
            let passes = job["loop"]["passes"].as_array().cloned().unwrap_or_default();
            let mut steps: Vec<(Option<u64>, &Value)> = job["steps"].as_array().unwrap().iter().map(|step| (None, step)).collect();
            for pass in &passes {
                steps.extend(pass["steps"].as_array().into_iter().flatten().map(|step| (pass["index"].as_u64(), step)));
            }
            for (pass, step) in steps {
                let pass = pass.map(|pass| format!("&pass={pass}")).unwrap_or_default();
                let base = format!("run={run}&job={}&step={}{pass}", encode(job_id), encode(step["id"].as_str().unwrap()));
                out.push(format!("/api/step-output?{base}"));
                out.push(format!("/api/step-output?{base}&attempt=1&stdoutOffset=3&stderrOffset=0"));
                out.push(format!("/api/step-output?{base}&attempt=2"));
                out.push(format!("/api/step-output?{base}&participant=aggregator"));
                out.push(format!("/api/step-output?{base}&participant=one&round=1"));
                out.push(format!("/api/step-output?{base}&participant=defender&round=1&thread=one"));
                out.push(format!("/api/review-feed?{base}"));
                out.push(format!("/api/discuss-feed?{base}"));
                for file in step["files"].as_array().into_iter().flatten() {
                    out.push(format!("/api/file?run={run}&path={}", encode(file["path"].as_str().unwrap())));
                }
            }
            out.push(format!("/api/step-output?run={run}&job={}&step=absent", encode(job_id)));
            out.push(format!("/api/review-feed?run={run}&job={}&step=absent", encode(job_id)));
            out.push(format!("/api/discuss-feed?run={run}&job={}&step=absent&pass=1", encode(job_id)));
        }
    }
    // Отказы разбора запроса: коды и тексты.
    let run = addresses.first().map(|address| encode(address)).unwrap_or_default();
    for text in [
        "/api/run",
        "/api/run?run=bad",
        "/api/run?run=..%2Fx",
        "/api/run?run=a%2Fb%2Fc",
        "/api/run?run=nokey%2Fnorun",
        "/api/file",
        "/api/file?run=nokey%2Fnorun",
        "/api/file?run=nokey%2Fnorun&path=run.json",
        "/api/step-output?run=nokey%2Fnorun&job=a&step=b",
        "/api/step-output?job=a&step=b",
        "/api/review-feed?run=nokey%2Fnorun&job=a",
        "/api/discuss-feed?run=nokey%2Fnorun&job=a&step=b",
        "/api/runs?trait=odd",
        "/api/runs?older-than=soon",
        "/api/runs?older-than=5",
        "/api/runs?older-than=-1h",
        "/api/runs?older-than=",
        "/api/runs?project=..",
        "/api/runs?project=a%2Fb",
        "/api/runs?run=a%2Fb&trait=failed",
        "/api/runs?run=a%2Fb&project=a",
        "/api/runs?run=bad",
        "/api/runs?run=a%2Fb&run=a%2Fb",
        "/api/usage?days=0",
        "/api/usage?days=x",
        "/api/usage?days=1.5",
        "/api/usage?days=3651",
        "/api/usage?days=3650",
        "/api/usage?days=",
        "/api/usage?days=+7",
        "/api/usage?days=1e1",
        "/api/usage?days=0x10",
        "/api/usage-records?trait=abandoned",
        "/api/usage-records?older-than=later",
        "/api/usage-records?project=.",
        "/api/usage-records?project=absent",
    ] {
        out.push(text.to_string());
    }
    for tail in ["step=..", "job=..&step=a", "step=a&attempt=0", "step=a&attempt=x", "step=a&pass=0", "step=a&pass=1.5", "step=a&participant=..", "step=a&round=1", "step=a&participant=p&round=0", "step=a&participant=p&thread=t", "step=a&participant=p&round=1&thread=..", "step=a&stdoutOffset=-1", "step=a&stderrOffset=x", "step=a&stdoutOffset=1e2"] {
        let job = if tail.contains("job=") { "" } else { "&job=a" };
        out.push(format!("/api/step-output?run={run}{job}&{tail}"));
    }
    out.push(format!("/api/review-feed?run={run}&job=a&step=b&pass=0"));
    out.push(format!("/api/discuss-feed?run={run}&job=a&step=.."));
    out.push(format!("/api/runs?{}", (0..501).map(|index| format!("run=a%2Fr{index}")).collect::<Vec<_>>().join("&")));
    out
}

/// Сверить все запросы: ответы крейта до эталона, эталон, ответы крейта после.
/// До эталона хранилище расхода ведёт только движок, после — ещё и сервер Node.
fn compare(world: &World, stage: &str, requests: Vec<String>, failures: &mut Vec<String>) -> usize {
    let now_ms = burnex_journal::clock::now_ms();
    let runs_root = world.runs_root();
    let before: Vec<Value> = requests.iter().map(|request| mine(&runs_root, request, now_ms)).collect();
    let expected = world.reference(&requests, now_ms);
    assert_eq!(expected.len(), requests.len());
    let mut codes = std::collections::BTreeMap::new();
    for (request, reply) in requests.iter().zip(&expected) {
        *codes.entry((request.split('?').next().unwrap(), reply["code"].as_u64().unwrap())).or_insert(0) += 1;
    }
    eprintln!("{stage}: ответы эталона по маршрутам и кодам: {codes:?}");
    if let Some(dump) = std::env::var_os("BURNEX_VIEWS_DUMP") {
        fs::write(Path::new(&dump).join(format!("{}.json", stage.replace(' ', "-"))), serde_json::to_string_pretty(&json!({ "requests": requests, "replies": expected })).unwrap()).unwrap();
    }
    for (index, request) in requests.iter().enumerate() {
        let after = mine(&runs_root, request, now_ms);
        for (label, got) in [("до эталона", &before[index]), ("после эталона", &after)] {
            if let Some(place) = difference(&expected[index], got, "") {
                failures.push(format!("[{stage}, {label}] {request}\n    {place}"));
            }
        }
    }
    requests.len()
}

#[test]
fn screens_match_node() {
    if std::env::var_os("BURNEX_VIEWS_SKIP_PAIRS").is_some() {
        return;
    }
    let work = tempfile::tempdir().unwrap();
    let world = World::new(work.path());
    for scenario in ["linear", "outputs", "failure", "agent", "agent-flow", "agent-rounds", "loops", "until", "decision", "retries", "budget", "conditions", "context", "parallel", "resume-loops", "resume-plain", "scripts", "inputs", "job-retries-plain"] {
        world.run(scenario);
    }
    // Отменённый прогон.
    let mut cancelled = world.start("decision-cancel");
    std::thread::sleep(Duration::from_millis(1500));
    Command::new("kill").args(["-TERM", &cancelled.id().to_string()]).status().unwrap();
    cancelled.wait().unwrap();

    // Идущий прогон: сценарий спит на втором шаге.
    let known = world.addresses().len();
    let mut live = world.start("cancel");
    for _ in 0..100 {
        if world.addresses().len() > known && world.addresses().iter().any(|address| world.runs_root().join(address).join("jobs/first/steps/slow/stdout.log").exists() || world.runs_root().join(address).join("jobs/first/steps").is_dir()) {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    std::thread::sleep(Duration::from_millis(1500));
    let mut failures = Vec::new();
    let mut total = compare(&world, "идёт прогон", requests(&world), &mut failures);
    Command::new("kill").args(["-TERM", &live.id().to_string()]).status().unwrap();
    live.wait().unwrap();
    total += compare(&world, "прогоны кончились", requests(&world), &mut failures);

    // Каталог прогона удалён: экраны читают запись хранилища расхода.
    let gone = world.addresses().into_iter().next().unwrap();
    fs::remove_dir_all(world.runs_root().join(&gone)).unwrap();
    let mut removed = vec![format!("/api/run?run={}", encode(&gone))];
    removed.extend(["/api/overview", "/api/usage", "/api/usage-records", "/api/runs"].iter().map(|text| (*text).to_string()));
    let now_ms = burnex_journal::clock::now_ms();
    let expected = world.reference(&removed, now_ms);
    for (request, expected) in removed.iter().zip(&expected) {
        if let Some(place) = difference(expected, &mine(&world.runs_root(), request, now_ms), "") {
            failures.push(format!("[каталог удалён] {request}\n    {place}"));
        }
    }
    total += removed.len();

    eprintln!("сверено запросов: {total}, расхождений: {}", failures.len());
    assert!(failures.is_empty(), "расхождения с Node ({} из {total}):\n{}", failures.len(), failures.iter().take(40).cloned().collect::<Vec<_>>().join("\n"));
}

/// Рукотворные журналы (`tests/fixtures.mjs`): ленты `review` и `discuss`, расход по
/// дням и моделям, прежнее хранилище расхода, битые журналы.
#[test]
fn fixtures_match_node() {
    if std::env::var_os("BURNEX_VIEWS_SKIP_PAIRS").is_some() {
        return;
    }
    let work = tempfile::tempdir().unwrap();
    let world = World::new(work.path());
    fs::create_dir_all(world.runs_root()).unwrap();
    let script = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures.mjs");
    let output = Command::new("node")
        .arg(script)
        .arg(repo().join("dist"))
        .arg(world.runs_root())
        .arg(world.root.join("projects"))
        .arg(std::process::id().to_string())
        .current_dir(&world.root)
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("HOME", &world.home)
        .env("LANG", "C.UTF-8")
        .output()
        .unwrap();
    assert!(output.status.success(), "журналы не засеяны: {}", String::from_utf8_lossy(&output.stderr));
    let seeded: Vec<String> = serde_json::from_slice(&output.stdout).unwrap();
    let mut failures = Vec::new();
    let total = compare(&world, "рукотворные журналы", seeded, &mut failures);
    eprintln!("сверено запросов: {total}, расхождений: {}", failures.len());
    assert!(failures.is_empty(), "расхождения с Node ({} из {total}):\n{}", failures.len(), failures.iter().take(60).cloned().collect::<Vec<_>>().join("\n"));
}
