//! Очередь задач Burnex: файл `backlog.md` и его архив. Разбор и правка текста,
//! отбор свободных пунктов, lock очереди, команда `burnex backlog` и модели
//! экранов очереди. Поведение то же, что у движка Node
//! (`src/parts/pipeline/domain/backlog`, `src/parts/pipeline/commands/backlog.ts`,
//! `src/parts/ui/backlog.ts` и соседи): оба движка правят одни и те же файлы.

pub mod board;
pub mod command;
pub mod edit;
pub mod file;
pub mod lock;
pub mod parse;
pub mod runs;
pub mod select;
pub mod text;
pub mod ui;

use std::path::{Path, PathBuf};

pub use text::{Fail, Kind};

/// Команда `burnex backlog`: `args` — доводы после слова `backlog`.
/// `Some(код)` — исполнена (stdout и stderr напечатаны), `None` — вызов целиком ведёт Node.
pub fn run(args: &[String], cwd: &Path, burnex_home: &Path) -> anyhow::Result<Option<i32>> {
    let env = |suffix: &str| ["BURNEX_", "STEPCAST_"].iter().find_map(|prefix| std::env::var(format!("{prefix}{suffix}")).ok().filter(|value| !value.is_empty()));
    let mut io = command::Io {
        out: &mut std::io::stdout().lock(),
        err: &mut std::io::stderr().lock(),
        job_dir: env("JOB_DIR"),
        user_home: std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default(),
    };
    Ok(command::run_with(args, cwd, burnex_home, &mut io))
}
