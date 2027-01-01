//! Парная сверка с эталоном: один и тот же временный проект с настоящим
//! прогоном сводится движком на Node и этим крейтом, после чего сравниваются
//! вывод, код возврата, записи каталога прогона и состояние репозитория.
#![allow(dead_code)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// Момент коммитов: с ним одинаковые правки дают одинаковые SHA у обоих движков.
const MOMENT: &str = "2026-01-01T00:00:00Z";

fn reference() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../dist/src/bin.js").canonicalize().expect("эталон dist/src/bin.js собран")
}

fn ported() -> PathBuf {
    let exe = std::env::current_exe().expect("путь теста");
    exe.ancestors().map(|dir| dir.join("examples/merge_lanes")).find(|path| path.exists()).expect("пример merge_lanes собран")
}

fn shown(output: &Output) -> String {
    format!("код {:?}\nstdout:\n{}\nstderr:\n{}", output.status.code(), String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr))
}

/// Убрать из текста то, что законно различается между заходами: моменты и
/// случайное имя интеграционного каталога.
pub fn normalise(content: &str) -> String {
    let signs: Vec<char> = content.chars().collect();
    let moment = |at: usize| {
        let pattern = "dddd-dd-ddTdd:dd:dd.dddZ";
        signs.len() >= at + pattern.len() && pattern.chars().enumerate().all(|(offset, expected)| if expected == 'd' { signs[at + offset].is_ascii_digit() } else { signs[at + offset] == expected })
    };
    let uuid = |at: usize| signs.len() >= at + 36 && (0..36).all(|offset| if [8, 13, 18, 23].contains(&offset) { signs[at + offset] == '-' } else { signs[at + offset].is_ascii_hexdigit() });
    let mut out = String::new();
    let mut at = 0;
    while at < signs.len() {
        if moment(at) {
            out.push_str("<момент>");
            at += 24;
        } else if uuid(at) {
            out.push_str("<uuid>");
            at += 36;
        } else {
            out.push(signs[at]);
            at += 1;
        }
    }
    out
}

/// Заменить число после `"waited_ms":` меткой.
fn waited(content: &str) -> String {
    let mut out = String::new();
    let mut rest = content;
    while let Some(at) = rest.find("\"waited_ms\":") {
        let after = at + "\"waited_ms\":".len();
        out.push_str(&rest[..after]);
        out.push_str("<мс>");
        rest = rest[after..].trim_start_matches(|sign: char| sign.is_ascii_digit());
    }
    out + rest
}

/// Итог одного вызова команды.
#[derive(Debug, Clone, PartialEq)]
pub struct Called {
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

/// Временный проект: репозиторий git, дом и настоящий прогон эталоном.
pub struct Fixture {
    _keep: tempfile::TempDir,
    base: PathBuf,
    pub run_id: String,
    /// Все прогоны проекта по порядку запуска: `{run0}`, `{run1}` в доводах.
    pub runs: Vec<String>,
}

impl Fixture {
    pub fn work(&self) -> PathBuf {
        self.base.join("work")
    }

    pub fn project(&self) -> PathBuf {
        self.work().join("proj")
    }

    pub fn home(&self) -> PathBuf {
        self.work().join("home")
    }

    pub fn run_dir(&self) -> PathBuf {
        let runs = self.home().join(".burnex/runs");
        let key = fs::read_dir(&runs).expect("каталог прогонов").flatten().map(|entry| entry.path()).find(|path| path.is_dir()).expect("каталог проекта");
        key.join(&self.run_id)
    }

    fn command(&self, program: impl AsRef<std::ffi::OsStr>, dir: &Path) -> Command {
        let mut command = Command::new(program);
        command
            .current_dir(dir)
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("HOME", self.home())
            .env("TMPDIR", self.base.join("tmp"))
            .env("LANG", "C.UTF-8")
            .env("GIT_AUTHOR_DATE", MOMENT)
            .env("GIT_COMMITTER_DATE", MOMENT);
        command
    }

    /// git в каталоге; отказ — отказ теста.
    pub fn git_in(&self, dir: &Path, args: &[&str]) -> String {
        let output = self.command("git", dir).args(args).output().expect("git запущен");
        assert!(output.status.success(), "git {args:?}: {}", shown(&output));
        String::from_utf8_lossy(&output.stdout).into_owned()
    }

    pub fn git(&self, args: &[&str]) -> String {
        self.git_in(&self.project(), args)
    }

    pub fn write(&self, relative: &str, content: &str) {
        let path = self.project().join(relative);
        fs::create_dir_all(path.parent().expect("каталог файла")).expect("каталог создан");
        fs::write(path, content).expect("файл записан");
    }

    pub fn read(&self, relative: &str) -> String {
        fs::read_to_string(self.project().join(relative)).unwrap_or_else(|_| "<нет файла>".to_string())
    }

    /// Проект с файлами, начальным коммитом и прогоном пайплайна `burnex.yml`.
    pub fn new(pipeline: &str, files: &[(&str, &str)]) -> Self {
        Self::composite(pipeline, files, &[])
    }

    /// Тот же проект со вложенными репозиториями `nested`: в каждом файл `part.txt`.
    pub fn composite(pipeline: &str, files: &[(&str, &str)], nested: &[&str]) -> Self {
        let keep = tempfile::tempdir().expect("временный каталог");
        let base = keep.path().canonicalize().expect("настоящий путь");
        let mut fixture = Self { _keep: keep, base, run_id: String::new(), runs: Vec::new() };
        for dir in [fixture.project(), fixture.home(), fixture.base.join("tmp")] {
            fs::create_dir_all(dir).expect("каталог создан");
        }
        for dir in std::iter::once(&".").chain(nested) {
            let dir = fixture.project().join(dir);
            fs::create_dir_all(&dir).expect("каталог создан");
            fixture.git_in(&dir, &["init", "-q", "-b", "main", "."]);
            fixture.git_in(&dir, &["config", "user.email", "test@example.com"]);
            fixture.git_in(&dir, &["config", "user.name", "Тест"]);
        }
        for dir in nested {
            fixture.write(&format!("{dir}/part.txt"), "часть\n");
            fixture.git_in(&fixture.project().join(dir), &["add", "-A"]);
            fixture.git_in(&fixture.project().join(dir), &["commit", "-q", "-m", "начальный"]);
        }
        fixture.write("burnex.yml", pipeline);
        for (name, content) in files {
            fixture.write(name, content);
        }
        fixture.git(&["add", "-A"]);
        fixture.git(&["commit", "-q", "-m", "начальный"]);
        fixture.start_run("burnex.yml");
        fixture
    }

    /// Исполнить пайплайн эталоном; прогон становится текущим.
    pub fn start_run(&mut self, pipeline: &str) {
        let output = self.command("node", &self.project()).arg(reference()).args(["run", pipeline]).output().expect("node запущен");
        let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
        let journal = stdout.lines().find_map(|line| line.strip_prefix("журнал: ")).unwrap_or_else(|| panic!("прогон не начат: {}", shown(&output)));
        self.run_id = Path::new(journal).file_name().expect("имя прогона").to_string_lossy().into_owned();
        self.runs.push(self.run_id.clone());
    }

    /// Каталог прогона по его порядковому номеру.
    pub fn run_dir_of(&self, index: usize) -> PathBuf {
        self.run_dir().with_file_name(&self.runs[index])
    }

    /// Пункт очереди, доставшийся дорожке прогона с номером `index`.
    pub fn item_of(&self, index: usize, lane: &str, slug: &str) {
        fs::write(self.run_dir_of(index).join(format!("item-{lane}.json")), serde_json::json!({ "lane": lane, "slug": slug }).to_string()).expect("файл пункта записан");
    }

    /// Пункт очереди, доставшийся дорожке.
    pub fn item(&self, lane: &str, slug: &str, title: Option<&str>) {
        let mut document = serde_json::json!({ "lane": lane, "slug": slug });
        if let Some(title) = title {
            document["title"] = serde_json::json!(title);
        }
        fs::write(self.run_dir().join(format!("item-{lane}.json")), document.to_string()).expect("файл пункта записан");
    }

    fn copy(from: &Path, to: &Path) {
        let _ = fs::remove_dir_all(to);
        let status = Command::new("cp").arg("-a").arg(from).arg(to).status().expect("cp запущен");
        assert!(status.success(), "копия {} не снята", from.display());
    }

    fn call(&self, node: bool, dir: &Path, args: &[String]) -> Called {
        let mut command = if node {
            let mut command = self.command("node", dir);
            command.arg(reference()).arg("merge-lanes");
            command
        } else {
            self.command(ported(), dir)
        };
        let output = command.args(args).output().expect("команда запущена");
        let stderr = normalise(&String::from_utf8_lossy(&output.stderr));
        // Непредвиденный отказ Node печатает со стеком: сверяется только то, что он случился.
        let stderr = if stderr.starts_with("внутренняя ошибка: ") { "внутренняя ошибка: <текст и стек>\n".to_string() } else { stderr };
        // Сколько секунд ждали чистой копии — дело часов, а не движка.
        let stdout: Vec<String> = normalise(&String::from_utf8_lossy(&output.stdout))
            .split_inclusive('\n')
            .map(|line| match line.strip_prefix("копия ветки чиста, ждали ") {
                Some(_) => "копия ветки чиста, ждали <с> с\n".to_string(),
                None => line.to_string(),
            })
            .collect();
        Called { code: output.status.code(), stdout: stdout.concat(), stderr }
    }

    fn listing(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir).map(|entries| entries.flatten().map(|entry| entry.file_name().to_string_lossy().into_owned()).collect()).unwrap_or_default();
        names.sort();
        names
    }

    /// Состояние после вызовов: записи каталога прогона и репозиторий.
    pub fn state(&self) -> Vec<(String, String)> {
        let mut state: Vec<(String, String)> = Vec::new();
        for (number, run) in self.runs.iter().enumerate() {
            let run_dir = self.run_dir().with_file_name(run);
            // Первый прогон называется без номера: большинству случаев хватает одного.
            let label = |name: &str| if number == 0 { name.to_string() } else { format!("{name} (прогон {number})") };
            let names = Self::listing(&run_dir);
            state.push((label("каталог прогона"), names.join("\n")));
            for name in names.iter().filter(|name| name.starts_with("merge-") || name.starts_with("publication-")) {
                let content = normalise(&fs::read_to_string(run_dir.join(name)).unwrap_or_default());
                // Сколько именно ждали чистой копии — дело часов, а не движка.
                let content = if name == "merge-events.jsonl" { waited(&content) } else { content };
                state.push((label(name), content));
            }
            state.push((label("интеграционных деревьев"), Self::listing(&run_dir.join("integration")).len().to_string()));
        }
        // Репозитории проекта: корень и вложенные.
        let mut projects = vec![self.project()];
        projects.extend(Self::listing(&self.project()).into_iter().map(|name| self.project().join(name)).filter(|dir| dir.join(".git").exists()));
        for (number, project) in projects.iter().enumerate() {
        for args in [
            vec!["log", "--all", "--format=%H %P %an %s"],
            vec!["for-each-ref"],
            vec!["status", "--porcelain", "--untracked-files=all", "--branch"],
            vec!["diff"],
            vec!["diff", "--cached"],
            vec!["worktree", "list", "--porcelain"],
        ] {
            // Хеш содержимого в строке `index` зависит от случайного имени интеграционного каталога в причине.
            let shown: Vec<String> = normalise(&self.git_in(project, &args)).lines().filter(|line| args[0] != "diff" || !line.starts_with("index ")).map(str::to_string).collect();
            let label = if number == 0 { String::new() } else { format!("{}: ", project.file_name().expect("имя каталога").to_string_lossy()) };
            state.push((format!("{label}git {}", args.join(" ")), shown.join("\n")));
        }
        }
        for file in ["backlog.md", "archived.md", "notes.md"] {
            state.push((file.into(), normalise(&self.read(file))));
        }
        let service: Vec<String> = Self::listing(&self.project().join(".git")).into_iter().filter(|name| name.contains("lock") || name.contains("recovery") || name.contains("break")).collect();
        state.push(("служебные файлы .git".into(), service.join("\n")));
        // Git перечисляет деревья по пути, а в пути интеграционного — случайное имя: порядок двух таких ничего не значит.
        for (_, listed) in state.iter_mut().filter(|(name, _)| name.ends_with("worktree list --porcelain")) {
            let mut trees: Vec<&str> = listed.trim_end().split("\n\n").collect();
            trees.sort_unstable();
            *listed = trees.join("\n\n");
        }
        state
    }

    /// Исполнить вызовы обоими движками на одинаковых копиях проекта и сверить
    /// вывод и состояние. `before` зовётся перед каждым вызовом каждого движка.
    /// Возвращает вывод и состояние (у обоих движков они совпали).
    pub fn compare_with(&self, calls: &[&[&str]], before: &dyn Fn(&Self, usize)) -> (Vec<Called>, Vec<(String, String)>) {
        self.compare_in(&self.project(), calls, before)
    }

    pub fn compare_in(&self, dir: &Path, calls: &[&[&str]], before: &dyn Fn(&Self, usize)) -> (Vec<Called>, Vec<(String, String)>) {
        let snapshot = self.base.join("snapshot");
        Self::copy(&self.work(), &snapshot);
        let mut sides = Vec::new();
        for node in [true, false] {
            Self::copy(&snapshot, &self.work());
            let mut outputs = Vec::new();
            for (index, call) in calls.iter().enumerate() {
                before(self, index);
                let args: Vec<String> = call.iter().map(|arg| self.runs.iter().enumerate().fold(arg.replace("{run}", &self.run_id), |arg, (number, run)| arg.replace(&format!("{{run{number}}}"), run))).collect();
                outputs.push(self.call(node, dir, &args));
            }
            sides.push((outputs, self.state()));
        }
        let (ported, expected) = (sides.pop().expect("сторона Rust"), sides.pop().expect("сторона Node"));
        for (index, (left, right)) in expected.0.iter().zip(&ported.0).enumerate() {
            assert_eq!(left, right, "вызов {index}: вывод Node (слева) и Rust (справа) расходится");
        }
        for (left, right) in expected.1.iter().zip(&ported.1) {
            assert_eq!(left, right, "состояние после вызовов расходится: Node слева, Rust справа");
        }
        assert_eq!(expected.1.len(), ported.1.len());
        ported
    }

    pub fn compare(&self, calls: &[&[&str]]) -> (Vec<Called>, Vec<(String, String)>) {
        self.compare_with(calls, &|_, _| {})
    }
}

/// Значение записи состояния по имени.
pub fn entry<'a>(state: &'a [(String, String)], name: &str) -> &'a str {
    state.iter().find(|(key, _)| key == name).map(|(_, value)| value.as_str()).unwrap_or_else(|| panic!("в состоянии нет «{name}»"))
}

/// Пункт очереди текстом.
pub fn backlog_item(slug: &str, extra: &str) -> String {
    format!("## {slug}\n\nstatus: in_progress\n{extra}title: Улучшение {slug}\nwhy: зачем\ndone_when: когда\n")
}
