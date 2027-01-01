//! Встроенные пакеты «интерфейс» и «командная строка». Их код — часть этого же исполняемого
//! файла, но отключаются они как любой пакет: команды ядра остаются, остальное отказывает.

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Result, bail};
use burnex_kernel::{Builtin, Kernel};
use burnex_manifest::{CLI, INTERFACE, PIPELINES, PackageManifest, shipped_package};

pub struct Interface {
    /// Путь к `bin.js` движка на Node.
    pub node_bin: Option<PathBuf>,
}

impl Builtin for Interface {
    fn manifest(&self) -> PackageManifest {
        shipped_package(INTERFACE)
    }

    fn run(&self, kernel: &Arc<Kernel>, command: &str, args: &[String]) -> Result<i32> {
        match command {
            "serve" => crate::serve::run(kernel.clone(), &args.iter().map(String::as_str).collect::<Vec<_>>()),
            // Демон на Node показывает прогоны и запускает их: без пайплайнов поднимать его незачем.
            "up" => {
                if let Err(error) = kernel.require_builtin(PIPELINES) {
                    bail!("{error:#}. Интерфейс без пайплайнов: burnex serve");
                }
                crate::pipelines::exec_node(self.node_bin.as_deref(), command, args)
            }
            "widgets" => crate::pipelines::call(kernel, self.node_bin.as_deref(), command, args),
            _ => crate::pipelines::exec_node(self.node_bin.as_deref(), command, args),
        }
    }
}

/// Команд у пакета нет: он решает, принимает ли командная строка что-то кроме команд ядра.
pub struct Cli;

impl Builtin for Cli {
    fn manifest(&self) -> PackageManifest {
        shipped_package(CLI)
    }

    fn run(&self, _: &Arc<Kernel>, command: &str, _: &[String]) -> Result<i32> {
        bail!("у пакета {CLI} нет команды {command}")
    }
}
