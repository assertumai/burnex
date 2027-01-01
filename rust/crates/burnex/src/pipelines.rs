//! Встроенный пакет «пайплайны»: его команды исполняет Rust, а движку на Node уходит вызов,
//! которому нужен чужой плагин на JS. Пакет остаётся отключаемым, как любой другой.

use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};
use burnex_base::Fault;
use burnex_base::cli::{CONFIG_ERROR, report};
use std::sync::Arc;

use burnex_document::config::resolve::has_foreign_plugins;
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
        call(kernel, self.node_bin.as_deref(), command, args)
    }
}

/// Исполнить команду: отказ печатается словами движка, вызов с чужим плагином уходит ему.
pub(crate) fn call(kernel: &Kernel, node_bin: Option<&Path>, command: &str, args: &[String]) -> Result<i32> {
    match ported(&kernel.paths.home, node_bin, command, args) {
        Ok(Some(code)) => Ok(code),
        Ok(None) => exec_node(node_bin, command, args),
        Err(error) => Ok(match error.downcast::<Fault>() {
            Ok(fault) => report(&fault),
            // Не отказ, а поломка: о ней говорится отдельным словом, чтобы её не приняли за ошибку в настройках.
            Err(error) => {
                eprintln!("внутренняя ошибка: {error:#}");
                CONFIG_ERROR
            }
        }),
    }
}

/// Исполнить команду на Rust. `None` — вызов ведёт движок на Node.
fn ported(home: &Path, node_bin: Option<&Path>, command: &str, args: &[String]) -> Result<Option<i32>> {
    let cwd = std::env::current_dir()?;
    match command {
        "status" | "usage" | "logs" => crate::runs::run(home, node_bin, command, args),
        "lint" | "run" | "resume" | "config" | "context" | "schema" => crate::checks::run(home, node_bin, command, args),
        "decide" | "diff" | "apply" | "gc" | "assert-clean" | "data" | "render" => burnex_runcmd::run(command, args, &cwd, home),
        "backlog" => burnex_backlog::run(args, &cwd, home),
        "knowledge" => burnex_knowledge::run_knowledge(args, &cwd, home),
        "propose" => burnex_knowledge::run_propose(args, &cwd, home),
        "merge-lanes" => burnex_lanes::run(args, &cwd, home),
        "init" | "project" => burnex_project::run(command, args, &cwd, home),
        "skill" => crate::skill::run(node_bin, args, &cwd).map(Some),
        "migrate-stepcast" => crate::migrate::run(args, &cwd).map(Some),
        "widgets" => crate::widgets::run(home, args, &cwd).map(Some),
        "plugins" => crate::plugins::run(home, args, &cwd),
        "update" => crate::update::run(node_bin, args).map(Some),
        _ => Ok(None),
    }
}

/// Подключены ли здесь чужие плагины: они вправе вносить свои команды.
pub(crate) fn has_foreign_commands(kernel: &Kernel) -> bool {
    let Ok(cwd) = std::env::current_dir() else { return false };
    kernel.require_builtin(PIPELINES).is_ok() && crate::checks::resolve_at(&cwd, &kernel.paths.home, Vec::new()).is_ok_and(|resolved| has_foreign_plugins(&resolved, &cwd))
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
