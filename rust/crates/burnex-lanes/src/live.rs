//! Живые файлы пайплайна: отпечатки, перенос в интеграционное дерево и
//! обратно (`run/liveFiles.ts`).

use std::fs;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::Path;

use anyhow::Result;
use burnex_document::model::LiveFile;
use indexmap::IndexMap;
use sha2::{Digest, Sha256};

use crate::util::{fault, text};

/// Отпечатки живых файлов по объявленному пути.
pub type LiveSnapshot = IndexMap<String, String>;

fn fingerprint(path: &Path) -> Result<String> {
    if !path.exists() {
        return Ok("missing".to_string());
    }
    let meta = fs::symlink_metadata(path)?;
    let mut hash = Sha256::new();
    hash.update(format!("{}\0", meta.permissions().mode() & 0o7777));
    if meta.file_type().is_symlink() {
        hash.update("link\0");
        hash.update(fs::read_link(path)?.as_os_str().as_encoded_bytes());
    } else if meta.is_dir() {
        hash.update("dir\0");
        let mut names: Vec<String> = fs::read_dir(path)?.flatten().map(|entry| entry.file_name().to_string_lossy().into_owned()).collect();
        // Порядок как у сортировки строк JavaScript: по единицам UTF-16.
        names.sort_by(|left, right| left.encode_utf16().cmp(right.encode_utf16()));
        for name in names {
            hash.update(&name);
            hash.update("\0");
            hash.update(fingerprint(&path.join(&name))?);
            hash.update("\0");
        }
    } else {
        hash.update("file\0");
        hash.update(fs::read(path)?);
    }
    Ok(hash.finalize().iter().map(|byte| format!("{byte:02x}")).collect())
}

fn remove(path: &Path) {
    let _ = match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => fs::remove_dir_all(path),
        Ok(_) => fs::remove_file(path),
        Err(_) => Ok(()),
    };
}

/// Скопировать файл, ссылку или каталог целиком поверх того, что лежит в `to`.
pub fn copy_tree(from: &Path, to: &Path) -> Result<()> {
    let meta = fs::symlink_metadata(from)?;
    if meta.file_type().is_symlink() {
        std::os::unix::fs::symlink(fs::read_link(from)?, to)?;
    } else if meta.is_dir() {
        fs::create_dir_all(to)?;
        for entry in fs::read_dir(from)?.flatten() {
            copy_tree(&entry.path(), &to.join(entry.file_name()))?;
        }
        fs::set_permissions(to, meta.permissions())?;
    } else {
        fs::copy(from, to)?;
        let times = fs::FileTimes::new().set_accessed(meta.accessed()?).set_modified(meta.modified()?);
        fs::File::options().write(true).open(to).and_then(|file| file.set_times(times)).ok();
    }
    Ok(())
}

/// Один ли это путь на диске: каталог на пути к цели бывает ссылкой, которая ведёт в каталог источника.
fn same_place(from: &Path, to: &Path) -> bool {
    let parent = |path: &Path| path.parent().and_then(|dir| fs::canonicalize(dir).ok());
    parent(to).is_some_and(|dir| parent(from) == Some(dir)) && from.file_name() == to.file_name()
}

/// Заменить `to` копией `from`; нет источника — нет и цели.
fn copy_path(from: &Path, to: &Path) -> Result<()> {
    // Замена начинается с удаления цели: у общего пути она стёрла бы сам источник.
    if same_place(from, to) {
        return Ok(());
    }
    remove(to);
    if !from.exists() {
        return Ok(());
    }
    if let Some(parent) = to.parent() {
        fs::DirBuilder::new().recursive(true).mode(0o700).create(parent)?;
    }
    copy_tree(from, to)
}

pub fn snapshot_live_files(root: &Path, live_files: &[LiveFile]) -> Result<LiveSnapshot> {
    live_files.iter().map(|live| Ok((live.path.clone(), fingerprint(&root.join(&live.path))?))).collect()
}

/// Положить объявленные живые пути поверх дерева, выложенного из коммита.
pub fn sync_live_files(source_root: &Path, workspace_root: &Path, live_files: &[LiveFile]) -> Result<LiveSnapshot> {
    let snapshot = snapshot_live_files(source_root, live_files)?;
    if source_root != workspace_root {
        for live in live_files {
            copy_path(&source_root.join(&live.path), &workspace_root.join(&live.path))?;
        }
    }
    Ok(snapshot)
}

pub fn assert_live_files_unchanged<'a>(source_root: &Path, live_files: impl IntoIterator<Item = &'a LiveFile>, snapshot: &LiveSnapshot) -> Result<()> {
    for live in live_files {
        let path = source_root.join(&live.path);
        if Some(&fingerprint(&path)?) != snapshot.get(&live.path) {
            return Err(fault(format!("Живой файл изменился параллельно: {}", live.path)).file(Some(&text(&path))).hint("Повторите операцию с актуальным содержимым; чужая правка не была перезаписана").into());
        }
    }
    Ok(())
}

/// Вернуть изменённые в дереве живые файлы в checkout; нетронутые не пишутся.
pub fn writeback_live_files(source_root: &Path, workspace_root: &Path, live_files: &[&LiveFile], snapshot: &LiveSnapshot) -> Result<()> {
    if source_root == workspace_root {
        return Ok(());
    }
    let mut changed: Vec<&LiveFile> = Vec::new();
    for live in live_files {
        if Some(&fingerprint(&workspace_root.join(&live.path))?) != snapshot.get(&live.path) {
            changed.push(live);
        }
    }
    assert_live_files_unchanged(source_root, changed.iter().copied(), snapshot)?;
    for live in changed {
        copy_path(&workspace_root.join(&live.path), &source_root.join(&live.path))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_path_behind_a_link_is_not_erased() {
        let work = tempfile::tempdir().unwrap();
        let (source, tree, shared) = (work.path().join("source"), work.path().join("tree"), work.path().join("shared"));
        for dir in [&source, &tree, &shared] {
            fs::create_dir(dir).unwrap();
        }
        // Ссылка на каталог лежит в git, поэтому она есть и в проекте, и в рабочем дереве.
        for root in [&source, &tree] {
            std::os::unix::fs::symlink(&shared, root.join("notes")).unwrap();
        }
        fs::write(shared.join("plan.md"), "план").unwrap();
        fs::write(source.join("own.md"), "своё").unwrap();
        let live = ["notes/plan.md", "own.md"].map(|path| LiveFile { path: path.to_string(), writeback: "always".to_string(), commit_on_success: false });
        let snapshot = sync_live_files(&source, &tree, &live).unwrap();
        assert_eq!(fs::read_to_string(shared.join("plan.md")).unwrap(), "план");
        assert_eq!(fs::read_to_string(tree.join("own.md")).unwrap(), "своё");
        fs::write(tree.join("own.md"), "новое").unwrap();
        writeback_live_files(&source, &tree, &live.iter().collect::<Vec<_>>(), &snapshot).unwrap();
        assert_eq!(fs::read_to_string(shared.join("plan.md")).unwrap(), "план");
        assert_eq!(fs::read_to_string(source.join("own.md")).unwrap(), "новое");
    }
}
