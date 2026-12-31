//! Манифест пакета `package.yml`.
//!
//! Версия схемы 1 — нынешний пакет из файлов без кода. Версия 2 добавляет код:
//! компонент WASM, права, пределы, команды и части. Схема строгая: лишний ключ
//! отклоняется.

use std::collections::BTreeMap;

use anyhow::{Context, Result, bail, ensure};
use semver::{Version, VersionReq};
use serde::{Deserialize, Serialize};

use crate::is_slug;

/// Имена, занятые поставкой: адрес `burnex:<имя>` и ключ встроенных виджетов.
pub const RESERVED_NAMES: &[&str] = &["burnex", "stepcast", "builtin"];

/// Слова после `burnex package`, которые разбирает ядро. Пакет так назвать нельзя.
pub const KERNEL_WORDS: &[&str] = &["list", "new", "add", "enable", "disable", "remove", "info", "build", "mock"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Package,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PackageManifest {
    /// Версия схемы манифеста, не пакета.
    pub version: u32,
    pub kind: Kind,
    pub name: String,
    pub description: String,
    pub package_version: Version,
    /// Только версия 1: справка, ни на что не влияет.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub needs: Option<Needs>,
    /// Диапазон версий контракта ядра.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kernel: Option<VersionReq>,
    #[serde(default, skip_serializing_if = "Requires::is_empty")]
    pub requires: Requires,
    #[serde(default, skip_serializing_if = "Permissions::is_empty")]
    pub permissions: Permissions,
    #[serde(default, skip_serializing_if = "Limits::is_default")]
    pub limits: Limits,
    /// Путь к собранному компоненту относительно папки пакета.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wasm: Option<String>,
    /// Команды: имя и описание. Справка печатается отсюда, код не запускается.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub commands: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Parts::is_empty")]
    pub parts: Parts,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Needs {
    #[serde(default)]
    pub backends: Vec<String>,
    #[serde(default)]
    pub mcp: Vec<String>,
    #[serde(default)]
    pub secrets: Vec<String>,
    #[serde(default)]
    pub packages: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Requires {
    /// Пакеты с диапазонами версий. Проверяется при включении.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub packages: BTreeMap<String, VersionReq>,
    /// Справка, как `needs` в версии 1.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub backends: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mcp: Vec<String>,
}

impl Requires {
    fn is_empty(&self) -> bool {
        self.packages.is_empty() && self.backends.is_empty() && self.mcp.is_empty()
    }
}

/// Что пакет просит. Разрешает пользователь; действует пересечение.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Permissions {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub connections: Vec<String>,
    /// Пакеты, чьи библиотеки он вызывает.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub packages: Vec<String>,
    /// События других пакетов, о которых ядро сообщает этому: `<пакет>/<событие>`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub events: Vec<String>,
    /// Папки пользователя, которые видит код пакета.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<FileAccess>,
    /// Программы, которые пакет запускает. Они работают вне песочницы, с правами пользователя.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub programs: Vec<String>,
    /// Секреты, значения которых получает код пакета. Токены подключений сюда не входят.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub secrets: Vec<String>,
}

impl Permissions {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// Папка и что в ней можно. Путь — `~/…`, `./…` (от корня проекта) либо абсолютный;
/// тем же путём папку открывает код пакета.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FileAccess {
    pub path: String,
    #[serde(default)]
    pub mode: FileMode,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum FileMode {
    #[default]
    Read,
    Write,
}

impl FileAccess {
    fn is_valid(&self) -> bool {
        let rooted = ["~/", "./", "/"].iter().find_map(|root| self.path.strip_prefix(root));
        rooted.is_some_and(|rest| rest.is_empty() || rest.split('/').all(|part| !matches!(part, "" | "." | "..")))
    }
}

/// Имя программы без пути: ищется в `PATH`.
fn is_program(name: &str) -> bool {
    name.starts_with(|first: char| first.is_ascii_alphanumeric()) && name.chars().all(|sign| sign.is_ascii_alphanumeric() || "._+-".contains(sign))
}

/// Имя части другого пакета: `<пакет>/<часть>`.
pub fn split_address(address: &str) -> Option<(&str, &str)> {
    address.split_once('/').filter(|(package, part)| is_slug(package) && is_slug(part))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Limits {
    #[serde(default = "Limits::default_call_ms")]
    pub call_ms: u64,
    #[serde(default = "Limits::default_memory_mb")]
    pub memory_mb: u64,
}

impl Limits {
    pub const MAX_CALL_MS: u64 = 600_000;
    pub const MAX_MEMORY_MB: u64 = 4096;

    fn default_call_ms() -> u64 {
        30_000
    }
    fn default_memory_mb() -> u64 {
        64
    }
    fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

impl Default for Limits {
    fn default() -> Self {
        Self { call_ms: Self::default_call_ms(), memory_mb: Self::default_memory_mb() }
    }
}

/// Части пакета с кодом, кроме команд: имя и описание.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Parts {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub steps: BTreeMap<String, String>,
    /// Endpoints демона: `GET /api/packages/<пакет>/<имя>`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub endpoints: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub widgets: BTreeMap<String, String>,
    /// Проверки для `expect`: `check: <пакет>/<имя>`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub checks: BTreeMap<String, String>,
    /// Бэкенды агентов: `agent: <пакет>/<имя>`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub agents: BTreeMap<String, String>,
    /// Источники секретов: `provider: <пакет>/<имя>`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub secrets: BTreeMap<String, String>,
    /// События, о которых пакет сообщает другим.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub events: BTreeMap<String, String>,
}

impl Parts {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// Части, у которых есть код. Виджеты — файлы интерфейса.
    fn with_code(&self) -> impl Iterator<Item = &BTreeMap<String, String>> {
        [&self.steps, &self.endpoints, &self.checks, &self.agents, &self.secrets, &self.events].into_iter()
    }
}

impl PackageManifest {
    /// Манифест пакета из папки: имя должно совпасть с именем папки.
    pub fn parse(text: &str, dir_name: &str) -> Result<Self> {
        let manifest = Self::parse_text(text)?;
        ensure!(manifest.name == dir_name, "имя пакета «{}» не совпадает с именем папки «{dir_name}»", manifest.name);
        Ok(manifest)
    }

    /// Манифест по тексту, без сверки с именем папки: источник установки может называться как угодно.
    pub fn parse_text(text: &str) -> Result<Self> {
        let manifest: Self = yaml_serde::from_str(text).context("package.yml не разобран")?;
        manifest.validate()?;
        if manifest.version == 2 {
            let code = !manifest.commands.is_empty() || manifest.parts.with_code().any(|parts| !parts.is_empty());
            ensure!(!code || manifest.wasm.is_some(), "у пакета объявлены команды или части с кодом, но нет поля wasm");
        }
        Ok(manifest)
    }

    /// Проверки, общие для пакета из папки и встроенного.
    pub fn validate(&self) -> Result<()> {
        ensure!(is_slug(&self.name), "имя пакета «{}»: нужны строчные латинские буквы, цифры и дефисы", self.name);
        ensure!(!RESERVED_NAMES.contains(&self.name.as_str()), "имя «{}» занято поставкой", self.name);
        ensure!(!KERNEL_WORDS.contains(&self.name.as_str()), "имя «{}» занято командой ядра", self.name);
        ensure!(!self.description.trim().is_empty(), "пустое описание пакета");
        match self.version {
            1 => {
                let plain = self.kernel.is_none()
                    && self.requires.is_empty()
                    && self.permissions.is_empty()
                    && self.limits.is_default()
                    && self.wasm.is_none()
                    && self.commands.is_empty()
                    && self.parts.is_empty();
                ensure!(plain, "манифест версии 1 описывает пакет без кода: для кода и прав нужна version: 2");
            }
            2 => ensure!(self.needs.is_none(), "в манифесте версии 2 вместо needs пишется requires"),
            other => bail!("версия схемы манифеста {other} не поддерживается: нужна 1 или 2"),
        }
        for name in self.permissions.connections.iter().chain(&self.permissions.packages).chain(self.requires.packages.keys()) {
            ensure!(is_slug(name), "имя «{name}»: нужны строчные латинские буквы, цифры и дефисы");
        }
        for name in self.commands.keys().chain(self.parts.with_code().chain([&self.parts.widgets]).flat_map(BTreeMap::keys)) {
            ensure!(is_slug(name), "имя части «{name}»: нужны строчные латинские буквы, цифры и дефисы");
        }
        ensure!(!self.dependencies().any(|name| name == self.name), "пакет не может зависеть от самого себя");
        let Permissions { connections, packages, events, files, programs, secrets } = &self.permissions;
        ensure!([connections, packages, events, programs, secrets].into_iter().all(|names| unique(names)) && unique(&files.iter().map(|file| file.path.clone()).collect::<Vec<_>>()), "повтор в списке прав");
        for event in events {
            let known = split_address(event).is_some_and(|(package, _)| package != self.name);
            ensure!(known, "permissions.events: «{event}»: нужно имя события другого пакета, <пакет>/<событие>");
        }
        for file in files {
            ensure!(file.is_valid(), "permissions.files: путь «{}» — ~/…, ./… (от корня проекта) или абсолютный, без «..»", file.path);
        }
        for program in programs {
            ensure!(is_program(program), "permissions.programs: «{program}»: нужно имя программы без пути и аргументов");
        }
        for secret in secrets {
            ensure!(is_slug(secret), "permissions.secrets: «{secret}»: нужны строчные латинские буквы, цифры и дефисы");
        }
        ensure!((1..=Limits::MAX_CALL_MS).contains(&self.limits.call_ms), "limits.call_ms: от 1 до {}", Limits::MAX_CALL_MS);
        ensure!((1..=Limits::MAX_MEMORY_MB).contains(&self.limits.memory_mb), "limits.memory_mb: от 1 до {}", Limits::MAX_MEMORY_MB);
        if let Some(wasm) = &self.wasm {
            let inside = !wasm.is_empty() && !wasm.starts_with('/') && !wasm.split(['/', '\\']).any(|part| part == "..");
            ensure!(inside, "поле wasm: путь внутри папки пакета, без «..»");
        }
        Ok(())
    }

    /// У пакета есть код, который исполняется в песочнице.
    pub fn has_code(&self) -> bool {
        self.wasm.is_some()
    }

    /// Пакеты, без которых этот не работает: требуемые и вызываемые.
    pub fn dependencies(&self) -> impl Iterator<Item = &str> {
        let called = self.permissions.packages.iter().filter(|name| !self.requires.packages.contains_key(*name));
        self.requires.packages.keys().chain(called).map(String::as_str)
    }
}

fn unique(items: &[String]) -> bool {
    items.iter().enumerate().all(|(index, item)| !items[..index].contains(item))
}

#[cfg(test)]
mod tests {
    use super::*;

    const V2: &str = "
version: 2
kind: package
name: github
description: Работа с GitHub
package_version: 0.2.0
kernel: ^0.1
requires:
  packages: { base: '>=1.0' }
permissions:
  connections: [github]
  packages: [tools]
limits: { call_ms: 500 }
wasm: target/github.wasm
commands:
  whoami: Показать аккаунт
parts:
  steps: { create-pr: Создать PR }
";

    #[test]
    fn reads_version_2() {
        let manifest = PackageManifest::parse(V2, "github").unwrap();
        assert!(manifest.has_code());
        assert_eq!(manifest.limits, Limits { call_ms: 500, memory_mb: 64 });
        assert_eq!(manifest.dependencies().collect::<Vec<_>>(), ["base", "tools"]);
        let again: PackageManifest = yaml_serde::from_str(&yaml_serde::to_string(&manifest).unwrap()).unwrap();
        assert_eq!(again, manifest);
    }

    #[test]
    fn reads_version_1_as_package_without_code() {
        let text = "version: 1\nkind: package\nname: hello\ndescription: Образец\npackage_version: 0.1.0\nneeds: { packages: [other] }\n";
        let manifest = PackageManifest::parse(text, "hello").unwrap();
        assert!(!manifest.has_code());
        assert_eq!(manifest.dependencies().count(), 0);
    }

    fn error(text: &str, dir: &str) -> String {
        format!("{:#}", PackageManifest::parse(text, dir).unwrap_err())
    }

    #[test]
    fn rejects_bad_manifests() {
        assert!(error(V2, "other").contains("не совпадает с именем папки"));
        assert!(error(&V2.replace("kernel: ^0.1", "color: red"), "github").contains("unknown field"));
        assert!(error(&V2.replace("version: 2", "version: 1"), "github").contains("нужна version: 2"));
        assert!(error(&V2.replace("version: 2", "version: 3"), "github").contains("не поддерживается"));
        assert!(error(&V2.replace("wasm: target/github.wasm", ""), "github").contains("нет поля wasm"));
        assert!(error(&V2.replace("target/github.wasm", "../x.wasm"), "github").contains("без «..»"));
        assert!(error(&V2.replace("[tools]", "[github]"), "github").contains("от самого себя"));
        assert!(error(&V2.replace("0.2.0", "two"), "github").contains("не разобран"));
        assert!(error(&V2.replace("name: github", "name: list"), "list").contains("занято командой ядра"));
        assert!(error(&V2.replace("call_ms: 500", "call_ms: 0"), "github").contains("limits.call_ms"));
    }

    #[test]
    fn rights_name_exactly_what_they_open() {
        let with = |right: &str| V2.replace("  packages: [tools]\n", &format!("  packages: [tools]\n  {right}\n"));
        let manifest = PackageManifest::parse(&with("files: [{ path: ~/notes }, { path: ./docs, mode: write }]"), "github").unwrap();
        assert_eq!(manifest.permissions.files.iter().map(|file| file.mode).collect::<Vec<_>>(), [FileMode::Read, FileMode::Write]);
        for path in ["notes", "~", "~/../other", "/etc/../root", "./a//b", "~/."] {
            assert!(error(&with(&format!("files: [{{ path: '{path}' }}]")), "github").contains("permissions.files"), "{path}");
        }
        for program in ["/bin/sh", "../sh", "sh -c", "-x", ""] {
            assert!(error(&with(&format!("programs: ['{program}']")), "github").contains("permissions.programs"), "{program}");
        }
        for event in ["ready", "github/own", "a/b/c"] {
            assert!(error(&with(&format!("events: [{event}]")), "github").contains("permissions.events"), "{event}");
        }
        assert!(error(&with("secrets: [API_KEY]"), "github").contains("permissions.secrets"));
        assert!(error(&with("programs: [gh, gh]"), "github").contains("повтор"));
        assert!(error(&with("files: [{ path: ~/a, mode: all }]"), "github").contains("не разобран"));
    }
}
