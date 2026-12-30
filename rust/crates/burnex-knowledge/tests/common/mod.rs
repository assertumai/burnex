//! Парная проверка с прежним движком: один и тот же проект готовится в двух
//! временных каталогах, в одном команду исполняет Node (`dist/src/bin.js`), в
//! другом — Rust; вывод, код возврата и файлы обязаны совпасть. Дом — всегда
//! во временном каталоге. Без `node` и собранного `dist/` проверка пропускается.
#![allow(dead_code)]

use std::collections::BTreeMap;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::Value;

pub fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..").canonicalize().unwrap()
}

fn dist() -> PathBuf {
    repo().join("dist")
}

pub fn reference_available() -> bool {
    let ready = dist().join("src/bin.js").exists() && Command::new("node").arg("--version").output().is_ok_and(|output| output.status.success());
    if !ready {
        eprintln!("пропуск: нет node или собранного dist/ — сверка с прежним движком не выполнена");
    }
    ready
}

/// Моменты времени и отпечатки у двух прогонов разные — в сравнении они заменяются метками.
pub fn normalize(text: &str, side: &Path) -> String {
    let text = text.replace(&*side.to_string_lossy(), "<SIDE>");
    let moment = regress::Regex::new(r"\d{4}-\d\d-\d\dT\d\d[:-]\d\d[:-]\d\d(\.\d{3})?Z").unwrap();
    let text = moment.replace_all(&text, "<T>");
    regress::Regex::new(r#""mtimeMs": ?[0-9.]+"#).unwrap().replace_all(&text, "\"mtimeMs\": \"<M>\"")
}

#[derive(Default, Clone)]
pub struct Call<'a> {
    /// Каталог запуска относительно каталога стороны; по умолчанию `proj`.
    pub cwd: Option<&'a str>,
    /// Переменные окружения; `{side}` в значении — каталог стороны.
    pub env: Vec<(&'a str, &'a str)>,
    pub stdin: Option<&'a str>,
}

#[derive(Debug, PartialEq)]
pub struct Seen {
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

pub struct Lab {
    _tmp: tempfile::TempDir,
    pub root: PathBuf,
}

impl Lab {
    pub fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        for side in ["node", "rust"] {
            std::fs::create_dir_all(root.join(side).join("home")).unwrap();
            std::fs::create_dir_all(root.join(side).join("proj")).unwrap();
        }
        Self { _tmp: tmp, root }
    }

    pub fn side(&self, name: &str) -> PathBuf {
        self.root.join(name)
    }

    /// Положить файл на обеих сторонах; `{side}` в тексте — каталог стороны.
    pub fn file(&self, relative: &str, text: &str) {
        for side in ["node", "rust"] {
            let side = self.side(side);
            let path = side.join(relative);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, text.replace("{side}", &side.to_string_lossy())).unwrap();
        }
    }

    pub fn each(&self, act: impl Fn(&Path)) {
        for side in ["node", "rust"] {
            act(&self.side(side));
        }
    }

    pub fn node(&self, command: &str, args: &[&str], call: &Call) -> Seen {
        let side = self.side("node");
        let fill = |text: &str| text.replace("{side}", &side.to_string_lossy());
        let mut child = Command::new("node");
        child.arg(dist().join("src/bin.js")).arg(command).args(args.iter().map(|arg| fill(arg)));
        child.env_clear().env("PATH", std::env::var_os("PATH").unwrap_or_default()).env("HOME", side.join("home")).env("LANG", "C.UTF-8");
        for (name, value) in &call.env {
            child.env(name, fill(value));
        }
        child.current_dir(side.join(call.cwd.unwrap_or("proj"))).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = child.spawn().unwrap();
        child.stdin.take().unwrap().write_all(call.stdin.unwrap_or_default().as_bytes()).unwrap();
        let output = child.wait_with_output().unwrap();
        Seen { code: output.status.code(), stdout: normalize(&String::from_utf8_lossy(&output.stdout), &side), stderr: normalize(&String::from_utf8_lossy(&output.stderr), &side) }
    }

    pub fn rust(&self, command: &str, args: &[&str], call: &Call) -> Seen {
        let side = self.side("rust");
        let fill = |text: &str| text.replace("{side}", &side.to_string_lossy());
        let args: Vec<String> = args.iter().map(|arg| fill(arg)).collect();
        let env: Vec<(&str, String)> = call.env.iter().map(|(name, value)| (*name, fill(value))).collect();
        let env: Vec<(&str, &str)> = env.iter().map(|(name, value)| (*name, value.as_str())).collect();
        let home = side.join("home");
        let outcome = burnex_knowledge::testing::run(command, &args, &side.join(call.cwd.unwrap_or("proj")), &home.join(".burnex"), &home, &env, Some(call.stdin.unwrap_or_default()));
        Seen { code: outcome.code, stdout: normalize(&outcome.stdout, &side), stderr: normalize(&outcome.stderr, &side) }
    }

    /// Исполнить команду обоими движками и сверить вывод и код возврата.
    pub fn pair_with(&self, command: &str, args: &[&str], call: &Call) -> Seen {
        let node = self.node(command, args, call);
        let rust = self.rust(command, args, call);
        assert_eq!(rust, node, "burnex {command} {args:?}: слева Rust, справа Node");
        if std::env::var_os("PAIR_TRACE").is_some() {
            eprintln!("--- burnex {command} {args:?} → {:?}\n{}{}", rust.code, rust.stdout, rust.stderr);
        }
        rust
    }

    pub fn pair(&self, command: &str, args: &[&str]) -> Seen {
        self.pair_with(command, args, &Call::default())
    }

    /// Сверить деревья файлов двух сторон: имена, права и содержимое.
    pub fn same_trees(&self, relative: &str) {
        let (node, rust) = (snapshot(&self.side("node"), relative), snapshot(&self.side("rust"), relative));
        assert_eq!(rust, node, "дерево {relative}: слева Rust, справа Node");
    }

    /// Вызвать эталон через `driver.mjs`: действие и запрос JSON, `{side}` — каталог стороны Node.
    pub fn driver(&self, action: &str, request: &Value) -> Value {
        let side = self.side("node");
        let input = request.to_string().replace("{side}", &side.to_string_lossy());
        let mut child = Command::new("node")
            .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/driver.mjs"))
            .arg(dist())
            .arg(action)
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("HOME", side.join("home"))
            .env("LANG", "C.UTF-8")
            .current_dir(side.join("proj"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success(), "driver {action}: {}", String::from_utf8_lossy(&output.stderr));
        serde_json::from_slice(&output.stdout).unwrap()
    }
}

/// Значение JSON с метками на месте каталога стороны, моментов и отпечатков.
pub fn normalized(value: &Value, side: &Path) -> Value {
    serde_json::from_str(&normalize(&serde_json::to_string_pretty(value).unwrap(), side)).unwrap_or_else(|_| Value::String(normalize(&value.to_string(), side)))
}

/// Дерево каталога: путь → права и содержимое (у каталога — только права).
pub fn snapshot(side: &Path, relative: &str) -> BTreeMap<String, (u32, String)> {
    fn walk(dir: &Path, side: &Path, out: &mut BTreeMap<String, (u32, String)>) {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = entry.path();
            let Ok(meta) = std::fs::symlink_metadata(&path) else { continue };
            let name = normalize(&path.to_string_lossy(), side);
            let mode = meta.permissions().mode() & 0o777;
            if meta.is_dir() {
                out.insert(name, (mode, String::new()));
                walk(&path, side, out);
            } else if meta.is_file() {
                out.insert(name, (mode, normalize(&String::from_utf8_lossy(&std::fs::read(&path).unwrap()), side)));
            } else {
                out.insert(name, (0, "ссылка".to_string()));
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(&side.join(relative), side, &mut out);
    out
}
