//! Встроенный пакет «пайплайны» переходного периода: чтение прогонов (`runs.rs`) и
//! проверки `lint`, `config`, `schema` (`checks.rs`) ведёт Rust, остальные команды исполняет нынешний движок на Node. Пакет остаётся отключаемым, как любой другой.

use std::path::PathBuf;
use std::process::Command;

use anyhow::{Context, Result, bail};
use std::sync::Arc;

use burnex_kernel::{Builtin, Kernel};
use burnex_manifest::PackageManifest;

/// Команды нынешнего движка. `package` среди них нет: это слово разбирает ядро.
const COMMANDS: &[&str] = &[
    "apply", "assert-clean", "backlog", "config", "context", "data", "decide", "diff", "down", "gc", "init", "knowledge", "lint", "logs",
    "merge-lanes", "migrate-stepcast", "plugins", "project", "propose", "render", "resume", "run", "schema", "skill", "status", "up",
    "update", "usage", "widgets",
];

pub struct Pipelines {
    /// Путь к `bin.js` движка на Node.
    pub node_bin: Option<PathBuf>,
}

impl Builtin for Pipelines {
    fn manifest(&self) -> PackageManifest {
        let commands: serde_json::Map<String, serde_json::Value> =
            COMMANDS.iter().map(|name| (name.to_string(), format!("Команда движка: burnex {name} --help").into())).collect();
        serde_json::from_value(serde_json::json!({
            "version": 2,
            "kind": "package",
            "name": "pipelines",
            "description": "Пайплайны: запуск, прогоны, очередь. Исполняет движок на Node",
            "package_version": env!("CARGO_PKG_VERSION"),
            "commands": commands,
        }))
        .expect("манифест встроенного пакета")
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
        let Some(bin) = &self.node_bin else {
            bail!("движок на Node не найден: задайте путь к его bin.js в переменной BURNEX_NODE_BIN");
        };
        let status = Command::new("node").arg(bin).arg(command).args(args).status().context("не запущен node")?;
        Ok(status.code().unwrap_or(1))
    }
}
