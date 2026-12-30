//! Файлы ядра правят и командная строка, и демон: правка идёт под блокировкой
//! файла-замка, запись — во временный файл с переименованием.

use std::fs::{self, File};
use std::path::Path;

use anyhow::{Context, Result};

pub fn with_lock<T>(dir: &Path, name: &str, work: impl FnOnce() -> Result<T>) -> Result<T> {
    fs::create_dir_all(dir).with_context(|| format!("не создана папка {}", dir.display()))?;
    let lock = File::create(dir.join(format!("{name}.lock"))).with_context(|| format!("не открыт замок {name}"))?;
    lock.lock().with_context(|| format!("не взят замок {name}"))?;
    work()
}

pub fn write_atomic(file: &Path, text: &str) -> Result<()> {
    let temporary = file.with_extension(format!("{}.tmp", std::process::id()));
    fs::write(&temporary, text).with_context(|| format!("не записан {}", temporary.display()))?;
    fs::rename(&temporary, file).with_context(|| format!("не записан {}", file.display()))
}
