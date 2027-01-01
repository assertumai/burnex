//! Плагины дома, у которых есть только браузерная половина: их исполняет страница
//! (`src/parts/ui/plugins.ts`, `daemon/kernel.ts`). Плагин с серверной половиной исполняет движок на Node,
//! и тогда весь состав строк собирает он.

use std::fmt::Write;
use std::fs;
use std::path::{Path, PathBuf};

use burnex_document::config::resolve::{home_root, page_plugin};
use sha2::{Digest, Sha256};

use crate::Roots;
use crate::dashboards::dashboard_fingerprint;
use crate::screens::{home_kernel, is_shipped_row};

/// Плагин страницы.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PagePlugin {
    pub id: String,
    pub dir: PathBuf,
    /// Файл браузерной половины.
    pub browser: PathBuf,
}

impl PagePlugin {
    /// Отпечаток всего каталога: половина вправе состоять из нескольких файлов.
    pub fn version(&self) -> String {
        let mut stats = String::new();
        collect(&self.dir, "", &mut stats);
        Sha256::digest(stats.as_bytes()).iter().map(|byte| format!("{byte:02x}")).collect()
    }
}

fn collect(dir: &Path, prefix: &str, stats: &mut String) {
    let mut entries: Vec<_> = fs::read_dir(dir).into_iter().flatten().flatten().collect();
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let (path, name) = (entry.path(), entry.file_name().to_string_lossy().into_owned());
        let Ok(kind) = entry.file_type() else { continue };
        if name.starts_with('.') || name == "node_modules" {
            continue;
        }
        if kind.is_dir() {
            collect(&path, &format!("{prefix}{name}/"), stats);
        } else if let Some((modified, size)) = dashboard_fingerprint(&path.to_string_lossy()).filter(|_| kind.is_file()) {
            let _ = writeln!(stats, "{prefix}{name}:{modified}:{size}");
        }
    }
}

/// Плагины страницы по каталогу `~/.burnex/plugins`. Каталог, названный именем строки поставки, не действует.
pub fn page_plugins(home: &Path) -> Vec<PagePlugin> {
    let mut plugins: Vec<PagePlugin> = fs::read_dir(home_root(home).join("plugins"))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .filter_map(|entry| {
            let (id, dir) = (entry.file_name().into_string().ok()?, entry.path());
            (!is_shipped_row(&id)).then_some(PagePlugin { browser: page_plugin(&dir)?, id, dir })
        })
        .collect();
    plugins.sort_by(|left, right| left.id.cmp(&right.id));
    plugins
}

/// Действующие плагины страницы; `None` — в доме есть плагин, который исполняет движок, и состав знает он.
pub fn active(roots: &Roots) -> Option<Vec<PagePlugin>> {
    home_kernel(roots).ok()?;
    Some(page_plugins(&roots.home))
}
