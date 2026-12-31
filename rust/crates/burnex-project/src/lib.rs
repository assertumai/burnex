//! Команды проекта и настроек (`init`, `project`, `config agents`, `context`)
//! и модели экранов витрины: проекты, пайплайны, настройки агентов, стратегии,
//! секреты. Поведение то же, что у движка на Node.

#[macro_use]
extern crate burnex_base;

mod cli;
pub mod config_agents;
pub mod edit;
pub mod graph;
pub mod init;
pub mod pipeline_agents;
pub mod pipelines;
pub mod project;
pub mod projects;
pub mod secrets;
pub mod settings;
pub mod strategies;

use std::path::{Path, PathBuf};

/// Где лежит то, из чего строятся модели экранов.
#[derive(Debug, Clone)]
pub struct Place {
    /// Дом Burnex: `~/.burnex`.
    pub burnex_home: PathBuf,
    /// Дом пользователя.
    pub user_home: PathBuf,
    /// Корень поставки движка: каталог с `package.json`.
    pub engine_root: PathBuf,
}

/// Отказ запроса экрана: код ответа и текст поля `error`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    pub status: u16,
    pub message: String,
}

impl Refusal {
    /// Отказ по вине запроса: 400.
    pub fn bad(message: impl Into<String>) -> Self {
        Self { status: 400, message: message.into() }
    }

    /// Отказ по вине сервера: 500.
    pub fn internal(error: impl std::fmt::Display) -> Self {
        Self { status: 500, message: error.to_string() }
    }
}

/// Исполнить команду CLI. `None` — вызов этот крейт целиком не умеет, его ведёт движок на Node.
pub fn run(command: &str, args: &[String], cwd: &Path, burnex_home: &Path) -> anyhow::Result<Option<i32>> {
    match command {
        "init" => init::run(args, cwd),
        "project" => project::run(args, cwd, burnex_home),
        _ => Ok(None),
    }
}
