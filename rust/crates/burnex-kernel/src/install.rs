//! Установка и удаление пакетов. Ядро получает уже подготовленную папку:
//! откуда она взялась (папка, git, каталог), решает пакет «маркетплейс».
//! Установка код не запускает: пакет с кодом ждёт согласия на права.

use std::fs;
use std::path::Path;

use anyhow::{Context, Result, bail, ensure};
use burnex_manifest::PackageManifest;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::paths::{hex, key_file};
use crate::registry::{Kernel, Scope, Status, find};
use crate::state;

/// Итог установки.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Installed {
    pub name: String,
    pub version: String,
    /// Версия, которую заменила эта установка.
    pub previous: Option<String>,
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
}

/// Отметка пакета; повреждённая считается чужим кодом, на который согласия нет.
pub(crate) fn read_mark(dir: &Path) -> Option<InstallMark> {
    let text = match fs::read_to_string(dir.join(MARK_FILE)) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return None,
        Err(_) => String::new(),
    };
    Some(serde_json::from_str(&text).unwrap_or_else(|_| InstallMark { native: NATIVE_DIRS.map(str::to_string).to_vec(), digest: "повреждена".to_string() }))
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
    Ok(InstallMark { native, digest: hex(&hasher.finalize()) })
}

impl Kernel {
    /// Поставить пакет из подготовленной папки в домашний слой.
    /// Прежняя версия заменяется целиком; согласие на прежние права остаётся,
    /// на новые права пакет ждёт согласия заново.
    pub fn install(&self, staged: &Path) -> Result<Installed> {
        let file = staged.join("package.yml");
        let text = fs::read_to_string(&file).with_context(|| format!("в источнике нет package.yml ({})", file.display()))?;
        let manifest = PackageManifest::parse_text(&text)?;
        let name = manifest.name.clone();

        let packages = self.paths.home_packages();
        let (target, fresh, old) = (packages.join(&name), packages.join(format!(".{name}.new")), packages.join(format!(".{name}.old")));
        let _ = fs::remove_dir_all(&fresh);
        let staging = || -> Result<()> {
            copy_package(staged, &fresh)?;
            // Компонент обычно лежит в сборочной папке, которую копия пропускает.
            if let Some(wasm) = &manifest.wasm {
                let built = staged.join(wasm);
                ensure!(built.is_file(), "в источнике нет компонента {wasm}: пакет с кодом ставится собранным");
                let copy = fresh.join(wasm);
                fs::create_dir_all(copy.parent().expect("папка компонента"))?;
                fs::copy(&built, &copy)?;
            }
            fs::write(fresh.join(MARK_FILE), serde_json::to_string(&mark_of(&fresh)?)?)?;
            Ok(())
        };
        if let Err(error) = staging() {
            let _ = fs::remove_dir_all(&fresh);
            return Err(error);
        }

        let swapped = state::update(&self.paths, |state| {
            let snapshot = self.snapshot_with(state);
            let previous = match snapshot.entries.get(&name) {
                Some(known) if known.package.scope == Scope::Home => Some(known.package.version()),
                Some(known) => bail!("пакет «{name}» уже есть ({}): установка его не заменяет", known.package.scope.label()),
                None => None,
            };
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
            Ok(previous)
        });
        let previous = match swapped {
            Ok(previous) => previous,
            Err(error) => {
                let _ = fs::remove_dir_all(&fresh);
                return Err(error);
            }
        };
        let status = find(&self.snapshot()?, &name)?.status.clone();
        Ok(Installed { name, version: manifest.package_version.to_string(), previous, status })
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
        if self.paths.connections_file().exists() {
            self.change_connections(|file| {
                file.connections.values_mut().for_each(|connection| connection.packages.retain(|known| *known != key));
                Ok(())
            })?;
        }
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
        let first = kernel.install(&source(work.path(), "0.1.0", "github")).unwrap();
        assert_eq!((first.name.as_str(), first.version.as_str(), first.previous.as_deref(), &first.status), ("tool", "0.1.0", None, &Status::Disabled));
        assert_eq!(fs::read_to_string(placed.join("target/wasm32-wasip2/release/tool.wasm")).unwrap(), "0.1.0");
        assert!(!placed.join(".git").exists() && !placed.join("target/мусор-сборки").exists());
        let EnableOutcome::NeedsConsent(asked) = kernel.enable("tool", Grant::default()).unwrap() else { panic!("ожидался запрос прав") };
        assert_eq!(asked.permissions.connections, ["github"]);
        assert_eq!(kernel.enable("tool", Grant { permissions: true, native: false }).unwrap(), EnableOutcome::Enabled(Status::Active));
        kernel.store_set("tool", "ключ", Some("значение")).unwrap();

        // Обновление с теми же правами: пакет продолжает работать.
        let same = kernel.install(&source(work.path(), "0.1.1", "github")).unwrap();
        assert_eq!((same.previous.as_deref(), &same.status), (Some("0.1.0"), &Status::Active));
        // Обновление с новым правом: пакет останавливается до нового согласия.
        let wider = kernel.install(&source(work.path(), "0.2.0", "github, jira")).unwrap();
        assert_eq!((wider.previous.as_deref(), &wider.status), (Some("0.1.1"), &Status::NeedsConsent));
        assert_eq!(fs::read_to_string(placed.join("target/wasm32-wasip2/release/tool.wasm")).unwrap(), "0.2.0");
        assert_eq!(kernel.store_get("tool", "ключ").unwrap().as_deref(), Some("значение"), "данные пакета переживают обновление");
        assert!(!home.path().join("packages/.tool.old").exists() && !home.path().join("packages/.tool.new").exists());

        // Удаление: нет ни папки, ни данных, ни согласия.
        assert_eq!(kernel.remove("tool", false).unwrap(), RemoveOutcome::Removed);
        assert!(!placed.exists());
        assert_eq!(kernel.store_get("tool", "ключ").unwrap(), None);
        assert!(kernel.snapshot().unwrap().entries.is_empty());
        let again = kernel.install(&source(work.path(), "0.2.0", "github, jira")).unwrap();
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
        assert_eq!(kernel.install(&source).unwrap().status, Status::Disabled);
        let EnableOutcome::NeedsConsent(asked) = kernel.enable("helper", Grant { permissions: true, native: false }).unwrap() else { panic!("права песочницы чужой код не разрешают") };
        assert_eq!(asked.native, ["scripts"]);
        assert_eq!(kernel.enable("helper", Grant { permissions: false, native: true }).unwrap(), EnableOutcome::Enabled(Status::Active));

        // То же содержимое — согласие в силе, другое — нужно новое.
        assert_eq!(kernel.install(&source).unwrap().status, Status::Active);
        place(work.path(), "echo два");
        assert_eq!(kernel.install(&source).unwrap().status, Status::NeedsConsent);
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
        assert_eq!(kernel.install(&dir).unwrap().status, Status::Active);

        // Шаг в песочнице своего кода вне её не несёт; `file` рядом с `wasm` это меняет.
        fs::create_dir_all(dir.join("steps/safe")).unwrap();
        fs::write(dir.join("steps/safe/step.yml"), "version: 1\nkind: step\nname: safe\ndescription: Шаг\nwasm: true\n").unwrap();
        assert_eq!(kernel.install(&dir).unwrap().status, Status::Active);
        fs::write(dir.join("steps/safe/step.yml"), "version: 1\nkind: step\nname: safe\ndescription: Шаг\nwasm: true\nfile: ./go.sh\n").unwrap();
        assert_eq!(kernel.install(&dir).unwrap().status, Status::Disabled);
    }

    #[test]
    fn interrupted_replacement_returns_the_previous_version() {
        let home = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let kernel = Kernel::new(Paths::new(home.path(), None), vec![]);
        kernel.install(&source(work.path(), "0.1.0", "github")).unwrap();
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
        kernel.install(&source(work.path(), "0.1.0", "github")).unwrap();

        let no_wasm = source(work.path(), "0.3.0", "github");
        fs::remove_file(no_wasm.join("target/wasm32-wasip2/release/tool.wasm")).unwrap();
        assert!(kernel.install(&no_wasm).unwrap_err().to_string().contains("ставится собранным"));
        let linked = source(work.path(), "0.4.0", "github");
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("/etc/hosts", linked.join("hosts")).unwrap();
            assert!(kernel.install(&linked).unwrap_err().to_string().contains("ссылка"));
        }
        let empty = work.path().join("empty");
        fs::create_dir_all(&empty).unwrap();
        assert!(kernel.install(&empty).unwrap_err().to_string().contains("нет package.yml"));

        let placed = home.path().join("packages/tool");
        assert_eq!(fs::read_to_string(placed.join("target/wasm32-wasip2/release/tool.wasm")).unwrap(), "0.1.0");
        assert!(!home.path().join("packages/.tool.new").exists());

        // Папку, добавленную командой add, удаление не трогает.
        let own = work.path().join("own");
        fs::create_dir_all(&own).unwrap();
        fs::write(own.join("package.yml"), "version: 2\nkind: package\nname: own\ndescription: Свой\npackage_version: 0.1.0\n").unwrap();
        kernel.add(&own).unwrap();
        assert_eq!(kernel.remove("own", false).unwrap(), RemoveOutcome::Removed);
        assert!(own.join("package.yml").is_file());
    }
}
