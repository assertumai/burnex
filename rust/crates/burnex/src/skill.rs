//! Команда `skill`: поставить в проект поставляемый skill Burnex.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::Result;
use burnex_base::Fault;
use burnex_base::cli::parse;

/// Файлы каталога со всеми вложенными, путями от него.
fn files(root: &Path, dir: &Path, found: &mut Vec<PathBuf>) -> Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            files(root, &entry.path(), found)?;
        } else if entry.file_type()?.is_file() {
            found.push(entry.path().strip_prefix(root)?.to_path_buf());
        }
    }
    Ok(())
}

pub fn run(node_bin: Option<&Path>, args: &[String], cwd: &Path) -> Result<i32> {
    let args = parse("skill", args)?;
    let dir = match (args.positional(0), args.text("agent")) {
        (Some("install"), Some("codex")) => ".agents",
        (Some("install"), Some("cursor")) => ".cursor",
        (Some("install"), Some("claude")) => ".claude",
        _ => return Err(Fault::new("Использование: burnex skill install --agent <codex|cursor|claude>").into()),
    };
    let source = crate::checks::supply(node_bin)?.0.join("src/builtin/skills/burnex");
    let target = cwd.join(dir).join("skills/burnex");
    let mut supplied = Vec::new();
    files(&source, &source, &mut supplied)?;
    supplied.sort();
    // Сначала сверка, потом запись: отказ не оставляет skill установленным наполовину.
    let mut pending = Vec::new();
    for file in supplied {
        let existing = target.join(&file);
        if !existing.exists() {
            pending.push(file);
        } else if fs::read(&existing)? != fs::read(source.join(&file))? {
            return Err(Fault::new(format!("Файл {} уже существует и отличается от поставляемого skill", existing.display())).into());
        }
    }
    for file in pending {
        let path = target.join(&file);
        fs::create_dir_all(path.parent().unwrap_or(&target))?;
        fs::copy(source.join(&file), path)?;
    }
    println!("Skill Burnex для {}: {}", args.text("agent").unwrap_or_default(), target.display());
    Ok(0)
}
