//! Реестр пакетов: какие пакеты есть, какие работают и что от чего зависит.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result, anyhow, bail, ensure};
use burnex_manifest::{PackageManifest, Permissions};
use semver::Version;
use sha2::{Digest, Sha256};

use crate::access::{AccessLog, Verdict};
use crate::clock::now_iso;
use crate::net::{Net, RealTransport, Transport};
use crate::paths::{Paths, hex};
use crate::state::{self, Consent, State};
use crate::KERNEL_CONTRACT;

/// Встроенный пакет: обычный код на Rust вне песочницы. Отключается как любой пакет.
pub trait Builtin: Send + Sync {
    fn manifest(&self) -> PackageManifest;
    /// Исполнить команду из манифеста. Возвращает код завершения процесса.
    fn run(&self, command: &str, args: &[String]) -> Result<i32>;
}

/// Вид части пакета с кодом.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PartKind {
    Command,
    Step,
    Endpoint,
}

impl PartKind {
    pub fn label(self) -> &'static str {
        match self {
            PartKind::Command => "command",
            PartKind::Step => "step",
            PartKind::Endpoint => "endpoint",
        }
    }

    fn declared(self, manifest: &PackageManifest) -> &BTreeMap<String, String> {
        match self {
            PartKind::Command => &manifest.commands,
            PartKind::Step => &manifest.parts.steps,
            PartKind::Endpoint => &manifest.parts.endpoints,
        }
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
    /// Ключ в файле состояния: у пакета проекта он включает ключ проекта.
    key: String,
}

impl Package {
    pub fn name(&self) -> &str {
        &self.manifest.name
    }

    pub fn version(&self) -> String {
        self.manifest.package_version.to_string()
    }

    /// Ключ пакета на этой машине: у пакета проекта он включает ключ проекта.
    pub fn key(&self) -> &str {
        &self.key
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

#[derive(Debug, PartialEq, Eq)]
pub enum EnableOutcome {
    /// Включён. Статус показывает, заработал ли он.
    Enabled(Status),
    /// Нужны права: без согласия пакет с кодом не включается.
    NeedsConsent(Permissions),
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
        Self::with_transport(paths, builtins, Arc::new(RealTransport::new()))
    }

    /// Ядро с другим транспортом: заготовленные ответы вместо сети.
    pub fn with_transport(paths: Paths, builtins: Vec<Box<dyn Builtin>>, transport: Arc<dyn Transport>) -> Self {
        let access = AccessLog::new(paths.access_log());
        Self { paths, access, builtins, net: Net::new(transport) }
    }

    /// Все пакеты и их состояние на этот момент.
    pub fn snapshot(&self) -> Result<Snapshot> {
        let state = state::read(&self.paths)?;
        Ok(self.snapshot_with(&state))
    }

    fn snapshot_with(&self, state: &State) -> Snapshot {
        let mut packages: BTreeMap<String, Package> = BTreeMap::new();
        let mut broken = Vec::new();
        for builtin in &self.builtins {
            let manifest = builtin.manifest();
            packages.insert(manifest.name.clone(), Package { scope: Scope::Builtin, dir: None, key: manifest.name.clone(), manifest });
        }

        // Порядок слоёв: домашние, добавленные, проект. Поздний слой перекрывает ранний, встроенный не перекрывает никто.
        let mut folders: Vec<(Scope, PathBuf)> = subfolders(&self.paths.home_packages()).into_iter().map(|dir| (Scope::Home, dir)).collect();
        folders.extend(state.added.values().map(|dir| (Scope::Added, dir.clone())));
        if let Some(root) = self.paths.project_packages() {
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
                    let key = match (scope, self.paths.project_key()) {
                        (Scope::Project, Some(project)) => format!("{project}/{name}"),
                        _ => name.clone(),
                    };
                    packages.insert(name, Package { scope, dir: Some(dir), manifest, key });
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
    pub fn enable(&self, name: &str, grant: bool) -> Result<EnableOutcome> {
        state::update(&self.paths, |state| {
            let snapshot = self.snapshot_with(state);
            let entry = find(&snapshot, name)?;
            let package = &entry.package;
            let digest = consent_digest(package);
            let consented = state.packages.get(&package.key).and_then(|saved| saved.consent.as_ref()).is_some_and(|consent| consent.digest == digest);
            if package.manifest.has_code() && !consented && !grant {
                return Ok(EnableOutcome::NeedsConsent(package.manifest.permissions.clone()));
            }
            let saved = state.packages.entry(package.key.clone()).or_default();
            saved.enabled = Some(true);
            if package.manifest.has_code() && !consented {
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
        match &entry.status {
            Status::Active => {}
            Status::Disabled => bail!("пакет «{name}» отключён. Включить: burnex package enable {name}"),
            Status::NeedsConsent => bail!("пакет «{name}» ждёт согласия на права. Дать: burnex package enable {name}"),
            Status::Blocked(reason) => bail!("пакет «{name}» не работает: {reason}"),
        }
        let declared = kind.declared(&package.manifest);
        if !declared.contains_key(part) {
            let names: Vec<&str> = declared.keys().map(String::as_str).collect();
            let reason = format!("{} не объявлена в манифесте", kind.label());
            self.access.record(name, &package.version(), &[], kind.label(), part, Verdict::Denied, &reason);
            bail!("у пакета «{name}» нет части «{part}» ({}). Объявлены: {}", kind.label(), names.join(", "));
        }
        Ok(entry)
    }

    /// Исполнить команду встроенного пакета.
    pub fn run_builtin(&self, name: &str, command: &str, args: &[String]) -> Result<i32> {
        let builtin = self.builtins.iter().find(|builtin| builtin.manifest().name == name).ok_or_else(|| anyhow!("нет встроенного пакета «{name}»"))?;
        builtin.run(command, args)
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

fn find<'a>(snapshot: &'a Snapshot, name: &str) -> Result<&'a Entry> {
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
    let request = serde_json::json!({ "package": package.key, "permissions": package.manifest.permissions });
    hex(&Sha256::digest(request.to_string().as_bytes()))
}

fn statuses(packages: &BTreeMap<String, Package>, state: &State) -> BTreeMap<String, Status> {
    let kernel = Version::parse(KERNEL_CONTRACT).expect("версия контракта ядра");
    let mut statuses: BTreeMap<String, Status> = packages
        .iter()
        .map(|(name, package)| {
            let saved = state.packages.get(&package.key);
            let enabled = saved.and_then(|saved| saved.enabled).unwrap_or(!package.manifest.has_code());
            let consented = saved.and_then(|saved| saved.consent.as_ref()).is_some_and(|consent| consent.digest == consent_digest(package));
            let status = if !enabled {
                Status::Disabled
            } else if package.manifest.has_code() && !consented {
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

    struct Shell;

    impl Builtin for Shell {
        fn manifest(&self) -> PackageManifest {
            serde_json::from_value(serde_json::json!({
                "version": 2, "kind": "package", "name": "shell", "description": "Встроенный",
                "package_version": "1.0.0", "commands": { "hi": "Привет" }
            }))
            .unwrap()
        }
        fn run(&self, command: &str, _: &[String]) -> Result<i32> {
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
        let kernel = kernel(home.path(), None);
        assert_eq!(status(&kernel, "hello"), Status::Active);
        assert_eq!(status(&kernel, "shell"), Status::Active);
        assert_eq!(kernel.run_builtin("shell", "hi", &[]).unwrap(), 7);

        assert_eq!(kernel.disable("shell", false).unwrap(), DisableOutcome::Disabled(vec![]));
        assert_eq!(status(&kernel, "shell"), Status::Disabled);
        assert!(format!("{:#}", kernel.target("shell", PartKind::Command, "hi").unwrap_err()).contains("отключён"));
        assert_eq!(kernel.enable("shell", false).unwrap(), EnableOutcome::Enabled(Status::Active));
    }

    #[test]
    fn package_with_code_needs_consent_and_asks_again_for_new_permissions() {
        let home = tempfile::tempdir().unwrap();
        let packages = home.path().join("packages");
        write(&packages, "gh", &format!("{CODE}permissions: {{ connections: [github] }}\n"));
        let kernel = kernel(home.path(), None);
        assert_eq!(status(&kernel, "gh"), Status::Disabled);
        let EnableOutcome::NeedsConsent(asked) = kernel.enable("gh", false).unwrap() else { panic!("ожидался запрос прав") };
        assert_eq!(asked.connections, ["github"]);
        assert_eq!(status(&kernel, "gh"), Status::Disabled);
        assert_eq!(kernel.enable("gh", true).unwrap(), EnableOutcome::Enabled(Status::Active));

        // Код меняется свободно, новые права требуют нового согласия.
        write(&packages, "gh", &format!("{CODE}permissions: {{ connections: [github, jira] }}\n"));
        assert_eq!(status(&kernel, "gh"), Status::NeedsConsent);
        assert!(format!("{:#}", kernel.target("gh", PartKind::Command, "go").unwrap_err()).contains("ждёт согласия"));
        assert_eq!(kernel.enable("gh", true).unwrap(), EnableOutcome::Enabled(Status::Active));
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
        kernel.enable("base", false).unwrap();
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
        inside.enable("tool", true).unwrap();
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
}
