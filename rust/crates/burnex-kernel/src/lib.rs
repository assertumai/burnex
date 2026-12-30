//! Ядро Burnex: реестр пакетов, их состояние и журнал обращений.
//!
//! Ядро не знает ни одной доменной сущности и не зависит от Wasmtime: тесты
//! реестра и прав не ждут сборки песочницы.

mod access;
mod clock;
mod paths;
mod registry;
mod state;

pub use access::{AccessLog, Verdict};
pub use paths::Paths;
pub use registry::{Broken, Builtin, DisableOutcome, EnableOutcome, Entry, Kernel, Package, Scope, Snapshot, Status};

/// Версия контракта ядра, с которой сверяется поле `kernel` манифеста.
pub const KERNEL_CONTRACT: &str = "0.1.0";
