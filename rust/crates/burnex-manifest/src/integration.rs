//! Интеграция пакета `integration.yml`: с каким сервисом он работает и какие адреса просит.
//! Это запрос пакета, а не разрешение: адреса одобряет пользователь, создавая подключение.

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

use crate::connection::{Auth, is_host};
use crate::is_slug;

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Integration {
    /// Имя сервиса. Под этим именем пакет просит подключение в `permissions.connections`.
    pub service: String,
    #[serde(default)]
    pub auth: Auth,
    /// Хост или `хост:порт`.
    pub hosts: Vec<String>,
    /// Адрес для проверки связи: запрос GET с токеном должен вернуть статус ниже 400.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check: Option<String>,
}

impl Integration {
    pub fn parse(text: &str) -> Result<Self> {
        let integration: Self = yaml_serde::from_str(text).context("integration.yml не разобран")?;
        ensure!(is_slug(&integration.service), "integration.yml: имя сервиса «{}»: нужны строчные латинские буквы, цифры и дефисы", integration.service);
        ensure!(!integration.hosts.is_empty(), "integration.yml: не названо ни одного адреса");
        for host in &integration.hosts {
            ensure!(is_host(host), "integration.yml: «{host}» не адрес. Нужен хост или хост:порт, без схемы и пути");
        }
        if let Some(check) = &integration.check {
            let inside = integration.hosts.iter().any(|host| check.strip_prefix("https://").is_some_and(|rest| rest == host || rest.starts_with(&format!("{host}/"))));
            ensure!(inside, "integration.yml: адрес проверки должен быть https и вести на один из адресов интеграции");
        }
        Ok(integration)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_and_rejects() {
        let good = "service: github\nauth: bearer\nhosts: [api.github.com]\ncheck: https://api.github.com/user\n";
        assert_eq!(Integration::parse(good).unwrap().hosts, ["api.github.com"]);
        assert!(Integration::parse(&good.replace("https://api.github.com/user", "https://evil.io/user")).is_err());
        assert!(Integration::parse(&good.replace("https://api.github.com/user", "https://api.github.com.evil.io/")).is_err());
        assert!(Integration::parse(&good.replace("[api.github.com]", "[]")).is_err());
        assert!(Integration::parse(&good.replace("auth: bearer", "auth: magic")).is_err());
    }
}
