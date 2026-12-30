//! Отпечатки рабочего дерева. Якорем для отката они не служат: настоящие якоря — этап Р5.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use sha2::{Digest, Sha256};

pub(crate) fn short_hash(parts: &[&str]) -> String {
    let mut hasher = Sha256::new();
    for part in parts {
        hasher.update(part.as_bytes());
        hasher.update([0]);
    }
    hasher.finalize().iter().map(|byte| format!("{byte:02x}")).collect()
}

pub(crate) fn is_git(root: &Path) -> bool {
    Command::new("git").arg("-C").arg(root).args(["rev-parse", "--is-inside-work-tree"]).stderr(Stdio::null()).output().is_ok_and(|output| output.status.success())
}

/// Отпечаток содержимого дерева.
pub(crate) fn tree_fingerprint(root: &Path) -> String {
    let git = |args: &[&str]| Command::new("git").arg("-C").arg(root).args(args).stderr(Stdio::null()).output().ok().filter(|output| output.status.success()).map(|output| String::from_utf8_lossy(&output.stdout).into_owned());
    if let Some(status) = git(&["status", "--porcelain=v1", "-z", "--untracked-files=all"]) {
        let head = git(&["rev-parse", "HEAD"]).unwrap_or_default();
        let diff = git(&["diff", "HEAD"]).unwrap_or_default();
        return short_hash(&[&head, &status, &diff])[..40].to_string();
    }
    fn walk(dir: &Path, root: &Path, hasher: &mut Sha256) {
        let mut entries: Vec<PathBuf> = fs::read_dir(dir).into_iter().flatten().flatten().map(|entry| entry.path()).collect();
        entries.sort();
        for path in entries {
            let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
            if matches!(name.as_str(), ".git" | "node_modules") {
                continue;
            }
            if path.is_dir() && !path.is_symlink() {
                walk(&path, root, hasher);
            } else {
                hasher.update(path.strip_prefix(root).unwrap_or(&path).to_string_lossy().as_bytes());
                hasher.update([0]);
                hasher.update(fs::read(&path).unwrap_or_default());
                hasher.update([0]);
            }
        }
    }
    let mut hasher = Sha256::new();
    walk(root, root, &mut hasher);
    hasher.finalize().iter().map(|byte| format!("{byte:02x}")).collect::<String>()[..40].to_string()
}
