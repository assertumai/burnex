//! Знания и предложения Burnex: источник знания (каталог файлов либо внешняя
//! команда), команды `knowledge` и `propose`, очередь предложений правки
//! кабинета и модель её экрана. Поведение — то же, что у движка на TypeScript
//! (`src/parts/pipeline/domain/knowledge`, `domain/proposals`, `commands`).
//!
//! Исполнителю нужны две вещи: [`create_knowledge_source`] с глаголом
//! [`KnowledgeSource::select`] — подставить знание в контекст шага агента, и
//! [`proposals::propose_entry`] — поставить предложение в очередь.

mod cli;
mod command;
pub mod fs;
pub mod proposals;
mod propose;
mod source;
mod text;
mod time;
pub mod types;
pub mod ui;
mod yaml;
mod zod;

use std::collections::HashMap;
use std::io::{IsTerminal, Read, Write};
use std::path::{Path, PathBuf};

pub use fs::{FsKnowledgeSource, FsSourceOptions, globs_intersect, parse_unit, render_index};
pub use source::create_knowledge_source;
pub use text::estimate_tokens;
pub use types::{CheckResponse, Entry, IndexEntry, KnowledgeSource, Level, Problem, Recorded, Selector, WriteRequest, WriteResponse, has_red_problem};

use cli::{Io, Place};

/// Стандартный ввод целиком; ввод с терминала — `None`.
fn read_stdin() -> Option<String> {
    let mut stdin = std::io::stdin();
    if stdin.is_terminal() {
        return None;
    }
    let mut bytes = Vec::new();
    stdin.read_to_end(&mut bytes).ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

/// Исполнить команду в окружении процесса и напечатать её вывод.
fn in_process(cwd: &Path, burnex_home: &Path, command: impl FnOnce(&Place, &mut Io) -> anyhow::Result<Option<i32>>) -> anyhow::Result<Option<i32>> {
    let place = Place {
        cwd,
        burnex_home,
        user_home: std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default(),
        env: std::env::vars_os().filter_map(|(name, value)| Some((name.into_string().ok()?, value.into_string().ok()?))).collect::<HashMap<_, _>>(),
        stdin: &read_stdin,
    };
    let mut io = Io::default();
    let code = match command(&place, &mut io) {
        Ok(code) => code,
        Err(error) => Some(cli::report(&error, &mut io)),
    };
    std::io::stdout().write_all(io.out.as_bytes())?;
    std::io::stderr().write_all(io.err.as_bytes())?;
    Ok(code)
}

/// `burnex knowledge …`: `args` — доводы после имени команды. `None` — вызов
/// не исполнен: в проекте участвуют плагины, которых Rust не ведёт.
pub fn run_knowledge(args: &[String], cwd: &Path, burnex_home: &Path) -> anyhow::Result<Option<i32>> {
    in_process(cwd, burnex_home, |place, io| command::run(args, place, io))
}

/// `burnex propose …`: `args` — доводы после имени команды. `None` — вызов
/// целиком не исполнен (в проекте участвуют плагины либо манифест прогона этим
/// читателем не разбирается), его ведёт прежний движок; до этого места команда
/// ничего не пишет.
pub fn run_propose(args: &[String], cwd: &Path, burnex_home: &Path) -> anyhow::Result<Option<i32>> {
    in_process(cwd, burnex_home, |place, io| propose::run(args, place, io))
}

/// Команды с заданным окружением и вводом, с выводом в строки — для проверок.
#[doc(hidden)]
pub mod testing {
    use super::*;

    pub struct Outcome {
        pub code: Option<i32>,
        pub stdout: String,
        pub stderr: String,
    }

    pub fn run(command: &str, args: &[String], cwd: &Path, burnex_home: &Path, user_home: &Path, env: &[(&str, &str)], stdin: Option<&str>) -> Outcome {
        let feed = || stdin.map(str::to_string);
        let place = Place { cwd, burnex_home, user_home: user_home.to_path_buf(), env: env.iter().map(|(name, value)| (name.to_string(), value.to_string())).collect(), stdin: &feed };
        let mut io = Io::default();
        let outcome = if command == "propose" { propose::run(args, &place, &mut io) } else { command::run(args, &place, &mut io) };
        let code = match outcome {
            Ok(code) => code,
            Err(error) => Some(cli::report(&error, &mut io)),
        };
        Outcome { code, stdout: io.out, stderr: io.err }
    }
}
