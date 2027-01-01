//! Каталог прогона: типы документов, чтение и запись. Формат задан схемами
//! TypeScript (`src/parts/pipeline/run/journal/schema.ts`) и описан в
//! `docs/run-layout.md`. Чтение строгое, как у читателя TypeScript:
//! незнакомое поле — отказ, а не молчаливый пропуск.

pub mod alive;
pub mod clock;
pub mod decision;
mod locate;
pub mod progress;
pub mod report;
pub mod schema;
mod serde_util;
mod strict;
mod write;

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::de::DeserializeOwned;

pub use locate::{find_project_root, find_step_dir, find_step_dir_at, list_runs, project_key, resolve_run, short_run_id};
pub use schema::*;
pub use serde_util::True;
pub use strict::{read_manifest, read_status};
pub use write::{RunWriter, atomic_write};

/// Файлы каталога одного прогона.
#[derive(Debug, Clone)]
pub struct RunPaths {
    pub dir: PathBuf,
}

impl RunPaths {
    /// `<корень прогонов>/<ключ проекта>/<id прогона>`.
    pub fn new(runs_root: &Path, project_key: &str, run_id: &str) -> Self {
        Self { dir: runs_root.join(project_key).join(run_id) }
    }

    pub fn manifest(&self) -> PathBuf {
        self.dir.join("run.json")
    }

    pub fn status(&self) -> PathBuf {
        self.dir.join("status.json")
    }

    pub fn events(&self) -> PathBuf {
        self.dir.join("events.ndjson")
    }

    pub fn usage(&self) -> PathBuf {
        self.dir.join("usage.json")
    }
}

/// Версия формата, объявленная манифестом, без разбора схемой: она нужна именно
/// тогда, когда схема документ отвергла.
pub fn probe_format(manifest: &Path) -> Option<i64> {
    let raw: serde_json::Value = serde_json::from_str(&fs::read_to_string(manifest).ok()?).ok()?;
    raw.get("format")?.as_i64()
}

/// Прочитать документ журнала строго. Отказ называет файл и, если прогон записан
/// более новым форматом, говорит об этом: тогда дело не в повреждении.
pub fn read_document<T: DeserializeOwned>(paths: &RunPaths, file: &Path) -> Result<T> {
    let text = fs::read_to_string(file).with_context(|| format!("Не удалось прочитать {}", file.display()))?;
    serde_json::from_str(&text).map_err(|error| {
        let error = anyhow::Error::from(error).context(format!("{} не соответствует формату журнала {JOURNAL_FORMAT}", file.display()));
        match probe_format(&paths.manifest()) {
            Some(format) if format > JOURNAL_FORMAT => error.context(format!("Прогон записан форматом {format}, новее читателя ({JOURNAL_FORMAT}): обновите Burnex")),
            _ => error,
        }
    })
}

/// Почему сводки расхода нет.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unavailable {
    Missing,
    Unreadable,
}

/// Каталог прогона, прочитанный для показа: как команды TypeScript, состояние
/// читается строго, а манифест и сводка расхода — мягко.
#[derive(Debug, Clone)]
pub struct Run {
    pub paths: RunPaths,
    /// `None`, если манифеста нет или он не проходит схему.
    pub manifest: Option<RunManifest>,
    /// `None`, если `status.json` ещё не записан.
    pub status: Option<RunStatus>,
    pub usage: Result<UsageReport, Unavailable>,
}

impl Run {
    pub fn read(paths: RunPaths) -> Result<Self> {
        let status = if paths.status().exists() { Some(read_document(&paths, &paths.status())?) } else { None };
        let manifest = read_document(&paths, &paths.manifest()).ok();
        let usage = match paths.usage().exists() {
            false => Err(Unavailable::Missing),
            true => read_document(&paths, &paths.usage()).map_err(|_| Unavailable::Unreadable),
        };
        Ok(Self { paths, manifest, status, usage })
    }

    /// События прогона по порядку.
    pub fn events(&self) -> Result<Vec<Event>> {
        read_events(&self.paths.events())
    }
}

/// События журнала. Оборванная последняя строка — след убитого процесса, она пропускается.
pub fn read_events(file: &Path) -> Result<Vec<Event>> {
    let Ok(text) = fs::read_to_string(file) else { return Ok(Vec::new()) };
    let lines: Vec<&str> = text.lines().filter(|line| !line.trim().is_empty()).collect();
    let mut events = Vec::with_capacity(lines.len());
    for (index, line) in lines.iter().enumerate() {
        match serde_json::from_str::<Event>(line) {
            Ok(event) => events.push(event),
            Err(_) if index + 1 == lines.len() && !text.ends_with('\n') => {}
            Err(error) => return Err(error).with_context(|| format!("{}: строка {} не соответствует формату журнала", file.display(), index + 1)),
        }
    }
    Ok(events)
}
