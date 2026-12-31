//! Общее для парных тестов: эталон — нынешний движок (`node dist/src/bin.js`),
//! дом — во временном каталоге, настоящий дом не читается и не пишется.
#![allow(dead_code)]

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::Value;

pub fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..").canonicalize().unwrap()
}

/// Без эталона сверять не с чем: тест падает, а не проходит молча.
pub fn require_reference() {
    let bin = repo().join("dist/src/bin.js");
    assert!(bin.exists(), "нет {}: выполните npm run build", bin.display());
}

fn clean<'a>(command: &'a mut Command, home: &Path) -> &'a mut Command {
    command.env_clear().env("PATH", std::env::var_os("PATH").unwrap()).env("HOME", home).env("LANG", "C.UTF-8")
}

/// Временный каталог с настоящим путём: Node видит рабочий каталог без символьных ссылок.
pub struct Sandbox {
    _holder: tempfile::TempDir,
    pub dir: PathBuf,
}

impl Sandbox {
    pub fn new() -> Self {
        let holder = tempfile::tempdir().unwrap();
        let dir = holder.path().canonicalize().unwrap().join("w");
        fs::create_dir_all(dir.join("home")).unwrap();
        Self { _holder: holder, dir }
    }

    pub fn home(&self) -> PathBuf {
        self.dir.join("home")
    }

    pub fn path(&self, rest: &str) -> PathBuf {
        self.dir.join(rest)
    }

    pub fn write(&self, rest: &str, content: &str) {
        let path = self.path(rest);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }

    pub fn read(&self, rest: &str) -> String {
        fs::read_to_string(self.path(rest)).unwrap()
    }

    pub fn git(&self, dir: &str, args: &[&str]) {
        let output = clean(Command::new("git").arg("-C").arg(self.path(dir)).args(args), &self.home()).output().unwrap();
        assert!(output.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&output.stderr));
    }

    /// Все файлы каталога: путь от корня → режим доступа и содержимое. Каталог
    /// `.git` опускается (хеши коммитов зависят от времени), остаётся его lock очереди.
    pub fn snapshot(&self) -> BTreeMap<String, String> {
        fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<String, String>, normalize: &dyn Fn(&str) -> String) {
            for entry in fs::read_dir(dir).unwrap().flatten() {
                let path = entry.path();
                let name = normalize(&path.strip_prefix(root).unwrap().to_string_lossy());
                if path.is_dir() {
                    if entry.file_name() == ".git" {
                        if path.join("burnex-backlog.lock").exists() {
                            out.insert(format!("{name}/burnex-backlog.lock"), "есть".to_string());
                        }
                        continue;
                    }
                    out.insert(format!("{name}/"), String::new());
                    walk(root, &path, out, normalize);
                } else {
                    let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
                    out.insert(name, format!("{mode:o} {}", normalize(&String::from_utf8_lossy(&fs::read(&path).unwrap()))));
                }
            }
        }
        let mut out = BTreeMap::new();
        walk(&self.dir, &self.dir, &mut out, &|text| self.normalize(text));
        out
    }

    /// Текст без того, чем два каталога и два запуска законно различаются: путь
    /// каталога и моменты «сейчас».
    pub fn normalize(&self, text: &str) -> String {
        let text = text.replace(&*self.dir.to_string_lossy(), "<DIR>").replace(&burnex_journal::project_key(&self.dir), "<KEY>");
        let now = burnex_journal::clock::now_ms();
        let mut out = String::new();
        let mut rest = text.as_str();
        while !rest.is_empty() {
            let stamp = rest.get(..24).filter(|stamp| burnex_journal::clock::parse_iso(stamp).is_some_and(|moment| (now - moment).abs() < 600_000) && stamp.as_bytes()[19] == b'.');
            match stamp {
                Some(_) => {
                    out.push_str("<NOW>");
                    rest = &rest[24..];
                }
                None => {
                    let symbol = rest.chars().next().unwrap();
                    out.push(symbol);
                    rest = &rest[symbol.len_utf8()..];
                }
            }
        }
        out
    }

    /// Запустить эталон в каталоге `cwd` (от корня песочницы).
    pub fn reference(&self, cwd: &str, args: &[&str], env: &[(&str, &str)]) -> Outcome {
        let mut command = Command::new("node");
        clean(command.arg(repo().join("dist/src/bin.js")).arg("backlog").args(args).current_dir(self.path(cwd)), &self.home());
        for (name, value) in env {
            command.env(name, value);
        }
        let output = command.output().unwrap();
        Outcome { code: output.status.code(), stdout: self.normalize(&String::from_utf8_lossy(&output.stdout)), stderr: self.normalize(&String::from_utf8_lossy(&output.stderr)), files: self.snapshot() }
    }

    /// Запустить команду этого крейта в каталоге `cwd`.
    pub fn ours(&self, cwd: &str, args: &[&str], job_dir: Option<&str>) -> Outcome {
        let args: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let mut io = burnex_backlog::command::Io { out: &mut out, err: &mut err, job_dir: job_dir.map(str::to_string), user_home: self.home() };
        let code = burnex_backlog::command::run_with(&args, &self.path(cwd), &self.home().join(".burnex"), &mut io);
        Outcome { code, stdout: self.normalize(&String::from_utf8_lossy(&out)), stderr: self.normalize(&String::from_utf8_lossy(&err)), files: self.snapshot() }
    }
}

#[derive(Debug, PartialEq)]
pub struct Outcome {
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub files: BTreeMap<String, String>,
}

/// Действие эталона над моделями экранов: `tests/driver.mjs`.
pub fn driver(home: &Path, action: &[&str], request: &Value) -> Value {
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/driver.mjs");
    let mut child = clean(Command::new("node").arg(script).arg(repo().join("dist")).args(action).current_dir(home), home).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    child.stdin.take().unwrap().write_all(request.to_string().as_bytes()).unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success(), "эталон {action:?}: {}", String::from_utf8_lossy(&output.stderr));
    serde_json::from_slice(&output.stdout).unwrap()
}
