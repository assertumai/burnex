//! Схемы документов пакета. Здесь только разбор и проверка: ни файлов, ни сети.

mod connection;
mod integration;
mod package;
mod shipped;

pub use connection::{Auth, Connection, ConnectionsFile, TokenSource, is_host};
pub use integration::Integration;
pub use package::{FileAccess, FileMode, Kind, Limits, Needs, PackageManifest, Parts, Permissions, Requires, KERNEL_WORDS, RESERVED_NAMES, split_address};

pub use shipped::{CANVAS, CLI, INTERFACE, MARKETPLACE, PIPELINES, shipped, shipped_package};

/// Имя пакета, подключения и части: строчные латинские буквы, цифры и дефисы.
pub fn is_slug(name: &str) -> bool {
    !name.is_empty()
        && name.split('-').all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit()))
}
