//! Общее двух команд: печать отказа (`src/kernel/cli/output.ts`), окружение вызова.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use burnex_base::Fault;
pub(crate) use burnex_base::cli::CONFIG_ERROR;
use burnex_document::config::resolve::{ResolveOptions, Resolved, has_foreign_plugins, resolve_config};

/// Код возврата проваленной работы: команда стоит гейтом.
pub(crate) const JOB_FAILED: i32 = 1;

/// Вывод команды: строки стандартного вывода и строки ошибок.
#[derive(Debug, Default)]
pub(crate) struct Io {
    pub out: String,
    pub err: String,
}

impl Io {
    pub fn out(&mut self, line: &str) {
        self.out.push_str(line);
        self.out.push('\n');
    }

    pub fn err(&mut self, line: &str) {
        self.err.push_str(line);
        self.err.push('\n');
    }
}

/// Откуда вызвана команда и что ей дано.
pub(crate) struct Place<'a> {
    pub cwd: &'a Path,
    pub burnex_home: &'a Path,
    pub user_home: PathBuf,
    pub env: HashMap<String, String>,
    /// Стандартный ввод целиком; `None` — ввод с терминала.
    pub stdin: &'a dyn Fn() -> Option<String>,
}

impl Place<'_> {
    /// Переменная движка по суффиксу: `BURNEX_X`, затем прежнее `STEPCAST_X`; пустое значение считается отсутствующим.
    pub fn engine_env(&self, suffix: &str) -> Option<&str> {
        ["BURNEX_", "STEPCAST_"].iter().find_map(|prefix| self.env.get(&format!("{prefix}{suffix}")).map(String::as_str).filter(|value| !value.is_empty()))
    }

    /// Конфигурация каталога запуска — то, что прежний движок разрешает до
    /// разбора аргументов. `None` — в проекте участвуют плагины, которых Rust
    /// не исполняет: они вправе менять и конфигурацию, и сами команды.
    pub fn startup(&self) -> Result<Option<Resolved>, Fault> {
        let resolved = self.config(self.cwd)?;
        Ok((!has_foreign_plugins(&resolved, self.cwd)).then_some(resolved))
    }

    pub fn config(&self, cwd: &Path) -> Result<Resolved, Fault> {
        resolve_config(&ResolveOptions { cwd: cwd.to_path_buf(), home: self.user_home.clone(), global_path: Some(self.burnex_home.join("config.yml")), ..ResolveOptions::default() })
    }
}

/// Напечатать отказ в поток ошибок и вернуть код возврата. Отказ, которого
/// движок не предвидел, — дефект: печатается как внутренняя ошибка.
pub(crate) fn report(error: &anyhow::Error, io: &mut Io) -> i32 {
    match error.downcast_ref::<Fault>() {
        Some(fault) => fault.lines().iter().for_each(|line| io.err(line)),
        None => io.err(&format!("внутренняя ошибка: {error}")),
    }
    CONFIG_ERROR
}
