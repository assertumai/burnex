//! Файл подключений пользователя. Манифест пакета просит, подключение разрешает.

use std::collections::BTreeMap;

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

use crate::is_slug;

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ConnectionsFile {
    pub version: u32,
    #[serde(default)]
    pub connections: BTreeMap<String, Connection>,
    /// Секреты пользователя: имя и где лежит значение. Получает их только пакет, которому
    /// они разрешены правом `permissions.secrets`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty", with = "yaml_serde::with::singleton_map_recursive")]
    pub secrets: BTreeMap<String, TokenSource>,
}

impl Default for ConnectionsFile {
    fn default() -> Self {
        Self { version: 1, connections: BTreeMap::new(), secrets: BTreeMap::new() }
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Connection {
    #[serde(default)]
    pub auth: Auth,
    /// Где лежит токен. Без него запросы идут без авторизации.
    #[serde(default, skip_serializing_if = "Option::is_none", with = "yaml_serde::with::singleton_map_recursive")]
    pub token: Option<TokenSource>,
    /// Хост или `хост:порт`. Без порта разрешён только 443.
    pub approved_hosts: Vec<String>,
    /// Адрес проверки связи из интеграции, с которой создано подключение.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check: Option<String>,
    /// Пакеты, которым пользователь дал это подключение.
    #[serde(default)]
    pub packages: Vec<String>,
}

/// Как токен попадает в запрос.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Auth {
    /// Заголовок `Authorization: Bearer <токен>`.
    #[default]
    Bearer,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase", deny_unknown_fields)]
pub enum TokenSource {
    /// Запись в хранилище ОС.
    Keychain { service: String, account: String },
    /// Переменная окружения: там, где хранилища ОС нет. Только чтение.
    Env(String),
}

impl ConnectionsFile {
    pub fn parse(text: &str) -> Result<Self> {
        let file: Self = yaml_serde::from_str(text).context("файл подключений не разобран")?;
        ensure!(file.version == 1, "файл подключений: версия {} не поддерживается", file.version);
        for (name, connection) in &file.connections {
            ensure!(is_slug(name), "имя подключения «{name}»: нужны строчные латинские буквы, цифры и дефисы");
            ensure!(!connection.approved_hosts.is_empty(), "подключение «{name}»: нет одобренных адресов");
            for host in &connection.approved_hosts {
                ensure!(is_host(host), "подключение «{name}»: «{host}» не адрес. Нужен хост или хост:порт, без схемы и пути");
            }
        }
        Ok(file)
    }
}

/// Хост или `хост:порт` строчными буквами, без схемы, пути и пробелов.
pub fn is_host(text: &str) -> bool {
    let (host, port) = match text.rsplit_once(':') {
        Some((host, port)) => (host, Some(port)),
        None => (text, None),
    };
    let host_ok = !host.is_empty() && host.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'.' || b == b'-');
    host_ok && port.is_none_or(|port| port.parse::<u16>().is_ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_connections() {
        let text = "
version: 1
connections:
  github:
    token: { keychain: { service: burnex-github, account: me } }
    approved_hosts: [api.github.com]
    packages: [github]
  ci:
    token: { env: CI_TOKEN }
    approved_hosts: ['127.0.0.1:9443']
";
        let file = ConnectionsFile::parse(text).unwrap();
        assert_eq!(file.connections["github"].token, Some(TokenSource::Keychain { service: "burnex-github".into(), account: "me".into() }));
        assert_eq!(file.connections["ci"].token, Some(TokenSource::Env("CI_TOKEN".into())));
        assert_eq!(ConnectionsFile::parse(&yaml_serde::to_string(&file).unwrap()).unwrap(), file);
    }

    #[test]
    fn rejects_bad_hosts() {
        for host in ["https://api.github.com", "api.github.com/user", "API.github.com", "host:port", ""] {
            let text = format!("version: 1\nconnections:\n  x:\n    approved_hosts: ['{host}']\n");
            assert!(ConnectionsFile::parse(&text).is_err(), "{host}");
        }
    }
}
