//! Встроенный пакет «пайплайны» переходного периода: чтение прогонов (`runs.rs`) и
//! проверки `lint`, `config`, `schema` (`checks.rs`) ведёт Rust, остальные команды исполняет нынешний движок на Node. Пакет остаётся отключаемым, как любой другой.

use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};
use std::sync::Arc;

use burnex_kernel::{Builtin, Kernel};
use burnex_manifest::{PIPELINES, PackageManifest, shipped_package};

pub struct Pipelines {
    /// Путь к `bin.js` движка на Node.
    pub node_bin: Option<PathBuf>,
}

impl Builtin for Pipelines {
    fn manifest(&self) -> PackageManifest {
        shipped_package(PIPELINES)
    }

    fn run(&self, kernel: &Arc<Kernel>, command: &str, args: &[String]) -> Result<i32> {
        // Чтение прогонов ведёт Rust; остальное и то, чего он не умеет, — движок.
        if let Some(call) = crate::runs::parse(command, args) {
            return crate::runs::run(&kernel.paths.home, call);
        }
        if let Some(call) = crate::checks::parse(command, args)
            && let Some(code) = crate::checks::run(&kernel.paths.home, self.node_bin.as_deref(), call)?
        {
            return Ok(code);
        }
        // Команды над готовыми прогонами: крейт сам отдаёт движку вызов, который не умеет закончить.
        if matches!(command, "decide" | "diff" | "apply" | "gc" | "assert-clean" | "data" | "render")
            && let Some(code) = burnex_runcmd::run(command, args, &std::env::current_dir()?, &kernel.paths.home)?
        {
            return Ok(code);
        }
        let cwd = std::env::current_dir()?;
        let ported = match command {
            "backlog" => burnex_backlog::run(args, &cwd, &kernel.paths.home)?,
            "knowledge" => burnex_knowledge::run_knowledge(args, &cwd, &kernel.paths.home)?,
            "propose" => burnex_knowledge::run_propose(args, &cwd, &kernel.paths.home)?,
            "merge-lanes" => burnex_lanes::run(args, &cwd, &kernel.paths.home)?,
            "init" | "project" => burnex_project::run(command, args, &cwd, &kernel.paths.home)?,
            _ => None,
        };
        if let Some(code) = ported {
            return Ok(code);
        }
        exec_node(self.node_bin.as_deref(), command, args)
    }
}

/// Отдать вызов движку на Node.
pub(crate) fn exec_node(bin: Option<&Path>, command: &str, args: &[String]) -> Result<i32> {
    let Some(bin) = bin.filter(|bin| bin.is_file()) else {
        bail!("движок на Node не найден: задайте путь к его bin.js в переменной BURNEX_NODE_BIN");
    };
    // Процесс заменяется, а не порождается: сигналы и pid должны быть у того, кто ведёт вызов.
    // Возврат из `exec` — всегда отказ запуска.
    Err(Command::new("node").arg(bin).arg(command).args(args).exec()).context("не запущен node")
}
