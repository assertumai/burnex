//! Основа, общая для всех частей: отказ с местом и подсказкой и величины
//! (токены, деньги, длительности). Соответствует `src/kernel/errors.ts` и
//! `src/kernel/units.ts`.

mod fault;
mod git_index;
mod print;
pub mod units;

pub use fault::Fault;
pub use git_index::GitIndex;
