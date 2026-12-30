//! Состояние пакетов на этой машине: что включено и на что дано согласие.
//!
//! Файл правят и командная строка, и демон. Поэтому правка идёт под блокировкой
//! файла-замка, а запись — во временный файл с переименованием.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::path::PathBuf;

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

use crate::paths::Paths;

const VERSION: u32 = 1;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct State {
    pub version: u32,
    /// Ключ — имя пакета, у пакета проекта `<ключ проекта>/<имя>`.
    #[serde(default)]
    pub packages: BTreeMap<String, PackageState>,
    /// Папки, добавленные командой `package add`: имя пакета и путь.
    #[serde(default)]
    pub added: BTreeMap<String, PathBuf>,
}

impl Default for State {
    fn default() -> Self {
        Self { version: VERSION, packages: BTreeMap::new(), added: BTreeMap::new() }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PackageState {
    /// Нет значения — действует умолчание: пакет с кодом выключен, остальные включены.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub consent: Option<Consent>,
}

/// Согласие пользователя на права пакета. Привязано к отпечатку запрошенных прав.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Consent {
    pub digest: String,
    pub granted_at: String,
}

pub fn read(paths: &Paths) -> Result<State> {
    let file = paths.state_file();
    if !file.exists() {
        return Ok(State::default());
    }
    let text = fs::read_to_string(&file).with_context(|| format!("не прочитан {}", file.display()))?;
    let state: State = serde_json::from_str(&text).with_context(|| format!("не разобран {}", file.display()))?;
    ensure!(state.version == VERSION, "{}: версия {} не поддерживается", file.display(), state.version);
    Ok(state)
}

/// Прочитать, изменить и записать состояние под блокировкой.
pub fn update<T>(paths: &Paths, change: impl FnOnce(&mut State) -> Result<T>) -> Result<T> {
    let dir = paths.kernel_dir();
    fs::create_dir_all(&dir).with_context(|| format!("не создана папка {}", dir.display()))?;
    let lock = File::create(dir.join("packages.lock")).context("не открыт замок состояния пакетов")?;
    lock.lock().context("не взят замок состояния пакетов")?;
    let mut state = read(paths)?;
    let result = change(&mut state)?;
    let temporary = dir.join(format!("packages.json.{}.tmp", std::process::id()));
    fs::write(&temporary, serde_json::to_string_pretty(&state)? + "\n")?;
    fs::rename(&temporary, paths.state_file())?;
    Ok(result)
}
