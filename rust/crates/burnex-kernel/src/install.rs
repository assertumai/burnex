//! Установка и удаление пакетов. Ядро получает уже подготовленную папку:
//! откуда она взялась (папка, git, каталог), решает пакет «маркетплейс».
//! Установка код не запускает: пакет с кодом ждёт согласия на права.

use std::fs;
use std::path::Path;
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use burnex_manifest::PackageManifest;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::paths::{hex, key_file};
use crate::lock::with_lock;
use crate::registry::{Kernel, Package, Scope, Status, find};
use crate::state;

/// Итог установки.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Installed {
    pub name: String,
    pub version: String,
    /// Версия, которую заменила эта установка.
    pub previous: Option<String>,
    /// Прежняя версия пришла из другого источника: её согласие и подключения сняты.
    pub source_changed: bool,
    pub status: Status,
}

#[derive(Debug, PartialEq, Eq)]
pub enum RemoveOutcome {
    Removed,
    /// Не удалён: вместе с ним остановятся эти пакеты, нужно подтверждение.
    Dependents(Vec<String>),
}

/// Копия папки пакета без истории git и без сборочных папок. Ссылки не копируются:
/// пакет не должен указывать на файлы вне своей папки.
fn copy_package(from: &Path, to: &Path) -> Result<()> {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from).with_context(|| format!("не прочитана папка {}", from.display()))? {
        let entry = entry?;
        let (name, kind) = (entry.file_name(), entry.file_type()?);
        ensure!(!kind.is_symlink(), "в пакете есть ссылка {}: пакет состоит только из своих файлов", entry.path().display());
        if kind.is_dir() {
            if name != ".git" && name != "target" && name != "node_modules" {
                copy_package(&entry.path(), &to.join(&name))?;
            }
        } else {
            fs::copy(entry.path(), to.join(&name))?;
        }
    }
    Ok(())
}

/// Файл отметки в папке пакета. Лежит вместе с пакетом, поэтому встаёт на место тем же
/// переименованием, что и его код: окна, в котором чужой код считается своим, нет.
const MARK_FILE: &str = ".burnex-install.json";

/// Временная папка установки. Точка в начале: такие папки пакетами не считаются.
const STAGING_PREFIX: &str = ".install-";
const STAGING_MAX_AGE: Duration = Duration::from_secs(24 * 60 * 60);

/// Папки пакета, код которых исполняется вне песочницы: в шагах прогона, в процессе движка
/// или в странице интерфейса. Виджетов и экранов здесь нет: у чужого пакета они живут
/// в изолированной рамке и прав страницы не получают.
const NATIVE_DIRS: [&str; 4] = ["pipelines", "plugins", "scripts", "steps"];

/// Отметка пакета из внешнего источника.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct InstallMark {
    /// Какие из папок с кодом вне песочницы пакет принёс.
    pub native: Vec<String>,
    /// Отпечаток их содержимого: другой код — новое согласие.
    pub digest: String,
    /// Отпечаток источника. Сам адрес не хранится: в нём бывает токен.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
}

/// Отметка пакета; повреждённая считается чужим кодом, на который согласия нет.
pub(crate) fn read_mark(dir: &Path) -> Option<InstallMark> {
    let text = match fs::read_to_string(dir.join(MARK_FILE)) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return None,
        Err(_) => String::new(),
    };
    Some(serde_json::from_str(&text).unwrap_or_else(|_| InstallMark { native: NATIVE_DIRS.map(str::to_string).to_vec(), digest: "повреждена".to_string(), source: None }))
}

/// Шаг, чей код лежит в компоненте пакета: вне песочницы от него ничего не исполняется.
/// Манифест с `file` рядом с `wasm` движок отклоняет, поэтому здесь он — обычный чужой код.
fn sandboxed_step(step_dir: &Path) -> bool {
    let manifest = fs::read_to_string(step_dir.join("step.yml")).ok().and_then(|text| yaml_serde::from_str::<serde_json::Value>(&text).ok());
    manifest.is_some_and(|manifest| manifest.get("wasm") == Some(&serde_json::Value::Bool(true)) && manifest.get("file").is_none())
}

fn mark_of(dir: &Path) -> Result<InstallMark> {
    fn walk(root: &Path, dir: &Path, hasher: &mut Sha256) -> Result<bool> {
        let mut entries = fs::read_dir(dir)?.map(|entry| entry.map(|entry| entry.path())).collect::<std::io::Result<Vec<_>>>()?;
        entries.sort();
        let mut found = false;
        for path in entries {
            if path.is_dir() {
                if dir == root.join("steps") && sandboxed_step(&path) {
                    continue;
                }
                found |= walk(root, &path, hasher)?;
                continue;
            }
            let name = path.strip_prefix(root).expect("файл внутри пакета").to_string_lossy().into_owned();
            let content = fs::read(&path)?;
            for part in [name.as_bytes(), &content] {
                hasher.update((part.len() as u64).to_le_bytes());
                hasher.update(part);
            }
            found = true;
        }
        Ok(found)
    }
    let mut hasher = Sha256::new();
    let mut native = Vec::new();
    for name in NATIVE_DIRS {
        let part = dir.join(name);
        if part.is_dir() && walk(dir, &part, &mut hasher)? {
            native.push(name.to_string());
        }
    }
    Ok(InstallMark { native, digest: hex(&hasher.finalize()), source: None })
}

impl Kernel {
    /// Поставить пакет из подготовленной папки в домашний слой. `origin` называет источник: другой
    /// источник — другой пакет, даже если имя то же, поэтому ни согласия, ни подключений он не получает.
    /// `check` проверяет готовую копию, пока прежняя версия ещё на месте.
    ///
    /// Прежняя версия заменяется целиком; у пакета из того же источника согласие на прежние права
    /// остаётся, на новые права он ждёт согласия заново.
    pub fn install(&self, staged: &Path, origin: &str, check: impl FnOnce(&Package) -> Result<()>) -> Result<Installed> {
        let packages = self.paths.home_packages();
        fs::create_dir_all(&packages).with_context(|| format!("не создана папка {}", packages.display()))?;
        self.sweep_staging();
        // Папка своя у каждой установки: две одновременные не смешивают файлы.
        let work = tempfile::Builder::new().prefix(STAGING_PREFIX).tempdir_in(&packages).context("нет временной папки")?;
        let fresh = work.path().join("package");
        ensure!(staged.join("package.yml").is_file(), "в источнике нет package.yml ({})", staged.display());
        copy_package(staged, &fresh)?;
        let manifest = PackageManifest::parse_text(&fs::read_to_string(fresh.join("package.yml"))?)?;
        // Компонент обычно лежит в сборочной папке, которую копия пропускает.
        if let Some(wasm) = &manifest.wasm {
            let built = staged.join(wasm);
            ensure!(built.is_file(), "в источнике нет компонента {wasm}: пакет с кодом ставится собранным");
            ensure!(built.canonicalize()?.starts_with(staged.canonicalize()?), "компонент {wasm} — ссылка за пределы пакета");
            let copy = fresh.join(wasm);
            fs::create_dir_all(copy.parent().expect("папка компонента"))?;
            fs::copy(&built, &copy)?;
        }
        let mark = InstallMark { source: Some(hex(&Sha256::digest(origin.as_bytes()))), ..mark_of(&fresh)? };
        fs::write(fresh.join(MARK_FILE), serde_json::to_string(&mark)?)?;
        let candidate = Package::staged(manifest, fresh.clone(), mark);
        check(&candidate).context("пакет не поставлен")?;

        let name = candidate.name();
        let (target, old) = (packages.join(name), packages.join(format!(".{name}.old")));
        with_lock(&self.paths.kernel_dir(), "packages", || {
            let previous = match self.snapshot()?.entries.get(name) {
                Some(known) if known.package.scope == Scope::Home => Some(known.package.version()),
                Some(known) => bail!("пакет «{name}» уже есть ({}): установка его не заменяет", known.package.scope.label()),
                None => None,
            };
            let other_source = read_mark(&target).and_then(|mark| mark.source) != candidate.mark.as_ref().and_then(|mark| mark.source.clone());
            if other_source {
                // Раньше замены: снятый посередине процесс не оставит подключение чужому коду.
                self.withdraw_connections(name)?;
            }
            let _ = fs::remove_dir_all(&old);
            if target.exists() {
                fs::rename(&target, &old).with_context(|| format!("не убрана прежняя версия {}", target.display()))?;
            }
            if let Err(error) = fs::rename(&fresh, &target) {
                // Новая версия не встала: прежняя возвращается на место.
                let _ = fs::rename(&old, &target);
                return Err(error).context("новая версия не поставлена");
            }
            let _ = fs::remove_dir_all(&old);
            let status = find(&self.snapshot()?, name)?.status.clone();
            Ok(Installed { name: name.to_string(), version: candidate.version(), source_changed: previous.is_some() && other_source, previous, status })
        })
    }

    /// Папки установок, снятых на полпути. Идущая установка столько не длится.
    fn sweep_staging(&self) {
        let abandoned = |entry: &fs::DirEntry| {
            entry.file_name().to_string_lossy().starts_with(STAGING_PREFIX) && entry.metadata().and_then(|meta| meta.modified()).is_ok_and(|time| time.elapsed().is_ok_and(|age| age > STAGING_MAX_AGE))
        };
        for entry in fs::read_dir(self.paths.home_packages()).into_iter().flatten().flatten().filter(abandoned) {
            let _ = fs::remove_dir_all(entry.path());
        }
    }

    /// Забрать у пакета все выданные подключения.
    fn withdraw_connections(&self, key: &str) -> Result<()> {
        if !self.connections()?.connections.values().any(|connection| connection.packages.iter().any(|known| known == key)) {
            return Ok(());
        }
        self.change_connections(|file| {
            file.connections.values_mut().for_each(|connection| connection.packages.retain(|known| known != key));
            Ok(())
        })
    }

    /// Замена версии — два переименования. Процесс, снятый между ними, оставил прежнюю
    /// версию под служебным именем: она возвращается на место.
    pub(crate) fn recover_installs(&self) {
        let packages = self.paths.home_packages();
        let stranded = || -> Vec<(std::path::PathBuf, std::path::PathBuf)> {
            let entries = fs::read_dir(&packages).into_iter().flatten().flatten();
            entries
                .filter_map(|entry| {
                    let name = entry.file_name().into_string().ok()?;
                    let target = packages.join(name.strip_prefix('.')?.strip_suffix(".old")?);
                    (!target.exists()).then(|| (entry.path(), target))
                })
                .collect()
        };
        if stranded().is_empty() {
            return;
        }
        // Под замком: папка без замены на месте бывает и посреди идущей установки.
        let _ = state::update(&self.paths, |_| {
            for (old, target) in stranded() {
                fs::rename(old, target)?;
            }
            Ok(())
        });
    }

    /// Удалить пакет: папку и его данные. Подключения остаются: они принадлежат пользователю.
    pub fn remove(&self, name: &str, confirmed: bool) -> Result<RemoveOutcome> {
        let decided = state::update(&self.paths, |state| {
            let snapshot = self.snapshot_with(state);
            let package = &find(&snapshot, name)?.package;
            match package.scope {
                Scope::Builtin => bail!("пакет «{name}» встроенный: его можно отключить, но не удалить"),
                Scope::Project => bail!("пакет «{name}» принадлежит проекту: он удаляется вместе с папкой в проекте"),
                Scope::Home | Scope::Added => {}
            }
            let dependents = snapshot.dependents(name);
            if !dependents.is_empty() && !confirmed {
                return Ok(Err(dependents));
            }
            state.packages.remove(package.key());
            // Папку, добавленную командой add, ядро не трогает: она принадлежит пользователю.
            let dir = if state.added.remove(name).is_some() { None } else { package.dir.clone() };
            Ok(Ok((package.key().to_string(), dir)))
        })?;
        let (key, dir) = match decided {
            Ok(found) => found,
            Err(dependents) => return Ok(RemoveOutcome::Dependents(dependents)),
        };
        if let Some(dir) = dir {
            fs::remove_dir_all(&dir).with_context(|| format!("не удалена папка {}", dir.display()))?;
        }
        // Выданное подключение не достанется другому пакету с тем же именем.
        self.withdraw_connections(&key)?;
        self.forget_data(&key);
        Ok(RemoveOutcome::Removed)
    }

    /// Данные пакета: хранилище, журнал, кеш компиляции.
    fn forget_data(&self, key: &str) {
        let base = key_file(key);
        let kernel = self.paths.kernel_dir();
        for file in [kernel.join("store").join(format!("{base}.json")), kernel.join("logs").join(format!("{base}.log")), kernel.join("logs").join(format!("{base}.old")), self.paths.cache_dir().join(format!("{base}.cwasm")), self.paths.cache_dir().join(format!("{base}.sha256"))] {
            let _ = fs::remove_file(file);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;

    use super::RemoveOutcome;
    use crate::paths::Paths;
    use crate::registry::{EnableOutcome, Grant, Kernel, Status};

    /// Поставить без проверки компонента: источник у всех установок один.
    fn put(kernel: &Kernel, staged: &Path) -> anyhow::Result<super::Installed> {
        kernel.install(staged, "источник", |_| Ok(()))
    }

    fn leftovers(home: &Path) -> Vec<String> {
        fs::read_dir(home.join("packages")).unwrap().flatten().map(|entry| entry.file_name().into_string().unwrap()).filter(|name| name.starts_with('.')).collect()
    }

    fn source(root: &Path, version: &str, connections: &str) -> std::path::PathBuf {
        let dir = root.join(format!("src-{version}"));
        fs::create_dir_all(dir.join("target/wasm32-wasip2/release")).unwrap();
        fs::create_dir_all(dir.join(".git")).unwrap();
        fs::write(dir.join(".git/config"), "история").unwrap();
        fs::write(dir.join("target/wasm32-wasip2/release/tool.wasm"), version).unwrap();
        fs::write(dir.join("target/мусор-сборки"), "x").unwrap();
        let manifest = format!("version: 2\nkind: package\nname: tool\ndescription: Пример\npackage_version: {version}\nwasm: target/wasm32-wasip2/release/tool.wasm\npermissions:\n  connections: [{connections}]\ncommands:\n  run: Запуск\n");
        fs::write(dir.join("package.yml"), manifest).unwrap();
        dir
    }

    #[test]
    fn install_update_with_new_permission_and_remove() {
        let home = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let kernel = Kernel::new(Paths::new(home.path(), None), vec![]);
        let placed = home.path().join("packages/tool");

        // Установка: папка на месте, код не запущен, пакет ждёт включения.
        let first = put(&kernel, &source(work.path(), "0.1.0", "github")).unwrap();
        assert_eq!((first.name.as_str(), first.version.as_str(), first.previous.as_deref(), &first.status), ("tool", "0.1.0", None, &Status::Disabled));
        assert_eq!(fs::read_to_string(placed.join("target/wasm32-wasip2/release/tool.wasm")).unwrap(), "0.1.0");
        assert!(!placed.join(".git").exists() && !placed.join("target/мусор-сборки").exists());
        let EnableOutcome::NeedsConsent(asked) = kernel.enable("tool", Grant::default()).unwrap() else { panic!("ожидался запрос прав") };
        assert_eq!(asked.permissions.connections, ["github"]);
        assert_eq!(kernel.enable("tool", Grant { permissions: true, native: false, seen: None }).unwrap(), EnableOutcome::Enabled(Status::Active));
        kernel.store_set("tool", "ключ", Some("значение")).unwrap();

        // Обновление с теми же правами: пакет продолжает работать.
        let same = put(&kernel, &source(work.path(), "0.1.1", "github")).unwrap();
        assert_eq!((same.previous.as_deref(), &same.status), (Some("0.1.0"), &Status::Active));
        // Обновление с новым правом: пакет останавливается до нового согласия.
        let wider = put(&kernel, &source(work.path(), "0.2.0", "github, jira")).unwrap();
        assert_eq!((wider.previous.as_deref(), &wider.status), (Some("0.1.1"), &Status::NeedsConsent));
        assert_eq!(fs::read_to_string(placed.join("target/wasm32-wasip2/release/tool.wasm")).unwrap(), "0.2.0");
        assert_eq!(kernel.store_get("tool", "ключ").unwrap().as_deref(), Some("значение"), "данные пакета переживают обновление");
        assert!(leftovers(home.path()).is_empty());

        // Удаление: нет ни папки, ни данных, ни согласия.
        assert_eq!(kernel.remove("tool", false).unwrap(), RemoveOutcome::Removed);
        assert!(!placed.exists());
        assert_eq!(kernel.store_get("tool", "ключ").unwrap(), None);
        assert!(kernel.snapshot().unwrap().entries.is_empty());
        let again = put(&kernel, &source(work.path(), "0.2.0", "github, jira")).unwrap();
        assert_eq!(again.status, Status::Disabled, "согласие удалённого пакета не возвращается");
    }

    /// Части вне песочницы у чужого пакета ждут отдельного согласия, у своего — работают сразу.
    #[test]
    fn foreign_code_outside_the_sandbox_waits_for_its_own_consent() {
        let home = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let kernel = Kernel::new(Paths::new(home.path(), None), vec![]);
        let place = |root: &Path, script: &str| {
            let dir = root.join("helper");
            fs::create_dir_all(dir.join("scripts")).unwrap();
            fs::write(dir.join("package.yml"), "version: 1\nkind: package\nname: helper\ndescription: Пример\npackage_version: 1.0.0\n").unwrap();
            fs::write(dir.join("scripts/go.sh"), script).unwrap();
            dir
        };
        // Пакет, который пользователь пишет сам.
        let own = place(&home.path().join("packages"), "echo свой");
        assert_eq!(kernel.snapshot().unwrap().entries["helper"].status, Status::Active);
        fs::remove_dir_all(own).unwrap();

        let source = place(work.path(), "echo раз");
        assert_eq!(put(&kernel, &source).unwrap().status, Status::Disabled);
        let EnableOutcome::NeedsConsent(asked) = kernel.enable("helper", Grant { permissions: true, native: false, seen: None }).unwrap() else { panic!("права песочницы чужой код не разрешают") };
        assert_eq!(asked.native, ["scripts"]);
        assert_eq!(kernel.enable("helper", Grant { permissions: false, native: true, seen: None }).unwrap(), EnableOutcome::Enabled(Status::Active));

        // То же содержимое — согласие в силе, другое — нужно новое.
        assert_eq!(put(&kernel, &source).unwrap().status, Status::Active);
        place(work.path(), "echo два");
        assert_eq!(put(&kernel, &source).unwrap().status, Status::NeedsConsent);
        // Отметка источника испорчена: пакет не становится своим.
        fs::write(home.path().join("packages/helper/.burnex-install.json"), "{").unwrap();
        assert_eq!(kernel.snapshot().unwrap().entries["helper"].status, Status::NeedsConsent);
    }

    #[test]
    fn package_without_native_parts_needs_no_consent() {
        let home = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let dir = work.path().join("board");
        fs::create_dir_all(dir.join("dashboards")).unwrap();
        fs::write(dir.join("dashboards/main.yml"), "cells: []\n").unwrap();
        fs::write(dir.join("package.yml"), "version: 1\nkind: package\nname: board\ndescription: Пример\npackage_version: 1.0.0\n").unwrap();
        let kernel = Kernel::new(Paths::new(home.path(), None), vec![]);
        assert_eq!(put(&kernel, &dir).unwrap().status, Status::Active);

        // Шаг в песочнице своего кода вне её не несёт; `file` рядом с `wasm` это меняет.
        fs::create_dir_all(dir.join("steps/safe")).unwrap();
        fs::write(dir.join("steps/safe/step.yml"), "version: 1\nkind: step\nname: safe\ndescription: Шаг\nwasm: true\n").unwrap();
        assert_eq!(put(&kernel, &dir).unwrap().status, Status::Active);
        fs::write(dir.join("steps/safe/step.yml"), "version: 1\nkind: step\nname: safe\ndescription: Шаг\nwasm: true\nfile: ./go.sh\n").unwrap();
        assert_eq!(put(&kernel, &dir).unwrap().status, Status::Disabled);
    }

    #[test]
    fn interrupted_replacement_returns_the_previous_version() {
        let home = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let kernel = Kernel::new(Paths::new(home.path(), None), vec![]);
        put(&kernel, &source(work.path(), "0.1.0", "github")).unwrap();
        let packages = home.path().join("packages");
        fs::rename(packages.join("tool"), packages.join(".tool.old")).unwrap();
        let again = Kernel::new(Paths::new(home.path(), None), vec![]).snapshot().unwrap();
        assert_eq!(again.entries["tool"].package.version(), "0.1.0");
        assert!(again.broken.is_empty(), "служебная папка — не пакет");
    }

    #[test]
    fn broken_source_leaves_installed_version_intact() {
        let home = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let kernel = Kernel::new(Paths::new(home.path(), None), vec![]);
        put(&kernel, &source(work.path(), "0.1.0", "github")).unwrap();

        let no_wasm = source(work.path(), "0.3.0", "github");
        fs::remove_file(no_wasm.join("target/wasm32-wasip2/release/tool.wasm")).unwrap();
        assert!(put(&kernel, &no_wasm).unwrap_err().to_string().contains("ставится собранным"));
        let linked = source(work.path(), "0.4.0", "github");
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("/etc/hosts", linked.join("hosts")).unwrap();
            assert!(put(&kernel, &linked).unwrap_err().to_string().contains("ссылка"));
        }
        let empty = work.path().join("empty");
        fs::create_dir_all(&empty).unwrap();
        assert!(put(&kernel, &empty).unwrap_err().to_string().contains("нет package.yml"));

        let placed = home.path().join("packages/tool");
        assert_eq!(fs::read_to_string(placed.join("target/wasm32-wasip2/release/tool.wasm")).unwrap(), "0.1.0");
        assert!(leftovers(home.path()).is_empty());

        // Папку, добавленную командой add, удаление не трогает.
        let own = work.path().join("own");
        fs::create_dir_all(&own).unwrap();
        fs::write(own.join("package.yml"), "version: 2\nkind: package\nname: own\ndescription: Свой\npackage_version: 0.1.0\n").unwrap();
        kernel.add(&own).unwrap();
        assert_eq!(kernel.remove("own", false).unwrap(), RemoveOutcome::Removed);
        assert!(own.join("package.yml").is_file());
    }

    /// Одноимённый пакет из другого источника ни согласия, ни подключений не наследует.
    #[test]
    fn another_source_inherits_neither_consent_nor_connections() {
        let home = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let kernel = Kernel::new(Paths::new(home.path(), None), vec![]);
        put(&kernel, &source(work.path(), "0.1.0", "github")).unwrap();
        kernel.enable("tool", Grant { permissions: true, native: false, seen: None }).unwrap();
        fs::write(kernel.paths.connections_file(), "version: 1\nconnections:\n  github: { approved_hosts: [api.github.com], packages: [tool, other] }\n").unwrap();
        let granted = || kernel.connections().unwrap().connections["github"].packages.clone();

        let update = put(&kernel, &source(work.path(), "0.1.1", "github")).unwrap();
        assert_eq!((update.source_changed, &update.status, granted()), (false, &Status::Active, vec!["tool".to_string(), "other".to_string()]));

        // Права и содержимое те же, источник другой.
        let foreign = kernel.install(&source(work.path(), "0.1.1", "github"), "чужой", |_| Ok(())).unwrap();
        assert_eq!((foreign.source_changed, &foreign.status, granted()), (true, &Status::NeedsConsent, vec!["other".to_string()]));

        // Пакет, который пользователь написал сам, тоже не уступает своего согласия.
        let own = home.path().join("packages/tool");
        fs::remove_file(own.join(".burnex-install.json")).unwrap();
        kernel.enable("tool", Grant { permissions: true, native: false, seen: None }).unwrap();
        assert_eq!(kernel.snapshot().unwrap().entries["tool"].status, Status::Active);
        assert_eq!(put(&kernel, &source(work.path(), "0.1.1", "github")).unwrap().status, Status::NeedsConsent);
    }

    #[test]
    fn refused_update_keeps_the_working_version() {
        let home = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let kernel = Kernel::new(Paths::new(home.path(), None), vec![]);
        put(&kernel, &source(work.path(), "0.1.0", "github")).unwrap();
        kernel.enable("tool", Grant { permissions: true, native: false, seen: None }).unwrap();
        let placed = home.path().join("packages/tool");
        let refused = kernel.install(&source(work.path(), "0.2.0", "github"), "источник", |candidate| {
            assert_eq!((candidate.version().as_str(), placed.is_dir()), ("0.2.0", true), "проверяется новая версия, пока прежняя на месте");
            anyhow::bail!("компонент негоден")
        });
        assert!(format!("{:#}", refused.unwrap_err()).contains("компонент негоден"));
        let entry = kernel.snapshot().unwrap().entries["tool"].clone();
        assert_eq!((entry.package.version().as_str(), &entry.status), ("0.1.0", &Status::Active));
        assert!(leftovers(home.path()).is_empty());
    }

    /// Вторая установка целиком проходит, пока первая ещё проверяет свою копию.
    #[test]
    fn overlapping_installs_do_not_share_files() {
        let home = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let kernel = Kernel::new(Paths::new(home.path(), None), vec![]);
        let (first, second) = (source(work.path(), "0.1.0", "github"), source(work.path(), "0.2.0", "github"));
        fs::write(second.join("only-second"), "").unwrap();
        let done = kernel.install(&first, "источник", |candidate| {
            put(&kernel, &second)?;
            assert_eq!(fs::read_to_string(candidate.dir.as_ref().unwrap().join("target/wasm32-wasip2/release/tool.wasm")).unwrap(), "0.1.0");
            Ok(())
        });
        assert_eq!(done.unwrap().previous.as_deref(), Some("0.2.0"));
        let placed = home.path().join("packages/tool");
        assert_eq!(fs::read_to_string(placed.join("target/wasm32-wasip2/release/tool.wasm")).unwrap(), "0.1.0");
        assert!(!placed.join("only-second").exists() && leftovers(home.path()).is_empty());
    }
}
