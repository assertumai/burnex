//! Сверка с эталоном: команда исполняется движком на Node (`dist/src/bin.js`) и
//! этим крейтом на одном и том же каталоге; сравниваются stdout, stderr, код и,
//! у команд, меняющих диск, состояние каталога. Перед вторым исполнителем
//! каталог возвращается из копии по тому же пути: пути в журнале абсолютны.
//!
//! Прогоны готовит эталон на сценариях `rust/pairs/scenarios` и на пайплайнах теста.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::{Call, execute};

fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..").canonicalize().unwrap()
}

fn node_bin() -> PathBuf {
    repo().join("dist/src/bin.js")
}

/// Итог команды: stdout, stderr, код (`None` — вызов отдан движку на Node).
#[derive(Debug, PartialEq)]
struct Ran {
    out: String,
    err: String,
    code: Option<i32>,
}

/// Временный каталог с домом и проектом; прогоны лежат в `home/.burnex/runs`.
struct Fixture {
    _temp: tempfile::TempDir,
    root: PathBuf,
    home: PathBuf,
    project: PathBuf,
}

/// С переменной `RUNCMD_SHOW` тесты печатают сверенный вывод команд (`cargo test -- --nocapture`).
fn show(args: &[&str], ran: &Ran) {
    if std::env::var_os("RUNCMD_SHOW").is_some() {
        eprintln!("$ burnex {}\n{}{}[код {:?}]", args.join(" "), ran.out, ran.err, ran.code);
    }
}

fn sh(dir: &Path, program: &str, args: &[&str]) -> String {
    let output = Command::new(program).args(args).current_dir(dir).env("GIT_CONFIG_GLOBAL", "/dev/null").env("GIT_CONFIG_NOSYSTEM", "1").output().unwrap();
    assert!(output.status.success(), "{program} {args:?}: {}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn commit(dir: &Path, message: &str) {
    sh(dir, "git", &["add", "-A"]);
    sh(dir, "git", &["-c", "user.name=pairs", "-c", "user.email=pairs@example.com", "commit", "-q", "-m", message]);
}

impl Fixture {
    /// Пустой проект с конфигурацией; `git` — репозиторий с первым коммитом.
    fn new(pipeline: &str, git: bool) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let (home, project) = (root.join("home"), root.join("project"));
        fs::create_dir_all(home.join(".burnex")).unwrap();
        fs::create_dir_all(project.join(".burnex")).unwrap();
        fs::write(project.join(".burnex/config.yml"), "version: 1\n").unwrap();
        fs::write(project.join("pipeline.yml"), pipeline).unwrap();
        // Бэкенды подменены подставным агентом сценариев.
        let agents = repo().join("rust/pairs/agent");
        fs::write(home.join(".burnex/config.yml"), format!("version: 1\nbackends:\n  claude:\n    command: {}\n", agents.join("claude").display())).unwrap();
        if git {
            sh(&project, "git", &["init", "-q", "-b", "main"]);
            commit(&project, "init");
        }
        Self { _temp: temp, root, home, project }
    }

    /// Проект сценария парных прогонов с одним прогоном эталона.
    fn scenario(name: &str, git: bool) -> Self {
        let fixture = Self::new(&fs::read_to_string(repo().join("rust/pairs/scenarios").join(name).join("pipeline.yml")).unwrap(), git);
        fixture.pipeline_run();
        fixture
    }

    fn command(&self, cwd: &Path, args: &[&str], env: &[(&str, &str)]) -> Command {
        let mut command = Command::new("node");
        command.arg(node_bin()).args(args).current_dir(cwd).env_clear().env("PATH", std::env::var_os("PATH").unwrap_or_default()).env("HOME", &self.home).env("LANG", "C.UTF-8").envs(env.iter().copied());
        command
    }

    /// Прогон пайплайна проекта эталоном; идентификаторы прогонов различаются секундой.
    fn pipeline_run(&self) -> Ran {
        if !self.runs().is_empty() {
            std::thread::sleep(Duration::from_millis(1100));
        }
        self.node_in(&self.project, &["run", "pipeline.yml", "--quiet"], &[])
    }

    fn node_in(&self, cwd: &Path, args: &[&str], env: &[(&str, &str)]) -> Ran {
        let output = self.command(cwd, args, env).output().unwrap();
        Ran { out: String::from_utf8_lossy(&output.stdout).into_owned(), err: String::from_utf8_lossy(&output.stderr).into_owned(), code: output.status.code() }
    }

    /// Отказы, общие командам проекта: справка и лишний флаг, негодная конфигурация, испорченный журнал.
    fn common_refusals(&self, args: &[&str]) {
        for extra in ["--help", "-h", "--bogus=1"] {
            let args: Vec<&str> = args.iter().copied().chain([extra]).collect();
            assert_eq!(self.same_changing(&args).code, Some(2), "{args:?}");
        }
        let saved = self.save();
        for config in ["version: 1\nunknown: 1\n", "version: 1\nruns:\n  root: 5\n"] {
            fs::write(self.project.join(".burnex/config.yml"), config).unwrap();
            assert_eq!(self.same_changing(args).code, Some(2), "{config}");
            // Отказ конфигурации важнее отказа разбора.
            assert!(!self.same(&[args[0], "--bogus"]).err.contains("bogus"));
        }
        self.restore(&saved);
    }

    fn broken_journal_refusals(&self, args: &[&str]) {
        let saved = self.save();
        for (name, text) in [("run.json", "{"), ("run.json", "{}"), ("status.json", "[1,"), ("status.json", "{\"format\":99}")] {
            fs::write(self.run_dir().join(name), text).unwrap();
            assert_eq!(self.same_changing(args).code, Some(2), "{name}: {text}");
            self.restore(&saved);
        }
    }

    fn rust_in(&self, cwd: &Path, args: &[&str], env: &[(&str, &str)]) -> Ran {
        let mut vars: HashMap<String, String> = HashMap::from([("HOME".to_string(), self.home.to_string_lossy().into_owned()), ("BURNEX_NODE_BIN".to_string(), node_bin().to_string_lossy().into_owned())]);
        vars.extend(env.iter().map(|(name, value)| (name.to_string(), value.to_string())));
        let rest: Vec<String> = args[1..].iter().map(|arg| arg.to_string()).collect();
        let (output, result) = execute(args[0], &rest, &Call { cwd, burnex_home: &self.home.join(".burnex"), env: &vars });
        let text = |stderr: bool| output.lines.iter().filter(|(to, _)| *to == stderr).map(|(_, line)| format!("{line}\n")).collect::<String>();
        Ran { out: text(false), err: text(true), code: result.unwrap() }
    }

    /// Каталоги прогонов проекта, от старого к новому.
    fn runs(&self) -> Vec<PathBuf> {
        let mut runs: Vec<PathBuf> = fs::read_dir(self.home.join(".burnex/runs"))
            .into_iter()
            .flatten()
            .flatten()
            .filter(|key| key.path().is_dir())
            .flat_map(|key| fs::read_dir(key.path()).into_iter().flatten().flatten())
            .map(|entry| entry.path())
            .filter(|path| path.is_dir() && !path.is_symlink())
            .collect();
        runs.sort();
        runs
    }

    fn run_dir(&self) -> PathBuf {
        self.runs().pop().expect("прогон эталона")
    }

    /// Копия всего каталога — чтобы вернуть его перед вторым исполнителем.
    fn save(&self) -> tempfile::TempDir {
        let saved = tempfile::tempdir().unwrap();
        sh(&self.root, "cp", &["-a", "home", "project", &saved.path().to_string_lossy()]);
        saved
    }

    fn restore(&self, saved: &tempfile::TempDir) {
        fs::remove_dir_all(&self.home).unwrap();
        fs::remove_dir_all(&self.project).unwrap();
        sh(saved.path(), "cp", &["-a", "home", "project", &self.root.to_string_lossy()]);
        // У скопированных файлов другие inode и время: индекс git сверяется с ними заново.
        for dir in [".", "web", "api"].map(|dir| self.project.join(dir)).into_iter().filter(|dir| dir.join(".git").exists()) {
            let _ = Command::new("git").args(["update-index", "-q", "--refresh"]).current_dir(dir).output();
        }
    }

    /// Состояние диска: файлы с содержимым, ссылки, записи рабочих деревьев, статус git.
    fn disk(&self) -> BTreeMap<String, String> {
        fn walk(dir: &Path, root: &Path, found: &mut BTreeMap<String, String>) {
            for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
                let (path, kind) = (entry.path(), entry.file_type().unwrap());
                let name = path.strip_prefix(root).unwrap().to_string_lossy().into_owned();
                if kind.is_symlink() {
                    found.insert(name, format!("-> {}", fs::read_link(&path).unwrap().display()));
                } else if kind.is_dir() && name.starts_with("project/") && name.ends_with("/.git") {
                    // Из служебного каталога git важны только записи рабочих деревьев.
                    let records: Vec<String> = fs::read_dir(path.join("worktrees")).into_iter().flatten().flatten().map(|record| record.file_name().to_string_lossy().into_owned()).collect();
                    found.insert(name, format!("worktrees: {}", records.len()));
                } else if kind.is_dir() {
                    found.insert(format!("{name}/"), String::new());
                    walk(&path, root, found);
                } else if name.ends_with("usage.sqlite") {
                    // Сама база у движков различается байтами: сверяются её записи.
                    let db = rusqlite::Connection::open(&path).unwrap();
                    let mut rows = db.prepare("SELECT address, record, source FROM usage_records").unwrap();
                    let rows = rows.query_map([], |row| Ok(format!("{} {:?} {}\n", row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?, row.get::<_, String>(2)?))).unwrap();
                    found.insert(name, rows.map(Result::unwrap).collect());
                } else if !name.contains(".tmp-") {
                    found.insert(name, String::from_utf8_lossy(&fs::read(&path).unwrap()).into_owned());
                }
            }
        }
        let mut found = BTreeMap::new();
        walk(&self.root, &self.root, &mut found);
        for dir in [".", "web", "api"].into_iter().filter(|dir| self.project.join(dir).join(".git").exists()) {
            found.insert(format!("<git status {dir}>"), sh(&self.project.join(dir), "git", &["status", "--porcelain"]));
        }
        found
    }

    /// Команда, не меняющая диск: оба исполнителя на одном каталоге.
    fn same(&self, args: &[&str]) -> Ran {
        self.same_in(&self.project, args, &[])
    }

    fn same_in(&self, cwd: &Path, args: &[&str], env: &[(&str, &str)]) -> Ran {
        let (expected, actual) = (self.node_in(cwd, args, env), self.rust_in(cwd, args, env));
        assert_eq!(actual, expected, "burnex {}", args.join(" "));
        show(args, &actual);
        actual
    }

    /// Команда, меняющая диск: эталон, возврат каталога из копии, перенос; сравниваются вывод и диск.
    fn same_changing(&self, args: &[&str]) -> Ran {
        self.same_changing_in(&self.project, args, &[])
    }

    fn same_changing_in(&self, cwd: &Path, args: &[&str], env: &[(&str, &str)]) -> Ran {
        let saved = self.save();
        // Оба исполнителя получают каталог одинаково: возвращённым из копии.
        self.restore(&saved);
        let (expected, expected_disk) = (self.node_in(cwd, args, env), self.disk());
        self.restore(&saved);
        let (actual, actual_disk) = (self.rust_in(cwd, args, env), self.disk());
        assert_eq!(actual, expected, "burnex {}", args.join(" "));
        assert_eq!(actual_disk, expected_disk, "диск после burnex {}", args.join(" "));
        show(args, &actual);
        actual
    }

    fn rewrite_pipeline(&self, from: &str, to: &str) {
        let text = fs::read_to_string(self.project.join("pipeline.yml")).unwrap();
        assert!(text.contains(from), "в пайплайне нет «{from}»");
        fs::write(self.project.join("pipeline.yml"), text.replace(from, to)).unwrap();
    }
}

// ───── decide ─────

const WAITING: &str = "version: 1
kind: pipeline
name: wait
jobs:
  ship:
    steps:
      - id: approve
        decision:
          prompt: Выпускаем?
          outcomes:
            ok: continue
            no: { effect: reject, label: Отклонить }
            again: restart
          deadline: 60s
          on_expire: ok
      - id: release
        run: echo released
";

/// Идущий прогон эталона; с уходом значения процесс убивается.
struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Прогон эталона, остановившийся на ожидании решения.
fn waiting(fixture: &Fixture) -> Running {
    let running = Running(fixture.command(&fixture.project, &["run", "pipeline.yml", "--quiet"], &[]).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap());
    let started = Instant::now();
    loop {
        let status = fixture.runs().pop().and_then(|run| fs::read_to_string(run.join("status.json")).ok());
        if status.is_some_and(|text| text.contains("\"wait_id\"")) {
            return running;
        }
        assert!(started.elapsed() < Duration::from_secs(30), "прогон не дошёл до ожидания решения");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn decide_writes_the_decision_of_a_stopped_run() {
    let fixture = Fixture::new(WAITING, false);
    drop(waiting(&fixture));
    for args in [
        &["decide", "latest", "ok"][..],
        &["decide", "latest", "ok", "--step", "ship/approve"],
        &["decide", "latest", "no", "--reason", "рано выпускать", "--step", "approve"],
        &["decide", "latest", "again", "--from", "ship/release"],
        &["decide", "latest", "again", "--from=ship"],
    ] {
        let ran = fixture.same_changing(args);
        assert_eq!(ran.code, Some(0));
        assert!(ran.out.contains("решение записано: ship/approve") && ran.out.contains("не идёт — решение применится при возобновлении"), "{}", ran.out);
    }
    let decisions: Vec<_> = fs::read_dir(fixture.run_dir().join("decisions")).unwrap().flatten().collect();
    assert_eq!(decisions.len(), 1);
    assert_eq!(serde_json::from_str::<Value>(&fs::read_to_string(decisions[0].path()).unwrap()).unwrap(), json!({ "outcome": "again", "restart_from": "ship" }));
}

#[test]
fn decide_refuses_like_the_engine() {
    let fixture = Fixture::new(WAITING, false);
    drop(waiting(&fixture));
    for args in [
        &["decide"][..],
        &["decide", "latest"],
        &["decide", "nope", "ok"],
        &["decide", "latest", "maybe"],
        &["decide", "latest", "no"],
        &["decide", "latest", "no", "--reason", "  "],
        &["decide", "latest", "again"],
        &["decide", "latest", "again", "--from", "ship/nope"],
        &["decide", "latest", "ok", "--step", "other"],
        &["decide", "latest", "ok", "--step"],
        &["decide", "latest", "ok", "extra"],
        &["decide", "latest", "ok", "--bogus"],
    ] {
        let ran = fixture.same_changing(args);
        assert_eq!(ran.code, Some(2), "{args:?}");
    }
    assert!(!fixture.run_dir().join("decisions").exists());

    // Несколько ожиданий: без `--step` решение не принимается, имя шага в двух работах неоднозначно.
    let status_file = fixture.run_dir().join("status.json");
    let mut status: Value = serde_json::from_str(&fs::read_to_string(&status_file).unwrap()).unwrap();
    let first = status["awaiting"][0].clone();
    for (job, step, wait) in [("other", "approve", "1111111111111111"), ("other", "ask", "2222222222222222")] {
        let mut more = first.clone();
        (more["job"], more["step"], more["wait_id"]) = (json!(job), json!(step), json!(wait));
        status["awaiting"].as_array_mut().unwrap().push(more);
    }
    fs::write(&status_file, serde_json::to_string_pretty(&status).unwrap()).unwrap();
    for args in [&["decide", "latest", "ok"][..], &["decide", "latest", "ok", "--step", "approve"], &["decide", "latest", "ok", "--step", "none"]] {
        assert_eq!(fixture.same_changing(args).code, Some(2), "{args:?}");
    }
    for args in [&["decide", "latest", "ok", "--step", "ask"][..], &["decide", "latest", "ok", "--step", "other/approve"]] {
        assert_eq!(fixture.same_changing(args).code, Some(0), "{args:?}");
    }

    fixture.common_refusals(&["decide", "latest", "ok"]);
    fixture.broken_journal_refusals(&["decide", "latest", "ok", "--step", "ask"]);

    // Прогон без ожидания.
    let finished = Fixture::scenario("linear", false);
    assert_eq!(finished.same(&["decide", "latest", "ok"]).code, Some(2));
    // Пайплайн прогона исчез: отказ раскрытия печатается так же.
    fs::remove_file(fixture.project.join("pipeline.yml")).unwrap();
    assert_eq!(fixture.same_changing(&["decide", "latest", "ok", "--step", "ask"]).code, Some(2));
}

#[test]
fn decide_reaches_a_running_run() {
    let fixture = Fixture::new(WAITING, false);
    let mut running = waiting(&fixture);
    // Отказ живому прогону ничего не пишет, поэтому исполнители сверяются на нём же.
    assert_eq!(fixture.same(&["decide", "latest", "maybe"]).code, Some(2));
    let ran = fixture.rust_in(&fixture.project, &["decide", "latest", "ok"], &[]);
    assert_eq!((ran.out.as_str(), ran.code), ("решение записано: ship/approve → ok (continue)\n", Some(0)));
    // Ждущий исполнитель прочёл файл решения и довёл прогон до конца.
    let started = Instant::now();
    let code = loop {
        if let Some(status) = running.0.try_wait().unwrap() {
            break status.code();
        }
        assert!(started.elapsed() < Duration::from_secs(30), "прогон не принял решения");
        std::thread::sleep(Duration::from_millis(50));
    };
    assert_eq!(code, Some(0));
    let status: Value = serde_json::from_str(&fs::read_to_string(fixture.run_dir().join("status.json")).unwrap()).unwrap();
    assert_eq!(status["jobs"][0]["steps"][0]["decision"]["outcome"], "ok");
}

// ───── diff ─────

#[test]
fn diff_compares_prompts_trees_and_step_sets() {
    let fixture = Fixture::scenario("agent", true);
    assert_eq!(fixture.same(&["diff", "latest", "latest"]).out, "различий нет: все шаги совпали по ключам\n");
    fixture.rewrite_pipeline("Напиши черновик заметки о выпуске.", "Напиши черновик заметки о выпуске.\\nДобавь список изменений.");
    fixture.rewrite_pipeline("run: echo noted", "run: [sh, -c, 'echo noted > note.txt']");
    fixture.rewrite_pipeline("  refuse:", "  extra:\n    steps:\n      - id: only\n        run: echo only\n  refuse:");
    fixture.pipeline_run();
    let runs: Vec<String> = fixture.runs().iter().map(|run| run.file_name().unwrap().to_string_lossy().into_owned()).collect();
    let short = |run: &str| run.rsplit('-').next().unwrap().to_string();
    let forward = fixture.same(&["diff", &runs[0], &runs[1]]);
    assert!(forward.out.contains("write/draft: различается\n  промпт:\n") && forward.out.contains(&format!("extra/only: есть только в {}", short(&runs[1]))), "{}", forward.out);
    let backward = fixture.same(&["diff", &short(&runs[1]), &short(&runs[0])]);
    assert!(backward.out.contains(&format!("extra/only: есть только в {}", short(&runs[1]))), "{}", backward.out);
    for args in [&["diff"][..], &["diff", "latest"], &["diff", "latest", "nope"], &["diff", "a", "b", "c"]] {
        assert_eq!(fixture.same(args).code, Some(2), "{args:?}");
    }
    fixture.common_refusals(&["diff", "latest", "latest"]);
    fixture.broken_journal_refusals(&["diff", "latest", "latest"]);
    // Из каталога вне репозитория сегодняшнее дерево фиксируется иначе, чем дерево прогонов.
    fs::remove_dir_all(fixture.project.join(".git")).unwrap();
    fixture.same(&["diff", &runs[0], &runs[1]]);
}

#[test]
fn diff_names_changed_paths_of_git_trees() {
    let fixture = Fixture::scenario("worktree", true);
    fixture.rewrite_pipeline("echo one > one.txt;", "echo one > one.txt; echo три > три.txt;");
    fixture.rewrite_pipeline("echo side > side.txt", "echo other > side.txt");
    fixture.pipeline_run();
    let ran = fixture.same(&["diff", "latest", "latest"]);
    assert_eq!(ran.code, Some(0));
    let runs: Vec<String> = fixture.runs().iter().map(|run| run.file_name().unwrap().to_string_lossy().into_owned()).collect();
    let ran = fixture.same(&["diff", &runs[0], &runs[1]]);
    assert!(ran.out.contains("  дерево:\n    три.txt\n"), "{}", ran.out);
}

#[test]
fn diff_names_changed_paths_of_hash_manifests() {
    let fixture = Fixture::scenario("copy", false);
    fixture.rewrite_pipeline("echo base > base.txt;", "echo base > base.txt; echo more > more.txt;");
    fixture.rewrite_pipeline("echo left > left.txt", "echo LEFT > left.txt");
    fixture.pipeline_run();
    let runs: Vec<String> = fixture.runs().iter().map(|run| run.file_name().unwrap().to_string_lossy().into_owned()).collect();
    let ran = fixture.same(&["diff", &runs[0], &runs[1]]);
    assert!(ran.out.contains("  дерево:\n"), "{}", ran.out);
    // Тела манифестов сняты уборкой: дерево несравнимо, остальное сравнивается.
    fs::remove_dir_all(fixture.runs()[0].join("anchors")).unwrap();
    fixture.same(&["diff", &runs[0], &runs[1]]);
    // Замок одного из прогонов снят: раскладка сессий отсутствует у него, а не «совпала».
    fs::remove_file(fixture.runs()[1].join("pipeline.lock.yml")).unwrap();
    let ran = fixture.same(&["diff", &runs[0], &runs[1]]);
    assert!(ran.out.contains("раскладка сессий: отсутствует у прогона b"), "{}", ran.out);
}

#[test]
fn line_diff_follows_the_longest_common_subsequence() {
    // Векторы сняты эталоном (`lineDiff` из `run/diff.ts`).
    assert_eq!(crate::diff::line_diff("a\nb\nc", "a\nx\nc\nd"), ["  - b", "  + x", "  + d"]);
    assert_eq!(crate::diff::line_diff("", "a"), ["  - ", "  + a"]);
    assert_eq!(crate::diff::line_diff("a\nb", "b\na"), ["  - a", "  + a"]);
    assert!(crate::diff::line_diff("same\n", "same\n").is_empty());
}

// ───── apply ─────

#[test]
fn apply_lays_isolated_work_onto_the_tree() {
    let fixture = Fixture::scenario("worktree", true);
    let ran = fixture.same_changing(&["apply"]);
    assert_eq!((ran.out.as_str(), ran.code), ("наложено: first, second, side\n", Some(0)));
    assert_eq!(fs::read_to_string(fixture.project.join("side.txt")).unwrap(), "side\n");
    assert!(!fixture.project.join("pipeline.yml").exists());
    // Повторное наложение на уже изменённое дерево.
    fixture.same_changing(&["apply", "latest"]);
}

#[test]
fn apply_takes_one_job_and_refuses_conflicts() {
    let fixture = Fixture::scenario("worktree", true);
    for args in [&["apply", "--job", "nope"][..], &["apply", "--job", "side", "--lane", "x"], &["apply", "nope"], &["apply", "--lane", "none"], &["apply", "--job", "after-side"]] {
        fixture.same_changing(args);
    }
    let saved = fixture.save();
    assert_eq!(fixture.same_changing(&["apply", "--job", "side"]).out, "наложено: side\n");
    fixture.restore(&saved);

    // Незакоммиченная правка файла, который прогон удаляет: наложение отказывает и ничего не меняет.
    fs::write(fixture.project.join("pipeline.yml"), "version: 1\n# правка пользователя\n").unwrap();
    let index = sh(&fixture.project, "git", &["ls-files", "--stage"]);
    let ran = fixture.same_changing(&["apply"]);
    assert_eq!(ran.code, Some(2));
    assert!(ran.err.contains("не сошлось с текущим деревом"), "{}", ran.err);
    // Возвращены и файлы дерева, и индекс пользователя.
    assert_eq!(index, sh(&fixture.project, "git", &["ls-files", "--stage"]));
    assert_eq!(fs::read_to_string(fixture.project.join("pipeline.yml")).unwrap(), "version: 1\n# правка пользователя\n");
    assert!(!fixture.project.join("one.txt").exists());
    fixture.restore(&saved);

    // Неотслеживаемый файл на месте нового файла прогона.
    fs::write(fixture.project.join("side.txt"), "своё\n").unwrap();
    assert_eq!(fixture.same_changing(&["apply"]).code, Some(2));
    assert_eq!(fs::read_to_string(fixture.project.join("side.txt")).unwrap(), "своё\n");
}

#[test]
fn apply_explains_runs_with_nothing_to_lay() {
    // Прогон вне git: объектов деревьев нет.
    let copy = Fixture::scenario("copy", false);
    assert_eq!(copy.same_changing(&["apply"]).code, Some(2));
    assert_eq!(copy.same_changing(&["apply", "--job", "left"]).code, Some(2));
    assert_eq!(copy.same_changing(&["apply", "--lane", "x"]).code, Some(0));
    // Прогон в каталоге запуска.
    let linear = Fixture::scenario("linear", true);
    assert_eq!(linear.same_changing(&["apply"]).out, "прогон исполнялся в каталоге запуска: результат уже на месте, ничего не изменено\n");
    assert_eq!(linear.same_changing(&["apply", "--job", "any"]).code, Some(2));
}

const LANES: &str = "version: 1
kind: pipeline
name: lanes
fail_fast: false
workspace: { mode: worktree }
jobs:
  first:
    lane: a
    steps:
      - id: write
        run: [sh, -c, 'echo one > one.txt']
  second:
    lane: a
    needs: [first]
    steps:
      - id: more
        run: [sh, -c, 'echo two > two.txt']
  side:
    lane: b
    workspace: { tree: own }
    steps:
      - id: branch
        run: [sh, -c, 'echo side > side.txt']
  idle:
    lane: c
    workspace: { tree: own }
    steps:
      - id: nothing
        run: echo nothing
";

#[test]
fn apply_lays_a_lane_with_one_diff() {
    let fixture = Fixture::new(LANES, true);
    assert_eq!(fixture.pipeline_run().code, Some(0));
    let saved = fixture.save();
    assert_eq!(fixture.same_changing(&["apply", "--lane", "b"]).out, "наложено: side\n");
    assert!(fixture.project.join("side.txt").exists() && !fixture.project.join("one.txt").exists());
    assert_eq!(fixture.same_changing(&["apply", "--lane=a"]).out, "наложено: first, second\n");
    assert_eq!(fixture.same_changing(&["apply", "--lane", "c"]).out, "изолированные работы дерево не изменили: накладывать нечего\n");
    fixture.restore(&saved);

    // Сведённая дорожка второй раз не накладывается без `--force`.
    let record = fixture.run_dir().join("merge-b.json");
    fs::write(&record, json!({ "lane": "b", "kind": "merged", "at": "2026-01-01T00:00:00.000Z", "commits": { ".": "abc123" } }).to_string()).unwrap();
    let refused = fixture.same_changing(&["apply", "--lane", "b"]);
    assert_eq!(refused.code, Some(2));
    assert!(refused.err.contains("уже сведена (.: abc123)"), "{}", refused.err);
    assert_eq!(fixture.same_changing(&["apply", "--lane", "b", "--force"]).out, "наложено: side\n");
    fixture.restore(&saved);
    fs::write(&record, json!({ "lane": "b", "kind": "merged", "at": "2026-01-01T00:00:00.000Z" }).to_string()).unwrap();
    assert!(fixture.same_changing(&["apply", "--lane", "b"]).err.contains("коммиты не записаны"));
    fs::write(&record, json!({ "lane": "b", "kind": "conflict", "at": "2026-01-01T00:00:00.000Z" }).to_string()).unwrap();
    assert_eq!(fixture.same_changing(&["apply", "--lane", "b"]).code, Some(0));
    for text in ["{", "{}", "{\"lane\":\"b\",\"kind\":\"кто\",\"at\":\"2026\"}"] {
        fs::write(&record, text).unwrap();
        assert_eq!(fixture.same_changing(&["apply", "--lane", "b"]).code, Some(2), "{text}");
    }
    fs::remove_file(&record).unwrap();
    fixture.common_refusals(&["apply", "--lane", "b"]);
    fixture.broken_journal_refusals(&["apply"]);
}

/// Вложенные репозитории: вклад ложится в каждый, состав сверяется с нынешним.
#[test]
fn apply_and_diff_follow_nested_repositories() {
    let fixture = Fixture::new(&LANES.replace("echo one > one.txt", "echo one > one.txt; echo one > web/one.txt").replace("echo side > side.txt", "echo side > api/part.txt"), true);
    let config = fixture.project.join(".burnex/config.yml");
    fs::write(&config, "version: 1\nproject:\n  nested_repos: [web, api]\n").unwrap();
    fs::write(fixture.project.join(".gitignore"), "web/\napi/\n").unwrap();
    for part in ["web", "api"] {
        let dir = fixture.project.join(part);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("part.txt"), "часть\n").unwrap();
        sh(&dir, "git", &["init", "-q", "-b", "main"]);
        commit(&dir, "init");
    }
    commit(&fixture.project, "nested");
    assert_eq!(fixture.pipeline_run().code, Some(0));
    assert_eq!(fixture.same(&["assert-clean"]).code, Some(0));
    let saved = fixture.save();
    let ran = fixture.same_changing(&["apply"]);
    assert_eq!(ran.out, "наложено: first, second, side\n", "{}", ran.err);
    assert_eq!(fs::read_to_string(fixture.project.join("api/part.txt")).unwrap(), "side\n");
    assert!(fixture.same(&["assert-clean", "--allow", "one.txt,two.txt"]).err.contains("есть в: api, web"));
    fixture.restore(&saved);
    assert_eq!(fixture.same_changing(&["apply", "--lane", "a"]).out, "наложено: first, second\n");
    fixture.restore(&saved);
    // Конфликт во второй части возвращает и корень.
    fs::write(fixture.project.join("api/part.txt"), "своё\n").unwrap();
    assert!(fixture.same_changing(&["apply"]).err.contains("(репозиторий: api)"));
    assert!(!fixture.project.join("one.txt").exists());
    fixture.restore(&saved);

    fixture.rewrite_pipeline("echo one > web/one.txt", "echo ONE > web/one.txt; echo new > new.txt");
    fixture.pipeline_run();
    let runs: Vec<String> = fixture.runs().iter().map(|run| run.file_name().unwrap().to_string_lossy().into_owned()).collect();
    assert!(fixture.same(&["diff", &runs[0], &runs[1]]).out.contains("    web/one.txt\n"));
    fs::write(&config, "version: 1\nproject:\n  nested_repos: [web]\n").unwrap();
    assert!(fixture.same(&["diff", &runs[0], &runs[1]]).out.contains("не совпадает с действующим"));
    assert_eq!(fixture.same_changing(&["apply"]).code, Some(2));
    fs::write(&config, "version: 1\n").unwrap();
    fixture.same(&["diff", &runs[0], &runs[1]]);
    fs::write(&config, "version: 1\nproject:\n  nested_repos: [web, нет]\n").unwrap();
    assert_eq!(fixture.same(&["assert-clean"]).code, Some(2));
}

// ───── gc ─────

#[test]
fn gc_removes_run_contents_and_worktree_records() {
    let fixture = Fixture::scenario("worktree", true);
    fixture.pipeline_run();
    assert_eq!(fixture.same_changing(&["gc", "--older-than", "300d"]).out, "нет прогонов старше указанного порога\n");
    let ran = fixture.same_changing(&["gc", "--older-than", "0s"]);
    assert_eq!(ran.code, Some(0));
    assert!(ran.out.contains("прогонов 2"), "{}", ran.out);
    for run in fixture.runs() {
        let mut left: Vec<String> = fs::read_dir(&run).unwrap().flatten().map(|entry| entry.file_name().to_string_lossy().into_owned()).collect();
        left.sort();
        assert_eq!(left, ["run.json", "status.json", "usage.json"]);
    }
    assert_eq!(sh(&fixture.project, "git", &["worktree", "list"]).lines().count(), 1);
    // Убранные прогоны остаются кандидатами: убирать в них уже нечего.
    fixture.same_changing(&["gc", "--older-than=0"]);
}

/// Посторонняя ссылка в каталоге прогонов — не прогон: уборка по ней не идёт.
#[test]
fn gc_does_not_follow_links() {
    let fixture = Fixture::scenario("copy", false);
    let outside = fixture.root.join("чужое");
    fs::create_dir_all(outside.join("jobs")).unwrap();
    fs::write(outside.join("jobs/важное.txt"), "данные").unwrap();
    let runs = fixture.runs()[0].parent().unwrap().to_path_buf();
    std::os::unix::fs::symlink(&outside, runs.join("2020-01-01T00-00-00Z-link")).unwrap();
    let ran = fixture.same_changing(&["gc", "--older-than", "0s"]);
    assert!(ran.out.contains("удалён: ") && !ran.out.contains("link"), "{}", ran.out);
    assert_eq!(fs::read_to_string(outside.join("jobs/важное.txt")).unwrap(), "данные");
}

#[test]
fn gc_handles_copies_refusals_and_empty_history() {
    let copy = Fixture::scenario("copy", false);
    assert!(copy.same_changing(&["gc", "--older-than", "0s"]).out.starts_with("удалён: "));
    for args in [&["gc", "--older-than", "5x"][..], &["gc", "--older-than", "много"], &["gc", "--failed"], &["gc", "--project", "abc"], &["gc", "--older-than"], &["gc", "extra"], &["gc", "--stats=maybe"]] {
        assert_eq!(copy.same_changing(args).code, Some(2), "{args:?}");
    }
    let empty = Fixture::new("version: 1\n", false);
    assert_eq!(empty.same_changing(&["gc", "--older-than", "0s"]).out, "прогонов ещё не было, убирать нечего\n");
    copy.common_refusals(&["gc", "--older-than", "0s"]);
}

#[test]
fn gc_reports_and_removes_usage_records() {
    let empty = Fixture::new("version: 1\n", false);
    assert_eq!(empty.same_changing(&["gc"]).out, "прогонов ещё не было, убирать нечего\n");
    assert_eq!(empty.same_changing(&["gc", "--stats"]).out, "записей хранилища расхода ещё нет, снимать нечего\n");

    let fixture = Fixture::scenario("agent", false);
    fixture.pipeline_run();
    let runs_root = fixture.home.join(".burnex/runs");
    let key = fixture.runs()[0].parent().unwrap().file_name().unwrap().to_string_lossy().into_owned();
    assert!(fixture.same_changing(&["gc"]).out.contains("записей хранилища расхода: 2\n"));
    assert!(fixture.same_changing(&["gc", "--stats"]).out.contains("записей: 2\n"));
    assert_eq!(fixture.same_changing(&["gc", "--stats", "--older-than", "1d"]).out, "нет записей, подходящих под признак отбора\n");
    assert_eq!(fixture.same_changing(&["gc", "--stats", "--project", "чужой"]).out, "нет записей, подходящих под признак отбора\n");
    for args in [&["gc", "--stats", "--older-than", "много"][..], &["gc", "--stats", "--project"]] {
        assert_eq!(fixture.same_changing(args).code, Some(2));
    }
    let saved = fixture.save();
    // Базы нет: прогоны диска дописываются до отчёта.
    fs::remove_file(runs_root.join("usage.sqlite")).unwrap();
    assert!(fixture.same_changing(&["gc"]).out.contains("записей хранилища расхода: 2\n"));
    // Прежний файл: годная запись переносится, испорченная и оборванная строки называются.
    fs::remove_file(runs_root.join("usage.sqlite")).unwrap();
    fs::write(runs_root.join("usage.ndjson"), "{\"a\":1}\n\n{\"обрыв").unwrap();
    assert!(fixture.same_changing(&["gc", "--stats"]).out.contains("испорченных строк: 2"));
    fixture.restore(&saved);
    for args in [&["gc", "--stats", "--failed"][..], &["gc", "--stats", "--older-than", "0s"], &["gc", "--stats", "--project", &key]] {
        fixture.same_changing(args);
        fixture.restore(&saved);
    }
    // Каталогов прогонов нет, записи остались.
    fs::remove_dir_all(runs_root.join(&key)).unwrap();
    assert!(fixture.same_changing(&["gc"]).out.starts_with("каталогов прогонов нет\n"));
}

#[test]
fn gc_skips_a_run_that_is_still_going() {
    let fixture = Fixture::scenario("worktree", true);
    // Идущий прогон: состояние `running`, и процесс из манифеста жив — им служит сам тест.
    let edit = |name: &str, change: &dyn Fn(&mut Value)| {
        let file = fixture.run_dir().join(name);
        let mut document: Value = serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
        change(&mut document);
        fs::write(&file, serde_json::to_string_pretty(&document).unwrap()).unwrap();
    };
    edit("status.json", &|status| status["status"] = json!("running"));
    edit("run.json", &|manifest| {
        manifest["pid"] = json!(std::process::id());
        manifest.as_object_mut().unwrap().remove("finished_at");
    });
    let ran = fixture.same_changing(&["gc", "--older-than", "0s"]);
    assert!(ran.out.starts_with("пропущен, ещё идёт: ") && ran.out.ends_with("прогонов 0\n"), "{}", ran.out);
    assert!(fixture.run_dir().join("jobs").exists());
}

#[test]
fn gc_survives_an_unreadable_journal_and_a_lost_worktree() {
    let fixture = Fixture::scenario("worktree", true);
    fixture.pipeline_run();
    let runs = fixture.runs();
    // У первого прогона испорчен манифест: возраст берётся по времени каталога, корневая запись дерева не опознаётся.
    fs::write(runs[0].join("run.json"), "{").unwrap();
    // У второго каталог дерева снесён мимо git: запись снимается резервным путём.
    fs::remove_dir_all(runs[1].join("workspace/jobs/side")).unwrap();
    let ran = fixture.same_changing(&["gc", "--older-than", "0s"]);
    assert_eq!(ran.code, Some(0));
    assert!(ran.out.contains("прогонов 2"), "{}", ran.out);
}

#[test]
fn gc_keeps_a_directory_adopted_by_a_later_run() {
    let fixture = Fixture::scenario("worktree", true);
    fixture.pipeline_run();
    let runs = fixture.runs();
    let first = runs[0].file_name().unwrap().to_string_lossy().into_owned();
    // Первый прогон давний; второй перенял каталог его работы `side` (как при возобновлении сессии).
    let edit = |file: PathBuf, change: &dyn Fn(&mut Value)| {
        let mut document: Value = serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
        change(&mut document);
        fs::write(&file, serde_json::to_string_pretty(&document).unwrap()).unwrap();
    };
    edit(runs[0].join("run.json"), &|manifest| {
        manifest["started_at"] = json!("2020-01-01T00:00:00.000Z");
        manifest["finished_at"] = json!("2020-01-01T00:00:05.000Z");
    });
    let adopted = runs[0].join("workspace/jobs/side").to_string_lossy().into_owned();
    edit(runs[1].join("status.json"), &|status| {
        let job = status["jobs"].as_array_mut().unwrap().iter_mut().find(|job| job["id"] == "side").unwrap();
        job["workspace"]["path"] = json!(adopted);
        job["workspace"]["adopted_from"] = json!(first);
    });
    let ran = fixture.same_changing(&["gc", "--older-than", "100d"]);
    assert!(ran.out.contains("каталог сохранён ради продолжения прогоном") && ran.out.contains("прогонов 1"), "{}", ran.out);
    assert!(Path::new(&adopted).join("side.txt").exists());
    assert!(!runs[0].join("workspace/trees").exists() && !runs[0].join("jobs").exists());
    // Перенявший прогон снимает каталог сам, вместе с записью дерева.
    fixture.same_changing(&["gc", "--older-than", "0s"]);
    assert!(!Path::new(&adopted).exists());
}

// ───── assert-clean ─────

#[test]
fn assert_clean_checks_the_worktree() {
    let fixture = Fixture::new("version: 1\n", true);
    fs::create_dir_all(fixture.project.join("sub/deep")).unwrap();
    fs::write(fixture.project.join("sub/deep/kept.txt"), "x").unwrap();
    commit(&fixture.project, "sub");
    assert_eq!(fixture.same(&["assert-clean"]), Ran { out: String::new(), err: String::new(), code: Some(0) });
    fs::write(fixture.project.join("sub/deep/kept.txt"), "y").unwrap();
    fs::write(fixture.project.join("файл.txt"), "x").unwrap();
    fs::write(fixture.project.join("pipeline.yml"), "version: 1\n# правка\n").unwrap();
    assert_eq!(fixture.same(&["assert-clean"]).code, Some(2));
    assert_eq!(fixture.same(&["assert-clean", "--allow", "sub/deep/kept.txt,pipeline.yml"]).code, Some(2));
    // Путь не из ASCII git печатает в кавычках с восьмеричными кодами: разрешить его нельзя.
    assert_eq!(fixture.same(&["assert-clean", "--allow", "sub/deep/kept.txt, pipeline.yml ,файл.txt"]).code, Some(2));
    fs::remove_file(fixture.project.join("файл.txt")).unwrap();
    assert_eq!(fixture.same(&["assert-clean", "--allow", "sub/deep/kept.txt, pipeline.yml"]).code, Some(0));
    assert_eq!(fixture.same(&["assert-clean", "--allow=sub/deep/../deep/kept.txt,./pipeline.yml,other"]).code, Some(0));
    // Каталог целиком разрешить нельзя: сверяются пути строк статуса.
    assert_eq!(fixture.same(&["assert-clean", "--allow", "sub/,pipeline.yml"]).code, Some(2));
    // Из подкаталога проверяется корень, а пути `--allow` считаются от каталога запуска.
    let sub = fixture.project.join("sub");
    assert_eq!(fixture.same_in(&sub, &["assert-clean", "--allow", "sub/deep/kept.txt,pipeline.yml"], &[]).code, Some(2));
    assert_eq!(fixture.same_in(&sub, &["assert-clean", "--allow", "deep/kept.txt,../pipeline.yml"], &[]).code, Some(0));
    for args in [&["assert-clean", "--allow", "a,,b"][..], &["assert-clean", "--allow", " "], &["assert-clean", "extra"], &["assert-clean", "--allow"]] {
        assert_eq!(fixture.same(args).code, Some(2), "{args:?}");
    }
    // Переименование в индексе: строка статуса несёт оба пути.
    commit(&fixture.project, "state");
    sh(&fixture.project, "git", &["mv", "pipeline.yml", "moved file.yml"]);
    assert_eq!(fixture.same(&["assert-clean", "--allow", "moved file.yml"]).code, Some(2));
    assert_eq!(fixture.same(&["assert-clean", "--allow", "moved file.yml,pipeline.yml"]).code, Some(0));

    let plain = Fixture::new("version: 1\n", false);
    assert_eq!(plain.same(&["assert-clean"]).code, Some(2));
}

// ───── data ─────

#[test]
fn data_publishes_job_data() {
    let fixture = Fixture::new("version: 1\n", false);
    let job = fixture.project.join("job");
    fs::create_dir_all(&job).unwrap();
    let dir = job.to_string_lossy().into_owned();
    let env = [("BURNEX_JOB_DIR", dir.as_str())];
    let check = |args: &[&str], code: i32| assert_eq!(fixture.same_changing_in(&fixture.project, args, &env).code, Some(code), "{args:?}");

    // Без раскрытого определения работы писать не с чем.
    check(&["data", "set", "title", "x"], 2);
    check(&["data", "get"], 0);
    fs::write(job.join("resolved.json"), json!({ "id": "build", "data": [] }).to_string()).unwrap();
    check(&["data", "set", "title", "x"], 2);
    fs::write(job.join("resolved.json"), json!({ "id": "build", "data": ["title", "10", "2", "note", "b-c_d"] }).to_string()).unwrap();
    check(&["data", "set", "title", "Витрина: расход"], 0);
    check(&["data", "set", "note", ""], 0);
    check(&["data", "merge", "--json", r#"{"note":"n","10":10,"2":true,"b-c_d":1.5e21}"#], 0);
    check(&["data", "get"], 0);
    check(&["data", "get", "title"], 0);
    check(&["data", "get", "absent"], 2);
    assert_eq!(fs::read_to_string(job.join("data.json")).unwrap(), "{\n  \"2\": \"true\",\n  \"10\": \"10\",\n  \"title\": \"Витрина: расход\",\n  \"note\": \"n\",\n  \"b-c_d\": \"1.5e+21\"\n}\n");
    for args in [
        &["data"][..],
        &["data", "drop"],
        &["data", "set"],
        &["data", "set", "title"],
        &["data", "set", "bad.key", "x"],
        &["data", "set", "undeclared", "x"],
        &["data", "get", "bad key"],
        &["data", "merge"],
        &["data", "merge", "--json", "[1]"],
        &["data", "merge", "--json", "null"],
        &["data", "merge", "--json", r#"{"title":{"a":1}}"#],
        &["data", "merge", "--json", r#"{"title":"t","undeclared":"x"}"#],
        &["data", "merge", "--json", r#"{"bad.key":"x"}"#],
        &["data", "set", "a", "b", "c"],
    ] {
        check(args, 2);
    }
    // Вне шага прогона команда отказывает; прежнее имя переменной читается.
    assert_eq!(fixture.same(&["data", "get"]).code, Some(2));
    assert_eq!(fixture.same_in(&fixture.project, &["data", "get", "title"], &[("STEPCAST_JOB_DIR", dir.as_str())]).code, Some(0));
    assert_eq!(fixture.same_in(&fixture.project, &["data", "get"], &[("BURNEX_JOB_DIR", "  ")]).code, Some(2));
    for json in ["{", "", "{\"a\":}", "нет", "{\"title\":\"t\",}"] {
        check(&["data", "merge", &format!("--json={json}")], 2);
    }
    check(&["data", "get", "--help"], 2);
}

#[test]
fn data_publishes_run_fields() {
    let fixture = Fixture::new("version: 1\n", false);
    let run = fixture.project.join("run");
    fs::create_dir_all(&run).unwrap();
    let dir = run.to_string_lossy().into_owned();
    let env = [("BURNEX_RUN_DIR", dir.as_str())];
    let check = |args: &[&str], code: i32| assert_eq!(fixture.same_changing_in(&fixture.project, args, &env).code, Some(code), "{args:?}");

    check(&["data", "--run", "get"], 0);
    check(&["data", "--run", "get", "result"], 2);
    check(&["data", "--run", "set", "result", "готово: \"всё\"\nстрока"], 0);
    check(&["data", "--run", "merge", "--json", r#"{"description":"что делаем","result":"итог"}"#], 0);
    check(&["data", "--run", "get"], 0);
    check(&["data", "--run", "get", "description"], 0);
    assert_eq!(fs::read_to_string(run.join("run-description.json")).unwrap(), "\"что делаем\"\n");
    for args in [
        &["data", "--run"][..],
        &["data", "--run", "drop"],
        &["data", "--run", "set", "result"],
        &["data", "--run", "set", "title", "x"],
        &["data", "--run", "get", "title"],
        &["data", "--run", "merge"],
        &["data", "--run", "merge", "--json", "{"],
        &["data", "--run", "merge", "--json", "[]"],
        &["data", "--run", "merge", "--json", r#"{"result":1}"#],
        &["data", "--run", "merge", "--json", r#"{"result":"x","other":"y"}"#],
    ] {
        check(args, 2);
    }
    assert_eq!(fixture.same(&["data", "--run", "get"]).code, Some(2));
}

// ───── progress ─────

#[test]
fn progress_lines_match_the_engine() {
    use burnex_journal::progress::{UsageSnapshot, render_line};
    let noisy = "ошибка\u{1b}[31m красная\u{1b}[0m\r\nвторая\u{1b}]0;заголовок\u{7} строка\u{1b}M\tконец \u{a0} ";
    let events = json!([
        { "kind": "run.started", "pipeline": "выпуск\nдва" },
        { "kind": "engine.pinned", "root": "/opt/burnex", "path": "/runs/engine" },
        { "kind": "run.finished", "status": "failed", "exit_code": 1 },
        { "kind": "job.started", "job": "build" },
        { "kind": "job.finished", "job": "build", "status": "failed", "reason": noisy },
        { "kind": "job.finished", "job": "build", "status": "success" },
        { "kind": "job.finished", "job": "build", "status": "skipped", "reason": " \n " },
        { "kind": "job.errored", "job": "build", "detail": "x".repeat(250) },
        { "kind": "job.errored", "job": "build", "detail": "я".repeat(199) + "😀😀" },
        { "kind": "step.started", "job": "build", "step": "compile", "attempt": 2 },
        { "kind": "step.finished", "job": "build", "step": "compile", "attempt": 1, "status": "success" },
        { "kind": "step.finished", "job": "build", "step": "compile", "attempt": 3, "status": "failed", "reason": "код 2" },
        { "kind": "step.stalled", "job": "build", "step": "compile", "silent_ms": 61500 },
        { "kind": "step.action", "job": "build", "step": "compile", "n": 4 },
        { "kind": "job.attempt.started", "job": "build", "attempt": 2 },
        { "kind": "job.attempt.finished", "job": "build", "attempt": 2, "status": "failed", "reason": "снова" },
        { "kind": "iteration.started", "job": "build", "iteration": 3 },
        { "kind": "iteration.finished", "job": "build", "iteration": 3, "passed": true },
        { "kind": "iteration.finished", "job": "build", "iteration": 4, "passed": false, "reason": "тесты красные" },
        { "kind": "loop.pass.started", "loop": "polish", "iteration": 2 },
        { "kind": "loop.pass.started", "loop": "other", "iteration": 1 },
        { "kind": "loop.pass.finished", "loop": "polish", "iteration": 2, "continue": true },
        { "kind": "loop.pass.finished", "loop": "polish", "iteration": 3, "continue": false },
        { "kind": "loop.finished", "loop": "polish", "verdict": "exhausted", "status": "failed", "iterations": 5, "reason": "предел" },
        { "kind": "expect.failed", "job": "build", "step": "compile", "predicate": "exit_code", "attempt": 1, "detail": "ждали 0" },
        { "kind": "budget.warning", "scope": "run", "dimension": "tokens", "used": 1_500_000, "limit": 2_000_000 },
        { "kind": "budget.warning", "job": "build", "scope": "job build", "dimension": "cost", "used": 1_250_000, "limit": 5_000_000 },
        { "kind": "budget.exceeded", "job": "build", "step": "compile", "scope": "step", "dimension": "wallclock", "used": 95_000, "limit": 60_000 },
        { "kind": "budget.exceeded", "step": "compile", "scope": "run", "dimension": "rate_limit", "used": 97.5, "limit": 90 },
        { "kind": "budget.exceeded", "scope": "run", "used": 12, "limit": 10 },
        { "kind": "budget.waiting", "job": "build", "wait_ms": 3_600_000 },
        { "kind": "budget.resumed", "actual_ms": 3_601_250 },
        { "kind": "budget.cost_unpriced", "job": "build", "step": "compile", "backend": "claude", "model": "opus", "judge": true },
        { "kind": "budget.cost_unpriced", "job": "build", "step": "compile", "backend": "codex" },
        { "kind": "backend.refused", "job": "build", "step": "compile", "class": "auth", "message": "нет ключа" },
        { "kind": "permission.denied", "job": "build", "step": "compile", "tool": "Bash(rm)", "detail": "запрещено" },
        { "kind": "step.reused", "job": "build", "step": "compile" },
        { "kind": "decision.awaiting", "job": "build", "step": "ask" },
    ]);
    let usages = json!([
        { "tokens": 0, "elapsedMs": 0, "costUnreportedAttempts": 0 },
        { "tokens": 1_234_567, "costMicroUsd": 2_345_678, "costSource": "catalog", "elapsedMs": 125_000, "costUnreportedAttempts": 2 },
        { "tokens": 999, "costMicroUsd": 0, "costSource": "reported", "elapsedMs": 4_200, "costUnreportedAttempts": 0 },
        { "tokens": 45_000, "costMicroUsd": 150, "costSource": "mixed", "elapsedMs": 7_260_000, "costUnreportedAttempts": 0 },
    ]);
    let elapsed = [0.0, 499.0, 500.0, 59_999.0, 3_725_400.0, 360_000_000.0, -5.0];
    let script = "const { renderProgressLine } = await import(process.argv[1]); const { events, usages, elapsed } = JSON.parse(process.argv[2]); const limits = new Map([['polish', 5]]); const lines = []; events.forEach((event, at) => usages.forEach((usage, turn) => lines.push(renderProgressLine(event, usage, elapsed[(at + turn) % elapsed.length], limits) ?? null))); console.log(lines.map((line) => line ?? '<нет>').join('\\n'));";
    let module = repo().join("dist/src/parts/pipeline/commands/progress.js");
    let input = json!({ "events": events, "usages": usages, "elapsed": elapsed }).to_string();
    let output = Command::new("node").args(["--input-type=module", "-e", script, &module.to_string_lossy(), &input]).output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    // Строки сверяются байтами вывода: обрезка посреди суррогатной пары даёт у обоих знак замены.
    let printed = String::from_utf8_lossy(&output.stdout).into_owned();
    let expected: Vec<Option<String>> = printed.trim_end_matches('\n').split('\n').map(|line| (line != "<нет>").then(|| line.to_string())).collect();

    let limits = HashMap::from([("polish".to_string(), 5.0)]);
    let mut actual = Vec::new();
    for (at, event) in events.as_array().unwrap().iter().enumerate() {
        for (turn, usage) in usages.as_array().unwrap().iter().enumerate() {
            let usage = UsageSnapshot {
                tokens: usage["tokens"].as_f64().unwrap(),
                cost_micro_usd: usage["costMicroUsd"].as_f64(),
                cost_source: usage["costSource"].as_str().map(str::to_string),
                elapsed_ms: usage["elapsedMs"].as_f64().unwrap(),
                cost_unreported_attempts: usage["costUnreportedAttempts"].as_f64().unwrap(),
            };
            actual.push(render_line(event, &usage, elapsed[(at + turn) % elapsed.len()], &limits));
        }
    }
    assert_eq!(actual.len(), expected.len());
    for (line, wanted) in actual.iter().zip(&expected) {
        assert_eq!(line, wanted);
    }
    assert!(actual.iter().filter(|line| line.is_some()).count() > 140);
}

// ───── render ─────

#[test]
fn render_draws_the_design_document() {
    let fixture = Fixture::new("version: 1\n", false);
    let write = |name: &str, document: &Value| fs::write(fixture.project.join(name), serde_json::to_string_pretty(document).unwrap()).unwrap();
    let decision = json!({
        "id": "D1 «ядро»",
        "question": "Где хранить <состояние> & как?",
        "choice": "В файле \"state.json\"",
        "rationale": "Просто.\nИ читаемо: it's fine",
        "rejected": [{ "by": "critic", "summary": "SQLite", "reason": "лишняя зависимость" }, { "by": "author", "summary": "память", "reason": "теряется" }],
    });
    let plain = json!({
        "title": "Проект <выпуска> 😀",
        "summary": "Что и зачем.\n\nВторой абзац.",
        "decisions": [decision, { "id": "D2", "question": "Формат?", "choice": "JSON", "rationale": "Есть везде", "rejected": [] }],
        "diagrams": [],
        "risks": [{ "risk": "Гонка записи", "mitigation": "Атомарная замена" }],
        "open_questions": ["Нужен ли кеш?", "Кто владелец?"],
    });
    write("plain.json", &plain);
    let mut marked = plain.clone();
    (marked["agreed"], marked["unresolved"], marked["changed_by_aggregator"]) = (json!(false), json!(["D2"]), json!(["D1 «ядро»", "D2"]));
    write("marked.json", &marked);
    let mut bare = json!({ "title": "Пусто", "summary": "", "decisions": [], "diagrams": [], "risks": [], "open_questions": [] });
    write("bare.json", &bare);
    bare["agreed"] = json!(false);
    write("disagreed.json", &bare);
    let mut drawn = plain.clone();
    drawn["diagrams"] = json!([
        { "id": "G1", "title": "Поток", "kind": "mermaid", "source": "graph TD\n  A[/путь] --> B\n\n", "decisions": ["D1 «ядро»", "D2"] },
        { "id": "G2", "title": "С кавычками", "kind": "mermaid", "source": "graph TD\n  A[\"````\"] --> B", "decisions": [] },
    ]);
    write("drawn.json", &drawn);

    for name in ["plain.json", "marked.json", "bare.json", "disagreed.json"] {
        for format in ["html", "openspec"] {
            assert_eq!(fixture.same_changing(&["render", "design", name, "--format", format]).code, Some(0), "{name} {format}");
        }
    }
    assert!(fixture.same_changing(&["render", "design", "drawn.json", "--format=openspec"]).out.contains("`````mermaid\n"));
    let ran = fixture.same_changing(&["render", "design", "marked.json", "--format", "html", "--out", "out/deep/design.html"]);
    assert_eq!(ran.out, format!("{}\n", fixture.project.join("out/deep/design.html").display()));
    assert!(fs::read_to_string(fixture.project.join("out/deep/design.html")).unwrap().contains("<span class=\"badge unresolved\">не согласовано</span>"));
    fixture.same_changing(&["render", "design", "marked.json", "--format", "openspec", "--out", "design.md"]);
    fixture.same_changing(&["render", "design", "plain.json", "--format", "openspec", "--out="]);

    let mut wrong = plain.clone();
    wrong["agreed"] = json!("да");
    write("agreed.json", &wrong);
    wrong["agreed"] = json!(true);
    wrong["unresolved"] = json!(["D1", 2]);
    write("unresolved.json", &wrong);
    for args in [
        &["render"][..],
        &["render", "report", "plain.json"],
        &["render", "design"],
        &["render", "design", "plain.json"],
        &["render", "design", "plain.json", "--format", "pdf"],
        &["render", "design", "absent.json", "--format", "html"],
        &["render", "design", "agreed.json", "--format", "html"],
        &["render", "design", "unresolved.json", "--format", "openspec"],
        &["render", "design", "plain.json", "--format"],
        &["render", "design", "plain.json", "extra", "--format", "html"],
    ] {
        assert_eq!(fixture.same_changing(args).code, Some(2), "{args:?}");
    }

    let ran = fixture.same_changing(&["render", "design", "drawn.json", "--format", "html", "--out", "drawn.html"]);
    assert_eq!(ran.code, Some(0));
    for (name, change) in [
        ("broken.json", &(|document: &mut Value| drop(document["decisions"][0].as_object_mut().unwrap().remove("choice"))) as &dyn Fn(&mut Value)),
        ("extra.json", &|document| document["risks"][0]["лишнее"] = json!(1)),
        ("kind.json", &|document| document["title"] = json!(5)),
        ("list.json", &|document| *document = json!([1])),
    ] {
        let mut document = plain.clone();
        change(&mut document);
        write(name, &document);
        assert_eq!(fixture.same_changing(&["render", "design", name, "--format", "html"]).code, Some(2), "{name}");
    }
    fs::write(fixture.project.join("torn.json"), "{").unwrap();
    for args in [&["render", "design", "torn.json", "--format", "openspec"][..], &["render", "design", ".burnex", "--format", "html"], &["render", "--help"]] {
        assert_eq!(fixture.same_changing(args).code, Some(2), "{args:?}");
    }
}
