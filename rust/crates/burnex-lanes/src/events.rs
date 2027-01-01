//! Поток событий `merge-lanes --onto`: `<каталог прогона>/merge-events.jsonl`
//! (`domain/lanes/mergeEvents.ts`). Счётчик `seq` свой и продолжает записанное.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use burnex_journal::clock;
use serde_json::{Value, json};

/// Событие ожидания чистой копии ветки.
#[derive(Debug, Clone, PartialEq)]
pub enum MergeEvent {
    DirtyWaiting { paths: Vec<String>, waited_ms: u64 },
    DirtyResolved { waited_ms: u64 },
}

fn whole(value: Option<&Value>) -> Option<u64> {
    value.and_then(Value::as_u64)
}

/// Строка файла — событие известного вида; иная пропускается.
fn seq_of(line: &str) -> Option<u64> {
    let raw: Value = serde_json::from_str(line).ok()?;
    raw.get("ts")?.as_str()?;
    whole(raw.get("waited_ms"))?;
    match raw.get("kind")?.as_str()? {
        "merge.dirty_waiting" => raw.get("paths")?.as_array()?.iter().all(Value::is_string).then_some(())?,
        "merge.dirty_resolved" => {}
        _ => return None,
    }
    whole(raw.get("seq"))
}

pub fn describe_merge_event(event: &MergeEvent) -> String {
    let seconds = |ms: u64| (ms as f64 / 1000.0).round() as u64;
    match event {
        MergeEvent::DirtyWaiting { paths, waited_ms } => format!("ждём чистую копию ветки уже {} с: изменены {}", seconds(*waited_ms), paths.join(", ")),
        MergeEvent::DirtyResolved { waited_ms } => format!("копия ветки чиста, ждали {} с", seconds(*waited_ms)),
    }
}

/// Писатель потока; `write` получает строку для вывода команды.
pub struct MergeEvents<'a> {
    path: PathBuf,
    sequence: u64,
    write: &'a dyn Fn(&str),
}

pub fn open_merge_events<'a>(path: &Path, write: &'a dyn Fn(&str)) -> MergeEvents<'a> {
    let last = fs::read_to_string(path).ok().and_then(|content| content.split('\n').filter_map(seq_of).max());
    MergeEvents { path: path.to_path_buf(), sequence: last.map_or(0, |last| last + 1), write }
}

impl MergeEvents<'_> {
    pub fn emit(&mut self, event: MergeEvent) -> Result<()> {
        let (ts, seq) = (clock::iso(clock::now_ms()), self.sequence);
        self.sequence += 1;
        let document = match &event {
            MergeEvent::DirtyWaiting { paths, waited_ms } => json!({ "ts": ts, "seq": seq, "kind": "merge.dirty_waiting", "paths": paths, "waited_ms": waited_ms }),
            MergeEvent::DirtyResolved { waited_ms } => json!({ "ts": ts, "seq": seq, "kind": "merge.dirty_resolved", "waited_ms": waited_ms }),
        };
        let mut file = OpenOptions::new().append(true).create(true).mode(0o600).open(&self.path).with_context(|| format!("не открыт {}", self.path.display()))?;
        file.write_all(format!("{document}\n").as_bytes())?;
        (self.write)(&describe_merge_event(&event));
        Ok(())
    }
}
