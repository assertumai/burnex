use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

/// Где ядро хранит своё: домашний каталог Burnex и, если есть, корень проекта.
#[derive(Debug, Clone)]
pub struct Paths {
    pub home: PathBuf,
    pub project: Option<PathBuf>,
}

impl Paths {
    /// Проект, чей кабинет и есть домашний каталог, проектом не считается: иначе одни и те же
    /// пакеты получили бы два ключа состояния.
    pub fn new(home: impl Into<PathBuf>, project: Option<PathBuf>) -> Self {
        let home = home.into();
        let same = |left: &Path, right: &Path| left == right || matches!((left.canonicalize(), right.canonicalize()), (Ok(left), Ok(right)) if left == right);
        let project = project.filter(|root| !same(&cabinet(root), &home));
        Self { home, project }
    }

    /// Пакеты пользователя.
    pub fn home_packages(&self) -> PathBuf {
        self.home.join("packages")
    }

    /// Пакеты проекта: `<проект>/.burnex/packages`.
    pub fn project_packages(&self) -> Option<PathBuf> {
        self.project.as_ref().map(|root| cabinet(root).join("packages"))
    }

    /// Ключ проекта: первые 12 знаков sha256 от настоящего пути, как у каталога прогонов.
    pub fn project_key(&self) -> Option<String> {
        self.project.as_ref().map(|root| {
            let real = root.canonicalize().unwrap_or_else(|_| root.clone());
            hex(&Sha256::digest(real.to_string_lossy().as_bytes()))[..12].to_string()
        })
    }

    pub(crate) fn kernel_dir(&self) -> PathBuf {
        self.home.join("kernel")
    }

    pub(crate) fn state_file(&self) -> PathBuf {
        self.kernel_dir().join("packages.json")
    }

    /// Готовые скомпилированные компоненты пакетов.
    pub fn cache_dir(&self) -> PathBuf {
        self.kernel_dir().join("cache")
    }

    /// Убрать скомпилированные версии пакета: `<ключ>.<отпечаток>.cwasm` и файлы прежней раскладки.
    pub fn forget_compiled(&self, package_key: &str) {
        let prefix = format!("{}.", key_file(package_key));
        for entry in std::fs::read_dir(self.cache_dir()).into_iter().flatten().flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with(&prefix) && (name.ends_with(".cwasm") || name.ends_with(".sha256")) {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }

    /// Подключения пользователя.
    pub fn connections_file(&self) -> PathBuf {
        self.kernel_dir().join("connections.yml")
    }

    pub fn access_log(&self) -> PathBuf {
        self.kernel_dir().join("access.jsonl")
    }

    /// Ближайшая папка вверх от `start`, в которой есть `.burnex`. Домашний каталог проектом не считается.
    pub fn find_project(start: &Path, home: &Path) -> Option<PathBuf> {
        start.ancestors().find(|dir| cabinet(dir).is_dir() && cabinet(dir) != home).map(Path::to_path_buf)
    }
}

/// Кабинет проекта: `.burnex`, а у проекта, который его ещё не переименовал, — `.stepcast`.
fn cabinet(root: &Path) -> PathBuf {
    let (current, legacy) = (root.join(".burnex"), root.join(".stepcast"));
    if !current.exists() && legacy.exists() { legacy } else { current }
}

/// Имя файла по ключу пакета. Знак вне имён пакетов: файл пакета проекта `<проект>/<имя>`
/// не совпадёт с файлом домашнего пакета, названного похоже.
pub fn key_file(package_key: &str) -> String {
    package_key.replace('/', "@")
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}
