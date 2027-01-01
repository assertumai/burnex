//! Файлы ядра правят и командная строка, и демон: правка идёт под блокировкой
//! файла-замка, запись — во временный файл с переименованием.

use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::Path;

use anyhow::{Context, Result};

pub fn with_lock<T>(dir: &Path, name: &str, work: impl FnOnce() -> Result<T>) -> Result<T> {
    fs::create_dir_all(dir).with_context(|| format!("не создана папка {}", dir.display()))?;
    let lock = File::create(dir.join(format!("{name}.lock"))).with_context(|| format!("не открыт замок {name}"))?;
    lock.lock().with_context(|| format!("не взят замок {name}"))?;
    work()
}

/// Дописать строку в журнал, который не растёт без предела: полный файл уходит в `<имя>.old`,
/// а прежний `.old` пропадает. На диске не больше двух пределов. Сбой записи вызов не роняет.
pub fn append_bounded(file: &Path, line: &str, max_bytes: u64) {
    let Some(dir) = file.parent() else { return };
    let _ = fs::create_dir_all(dir);
    let full = || fs::metadata(file).is_ok_and(|meta| meta.len() + line.len() as u64 > max_bytes);
    if full() {
        let name = file.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let _ = with_lock(dir, &name, || {
            // Пока ждали замок, журнал мог сменить сосед.
            if full() {
                fs::rename(file, file.with_extension("old"))?;
            }
            Ok(())
        });
    }
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(file) {
        let _ = file.write_all(line.as_bytes());
    }
}

/// Начало текста не длиннее `max` байт.
pub fn clipped(text: &str, max: usize) -> &str {
    let mut end = text.len().min(max);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

pub fn write_atomic(file: &Path, text: &str) -> Result<()> {
    let temporary = file.with_extension(format!("{}.tmp", std::process::id()));
    fs::write(&temporary, text).with_context(|| format!("не записан {}", temporary.display()))?;
    fs::rename(&temporary, file).with_context(|| format!("не записан {}", file.display()))
}
