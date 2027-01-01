//! Журнал обращений: что пакет пытался сделать и что ответило ядро.

use std::path::PathBuf;

use serde::Serialize;

use crate::clock::now_iso;
use crate::lock::{append_bounded, clipped};

/// Предел журнала обращений; ещё столько же лежит в прежнем файле.
const MAX_LOG_BYTES: u64 = 16 * 1024 * 1024;
/// Адрес и причину присылает пакет: длинные обрезаются.
const MAX_FIELD_BYTES: usize = 2 * 1024;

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
        let line = Line { ts: now_iso(), package, version, chain, kind, target: clipped(target, MAX_FIELD_BYTES), verdict, reason: clipped(reason, MAX_FIELD_BYTES) };
        let Ok(mut text) = serde_json::to_string(&line) else { return };
        text.push('\n');
        append_bounded(&self.file, &text, MAX_LOG_BYTES);
    }
}
