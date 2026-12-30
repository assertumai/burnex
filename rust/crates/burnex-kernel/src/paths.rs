use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

/// Где ядро хранит своё: домашний каталог Burnex и, если есть, корень проекта.
#[derive(Debug, Clone)]
pub struct Paths {
    pub home: PathBuf,
    pub project: Option<PathBuf>,
}

impl Paths {
    pub fn new(home: impl Into<PathBuf>, project: Option<PathBuf>) -> Self {
        Self { home: home.into(), project }
    }

    /// Пакеты пользователя.
    pub fn home_packages(&self) -> PathBuf {
        self.home.join("packages")
    }

    /// Пакеты проекта: `<проект>/.burnex/packages`.
    pub fn project_packages(&self) -> Option<PathBuf> {
        self.project.as_ref().map(|root| root.join(".burnex").join("packages"))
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

    /// Подключения пользователя.
    pub fn connections_file(&self) -> PathBuf {
        self.kernel_dir().join("connections.yml")
    }

    pub fn access_log(&self) -> PathBuf {
        self.kernel_dir().join("access.jsonl")
    }

    /// Ближайшая папка вверх от `start`, в которой есть `.burnex`. Домашний каталог проектом не считается.
    pub fn find_project(start: &Path, home: &Path) -> Option<PathBuf> {
        start.ancestors().find(|dir| dir.join(".burnex").is_dir() && dir.join(".burnex") != home).map(Path::to_path_buf)
    }
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}
