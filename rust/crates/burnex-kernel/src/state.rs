//! Состояние пакетов на этой машине: что включено и на что дано согласие.

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

use crate::lock::{with_lock, write_atomic};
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
    /// Сокращения пользователя для командной строки: слово и имя пакета.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub aliases: BTreeMap<String, String>,
}

impl Default for State {
    fn default() -> Self {
        Self { version: VERSION, packages: BTreeMap::new(), added: BTreeMap::new(), aliases: BTreeMap::new() }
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
    with_lock(&paths.kernel_dir(), "packages", || {
        let mut state = read(paths)?;
        let result = change(&mut state)?;
        write_atomic(&paths.state_file(), &(serde_json::to_string_pretty(&state)? + "\n"))?;
        Ok(result)
    })
}
