//! Хранилище токенов подключений. Код пакета токен не видит: его читает ядро
//! и подставляет в запрос.

use std::io::Write;
use std::process::{Command, Stdio};

use anyhow::{Context, Result, bail, ensure};

/// Запись в хранилище ОС: прочитать, записать, удалить.
pub trait TokenStore: Send + Sync {
    fn read(&self, service: &str, account: &str) -> Result<Option<String>>;
    fn write(&self, service: &str, account: &str, token: &str) -> Result<()>;
    fn delete(&self, service: &str, account: &str) -> Result<()>;
}

/// Связка ключей macOS через команду `security`. Запись не привязана к подписи
/// программы: пересобранный Burnex читает её без системного запроса.
pub struct SystemStore;

#[cfg(target_os = "macos")]
impl TokenStore for SystemStore {
    fn read(&self, service: &str, account: &str) -> Result<Option<String>> {
        let output = Command::new("security").args(["find-generic-password", "-s", service, "-a", account, "-w"]).output().context("хранилище токенов недоступно")?;
        // Вывод команды в сообщения не идёт: в нём подробности связки ключей.
        Ok(output.status.success().then(|| String::from_utf8_lossy(&output.stdout).trim_end_matches('\n').to_string()))
    }

    fn write(&self, service: &str, account: &str, token: &str) -> Result<()> {
        ensure!(!token.is_empty() && !token.contains(['\n', '\r']), "токен пуст или содержит перевод строки");
        // Токен уходит команде через её ввод, а не аргументом: аргументы процесса видны другим программам.
        let quote = |text: &str| format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""));
        let line = format!("add-generic-password -U -s {} -a {} -w {}\n", quote(service), quote(account), quote(token));
        let mut child = Command::new("security").arg("-i").stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().context("хранилище токенов недоступно")?;
        child.stdin.take().context("нет ввода у команды security")?.write_all(line.as_bytes())?;
        child.wait()?;
        // Команда в этом режиме не сообщает об ошибке кодом возврата: сверяем чтением.
        ensure!(self.read(service, account)?.as_deref() == Some(token), "токен не записан в связку ключей");
        Ok(())
    }

    fn delete(&self, service: &str, account: &str) -> Result<()> {
        let output = Command::new("security").args(["delete-generic-password", "-s", service, "-a", account]).output().context("хранилище токенов недоступно")?;
        if !output.status.success() && self.read(service, account)?.is_some() {
            bail!("токен не удалён из связки ключей");
        }
        Ok(())
    }
}

#[cfg(not(target_os = "macos"))]
impl TokenStore for SystemStore {
    fn read(&self, _: &str, _: &str) -> Result<Option<String>> {
        bail!("хранилище токенов этой ОС ещё не поддержано: задайте токен переменной окружения")
    }
    fn write(&self, _: &str, _: &str, _: &str) -> Result<()> {
        bail!("хранилище токенов этой ОС ещё не поддержано: задайте токен переменной окружения")
    }
    fn delete(&self, _: &str, _: &str) -> Result<()> {
        bail!("хранилище токенов этой ОС ещё не поддержано")
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    /// Полный цикл на настоящей связке ключей с подставным значением.
    /// Запуск: cargo test -p burnex-kernel -- --ignored keychain
    #[test]
    #[ignore = "пишет в связку ключей пользователя"]
    fn keychain_cycle() {
        let (service, account) = (format!("burnex-test-{}", std::process::id()), "burnex test");
        let store = SystemStore;
        assert_eq!(store.read(&service, account).unwrap(), None);
        for value in ["dummy-1", "with space \"quote\" \\slash $HOME 'x'"] {
            store.write(&service, account, value).unwrap();
            assert_eq!(store.read(&service, account).unwrap().as_deref(), Some(value));
        }
        store.delete(&service, account).unwrap();
        assert_eq!(store.read(&service, account).unwrap(), None);
        store.delete(&service, account).unwrap();
    }
}
