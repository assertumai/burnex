//! Ядро Burnex: реестр пакетов, их состояние и журнал обращений.
//!
//! Ядро не знает ни одной доменной сущности и не зависит от Wasmtime: тесты
//! реестра и прав не ждут сборки песочницы.

mod access;
mod clock;
mod connections;
mod install;
mod lock;
mod net;
mod paths;
mod registry;
mod state;
mod storage;
mod tokens;

pub use access::{AccessLog, Verdict};
pub use connections::TokenInput;
pub use install::{Installed, RemoveOutcome};
pub use net::{Caller, HttpRequest, HttpResponse, MockTransport, Transport};
pub use paths::{Paths, key_file};
pub use tokens::{SystemStore, TokenStore};
pub use registry::{KERNEL_COMMANDS, Ask, Broken, Builtin, DisableOutcome, EnableOutcome, Entry, Grant, Kernel, Package, PartKind, Scope, Snapshot, Status, composition};

/// Версия контракта ядра, с которой сверяется поле `kernel` манифеста.
pub const KERNEL_CONTRACT: &str = "0.1.0";
