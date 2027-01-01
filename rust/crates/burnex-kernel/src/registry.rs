//! Реестр пакетов: какие пакеты есть, какие работают и что от чего зависит.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result, anyhow, bail, ensure};
use burnex_manifest::{Limits, PackageManifest, Permissions};
use semver::Version;
use sha2::{Digest, Sha256};

use crate::access::{AccessLog, Verdict};
use crate::clock::now_iso;
use crate::install::{InstallMark, read_mark};
use crate::net::Net;
use crate::paths::{Paths, hex};
use crate::state::{self, Consent, State};
use crate::KERNEL_CONTRACT;

/// Встроенный пакет: обычный код на Rust вне песочницы. Отключается как любой пакет.
pub trait Builtin: Send + Sync {
    fn manifest(&self) -> PackageManifest;
    /// Исполнить команду из манифеста. Возвращает код завершения процесса.
    fn run(&self, kernel: &Arc<Kernel>, command: &str, args: &[String]) -> Result<i32>;
}

/// Первые слова команд самого ядра: они работают при любом составе пакетов.
pub const KERNEL_COMMANDS: &[&str] = &["alias", "connection", "help", "package", "package-agent", "package-check", "package-secret", "package-step"];

/// Вид части пакета с кодом.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PartKind {
    Command,
    Step,
    Endpoint,
    /// Проверка для `expect`.
    Check,
    /// Бэкенд агента.
    Agent,
    /// Источник секретов.
    Secret,
    /// Событие другого пакета, на которое этот подписан.
    Event,
}

impl PartKind {
    pub fn label(self) -> &'static str {
        match self {
            PartKind::Command => "command",
            PartKind::Step => "step",
            PartKind::Endpoint => "endpoint",
            PartKind::Check => "check",
            PartKind::Agent => "agent",
            PartKind::Secret => "secret",
            PartKind::Event => "event",
        }
    }

    fn declared(self, manifest: &PackageManifest) -> Vec<&str> {
        let parts = match self {
            PartKind::Command => &manifest.commands,
            PartKind::Step => &manifest.parts.steps,
            PartKind::Endpoint => &manifest.parts.endpoints,
            PartKind::Check => &manifest.parts.checks,
            PartKind::Agent => &manifest.parts.agents,
            PartKind::Secret => &manifest.parts.secrets,
            PartKind::Event => return manifest.permissions.events.iter().map(String::as_str).collect(),
        };
        parts.keys().map(String::as_str).collect()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    Builtin,
    Home,
    /// Папка, добавленная командой `package add`.
    Added,
    Project,
}

impl Scope {
    pub fn label(self) -> &'static str {
        match self {
            Scope::Builtin => "встроенный",
            Scope::Home => "домашний",
            Scope::Added => "добавленный",
            Scope::Project => "проект",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Package {
    pub scope: Scope,
    pub dir: Option<PathBuf>,
    pub manifest: PackageManifest,
    /// Отметка установки: есть только у пакета из внешнего источника.
    pub(crate) mark: Option<InstallMark>,
    /// Когда пользователь дал действующее согласие. Другое время — другое согласие:
    /// код, загруженный под прежним, под новым не исполняется.
    pub consent: Option<String>,
    /// Ключ в файле состояния: у пакета проекта он включает ключ проекта.
    key: String,
}

impl Package {
    /// Пакет, который ещё не встал на место: согласия у него нет.
    pub(crate) fn staged(manifest: PackageManifest, dir: PathBuf, mark: InstallMark) -> Self {
        Self { scope: Scope::Home, key: manifest.name.clone(), dir: Some(dir), manifest, mark: Some(mark), consent: None }
    }

    pub fn name(&self) -> &str {
        &self.manifest.name
    }

    /// Пришёл ли пакет из внешнего источника.
    pub fn is_installed(&self) -> bool {
        self.mark.is_some()
    }

    pub fn version(&self) -> String {
        self.manifest.package_version.to_string()
    }

    /// Ключ пакета на этой машине: у пакета проекта он включает ключ проекта.
    pub fn key(&self) -> &str {
        &self.key
    }

    /// Части, которые пакет из внешнего источника исполняет вне песочницы: шаги, скрипты,
    /// плагины, виджеты, пайплайны. У пакета, который пользователь пишет сам, список пуст:
    /// согласия на собственный код никто не спрашивает.
    pub fn native_parts(&self) -> &[String] {
        self.mark.as_ref().map(|mark| mark.native.as_slice()).unwrap_or_default()
    }

    /// Отпечаток того, на что пакет просит согласия.
    pub fn consent_digest(&self) -> String {
        consent_digest(self)
    }

    /// Пакет не работает, пока пользователь не согласился: на права кода в песочнице
    /// либо на исполнение чужого кода вне её.
    pub fn needs_consent(&self) -> bool {
        self.manifest.has_code() || !self.native_parts().is_empty()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    Active,
    Disabled,
    /// Пакет с кодом включён, но на его нынешние права согласия нет.
    NeedsConsent,
    /// Включён, но работать не может. Причина внутри.
    Blocked(String),
}

#[derive(Debug, Clone)]
pub struct Entry {
    pub package: Package,
    pub status: Status,
}

impl Entry {
    /// Отказ с причиной и командой, которая вернёт пакет.
    pub fn ensure_active(&self) -> Result<()> {
        let name = self.package.name();
        match &self.status {
            Status::Active => Ok(()),
            Status::Disabled => bail!("пакет «{name}» отключён. Включить: burnex package enable {name}"),
            Status::NeedsConsent => bail!("пакет «{name}» ждёт согласия на права. Дать: burnex package enable {name}"),
            Status::Blocked(reason) => bail!("пакет «{name}» не работает: {reason}"),
        }
    }
}

/// Папка пакета, манифест которой не прошёл проверку.
#[derive(Debug, Clone)]
pub struct Broken {
    pub name: String,
    pub dir: PathBuf,
    pub error: String,
}

#[derive(Debug, Clone, Default)]
pub struct Snapshot {
    pub entries: BTreeMap<String, Entry>,
    pub broken: Vec<Broken>,
}

impl Snapshot {
    /// Имя пакета по ключу состояния, для показа человеку.
    pub fn label(&self, key: &str) -> String {
        match key.split_once('/') {
            None => key.to_string(),
            Some((_, name)) if self.entries.get(name).is_some_and(|entry| entry.package.key == key) => name.to_string(),
            Some((project, name)) => format!("{name} (проект {project})"),
        }
    }

    /// Работающие пакеты, которые остановятся вместе с `name`.
    pub fn dependents(&self, name: &str) -> Vec<String> {
        let mut found = BTreeSet::new();
        let mut queue = vec![name.to_string()];
        while let Some(current) = queue.pop() {
            for (other, entry) in &self.entries {
                let depends = entry.package.manifest.dependencies().any(|dep| dep == current);
                if depends && entry.status == Status::Active && found.insert(other.clone()) {
                    queue.push(other.clone());
                }
            }
        }
        found.into_iter().collect()
    }
}

/// На что пакет просит согласия.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ask {
    /// У пакета есть код в песочнице: права и пределы относятся к нему.
    pub code: bool,
    pub permissions: Permissions,
    pub limits: Limits,
    /// Части чужого пакета, которые исполняются вне песочницы.
    pub native: Vec<String>,
    /// Отпечаток этого запроса: с ним согласие приходит обратно.
    pub digest: String,
}

/// Согласие пользователя. Код вне песочницы разрешается отдельно от прав: песочница его не сдерживает.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Grant {
    pub permissions: bool,
    pub native: bool,
    /// Отпечаток запроса, который пользователь видел. Пакет обновился, пока он отвечал, —
    /// согласие на новые права не ложится. `None` — согласие дано не на показанный запрос.
    pub seen: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum EnableOutcome {
    /// Включён. Статус показывает, заработал ли он.
    Enabled(Status),
    /// Нужны права: без согласия пакет с кодом не включается.
    NeedsConsent(Ask),
}

#[derive(Debug, PartialEq, Eq)]
pub enum DisableOutcome {
    /// Отключён. Внутри — пакеты, которые остановились вместе с ним.
    Disabled(Vec<String>),
    /// Не отключён: вместе с ним остановятся эти пакеты, нужно подтверждение.
    Dependents(Vec<String>),
}

pub struct Kernel {
    pub paths: Paths,
    pub access: AccessLog,
    builtins: Vec<Box<dyn Builtin>>,
    pub(crate) net: Net,
}

impl Kernel {
    pub fn new(paths: Paths, builtins: Vec<Box<dyn Builtin>>) -> Self {
        let access = AccessLog::new(paths.access_log());
        let kernel = Self { paths, access, builtins, net: Net::new() };
        kernel.recover_installs();
        kernel
    }

    /// Все пакеты и их состояние на этот момент.
    pub fn snapshot(&self) -> Result<Snapshot> {
        let state = state::read(&self.paths)?;
        Ok(self.snapshot_with(&state))
    }

    pub(crate) fn snapshot_with(&self, state: &State) -> Snapshot {
        compose(&self.paths, self.builtins.iter().map(|builtin| builtin.manifest()), state)
    }

    /// Зарегистрировать локальную папку как пакет. Код не запускается.
    pub fn add(&self, dir: &Path) -> Result<String> {
        let dir = dir.canonicalize().with_context(|| format!("нет папки {}", dir.display()))?;
        let manifest = read_manifest(&dir)?;
        let name = manifest.name.clone();
        if let Some(known) = self.snapshot()?.entries.get(&name) {
            let same = known.package.dir.as_deref() == Some(dir.as_path());
            ensure!(same, "пакет «{name}» уже есть ({})", known.package.scope.label());
        }
        state::update(&self.paths, |state| {
            state.added.insert(name.clone(), dir);
            Ok(())
        })?;
        Ok(name)
    }

    /// Включить пакет. `grant` — согласие пользователя на права, которые пакет просит.
    pub fn enable(&self, name: &str, grant: Grant) -> Result<EnableOutcome> {
        state::update(&self.paths, |state| {
            let snapshot = self.snapshot_with(state);
            let entry = find(&snapshot, name)?;
            let package = &entry.package;
            let consented = package.consent.is_some();
            let native = package.native_parts();
            let agreed = (grant.permissions || !package.manifest.has_code()) && (grant.native || native.is_empty());
            let digest = consent_digest(package);
            let agreed = agreed && grant.seen.as_ref().is_none_or(|seen| *seen == digest);
            if package.needs_consent() && !consented && !agreed {
                return Ok(EnableOutcome::NeedsConsent(Ask { code: package.manifest.has_code(), permissions: package.manifest.permissions.clone(), limits: package.manifest.limits, native: native.to_vec(), digest }));
            }
            let saved = state.packages.entry(package.key.clone()).or_default();
            saved.enabled = Some(true);
            if package.needs_consent() && !consented {
                saved.consent = Some(Consent { digest, granted_at: now_iso() });
            }
            Ok(EnableOutcome::Enabled(self.snapshot_with(state).entries[name].status.clone()))
        })
    }

    /// Отключить пакет. Данные, настройки и согласие остаются.
    pub fn disable(&self, name: &str, confirmed: bool) -> Result<DisableOutcome> {
        state::update(&self.paths, |state| {
            let snapshot = self.snapshot_with(state);
            let entry = find(&snapshot, name)?;
            let dependents = snapshot.dependents(name);
            if !dependents.is_empty() && !confirmed {
                return Ok(DisableOutcome::Dependents(dependents));
            }
            state.packages.entry(entry.package.key.clone()).or_default().enabled = Some(false);
            Ok(DisableOutcome::Disabled(dependents))
        })
    }

    /// Работающий пакет и проверка, что часть объявлена в манифесте. Иначе код не запускается.
    pub fn target(&self, name: &str, kind: PartKind, part: &str) -> Result<Entry> {
        let snapshot = self.snapshot()?;
        let entry = find(&snapshot, name)?.clone();
        let package = &entry.package;
        entry.ensure_active()?;
        let names = kind.declared(&package.manifest);
        if !names.contains(&part) {
            let reason = format!("{} не объявлена в манифесте", kind.label());
            self.access.record(name, &package.version(), &[], kind.label(), part, Verdict::Denied, &reason);
            bail!("у пакета «{name}» нет части «{part}» ({}). Объявлены: {}", kind.label(), names.join(", "));
        }
        Ok(entry)
    }

    /// Исполнить команду встроенного пакета.
    pub fn run_builtin(self: &Arc<Self>, name: &str, command: &str, args: &[String]) -> Result<i32> {
        let builtin = self.builtins.iter().find(|builtin| builtin.manifest().name == name).ok_or_else(|| anyhow!("нет встроенного пакета «{name}»"))?;
        builtin.run(self, command, args)
    }

    /// Отказ, если встроенный пакет отключён. Ядро, собранное без него, ничего не требует.
    pub fn require_builtin(&self, name: &str) -> Result<()> {
        // Демон спрашивает об этом на каждый запрос. Папок с диска ответ не требует: встроенный пакет
        // никто не перекрывает, и зависит он только от встроенных.
        let packages = builtin_packages(self.builtins.iter().map(|builtin| builtin.manifest()));
        let Some(package) = packages.get(name).cloned() else { return Ok(()) };
        let status = statuses(&packages, &state::read(&self.paths)?)[name].clone();
        Entry { package, status }.ensure_active()
    }

    /// Сокращения пользователя: слово и имя пакета.
    pub fn aliases(&self) -> Result<BTreeMap<String, String>> {
        Ok(state::read(&self.paths)?.aliases)
    }

    /// Задать сокращение. Слова ядра и короткие команды поставки занять нельзя; пакет сам себе
    /// сокращения не добавляет.
    pub fn set_alias(&self, word: &str, package: &str) -> Result<()> {
        let plain = word.starts_with(|first: char| first.is_ascii_lowercase()) && word.chars().all(|letter| letter.is_ascii_lowercase() || letter.is_ascii_digit() || letter == '-');
        ensure!(plain, "сокращение «{word}»: строчные латинские буквы, цифры и дефис, первой — буква");
        ensure!(!KERNEL_COMMANDS.contains(&word) && self.short_command_owner(word)?.is_none(), "слово «{word}» занято командой burnex");
        find(&self.snapshot()?, package)?;
        state::update(&self.paths, |state| {
            state.aliases.insert(word.to_string(), package.to_string());
            Ok(())
        })
    }

    pub fn remove_alias(&self, word: &str) -> Result<()> {
        state::update(&self.paths, |state| {
            ensure!(state.aliases.remove(word).is_some(), "нет сокращения «{word}». Список: burnex alias list");
            Ok(())
        })
    }

    /// Встроенный пакет, которому принадлежит короткая команда вроде `burnex run`.
    pub fn short_command_owner(&self, command: &str) -> Result<Option<String>> {
        let snapshot = self.snapshot()?;
        Ok(snapshot
            .entries
            .values()
            .find(|entry| entry.package.scope == Scope::Builtin && entry.package.manifest.commands.contains_key(command))
            .map(|entry| entry.package.name().to_string()))
    }
}

/// Состав пакетов без ядра: тем, кому нужен только перечень, — движку и экранам.
/// Правило одно на всех: что показывает `burnex package list`, то и работает.
pub fn composition(paths: &Paths, builtins: impl IntoIterator<Item = PackageManifest>) -> Result<Snapshot> {
    Ok(compose(paths, builtins, &state::read(paths)?))
}

fn builtin_packages(manifests: impl IntoIterator<Item = PackageManifest>) -> BTreeMap<String, Package> {
    manifests.into_iter().map(|manifest| (manifest.name.clone(), Package { scope: Scope::Builtin, dir: None, key: manifest.name.clone(), manifest, mark: None, consent: None })).collect()
}

fn compose(paths: &Paths, builtins: impl IntoIterator<Item = PackageManifest>, state: &State) -> Snapshot {
    let mut packages = builtin_packages(builtins);
    let mut broken = Vec::new();

    // Порядок слоёв: домашние, добавленные, проект. Поздний слой перекрывает ранний, встроенный не перекрывает никто.
    let mut folders: Vec<(Scope, PathBuf)> = subfolders(&paths.home_packages()).into_iter().map(|dir| (Scope::Home, dir)).collect();
    folders.extend(state.added.values().map(|dir| (Scope::Added, dir.clone())));
    if let Some(root) = paths.project_packages() {
        folders.extend(subfolders(&root).into_iter().map(|dir| (Scope::Project, dir)));
    }
    for (scope, dir) in folders {
        let name = dir.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
        let read = read_manifest(&dir).and_then(|manifest| {
            let builtin = packages.get(&name).is_some_and(|known| known.scope == Scope::Builtin);
            ensure!(!builtin, "имя занято встроенным пакетом");
            Ok(manifest)
        });
        match read {
            Ok(manifest) => {
                let key = match (scope, paths.project_key()) {
                    (Scope::Project, Some(project)) => format!("{project}/{name}"),
                    _ => name.clone(),
                };
                let mut package = Package { scope, mark: read_mark(&dir), dir: Some(dir), manifest, key, consent: None };
                let digest = consent_digest(&package);
                package.consent = state.packages.get(&package.key).and_then(|saved| saved.consent.as_ref()).filter(|consent| consent.digest == digest).map(|consent| consent.granted_at.clone());
                packages.insert(name, package);
            }
            Err(error) => broken.push(Broken { name, dir, error: format!("{error:#}") }),
        }
    }

    let statuses = statuses(&packages, state);
    let entries = packages
        .into_iter()
        .map(|(name, package)| {
            let status = statuses[&name].clone();
            (name, Entry { package, status })
        })
        .collect();
    Snapshot { entries, broken }
}

pub(crate) fn find<'a>(snapshot: &'a Snapshot, name: &str) -> Result<&'a Entry> {
    if let Some(entry) = snapshot.entries.get(name) {
        return Ok(entry);
    }
    if let Some(broken) = snapshot.broken.iter().find(|broken| broken.name == name) {
        bail!("пакет «{name}» не читается: {}", broken.error);
    }
    bail!("нет пакета «{name}». Список: burnex package list")
}

fn subfolders(root: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(root) else { return Vec::new() };
    let mut dirs: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).filter(|path| path.join("package.yml").is_file()).collect();
    // Скрытые папки — место сборки установки, а не пакеты.
    dirs.retain(|dir| !dir.file_name().is_some_and(|name| name.to_string_lossy().starts_with('.')));
    dirs.sort();
    dirs
}

fn read_manifest(dir: &Path) -> Result<PackageManifest> {
    let file = dir.join("package.yml");
    let text = fs::read_to_string(&file).with_context(|| format!("не прочитан {}", file.display()))?;
    let name = dir.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
    PackageManifest::parse(&text, &name)
}

/// Отпечаток того, на что пользователь соглашается: права пакета в его области.
/// Код в отпечаток не входит: что бы ни делал код, песочница не даст ему больше этих прав.
fn consent_digest(package: &Package) -> String {
    // Порядок ключей закреплён: тот же отпечаток считает движок на Node (`src/parts/packages/composition.ts`).
    let limits = &package.manifest.limits;
    let Permissions { connections, packages, events, files, programs, secrets } = &package.manifest.permissions;
    let mut permissions = serde_json::json!({ "connections": connections, "packages": packages });
    // Права, появившиеся позже, входят, только если пакет их просит: прежние согласия остаются в силе.
    for (name, asked) in [("events", serde_json::json!(events)), ("files", serde_json::json!(files)), ("programs", serde_json::json!(programs)), ("secrets", serde_json::json!(secrets))] {
        if asked.as_array().is_some_and(|asked| !asked.is_empty()) {
            permissions[name] = asked;
        }
    }
    let mut request = serde_json::json!({
        "package": package.key,
        "permissions": permissions,
        "limits": { "call_ms": limits.call_ms, "memory_mb": limits.memory_mb },
        "native": package.mark.as_ref().filter(|mark| !mark.native.is_empty()).map(|mark| &mark.digest),
    });
    // Согласие дано пакету из этого источника: одноимённому из другого оно не достаётся.
    if let Some(source) = package.mark.as_ref().and_then(|mark| mark.source.as_ref()) {
        request["source"] = serde_json::json!(source);
    }
    hex(&Sha256::digest(request.to_string().as_bytes()))
}

fn statuses(packages: &BTreeMap<String, Package>, state: &State) -> BTreeMap<String, Status> {
    let kernel = Version::parse(KERNEL_CONTRACT).expect("версия контракта ядра");
    let mut statuses: BTreeMap<String, Status> = packages
        .iter()
        .map(|(name, package)| {
            let saved = state.packages.get(&package.key);
            let enabled = saved.and_then(|saved| saved.enabled).unwrap_or(!package.needs_consent());
            let status = if !enabled {
                Status::Disabled
            } else if package.needs_consent() && package.consent.is_none() {
                Status::NeedsConsent
            } else if let Some(range) = package.manifest.kernel.as_ref().filter(|range| !range.matches(&kernel)) {
                Status::Blocked(format!("нужен контракт ядра {range}, у ядра {KERNEL_CONTRACT}"))
            } else if let Some(cycle) = cycle_through(packages, name) {
                Status::Blocked(format!("цикл зависимостей: {}", cycle.join(" → ")))
            } else {
                Status::Active
            };
            (name.clone(), status)
        })
        .collect();

    // Пакет работает, только если работают все, от кого он зависит. Повторяем, пока есть изменения.
    loop {
        let mut changed = false;
        for (name, package) in packages {
            if statuses[name] != Status::Active {
                continue;
            }
            let problem = package.manifest.dependencies().find_map(|dep| {
                let Some(other) = packages.get(dep) else { return Some(format!("нет пакета «{dep}»")) };
                if let Some(range) = package.manifest.requires.packages.get(dep).filter(|range| !range.matches(&other.manifest.package_version)) {
                    return Some(format!("нужен пакет «{dep}» версии {range}, установлена {}", other.manifest.package_version));
                }
                match &statuses[dep] {
                    Status::Active => None,
                    Status::Disabled => Some(format!("пакет «{dep}» отключён")),
                    _ => Some(format!("пакет «{dep}» не работает")),
                }
            });
            if let Some(problem) = problem {
                statuses.insert(name.clone(), Status::Blocked(problem));
                changed = true;
            }
        }
        if !changed {
            return statuses;
        }
    }
}

/// Цикл зависимостей, проходящий через `start`, если он есть.
fn cycle_through(packages: &BTreeMap<String, Package>, start: &str) -> Option<Vec<String>> {
    fn walk<'a>(packages: &'a BTreeMap<String, Package>, start: &str, current: &'a str, path: &mut Vec<&'a str>, seen: &mut BTreeSet<&'a str>) -> bool {
        let Some(package) = packages.get(current) else { return false };
        for dep in package.manifest.dependencies() {
            if dep == start {
                return true;
            }
            if seen.insert(dep) {
                path.push(dep);
                if walk(packages, start, dep, path, seen) {
                    return true;
                }
                path.pop();
            }
        }
        false
    }
    let mut path = vec![start];
    let found = walk(packages, start, start, &mut path, &mut BTreeSet::new());
    found.then(|| path.into_iter().chain([start]).map(str::to_string).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    struct Shell;

    impl Builtin for Shell {
        fn manifest(&self) -> PackageManifest {
            serde_json::from_value(serde_json::json!({
                "version": 2, "kind": "package", "name": "shell", "description": "Встроенный",
                "package_version": "1.0.0", "commands": { "hi": "Привет" }
            }))
            .unwrap()
        }
        fn run(&self, _: &Arc<Kernel>, command: &str, _: &[String]) -> Result<i32> {
            Ok(if command == "hi" { 7 } else { 1 })
        }
    }

    fn write(root: &Path, name: &str, body: &str) {
        let dir = root.join(name);
        fs::create_dir_all(&dir).unwrap();
        let head = format!("kind: package\nname: {name}\ndescription: Тест\npackage_version: 1.2.0\n");
        fs::write(dir.join("package.yml"), head + body).unwrap();
    }

    fn kernel(home: &Path, project: Option<&Path>) -> Kernel {
        Kernel::new(Paths::new(home, project.map(Path::to_path_buf)), vec![Box::new(Shell)])
    }

    fn status(kernel: &Kernel, name: &str) -> Status {
        kernel.snapshot().unwrap().entries[name].status.clone()
    }

    const CODE: &str = "version: 2\nwasm: p.wasm\ncommands: { go: Пуск }\n";

    #[test]
    fn package_without_code_and_builtin_work_out_of_the_box() {
        let home = tempfile::tempdir().unwrap();
        write(&home.path().join("packages"), "hello", "version: 1\n");
        let kernel = Arc::new(kernel(home.path(), None));
        assert_eq!(status(&kernel, "hello"), Status::Active);
        assert_eq!(status(&kernel, "shell"), Status::Active);
        assert_eq!(kernel.run_builtin("shell", "hi", &[]).unwrap(), 7);

        assert_eq!(kernel.disable("shell", false).unwrap(), DisableOutcome::Disabled(vec![]));
        assert_eq!(status(&kernel, "shell"), Status::Disabled);
        assert!(format!("{:#}", kernel.target("shell", PartKind::Command, "hi").unwrap_err()).contains("отключён"));
        assert_eq!(kernel.enable("shell", Grant::default()).unwrap(), EnableOutcome::Enabled(Status::Active));
    }

    #[test]
    fn package_with_code_needs_consent_and_asks_again_for_new_permissions() {
        let home = tempfile::tempdir().unwrap();
        let packages = home.path().join("packages");
        write(&packages, "gh", &format!("{CODE}permissions: {{ connections: [github] }}\n"));
        let kernel = kernel(home.path(), None);
        assert_eq!(status(&kernel, "gh"), Status::Disabled);
        let EnableOutcome::NeedsConsent(asked) = kernel.enable("gh", Grant::default()).unwrap() else { panic!("ожидался запрос прав") };
        assert_eq!(asked.permissions.connections, ["github"]);
        assert_eq!(status(&kernel, "gh"), Status::Disabled);
        assert_eq!(kernel.enable("gh", Grant { permissions: true, native: false, seen: None }).unwrap(), EnableOutcome::Enabled(Status::Active));

        // Код меняется свободно, новые права требуют нового согласия.
        write(&packages, "gh", &format!("{CODE}permissions: {{ connections: [github, jira] }}\n"));
        assert_eq!(status(&kernel, "gh"), Status::NeedsConsent);
        assert!(format!("{:#}", kernel.target("gh", PartKind::Command, "go").unwrap_err()).contains("ждёт согласия"));
        assert_eq!(kernel.enable("gh", Grant { permissions: true, native: false, seen: None }).unwrap(), EnableOutcome::Enabled(Status::Active));
    }

    #[test]
    fn disabling_shows_dependents_and_stops_them() {
        let home = tempfile::tempdir().unwrap();
        let packages = home.path().join("packages");
        write(&packages, "base", "version: 1\n");
        write(&packages, "mid", "version: 2\nrequires: { packages: { base: ^1 } }\n");
        write(&packages, "top", "version: 2\npermissions: { packages: [mid] }\n");
        write(&packages, "old", "version: 2\nrequires: { packages: { base: ^2 } }\n");
        write(&packages, "lost", "version: 2\nrequires: { packages: { nowhere: '*' } }\n");
        let kernel = kernel(home.path(), None);
        assert_eq!(status(&kernel, "top"), Status::Active);
        assert_eq!(status(&kernel, "old"), Status::Blocked("нужен пакет «base» версии ^2, установлена 1.2.0".into()));
        assert_eq!(status(&kernel, "lost"), Status::Blocked("нет пакета «nowhere»".into()));

        let names = vec!["mid".to_string(), "top".to_string()];
        assert_eq!(kernel.disable("base", false).unwrap(), DisableOutcome::Dependents(names.clone()));
        assert_eq!(status(&kernel, "base"), Status::Active);
        assert_eq!(kernel.disable("base", true).unwrap(), DisableOutcome::Disabled(names));
        assert_eq!(status(&kernel, "mid"), Status::Blocked("пакет «base» отключён".into()));
        assert_eq!(status(&kernel, "top"), Status::Blocked("пакет «mid» не работает".into()));

        // Вернули пакет — зависимые заработали сами.
        kernel.enable("base", Grant::default()).unwrap();
        assert_eq!(status(&kernel, "top"), Status::Active);
    }

    #[test]
    fn cycle_blocks_its_members() {
        let home = tempfile::tempdir().unwrap();
        let packages = home.path().join("packages");
        write(&packages, "a", "version: 2\nrequires: { packages: { b: '*' } }\n");
        write(&packages, "b", "version: 2\npermissions: { packages: [a] }\n");
        write(&packages, "c", "version: 1\n");
        let kernel = kernel(home.path(), None);
        assert_eq!(status(&kernel, "a"), Status::Blocked("цикл зависимостей: a → b → a".into()));
        assert!(matches!(status(&kernel, "b"), Status::Blocked(_)));
        assert_eq!(status(&kernel, "c"), Status::Active);
    }

    #[test]
    fn layers_project_over_home_and_nobody_over_builtin() {
        let home = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        let project_packages = project.path().join(".burnex/packages");
        write(&home.path().join("packages"), "tool", "version: 1\n");
        write(&home.path().join("packages"), "shell", "version: 1\n");
        write(&home.path().join("packages"), "bad", "version: 9\n");
        write(&project_packages, "tool", CODE);

        let outside = kernel(home.path(), None);
        assert_eq!(outside.snapshot().unwrap().entries["tool"].package.scope, Scope::Home);
        let broken = outside.snapshot().unwrap().broken;
        assert_eq!(broken.iter().map(|b| b.name.as_str()).collect::<Vec<_>>(), ["bad", "shell"]);
        assert!(broken[1].error.contains("занято встроенным"));

        // Пакет проекта с кодом не работает, пока пользователь не согласился на этой машине.
        let inside = kernel(home.path(), Some(project.path()));
        assert_eq!(inside.snapshot().unwrap().entries["tool"].package.scope, Scope::Project);
        assert_eq!(status(&inside, "tool"), Status::Disabled);
        inside.enable("tool", Grant { permissions: true, native: false, seen: None }).unwrap();
        assert_eq!(status(&inside, "tool"), Status::Active);
        // Согласие дано пакету этого проекта, домашний пакет с тем же именем его не получает.
        assert_eq!(status(&outside, "tool"), Status::Active);
        let saved = state::read(&outside.paths).unwrap();
        assert!(saved.packages.keys().any(|key| key.ends_with("/tool")) && !saved.packages.contains_key("tool"));
    }

    #[test]
    fn add_registers_a_folder_and_undeclared_command_goes_to_the_journal() {
        let home = tempfile::tempdir().unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        write(elsewhere.path(), "extra", "version: 1\n");
        let kernel = kernel(home.path(), None);
        assert_eq!(kernel.add(&elsewhere.path().join("extra")).unwrap(), "extra");
        assert_eq!(kernel.add(&elsewhere.path().join("extra")).unwrap(), "extra");
        assert_eq!(kernel.snapshot().unwrap().entries["extra"].package.scope, Scope::Added);
        assert!(kernel.add(elsewhere.path()).is_err());

        assert!(format!("{:#}", kernel.target("shell", PartKind::Command, "rm").unwrap_err()).contains("Объявлены: hi"));
        let journal = fs::read_to_string(kernel.paths.access_log()).unwrap();
        let line: serde_json::Value = serde_json::from_str(journal.lines().next().unwrap()).unwrap();
        assert_eq!((line["package"].as_str(), line["target"].as_str(), line["verdict"].as_str()), (Some("shell"), Some("rm"), Some("denied")));
    }

    /// Пределы — часть согласия, а подключение и данные принадлежат пакету своей области.
    #[test]
    fn consent_covers_limits_and_grants_belong_to_one_scope() {
        let home = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        let code = format!("{CODE}permissions: {{ connections: [github] }}\n");
        write(&home.path().join("packages"), "gh", &code);
        write(&project.path().join(".burnex/packages"), "gh", &code);
        let (outside, inside) = (kernel(home.path(), None), kernel(home.path(), Some(project.path())));
        outside.enable("gh", Grant { permissions: true, native: false, seen: None }).unwrap();
        write(&home.path().join("packages"), "gh", &format!("{code}limits: {{ call_ms: 600000, memory_mb: 4096 }}\n"));
        assert_eq!(status(&outside, "gh"), Status::NeedsConsent);

        fs::create_dir_all(home.path().join("kernel")).unwrap();
        fs::write(outside.paths.connections_file(), "version: 1\nconnections:\n  github: { approved_hosts: [api.github.com] }\n").unwrap();
        outside.grant("github", "gh", true).unwrap();
        let granted = outside.connections().unwrap().connections["github"].packages.clone();
        let key = |kernel: &Kernel| kernel.snapshot().unwrap().entries["gh"].package.key().to_string();
        assert!(granted.contains(&key(&outside)) && !granted.contains(&key(&inside)), "{granted:?}");
        outside.remove("gh", true).unwrap();
        assert!(outside.connections().unwrap().connections["github"].packages.is_empty(), "удалённый пакет подключение не держит");
    }

    /// Проект в самом домашнем каталоге: пакеты и их состояние одни и те же.
    #[test]
    fn home_is_never_a_project() {
        let user = tempfile::tempdir().unwrap();
        let home = user.path().join(".burnex");
        write(&home.join("packages"), "tool", "version: 1\n");
        kernel(&home, None).disable("tool", false).unwrap();
        assert_eq!(status(&kernel(&home, Some(user.path())), "tool"), Status::Disabled);
    }

    #[test]
    fn concurrent_changes_do_not_lose_each_other() {
        let home = tempfile::tempdir().unwrap();
        let packages = home.path().join("packages");
        let names: Vec<String> = (0..12).map(|index| format!("p{index}")).collect();
        for name in &names {
            write(&packages, name, "version: 1\n");
        }
        let kernel = Arc::new(kernel(home.path(), None));
        let threads: Vec<_> = names
            .iter()
            .cloned()
            .map(|name| {
                let kernel = Arc::clone(&kernel);
                std::thread::spawn(move || kernel.disable(&name, false).unwrap())
            })
            .collect();
        threads.into_iter().for_each(|thread| drop(thread.join().unwrap()));
        assert!(names.iter().all(|name| status(&kernel, name) == Status::Disabled));
    }

    /// Согласие относится к показанному запросу: пакет сменился, пока пользователь читал, — спросить заново.
    #[test]
    fn consent_belongs_to_the_shown_request() {
        let home = tempfile::tempdir().unwrap();
        let packages = home.path().join("packages");
        write(&packages, "gh", "version: 2\nwasm: gh.wasm\npermissions:\n  connections: [github]\ncommands:\n  go: Да\n");
        let kernel = kernel(home.path(), None);
        let EnableOutcome::NeedsConsent(shown) = kernel.enable("gh", Grant::default()).unwrap() else { panic!("ожидался запрос прав") };
        write(&packages, "gh", "version: 2\nwasm: gh.wasm\npermissions:\n  connections: [github]\n  secrets: [key]\ncommands:\n  go: Да\n");
        let agree = |digest: &str| kernel.enable("gh", Grant { permissions: true, native: false, seen: Some(digest.to_string()) }).unwrap();
        let EnableOutcome::NeedsConsent(fresh) = agree(&shown.digest) else { panic!("согласие легло на новые права") };
        assert_eq!(fresh.permissions.secrets, ["key"]);
        assert_eq!(agree(&fresh.digest), EnableOutcome::Enabled(Status::Active));
    }

    /// Встроенный пакет отвечает за себя и без чтения папок с диска.
    #[test]
    fn builtin_state_does_not_depend_on_folders() {
        let home = tempfile::tempdir().unwrap();
        write(&home.path().join("packages"), "shell", "version: 2\n");
        let kernel = kernel(home.path(), None);
        assert!(kernel.require_builtin("shell").is_ok() && kernel.require_builtin("absent").is_ok());
        kernel.disable("shell", true).unwrap();
        assert!(kernel.require_builtin("shell").unwrap_err().to_string().contains("отключён"));
        kernel.enable("shell", Grant::default()).unwrap();
        assert!(kernel.require_builtin("shell").is_ok());
    }
}
