//! Модели оболочки интерфейса сервера Burnex: маршруты и меню, дашборды,
//! экраны, пакеты, состояние системы, каталог виджетов, раздача статики.
//! Чистые функции: входы — корни каталогов и тело запроса, выход — тот же JSON
//! и те же файлы, что у обработчиков `src/parts/ui/`.

use std::path::PathBuf;

use serde_json::Value;

pub mod assets;
pub mod dashboards;
mod doc;
pub mod exit_log;
pub mod packages;
pub mod plugins;
pub mod routes;
pub mod screens;
pub mod shared;
pub mod system;
pub mod widgets;
mod zod;

/// Ответ обработчика: тело JSON с кодом 200 либо код и текст отказа
/// (тело отказа — `{"error": <текст>}`).
pub type Reply = Result<Value, (u16, String)>;

/// Код «этого вызова Rust не умеет, пусть ведёт Node»: запись в файл с
/// комментариями или своей записью, сборка, которой нужен Node.
pub const NOT_PORTED: u16 = 501;

/// Потолок тела запроса (`MAX_BODY_BYTES`).
pub const MAX_BODY_BYTES: usize = 64 * 1024;

/// Корни, которые знает демон.
#[derive(Debug, Clone)]
pub struct Roots {
    /// Дом пользователя (в нём `.burnex`).
    pub home: PathBuf,
    /// Корень проекта, в котором поднят демон.
    pub project_root: Option<PathBuf>,
    /// Корень поставки движка (в нём `src/builtin/routes.yml`, `package.json`).
    pub engine_root: PathBuf,
}

impl Roots {
    pub(crate) fn project(&self) -> Option<String> {
        self.project_root.as_ref().map(|root| root.to_string_lossy().into_owned())
    }
}

/// Отказ модели: код ответа, текст и, где они есть, файл и место.
#[derive(Debug, Clone)]
pub(crate) struct Refusal {
    pub status: u16,
    pub message: String,
    pub file: Option<String>,
    pub at: Option<String>,
}

impl Refusal {
    /// Отказ, который нынешний движок бросает как `BurnexError` (код 400).
    pub fn burnex(message: String) -> Self {
        Self { status: 400, message, file: None, at: None }
    }

    pub fn file(mut self, file: &str) -> Self {
        self.file = Some(file.to_string());
        self
    }

    pub fn at(mut self, at: Option<String>) -> Self {
        self.at = at;
        self
    }
}

impl From<Refusal> for (u16, String) {
    fn from(refusal: Refusal) -> Self {
        (refusal.status, refusal.message)
    }
}

/// Часть отпечатка наблюдателя по одному файлу: путь, время правки и размер;
/// отсутствие файла — законное состояние (`statPart`, `daemon/watcher.ts`).
pub fn stat_part(path: &str) -> String {
    let stamp = std::fs::metadata(path).ok().and_then(|meta| Some((meta.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?.as_nanos(), meta.len())));
    match stamp {
        Some((modified, size)) => format!("{path}:{modified}:{size}"),
        None => format!("{path}:-"),
    }
}

/// Тело запроса в JSON: пустое тело — `{}`.
pub(crate) fn read_body(body: &str) -> Result<Value, (u16, String)> {
    if body.len() > MAX_BODY_BYTES {
        return Err((413, "Request body is too large".to_string()));
    }
    serde_json::from_str::<Value>(if body.is_empty() { "{}" } else { body }).map(doc::tidy).map_err(|_| (400, "Request body is not valid JSON".to_string()))
}
