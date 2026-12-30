//! Журнал обращений: что пакет пытался сделать и что ответило ядро.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;

use serde::Serialize;

use crate::clock::now_iso;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Verdict {
    Allowed,
    Denied,
    Failed,
}

#[derive(Serialize)]
struct Line<'a> {
    ts: String,
    package: &'a str,
    version: &'a str,
    /// Кто вызвал пакет: от исходного вызова к этому.
    #[serde(skip_serializing_if = "<[String]>::is_empty")]
    chain: &'a [String],
    /// Вид обращения: `command`, `http`, `package`…
    kind: &'a str,
    target: &'a str,
    verdict: Verdict,
    #[serde(skip_serializing_if = "str::is_empty")]
    reason: &'a str,
}

/// Построчный JSON в домашнем каталоге. Сбой записи журнала вызов не роняет.
#[derive(Debug, Clone)]
pub struct AccessLog {
    file: PathBuf,
}

impl AccessLog {
    pub fn new(file: PathBuf) -> Self {
        Self { file }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn record(&self, package: &str, version: &str, chain: &[String], kind: &str, target: &str, verdict: Verdict, reason: &str) {
        let line = Line { ts: now_iso(), package, version, chain, kind, target, verdict, reason };
        let Ok(mut text) = serde_json::to_string(&line) else { return };
        text.push('\n');
        if let Some(dir) = self.file.parent() {
            let _ = fs::create_dir_all(dir);
        }
        if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(&self.file) {
            let _ = file.write_all(text.as_bytes());
        }
    }
}
