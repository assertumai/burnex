//! Основа, общая для всех частей: отказ с местом и подсказкой и величины
//! (токены, деньги, длительности). Соответствует `src/kernel/errors.ts` и
//! `src/kernel/units.ts`.

pub mod cli;
mod fault;
mod git_index;
mod io;
mod json;
mod print;
pub mod units;

pub use fault::Fault;
pub use git_index::GitIndex;
pub use io::io_message;
pub use json::parse_json;
