//! Основа, общая для всех частей: отказ с местом и подсказкой и величины
//! (токены, деньги, длительности). Соответствует `src/kernel/errors.ts` и
//! `src/kernel/units.ts`.

mod fault;
pub mod units;

pub use fault::Fault;
