//! Встроенные пакеты поставки. Перечень один: по нему ядро собирает реестр, а движок и
//! экраны — состав, от которого зависят чужие пакеты.

use crate::PackageManifest;

/// Пакет «холст»: доски и их экран.
pub const CANVAS: &str = "canvas";
/// Пакет «командная строка»: короткие команды и команды пакетов.
pub const CLI: &str = "cli";
/// Пакет «интерфейс»: сервер и экраны.
pub const INTERFACE: &str = "interface";
/// Пакет «маркетплейс»: установка из внешних источников.
pub const MARKETPLACE: &str = "marketplace";
/// Пакет «пайплайны»: движок и прогоны.
pub const PIPELINES: &str = "pipelines";

/// Манифесты встроенных пакетов.
pub fn shipped() -> Vec<PackageManifest> {
    serde_json::from_str(include_str!("../shipped.json")).expect("перечень встроенных пакетов")
}

/// Манифест встроенного пакета по имени.
pub fn shipped_package(name: &str) -> PackageManifest {
    shipped().into_iter().find(|manifest| manifest.name == name).expect("встроенный пакет есть в перечне")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shipped_packages_are_valid() {
        let packages = shipped();
        assert_eq!(packages.iter().map(|package| package.name.as_str()).collect::<Vec<_>>(), [CANVAS, CLI, INTERFACE, MARKETPLACE, PIPELINES]);
        for package in &packages {
            package.validate().unwrap();
            assert_eq!(package.package_version.to_string(), env!("CARGO_PKG_VERSION"), "{}", package.name);
        }
    }
}
