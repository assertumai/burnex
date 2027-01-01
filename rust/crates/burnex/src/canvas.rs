//! Встроенный пакет «холст»: доски проекта. Отключён — нет ни команды, ни экрана,
//! ни маршрутов; файлы досок остаются в проекте.

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Result, bail};
use burnex_document::config::resolve::cabinet_dir;
use burnex_kernel::{Builtin, Kernel};
use burnex_manifest::{CANVAS, PackageManifest, shipped_package};

pub struct Canvas;

/// Проект вызова: с кабинетом `.burnex`, иначе корень git, иначе текущая папка.
fn project(kernel: &Kernel) -> Result<PathBuf> {
    if let Some(project) = &kernel.paths.project {
        return Ok(project.clone());
    }
    let cwd = std::env::current_dir()?;
    Ok(cwd.ancestors().find(|dir| dir.join(".git").exists()).unwrap_or(&cwd).to_path_buf())
}

impl Builtin for Canvas {
    fn manifest(&self) -> PackageManifest {
        shipped_package(CANVAS)
    }

    fn run(&self, kernel: &Arc<Kernel>, command: &str, args: &[String]) -> Result<i32> {
        if command != "canvas" {
            bail!("у пакета {CANVAS} нет команды {command}");
        }
        let project = project(kernel)?;
        burnex_canvas::run(args, &project, &cabinet_dir(&project))
    }
}
