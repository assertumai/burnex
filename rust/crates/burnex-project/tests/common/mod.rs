//! Общее для тестов: корень репозитория, эталон на Node, временный дом.
#![allow(dead_code)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use burnex_project::Place;
use serde_json::Value;

pub const NOW: &str = "2026-03-06T07:00:00.000Z";

pub fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..").canonicalize().unwrap()
}

/// Временный каталог с настоящим путём: на macOS `/var` — ссылка на `/private/var`.
pub fn root(dir: &tempfile::TempDir) -> PathBuf {
    dir.path().canonicalize().unwrap()
}

pub fn place(home: &Path) -> Place {
    Place { burnex_home: home.join(".burnex"), user_home: home.to_path_buf(), engine_root: repo() }
}

pub fn write(file: &Path, text: &str) {
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(file, text).unwrap();
}

fn clean(command: &mut Command, home: &Path) -> Output {
    command.env_clear().env("PATH", std::env::var_os("PATH").unwrap()).env("HOME", home).env("LANG", "C.UTF-8").output().unwrap()
}

/// Ответ модулей движка на Node: `tests/reference.mjs`.
pub fn reference(home: &Path, action: &str, params: &Value) -> Value {
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/reference.mjs");
    let output = clean(Command::new("node").arg(script).arg(repo()).arg(action).arg(params.to_string()).current_dir(home), home);
    assert!(output.status.success(), "{action}: {}", String::from_utf8_lossy(&output.stderr));
    serde_json::from_slice(&output.stdout).unwrap_or_else(|error| panic!("{action}: {error}: {}", String::from_utf8_lossy(&output.stdout)))
}

/// Команда эталонного движка: stdout, stderr, код.
pub fn engine(home: &Path, cwd: &Path, args: &[&str]) -> (String, String, i32) {
    let output = clean(Command::new("node").arg(repo().join("dist/src/bin.js")).args(args).current_dir(cwd), home);
    (String::from_utf8_lossy(&output.stdout).into_owned(), String::from_utf8_lossy(&output.stderr).into_owned(), output.status.code().unwrap_or(-1))
}

/// Первое расхождение двух значений: путь и оба значения. Ключи сверяются вместе с порядком.
pub fn difference(actual: &Value, expected: &Value, at: &str) -> Option<String> {
    match (actual, expected) {
        (Value::Object(left), Value::Object(right)) => {
            let (keys, wanted): (Vec<&String>, Vec<&String>) = (left.keys().collect(), right.keys().collect());
            if keys != wanted {
                return Some(format!("{at}: ключи {keys:?}, у эталона {wanted:?}"));
            }
            left.iter().find_map(|(key, value)| difference(value, &right[key], &format!("{at}.{key}")))
        }
        (Value::Array(left), Value::Array(right)) if left.len() == right.len() => left.iter().zip(right).enumerate().find_map(|(index, (left, right))| difference(left, right, &format!("{at}[{index}]"))),
        _ if actual == expected => None,
        _ => Some(format!("{at}: {actual}, у эталона {expected}")),
    }
}

/// Сверить значение с эталоном; при расхождении назвать первое место.
pub fn same(actual: &Value, expected: &Value, what: &str) {
    if let Some(found) = difference(actual, expected, "") {
        panic!("{what}: {found}");
    }
}
