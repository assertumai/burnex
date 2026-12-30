//! Установка и удаление пакетов. Ядро получает уже подготовленную папку:
//! откуда она взялась (папка, git, каталог), решает пакет «маркетплейс».
//! Установка код не запускает: пакет с кодом ждёт согласия на права.

use std::fs;
use std::path::Path;

use anyhow::{Context, Result, bail, ensure};
use burnex_manifest::PackageManifest;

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
        self.forget_data(&key);
        Ok(RemoveOutcome::Removed)
    }

    /// Данные пакета: хранилище, журнал, кеш компиляции.
    fn forget_data(&self, key: &str) {
        let base = key.replace('/', "-");
        let kernel = self.paths.kernel_dir();
        for file in [kernel.join("store").join(format!("{base}.json")), kernel.join("logs").join(format!("{base}.log")), self.paths.cache_dir().join(format!("{base}.cwasm")), self.paths.cache_dir().join(format!("{base}.sha256"))] {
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
    use crate::registry::{EnableOutcome, Kernel, Status};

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
        let EnableOutcome::NeedsConsent(asked) = kernel.enable("tool", false).unwrap() else { panic!("ожидался запрос прав") };
        assert_eq!(asked.connections, ["github"]);
        assert_eq!(kernel.enable("tool", true).unwrap(), EnableOutcome::Enabled(Status::Active));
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
