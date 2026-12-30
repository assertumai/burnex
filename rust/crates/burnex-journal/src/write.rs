//! Запись каталога прогона. Раскладка, права и порядок записи те же, что у
//! писателя TypeScript (`src/parts/pipeline/run/journal/writer.ts`): документ
//! пишется во временный файл и переименовывается, событие дописывается строкой.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{Context, Result};
use serde::Serialize;
use serde_json::{Value, json};

use crate::{Event, JOURNAL_FORMAT, RunManifest, RunManifestExecutor, RunPaths, RunStatus, UsageReport, clock, project_key};

const DIR_MODE: u32 = 0o700;
const FILE_MODE: u32 = 0o600;

/// Временные файлы одного процесса не должны совпасть: процесс ведёт много прогонов.
static TEMPORARY: AtomicU64 = AtomicU64::new(0);

fn make_dir(dir: &Path) -> Result<()> {
    fs::DirBuilder::new().recursive(true).mode(DIR_MODE).create(dir).with_context(|| format!("не создан каталог {}", dir.display()))
}

/// Записать файл целиком: читатель видит либо прежнее содержимое, либо новое.
pub fn atomic_write(file: &Path, content: &str) -> Result<()> {
    let mut name = file.file_name().unwrap_or_default().to_os_string();
    name.push(format!(".tmp-{}-{}", std::process::id(), TEMPORARY.fetch_add(1, Ordering::Relaxed)));
    let temporary = file.with_file_name(name);
    let written = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(FILE_MODE)
        .open(&temporary)
        .and_then(|mut handle| handle.write_all(content.as_bytes()))
        .and_then(|()| fs::rename(&temporary, file));
    if written.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    written.with_context(|| format!("Не удалось записать {}", file.display()))
}

fn document<T: Serialize>(value: &T) -> Result<String> {
    Ok(format!("{}\n", serde_json::to_string_pretty(value)?))
}

/// Писатель одного прогона.
pub struct RunWriter {
    pub paths: RunPaths,
    sequence: u64,
}

impl RunWriter {
    /// Завести каталог нового прогона: подкаталоги, указатель проектов, ссылка `latest`.
    pub fn create(runs_root: &Path, project_root: &Path) -> Result<Self> {
        let mut random = [0u8; 3];
        getrandom::fill(&mut random).map_err(|error| anyhow::anyhow!("нет случайных байтов: {error}"))?;
        let random: String = random.iter().map(|byte| format!("{byte:02x}")).collect();
        Self::create_with_id(runs_root, project_root, &clock::run_id(clock::now_ms(), &random))
    }

    pub fn create_with_id(runs_root: &Path, project_root: &Path, run_id: &str) -> Result<Self> {
        let key = project_key(project_root);
        let paths = RunPaths::new(runs_root, &key, run_id);
        for dir in [paths.dir.clone(), paths.dir.join("artifacts"), paths.dir.join("jobs"), paths.dir.join("anchors")] {
            make_dir(&dir)?;
        }
        update_project_index(runs_root, &key, project_root)?;
        // Ссылка на последний прогон — удобство: её отсутствие прогону не мешает.
        let link: PathBuf = runs_root.join(&key).join("latest");
        let _ = fs::remove_file(&link);
        let _ = std::os::unix::fs::symlink(run_id, &link);
        Ok(Self { paths, sequence: 0 })
    }

    /// Манифест. Версию формата и исполнителя писатель проставляет сам.
    pub fn write_manifest(&self, manifest: &RunManifest) -> Result<()> {
        let stamped = RunManifest { format: Some(JOURNAL_FORMAT), executor: Some(RunManifestExecutor::Rust), ..manifest.clone() };
        atomic_write(&self.paths.manifest(), &document(&stamped)?)
    }

    pub fn write_status(&self, status: &RunStatus) -> Result<()> {
        atomic_write(&self.paths.status(), &document(status)?)
    }

    pub fn write_usage(&self, usage: &UsageReport) -> Result<()> {
        atomic_write(&self.paths.usage(), &document(usage)?)
    }

    /// Номер и момент следующего события. Порядок событий задаёт `seq`.
    pub fn stamp(&mut self) -> (String, i64) {
        let stamp = (clock::iso(clock::now_ms()), self.sequence as i64);
        self.sequence += 1;
        stamp
    }

    /// Дописать событие. `ts` и `seq` берутся из [`RunWriter::stamp`].
    pub fn event(&self, event: &Event) -> Result<()> {
        let line = format!("{}\n", serde_json::to_string(event)?);
        OpenOptions::new()
            .append(true)
            .create(true)
            .mode(FILE_MODE)
            .open(self.paths.events())
            .and_then(|mut handle| handle.write_all(line.as_bytes()))
            .with_context(|| format!("Не удалось дописать {}", self.paths.events().display()))
    }
}

/// Соответствие ключа проекта и пути: без него по каталогу прогонов не сориентироваться.
fn update_project_index(runs_root: &Path, key: &str, project_root: &Path) -> Result<()> {
    let file = runs_root.join("projects.json");
    // Повреждённый указатель не повод ронять прогон: он перезапишется.
    let mut index = fs::read_to_string(&file).ok().and_then(|text| serde_json::from_str::<Value>(&text).ok()).filter(Value::is_object).unwrap_or_else(|| json!({}));
    index[key] = json!({ "path": project_root.to_string_lossy(), "last_run": clock::iso(clock::now_ms()) });
    atomic_write(&file, &document(&index)?)
}
