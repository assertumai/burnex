//! Поведение процесса `burnex` как целого: закрытый вывод, аргументы не в UTF-8, вызов, отданный Node.

use std::ffi::OsStr;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::Value;

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..").canonicalize().unwrap()
}

/// Дом и проект с одним шагом `run`.
struct Bed(tempfile::TempDir);

impl Bed {
    fn new(script: &str) -> Self {
        let bed = Self(tempfile::tempdir().unwrap());
        fs::create_dir_all(bed.project().join(".burnex")).unwrap();
        fs::write(bed.project().join(".burnex/config.yml"), "version: 1\n").unwrap();
        let pipeline = serde_json::json!({ "version": 1, "kind": "pipeline", "name": "one", "jobs": { "only": { "steps": [{ "id": "step", "run": script }] } } });
        fs::write(bed.project().join("pipeline.yml"), pipeline.to_string()).unwrap();
        bed
    }

    fn project(&self) -> PathBuf {
        self.0.path().join("project")
    }

    fn burnex(&self, executor: &str) -> Command {
        let bin = repo().join("dist/src/bin.js");
        assert!(bin.exists(), "нет {}: соберите движок командой `npm run build`", bin.display());
        let mut command = Command::new(env!("CARGO_BIN_EXE_burnex"));
        command.current_dir(self.project()).env_clear().env("PATH", std::env::var_os("PATH").unwrap_or_default()).env("HOME", self.0.path()).env("BURNEX_NODE_BIN", bin).env("BURNEX_EXECUTOR", executor);
        command
    }

    /// Документ единственного прогона, когда он уже записан.
    fn document(&self, name: &str) -> Option<Value> {
        let key = fs::read_dir(self.0.path().join(".burnex/runs")).ok()?.flatten().map(|entry| entry.path()).find(|path| path.is_dir())?;
        let run = fs::read_dir(key).ok()?.flatten().map(|entry| entry.path()).find(|path| path.is_dir() && !path.is_symlink())?;
        serde_json::from_str(&fs::read_to_string(run.join(name)).ok()?).ok()
    }
}

#[test]
fn closed_output_does_not_stop_a_run() {
    let bed = Bed::new("true");
    let mut child = bed.burnex("rust").args(["run", "pipeline.yml"]).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    drop((child.stdout.take(), child.stderr.take()));
    assert_eq!(child.wait().unwrap().code(), Some(0));
    assert_eq!(bed.document("status.json").unwrap()["status"], "success");
}

#[test]
fn a_word_outside_utf_8_is_refused_and_a_variable_is_ignored() {
    // Отказ — обычный код ошибки, а не 101 от паники.
    let broken = OsStr::from_bytes(b"\xff\xfe");
    let bed = Bed::new("true");
    let output = bed.burnex("rust").arg("run").arg(broken).output().unwrap();
    assert_eq!(output.status.code(), Some(1), "{}", String::from_utf8_lossy(&output.stderr));
    let output = bed.burnex("rust").args(["run", "pipeline.yml"]).env("ODD", broken).output().unwrap();
    assert_eq!(output.status.code(), Some(0), "{}", String::from_utf8_lossy(&output.stderr));
}

/// Отданный Node вызов — тот же процесс: в журнале его pid, и сигнал доходит до того, кто ведёт прогон.
#[test]
fn a_call_handed_to_node_keeps_its_process() {
    let bed = Bed::new("sleep 30");
    let mut child = bed.burnex("node").args(["run", "pipeline.yml"]).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
    let started = Instant::now();
    let running = |document: Option<Value>| document.is_some_and(|status| status["jobs"][0]["status"] == "running");
    while !running(bed.document("status.json")) {
        assert!(started.elapsed() < Duration::from_secs(20), "прогон не начался");
        std::thread::sleep(Duration::from_millis(20));
    }
    let recorded = bed.document("run.json").unwrap()["pid"].as_u64();
    assert!(Command::new("kill").args(["-TERM", &child.id().to_string()]).status().unwrap().success());
    child.wait().unwrap();
    assert_eq!(recorded, Some(u64::from(child.id())));
    assert_eq!(bed.document("status.json").unwrap()["status"], "canceled");
}

/// Схему со словом, которого исполнитель не знает, проверяет движок: ни прогон, ни `lint` не проходят молча.
#[test]
fn a_schema_out_of_reach_goes_to_node() {
    let bed = Bed::new("true");
    let write = |name: &str, text: String| {
        let path = bed.project().join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    };
    let pipeline = |step: Value| serde_json::json!({ "version": 1, "kind": "pipeline", "name": "one", "jobs": { "only": { "steps": [step] } } }).to_string();
    write("answer.json", serde_json::json!({ "$ref": "#/$defs/verdict", "$defs": { "verdict": { "const": "approved" } } }).to_string());
    write("answer.yml", pipeline(serde_json::json!({ "id": "step", "run": "echo '\"rejected\"'", "output_schema": "./answer.json", "expect": [{ "schema": "./answer.json" }] })));
    write(".burnex/steps/greet/step.yml", serde_json::json!({ "version": 1, "kind": "step", "name": "greet", "description": "Привет", "file": "greet.sh", "params": { "type": "object", "properties": { "who": { "type": "object", "minProperties": 1 } } } }).to_string());
    write(".burnex/steps/greet/greet.sh", "true\n".to_string());
    write("params.yml", pipeline(serde_json::json!({ "id": "step", "uses": "greet", "with": { "who": {} } })));

    let call = |executor: &str, words: &[&str]| {
        let output = bed.burnex(executor).args(words).output().unwrap();
        (output.status.code(), String::from_utf8_lossy(&output.stdout).into_owned())
    };
    // Исполнитель назван явно — отказ до начала прогона.
    for file in ["answer.yml", "params.yml"] {
        let (code, printed) = call("rust", &["run", file]);
        assert!(code == Some(2) && printed.contains("пока не умеет"), "{file}: {printed}");
    }
    assert!(bed.document("run.json").is_none());
    // По умолчанию прогон ведёт движок, и негодное значение не проходит.
    assert_eq!(call("", &["run", "answer.yml"]).0, Some(1));
    assert_eq!(bed.document("status.json").unwrap()["status"], "failed");
    assert!(bed.document("run.json").unwrap().get("executor").is_none_or(|executor| executor != "rust"));
    for words in [&["lint", "params.yml"][..], &["run", "params.yml", "--dry-run"]] {
        let (code, printed) = call("", words);
        assert!(code == Some(2) && printed.contains("fewer than 1 properties"), "{words:?}: {printed}");
    }
}
