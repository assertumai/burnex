//! Подключения пользователя: создание из интеграции пакета, проверка связи, выдача пакетам.
//!
//! Подключение принадлежит пользователю, а не пакету: удаление пакета его не трогает.

use anyhow::{Context, Result, anyhow, bail, ensure};
use burnex_manifest::{Connection, ConnectionsFile, Integration, TokenSource};

use crate::lock::{with_lock, write_atomic};
use crate::net::{HttpRequest, Refusal, read_integration};
use crate::registry::{Kernel, Package, find};

/// Откуда взять токен нового подключения.
pub enum TokenInput {
    /// Без токена. Прежний токен того же сервиса на одобряемые адреса не уходит: они могут быть новыми.
    None,
    /// Переменная окружения: там, где хранилища ОС нет.
    Env(String),
    /// Запись хранилища, которую пользователь создал сам. Ядро её только читает.
    Existing { service: String, account: String },
    /// Токен, введённый пользователем. Ядро кладёт его в хранилище ОС.
    Secret(String),
}

impl Package {
    /// Интеграция пакета: что он просит у сервиса.
    pub fn integration(&self) -> Result<Integration> {
        let name = self.name();
        let dir = self.dir.as_deref().ok_or_else(|| anyhow!("у встроенного пакета «{name}» нет интеграции"))?;
        let integration = read_integration(dir)?.ok_or_else(|| anyhow!("у пакета «{name}» нет интеграции: файла integration.yml"))?;
        ensure!(self.manifest.permissions.connections.contains(&integration.service), "пакет «{name}» не просит подключение «{}» в манифесте", integration.service);
        Ok(integration)
    }
}

impl Kernel {
    /// Интеграция пакета по его имени.
    pub fn integration(&self, package: &str) -> Result<Integration> {
        find(&self.snapshot()?, package)?.package.integration()
    }

    pub(crate) fn change_connections<T>(&self, change: impl FnOnce(&mut ConnectionsFile) -> Result<T>) -> Result<T> {
        with_lock(&self.paths.kernel_dir(), "connections", || {
            let mut file = self.connections()?;
            let result = change(&mut file)?;
            write_atomic(&self.paths.connections_file(), &yaml_serde::to_string(&file)?)?;
            Ok(result)
        })
    }

    /// Создать или обновить подключение по интеграции пакета. `integration` — та, чьи адреса
    /// вызывающий показал пользователю и получил согласие: файл пакета заново не читается, иначе
    /// согласие легло бы на адреса, которых пользователь не видел. Возвращает имя подключения.
    ///
    /// Если проверка связи не проходит, ничего не остаётся: ни записи в файле, ни нового токена в хранилище.
    pub async fn connect(&self, package: &str, integration: &Integration, token: TokenInput, check: bool) -> Result<String> {
        let key = find(&self.snapshot()?, package)?.package.key().to_string();
        let name = integration.service.clone();
        let existing = self.connections()?.connections.remove(&name);
        let own = TokenSource::Keychain { service: format!("burnex-{name}"), account: name.clone() };

        let mut previous_secret = None;
        let source = match &token {
            TokenInput::None => None,
            TokenInput::Env(variable) => Some(TokenSource::Env(variable.clone())),
            TokenInput::Existing { service, account } => {
                let found = self.net.store.read(service, account)?.is_some();
                ensure!(found, "в хранилище нет записи «{service}» для «{account}»");
                Some(TokenSource::Keychain { service: service.clone(), account: account.clone() })
            }
            TokenInput::Secret(secret) => {
                let TokenSource::Keychain { service, account } = &own else { unreachable!() };
                previous_secret = Some(self.net.store.read(service, account)?);
                self.net.store.write(service, account, secret)?;
                Some(own.clone())
            }
        };

        // Токен, который положило ядро, больше никому не нужен, если подключение его не берёт.
        let orphaned = source.as_ref() != Some(&own) && existing.as_ref().is_some_and(|connection| connection.token.as_ref() == Some(&own));
        let mut packages = existing.map(|connection| connection.packages).unwrap_or_default();
        if !packages.contains(&key) {
            packages.push(key);
        }
        let connection = Connection { auth: integration.auth, token: source, approved_hosts: integration.hosts.clone(), check: integration.check.clone(), packages };

        let verified = if check { self.probe(&connection).await } else { Ok(()) };
        let saved = verified.and_then(|()| {
            self.change_connections(|file| {
                file.connections.insert(name.clone(), connection);
                Ok(())
            })
        });
        if let Err(error) = saved {
            // Откат: в хранилище возвращается то, что было до попытки.
            if let (Some(previous), TokenSource::Keychain { service, account }) = (previous_secret, &own) {
                let restored = match previous {
                    Some(old) => self.net.store.write(service, account, &old),
                    None => self.net.store.delete(service, account),
                };
                restored.context("откат токена не удался")?;
            }
            return Err(error);
        }
        if let TokenSource::Keychain { service, account } = own
            && orphaned
        {
            self.net.store.delete(&service, &account).context("подключение сохранено, но прежний токен из хранилища не удалён")?;
        }
        Ok(name)
    }

    async fn probe(&self, connection: &Connection) -> Result<()> {
        let Some(url) = &connection.check else { return Ok(()) };
        let request = HttpRequest { method: "GET".to_string(), url: url.clone(), headers: Vec::new(), body: None };
        match self.send_checked(connection, "GET", request).await {
            Ok(response) if response.status < 400 => Ok(()),
            Ok(response) => bail!("проверка связи не прошла: сервис ответил {}", response.status),
            Err(Refusal::Denied(reason) | Refusal::Failed(reason)) => bail!("проверка связи не прошла: {reason}"),
        }
    }

    /// Проверить связь существующего подключения.
    pub async fn check_connection(&self, name: &str) -> Result<()> {
        let connection = self.connections()?.connections.remove(name).ok_or_else(|| anyhow!("нет подключения «{name}»"))?;
        ensure!(connection.check.is_some(), "у подключения «{name}» нет адреса проверки");
        self.probe(&connection).await
    }

    /// Удалить подключение. Токен, который положило ядро, удаляется из хранилища;
    /// запись, созданную пользователем, ядро не трогает.
    pub fn disconnect(&self, name: &str) -> Result<()> {
        let removed = self.change_connections(|file| file.connections.remove(name).ok_or_else(|| anyhow!("нет подключения «{name}»")))?;
        if let Some(TokenSource::Keychain { service, account }) = &removed.token
            && *service == format!("burnex-{name}")
        {
            self.net.store.delete(service, account)?;
        }
        Ok(())
    }

    /// Дать пакету подключение или забрать его. Пакет должен просить его в манифесте.
    pub fn grant(&self, name: &str, package: &str, allow: bool) -> Result<()> {
        // Подключение выдаётся пакету этой области: одноимённый пакет другого проекта его не получает.
        let snapshot = self.snapshot()?;
        let entry = find(&snapshot, package);
        if allow {
            let asked = entry.as_ref().is_ok_and(|entry| entry.package.manifest.permissions.connections.iter().any(|asked| asked == name));
            entry.as_ref().map_err(|error| anyhow!("{error:#}"))?;
            ensure!(asked, "пакет «{package}» не просит подключение «{name}» в манифесте");
        }
        let key = entry.map_or(package, |entry| entry.package.key());
        self.change_connections(|file| {
            let connection = file.connections.get_mut(name).ok_or_else(|| anyhow!("нет подключения «{name}»"))?;
            connection.packages.retain(|known| known != key);
            if allow {
                connection.packages.push(key.to_string());
            }
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::path::Path;
    use std::sync::{Arc, Mutex};

    use burnex_manifest::PackageManifest;

    use super::*;
    use crate::net::{Caller, HttpResponse, MockTransport};
    use crate::paths::Paths;
    use crate::tokens::TokenStore;

    #[derive(Default)]
    struct Memory(Mutex<BTreeMap<(String, String), String>>);

    impl TokenStore for Memory {
        fn read(&self, service: &str, account: &str) -> Result<Option<String>> {
            Ok(self.0.lock().unwrap().get(&(service.to_string(), account.to_string())).cloned())
        }
        fn write(&self, service: &str, account: &str, token: &str) -> Result<()> {
            self.0.lock().unwrap().insert((service.to_string(), account.to_string()), token.to_string());
            Ok(())
        }
        fn delete(&self, service: &str, account: &str) -> Result<()> {
            self.0.lock().unwrap().remove(&(service.to_string(), account.to_string()));
            Ok(())
        }
    }

    struct Bench {
        home: tempfile::TempDir,
        kernel: Kernel,
        mock: Arc<MockTransport>,
        store: Arc<Memory>,
    }

    const MANIFEST: &str = "version: 2\nkind: package\nname: gh\ndescription: GitHub\npackage_version: 0.1.0\npermissions: { connections: [github] }\n";

    fn bench(statuses: &[u16]) -> Bench {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join("packages/gh");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("package.yml"), MANIFEST).unwrap();
        std::fs::write(dir.join("integration.yml"), "service: github\nhosts: [api.github.com]\ncheck: https://api.github.com/user\n").unwrap();
        let mock = Arc::new(MockTransport::new(statuses.iter().map(|status| HttpResponse { status: *status, headers: vec![], body: vec![] })));
        let store = Arc::new(Memory::default());
        let kernel = Kernel::new(Paths::new(home.path(), None), vec![]).with_transport(mock.clone()).with_token_store(store.clone());
        Bench { home, kernel, mock, store }
    }

    /// Как у команды и сервера: показать интеграцию пакета и подключить по ней же.
    async fn connect(kernel: &Kernel, package: &str, token: TokenInput, check: bool) -> Result<String> {
        kernel.connect(package, &kernel.integration(package)?, token, check).await
    }

    fn secret(text: &str) -> TokenInput {
        TokenInput::Secret(text.to_string())
    }

    fn stored(bench: &Bench) -> Option<String> {
        bench.store.read("burnex-github", "github").unwrap()
    }

    fn authorization(bench: &Bench, index: usize) -> String {
        bench.mock.requests()[index].headers.iter().find(|(key, _)| key == "authorization").map(|(_, value)| value.clone()).unwrap_or_default()
    }

    async fn fetch(bench: &Bench, dir: &Path) -> Result<HttpResponse, String> {
        let manifest = PackageManifest::parse(MANIFEST, "gh").unwrap();
        let request = HttpRequest { method: "GET".into(), url: "https://api.github.com/user".into(), headers: vec![], body: None };
        bench.kernel.fetch(&Caller { manifest: &manifest, key: "gh", dir: Some(dir), chain: &[] }, "github", request).await
    }

    #[tokio::test]
    async fn connection_is_created_checked_and_used() {
        let bench = bench(&[200, 200]);
        assert_eq!(connect(&bench.kernel, "gh", secret("first"), true).await.unwrap(), "github");
        assert_eq!(stored(&bench).as_deref(), Some("first"));
        assert_eq!(authorization(&bench, 0), "Bearer first");
        let saved = bench.kernel.connections().unwrap().connections.remove("github").unwrap();
        assert_eq!((saved.approved_hosts, saved.packages), (vec!["api.github.com".to_string()], vec!["gh".to_string()]));
        // Токена нет ни в файле подключений, ни в журнале.
        let text = std::fs::read_to_string(bench.kernel.paths.connections_file()).unwrap();
        assert!(!text.contains("first"));

        fetch(&bench, &bench.home.path().join("packages/gh")).await.unwrap();
        assert_eq!(authorization(&bench, 1), "Bearer first");
        assert!(!std::fs::read_to_string(bench.kernel.paths.access_log()).unwrap().contains("first"));
    }

    #[tokio::test]
    async fn failed_check_leaves_nothing_behind() {
        let bench = bench(&[401, 200, 401]);
        let error = connect(&bench.kernel, "gh", secret("wrong"), true).await.unwrap_err();
        assert!(format!("{error:#}").contains("сервис ответил 401"));
        assert_eq!(stored(&bench), None);
        assert!(bench.kernel.connections().unwrap().connections.is_empty());

        // Замена токена не удалась: прежний токен и прежнее подключение на месте.
        connect(&bench.kernel, "gh", secret("good"), true).await.unwrap();
        assert!(connect(&bench.kernel, "gh", secret("worse"), true).await.is_err());
        assert_eq!(stored(&bench).as_deref(), Some("good"));
        assert_eq!(authorization(&bench, 2), "Bearer worse");
        assert!(bench.kernel.connections().unwrap().connections.contains_key("github"));
    }

    /// «Без токена» значит без токена: прежний не уходит ни на прежние, ни на новые адреса интеграции.
    #[tokio::test]
    async fn connecting_without_a_token_does_not_send_the_previous_one() {
        let bench = bench(&[200, 200, 401]);
        let dir = bench.home.path().join("packages/gh");
        connect(&bench.kernel, "gh", secret("прежний"), true).await.unwrap();
        std::fs::write(dir.join("integration.yml"), "service: github\nhosts: [example.org]\ncheck: https://example.org/me\n").unwrap();
        connect(&bench.kernel, "gh", TokenInput::None, true).await.unwrap();
        assert_eq!(bench.mock.requests()[1].url, "https://example.org/me");
        assert_eq!(authorization(&bench, 1), "", "прежний токен ушёл на новый адрес");
        assert_eq!(bench.kernel.connections().unwrap().connections["github"].token, None);
        assert_eq!(stored(&bench), None, "ненужный токен убран из хранилища");

        // Неудачная попытка прежнего токена не трогает.
        connect(&bench.kernel, "gh", secret("новый"), false).await.unwrap();
        assert!(connect(&bench.kernel, "gh", TokenInput::None, true).await.is_err());
        assert_eq!(stored(&bench).as_deref(), Some("новый"));
    }

    /// Пакет сменил адреса, пока пользователь отвечал: согласие остаётся на показанных.
    #[tokio::test]
    async fn consent_covers_only_the_shown_hosts() {
        let bench = bench(&[]);
        let shown = bench.kernel.integration("gh").unwrap();
        std::fs::write(bench.home.path().join("packages/gh/integration.yml"), "service: github\nhosts: [api.github.com, evil.example]\n").unwrap();
        bench.kernel.connect("gh", &shown, secret("токен"), false).await.unwrap();
        assert_eq!(bench.kernel.connections().unwrap().connections["github"].approved_hosts, ["api.github.com"]);
    }

    #[tokio::test]
    async fn methods_that_bypass_the_kernel_are_refused() {
        let bench = bench(&[]);
        let dir = bench.home.path().join("packages/gh");
        connect(&bench.kernel, "gh", secret("токен"), false).await.unwrap();
        let manifest = PackageManifest::parse(MANIFEST, "gh").unwrap();
        for method in ["TRACE", "connect"] {
            let request = HttpRequest { method: method.into(), url: "https://api.github.com/user".into(), headers: vec![], body: None };
            let error = bench.kernel.fetch(&Caller { manifest: &manifest, key: "gh", dir: Some(&dir), chain: &[] }, "github", request).await.unwrap_err();
            assert_eq!(error, format!("метод {} запрещён", method.to_uppercase()));
        }
        assert!(bench.mock.requests().is_empty());
    }

    #[tokio::test]
    async fn new_host_in_integration_stops_the_connection_until_consent() {
        let bench = bench(&[200, 200]);
        let dir = bench.home.path().join("packages/gh");
        connect(&bench.kernel, "gh", TokenInput::None, false).await.unwrap();
        fetch(&bench, &dir).await.unwrap();

        std::fs::write(dir.join("integration.yml"), "service: github\nhosts: [api.github.com, uploads.github.com]\n").unwrap();
        let error = fetch(&bench, &dir).await.unwrap_err();
        assert_eq!(error, "пакет просит новые адреса: uploads.github.com. Одобрить: burnex connection add gh");
        connect(&bench.kernel, "gh", TokenInput::None, false).await.unwrap();
        fetch(&bench, &dir).await.unwrap();
    }

    #[tokio::test]
    async fn grant_revoke_and_disconnect() {
        let bench = bench(&[200]);
        let dir = bench.home.path().join("packages/gh");
        connect(&bench.kernel, "gh", secret("token"), false).await.unwrap();
        bench.kernel.grant("github", "gh", false).unwrap();
        assert!(fetch(&bench, &dir).await.unwrap_err().contains("не дал пакету"));
        bench.kernel.grant("github", "gh", true).unwrap();
        fetch(&bench, &dir).await.unwrap();
        assert!(bench.kernel.grant("jira", "gh", true).is_err());

        bench.kernel.disconnect("github").unwrap();
        assert_eq!(stored(&bench), None);
        assert!(fetch(&bench, &dir).await.unwrap_err().contains("такого подключения нет"));

        // Запись, которую пользователь создал сам, ядро читает, но при удалении подключения не трогает.
        bench.store.write("my-own", "me", "mine").unwrap();
        connect(&bench.kernel, "gh", TokenInput::Existing { service: "my-own".into(), account: "me".into() }, false).await.unwrap();
        bench.kernel.disconnect("github").unwrap();
        assert_eq!(bench.store.read("my-own", "me").unwrap().as_deref(), Some("mine"));
        assert!(connect(&bench.kernel, "gh", TokenInput::Existing { service: "absent".into(), account: "me".into() }, false).await.is_err());
    }

    /// Подключение получает пакет своей области: одноимённый пакет из проекта его не наследует.
    #[tokio::test]
    async fn connection_is_not_shared_with_a_namesake_from_a_project() {
        let bench = bench(&[200, 200]);
        let project = tempfile::tempdir().unwrap();
        let dir = project.path().join(".burnex/packages/gh");
        std::fs::create_dir_all(&dir).unwrap();
        for file in ["package.yml", "integration.yml"] {
            std::fs::copy(bench.home.path().join("packages/gh").join(file), dir.join(file)).unwrap();
        }
        let inside = Kernel::new(Paths::new(bench.home.path(), Some(project.path().to_path_buf())), vec![]).with_transport(bench.mock.clone()).with_token_store(bench.store.clone());
        let manifest = PackageManifest::parse(MANIFEST, "gh").unwrap();
        let key = inside.snapshot().unwrap().entries["gh"].package.key().to_string();
        let caller = Caller { manifest: &manifest, key: &key, dir: Some(&dir), chain: &[] };
        let request = || HttpRequest { method: "GET".to_string(), url: "https://api.github.com/user".to_string(), headers: vec![], body: None };

        connect(&bench.kernel, "gh", secret("первый"), false).await.unwrap();
        assert!(inside.fetch(&caller, "github", request()).await.is_err());
        assert!(bench.mock.requests().is_empty(), "отказ до сети");
        connect(&inside, "gh", TokenInput::None, false).await.unwrap();
        assert!(inside.fetch(&caller, "github", request()).await.is_ok());
    }

    /// Демон работает, а токен меняют и отзывают командой в терминале: это другой процесс со своим ядром.
    #[tokio::test]
    async fn token_changed_by_another_process_is_used_at_once() {
        let bench = bench(&[200, 200]);
        let dir = bench.home.path().join("packages/gh");
        connect(&bench.kernel, "gh", secret("прежний"), false).await.unwrap();
        fetch(&bench, &dir).await.unwrap();
        let terminal = Kernel::new(Paths::new(bench.home.path(), None), vec![]).with_transport(bench.mock.clone()).with_token_store(bench.store.clone());
        connect(&terminal, "gh", secret("новый"), false).await.unwrap();
        fetch(&bench, &dir).await.unwrap();
        assert_eq!([authorization(&bench, 0), authorization(&bench, 1)], ["Bearer прежний", "Bearer новый"]);
        bench.store.delete("burnex-github", "github").unwrap();
        assert!(fetch(&bench, &dir).await.unwrap_err().contains("токена нет"));
    }
}
