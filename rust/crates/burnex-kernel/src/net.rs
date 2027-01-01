//! Сетевой вызов ядра: единственный путь пакета в сеть.
//!
//! Порядок проверок: пакет просил подключение в манифесте, подключение есть,
//! пользователь дал его этому пакету. Затем каждый адрес, включая каждое
//! перенаправление: https и одобренный хост. Авторизацию подставляет ядро.

use std::collections::VecDeque;
use std::future::Future;
use std::net::{IpAddr, SocketAddr};
use std::path::Path;
use std::pin::Pin;
use std::sync::{Arc, Mutex, OnceLock};

use burnex_manifest::{Auth, Connection, ConnectionsFile, Integration, PackageManifest, TokenSource};
use reqwest::Url;

use crate::access::Verdict;
use crate::registry::Kernel;
use crate::tokens::{SystemStore, TokenStore};

const MAX_REDIRECTS: usize = 5;
const MAX_BODY_BYTES: usize = 5 * 1024 * 1024;
/// Заголовки, которые ставит только ядро. От пакета они выбрасываются.
const KERNEL_HEADERS: &[&str] = &["authorization", "proxy-authorization", "cookie", "host"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpRequest {
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<Vec<u8>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

/// Кто обращается к ядру: пакет и цепочка тех, кто его вызвал.
pub struct Caller<'a> {
    pub manifest: &'a PackageManifest,
    /// Ключ пакета на этой машине: ему, а не имени, выдано подключение.
    pub key: &'a str,
    /// Папка пакета: в ней лежит его интеграция.
    pub dir: Option<&'a Path>,
    pub chain: &'a [String],
}

type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Один запрос без перенаправлений: их разбирает ядро.
pub trait Transport: Send + Sync {
    fn send<'a>(&'a self, request: &'a HttpRequest) -> BoxFuture<'a, Result<HttpResponse, String>>;
}

pub(crate) struct RealTransport {
    lookup: Lookup,
    /// Создаётся при первом запросе: большинству команд сеть не нужна.
    client: OnceLock<reqwest::Client>,
}

impl RealTransport {
    pub(crate) fn new() -> Self {
        Self::with_lookup(|name| Box::pin(async move { Ok(tokio::net::lookup_host((name.as_str(), 0)).await?.collect()) }))
    }

    fn with_lookup(lookup: Lookup) -> Self {
        Self { lookup, client: OnceLock::new() }
    }

    fn client(&self) -> &reqwest::Client {
        self.client.get_or_init(|| {
            reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .dns_resolver(Arc::new(PublicResolver { lookup: self.lookup }))
                .user_agent(concat!("burnex/", env!("CARGO_PKG_VERSION")))
                .build()
                .expect("сетевой клиент")
        })
    }
}

impl Transport for RealTransport {
    fn send<'a>(&'a self, request: &'a HttpRequest) -> BoxFuture<'a, Result<HttpResponse, String>> {
        Box::pin(async move {
            let method = reqwest::Method::from_bytes(request.method.as_bytes()).map_err(|_| "метод не разобран".to_string())?;
            let mut builder = self.client().request(method, &request.url);
            for (key, value) in &request.headers {
                builder = builder.header(key, value);
            }
            if let Some(body) = &request.body {
                builder = builder.body(body.clone());
            }
            let mut response = builder.send().await.map_err(|error| format!("сеть: {}", chain(&error)))?;
            let status = response.status().as_u16();
            let headers = response.headers().iter().map(|(key, value)| (key.to_string(), String::from_utf8_lossy(value.as_bytes()).into_owned())).collect();
            let mut body = Vec::new();
            while let Some(chunk) = response.chunk().await.map_err(|error| format!("ответ не прочитан: {}", chain(&error)))? {
                if body.len() + chunk.len() > MAX_BODY_BYTES {
                    return Err(format!("ответ больше {} МБ", MAX_BODY_BYTES / 1024 / 1024));
                }
                body.extend_from_slice(&chunk);
            }
            Ok(HttpResponse { status, headers, body })
        })
    }
}

/// Причина сетевой ошибки целиком: reqwest прячет её в цепочке источников.
fn chain(error: &dyn std::error::Error) -> String {
    let mut text = error.to_string();
    let mut source = error.source();
    while let Some(inner) = source {
        text = format!("{text}: {inner}");
        source = inner.source();
    }
    text
}

/// Разрешение имён, которое не отдаёт адреса локальных и частных сетей.
/// Одобренное имя не должно привести пакет во внутреннюю сеть пользователя.
/// Адрес, одобренный цифрами (`127.0.0.1:9443`), сюда не попадает: его пользователь назвал сам.
struct PublicResolver {
    lookup: Lookup,
}

/// Поиск адресов имени: система, в тестах — заданный ответ.
type Lookup = fn(String) -> BoxFuture<'static, std::io::Result<Vec<SocketAddr>>>;

impl reqwest::dns::Resolve for PublicResolver {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        let lookup = self.lookup;
        Box::pin(async move {
            let found = lookup(name.as_str().to_string()).await?;
            let public: Vec<SocketAddr> = found.into_iter().filter(|address| !is_private(address.ip())).collect();
            if public.is_empty() {
                return Err(format!("имя {} ведёт в локальную или частную сеть", name.as_str()).into());
            }
            Ok(Box::new(public.into_iter()) as reqwest::dns::Addrs)
        })
    }
}

fn is_private(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(v4) => {
            let [first, second, ..] = v4.octets();
            let shared = first == 100 && (second & 0xc0) == 64;
            // Нулевая сеть, групповые и зарезервированные адреса: сервиса в интернете там нет.
            let special = first == 0 || first >= 224;
            special || v4.is_private() || v4.is_loopback() || v4.is_link_local() || shared
        }
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => is_private(IpAddr::V4(v4)),
            None => {
                let [first, second, .., high, low] = v6.segments();
                // NAT64 (64:ff9b::/96) ведёт на адрес IPv4, записанный в конце.
                if (first, second) == (0x64, 0xff9b) {
                    return is_private(IpAddr::V4((u32::from(high) << 16 | u32::from(low)).into()));
                }
                v6.is_loopback() || v6.is_unspecified() || v6.is_multicast() || (first & 0xfe00) == 0xfc00 || (first & 0xff80) == 0xfe80
            }
        },
    }
}

/// Заготовленные ответы вместо сети: проверка пакета без настоящего сервиса.
#[derive(Default)]
pub struct MockTransport {
    answers: Mutex<VecDeque<HttpResponse>>,
    requests: Mutex<Vec<HttpRequest>>,
}

impl MockTransport {
    pub fn new(answers: impl IntoIterator<Item = HttpResponse>) -> Self {
        Self { answers: Mutex::new(answers.into_iter().collect()), requests: Mutex::default() }
    }

    /// Запросы, которые дошли до транспорта, в порядке отправки.
    pub fn requests(&self) -> Vec<HttpRequest> {
        self.requests.lock().unwrap().clone()
    }
}

impl Transport for MockTransport {
    fn send<'a>(&'a self, request: &'a HttpRequest) -> BoxFuture<'a, Result<HttpResponse, String>> {
        Box::pin(async move {
            self.requests.lock().unwrap().push(request.clone());
            self.answers.lock().unwrap().pop_front().ok_or_else(|| "заготовленные ответы кончились".to_string())
        })
    }
}

pub(crate) struct Net {
    transport: Arc<dyn Transport>,
    pub(crate) store: Arc<dyn TokenStore>,
}

impl Net {
    pub(crate) fn new() -> Self {
        Self { transport: Arc::new(RealTransport::new()), store: Arc::new(SystemStore) }
    }
}

/// Адрес годится, только если это https и пользователь одобрил его для подключения.
/// Нестандартный порт должен быть одобрен явно.
fn check_url(connection: &Connection, url: &str) -> Result<Url, String> {
    let parsed = Url::parse(url).map_err(|_| "адрес не разобран".to_string())?;
    if parsed.scheme() != "https" {
        return Err("разрешён только https".to_string());
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("логин и пароль в адресе запрещены".to_string());
    }
    let host = parsed.host_str().unwrap_or_default().to_ascii_lowercase();
    let wanted = match parsed.port() {
        Some(port) => format!("{host}:{port}"),
        None => host,
    };
    if !connection.approved_hosts.contains(&wanted) {
        return Err(format!("адрес {wanted} не одобрен для подключения"));
    }
    Ok(parsed)
}

impl Kernel {
    /// Подключения пользователя. Читаются при каждом обращении: отозванное подключение перестаёт работать сразу.
    pub fn connections(&self) -> anyhow::Result<ConnectionsFile> {
        let file = self.paths.connections_file();
        match std::fs::read_to_string(&file) {
            Ok(text) => ConnectionsFile::parse(&text),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(ConnectionsFile::default()),
            Err(error) => Err(anyhow::anyhow!("не прочитан {}: {error}", file.display())),
        }
    }

    /// Ядро с другим транспортом: заготовленные ответы вместо сети.
    pub fn with_transport(mut self, transport: Arc<dyn Transport>) -> Self {
        self.net.transport = transport;
        self
    }

    /// Ядро с другим хранилищем токенов.
    pub fn with_token_store(mut self, store: Arc<dyn TokenStore>) -> Self {
        self.net.store = store;
        self
    }

    /// Токен читается на каждый запрос: заменить или отозвать его может и другой процесс — команда
    /// в терминале при работающем демоне.
    fn token(&self, source: &TokenSource) -> Result<String, String> {
        match source {
            TokenSource::Env(name) => std::env::var(name).map_err(|_| format!("переменная окружения {name} не задана")),
            TokenSource::Keychain { service, account } => match self.net.store.read(service, account) {
                Ok(Some(token)) => Ok(token),
                Ok(None) => Err("токена нет в хранилище".to_string()),
                Err(error) => Err(format!("{error:#}")),
            },
        }
    }

    /// Значение секрета, который пользователь завёл в файле подключений.
    /// Право пакета на него проверяет вызывающий.
    pub fn secret(&self, name: &str) -> Result<String, String> {
        let file = self.connections().map_err(|error| format!("{error:#}"))?;
        let source = file.secrets.get(name).ok_or_else(|| format!("секрет «{name}» не заведён: раздел secrets в {}", self.paths.connections_file().display()))?;
        self.token(source)
    }

    /// Запрос пакета через подключение. Отказ и успех пишутся в журнал обращений.
    pub async fn fetch(&self, caller: &Caller<'_>, connection: &str, request: HttpRequest) -> Result<HttpResponse, String> {
        let method = request.method.to_ascii_uppercase();
        let target = format!("{connection} {method} {}", request.url);
        let package = caller.manifest.name.as_str();
        let version = caller.manifest.package_version.to_string();
        let record = |verdict: Verdict, reason: &str| self.access.record(package, &version, caller.chain, "http", &target, verdict, reason);
        match self.fetch_checked(caller, connection, &method, request).await {
            Ok(response) => {
                record(Verdict::Allowed, &format!("статус {}, {} байт", response.status, response.body.len()));
                Ok(response)
            }
            Err(Refusal::Denied(reason)) => {
                record(Verdict::Denied, &reason);
                Err(reason)
            }
            Err(Refusal::Failed(reason)) => {
                record(Verdict::Failed, &reason);
                Err(reason)
            }
        }
    }

    async fn fetch_checked(&self, caller: &Caller<'_>, name: &str, method: &str, request: HttpRequest) -> Result<HttpResponse, Refusal> {
        let deny = |reason: &str| Refusal::Denied(reason.to_string());
        let manifest = caller.manifest;
        if !manifest.permissions.connections.iter().any(|asked| asked == name) {
            return Err(deny("пакет не просил это подключение в манифесте"));
        }
        // TRACE возвращает запрос вместе с токеном, CONNECT открывает туннель мимо проверки адреса.
        if matches!(method, "TRACE" | "CONNECT") {
            return Err(Refusal::Denied(format!("метод {method} запрещён")));
        }
        let mut connections = self.connections().map_err(|error| Refusal::Failed(format!("{error:#}")))?;
        let Some(connection) = connections.connections.remove(name) else { return Err(deny("такого подключения нет")) };
        if !connection.packages.iter().any(|known| known == caller.key) {
            return Err(deny("пользователь не дал пакету это подключение"));
        }
        // Новая версия пакета просит адрес, которого пользователь не одобрял: подключение
        // не работает для пакета целиком, пока пользователь не согласится заново.
        if let Some(integration) = caller.dir.and_then(|dir| read_integration(dir).transpose()) {
            let integration = integration.map_err(|error| Refusal::Failed(format!("{error:#}")))?;
            let fresh: Vec<&str> = integration.hosts.iter().filter(|host| integration.service == name && !connection.approved_hosts.contains(host)).map(String::as_str).collect();
            if !fresh.is_empty() {
                return Err(Refusal::Denied(format!("пакет просит новые адреса: {}. Одобрить: burnex connection add {}", fresh.join(", "), manifest.name)));
            }
        }
        self.send_checked(&connection, method, request).await
    }

    /// Запрос через подключение: каждый адрес, включая каждое перенаправление, проверяется,
    /// авторизацию ставит ядро.
    pub(crate) async fn send_checked(&self, connection: &Connection, method: &str, request: HttpRequest) -> Result<HttpResponse, Refusal> {
        let deny = |reason: &str| Refusal::Denied(reason.to_string());
        let mut headers: Vec<(String, String)> = request.headers.into_iter().filter(|(key, _)| !KERNEL_HEADERS.contains(&key.to_ascii_lowercase().as_str())).collect();
        let mut url = check_url(connection, &request.url).map_err(Refusal::Denied)?;
        if let Some(source) = &connection.token {
            let token = self.token(source).map_err(Refusal::Failed)?;
            match connection.auth {
                Auth::Bearer => headers.push(("authorization".to_string(), format!("Bearer {token}"))),
            }
        }
        let mut outgoing = HttpRequest { method: method.to_string(), url: url.to_string(), headers, body: request.body };
        for _ in 0..=MAX_REDIRECTS {
            let response = self.net.transport.send(&outgoing).await.map_err(Refusal::Failed)?;
            if !(300..400).contains(&response.status) || response.status == 304 {
                return Ok(response);
            }
            let location = response.headers.iter().find(|(key, _)| key.eq_ignore_ascii_case("location")).map(|(_, value)| value.as_str());
            let Some(next) = location.and_then(|location| url.join(location).ok()) else { return Err(deny("перенаправление без адреса")) };
            // Следующий адрес проверяется так же, как первый: токен не уйдёт на неодобренный хост.
            url = check_url(connection, next.as_str()).map_err(|reason| Refusal::Denied(format!("перенаправление на {}: {reason}", next.host_str().unwrap_or_default())))?;
            if response.status != 307 && response.status != 308 {
                outgoing.method = "GET".to_string();
                outgoing.body = None;
            }
            outgoing.url = url.to_string();
        }
        Err(deny("слишком много перенаправлений"))
    }
}

/// Интеграция пакета, если она у него есть.
pub(crate) fn read_integration(dir: &Path) -> anyhow::Result<Option<Integration>> {
    match std::fs::read_to_string(dir.join("integration.yml")) {
        Ok(text) => Integration::parse(&text).map(Some),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(anyhow::anyhow!("не прочитан integration.yml: {error}")),
    }
}

pub(crate) enum Refusal {
    /// Ядро не пустило запрос.
    Denied(String),
    /// Запрос разрешён, но не удался.
    Failed(String),
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::Paths;

    fn manifest(connections: &str) -> PackageManifest {
        let text = format!("version: 2\nkind: package\nname: gh\ndescription: Тест\npackage_version: 0.1.0\npermissions: {{ connections: [{connections}] }}\n");
        PackageManifest::parse(&text, "gh").unwrap()
    }

    fn answer(status: u16, location: Option<&str>) -> HttpResponse {
        let headers = location.map(|to| vec![("Location".to_string(), to.to_string())]).unwrap_or_default();
        HttpResponse { status, headers, body: b"ok".to_vec() }
    }

    fn get(url: &str) -> HttpRequest {
        HttpRequest { method: "get".into(), url: url.into(), headers: vec![("Authorization".into(), "Bearer подделка".into()), ("Accept".into(), "x".into())], body: None }
    }

    struct Bench {
        _home: tempfile::TempDir,
        kernel: Kernel,
        mock: Arc<MockTransport>,
    }

    fn bench(answers: Vec<HttpResponse>) -> Bench {
        let home = tempfile::tempdir().unwrap();
        let mock = Arc::new(MockTransport::new(answers));
        let kernel = Kernel::new(Paths::new(home.path(), None), vec![]).with_transport(mock.clone());
        std::fs::create_dir_all(home.path().join("kernel")).unwrap();
        // Переменная окружения с именем, которое есть у любого процесса теста.
        let connections = "version: 1\nconnections:\n  github:\n    token: { env: PATH }\n    approved_hosts: [api.github.com, 'git.example.com:8443']\n    packages: [gh]\n  private:\n    approved_hosts: [api.github.com]\n    packages: [other]\n";
        std::fs::write(kernel.paths.connections_file(), connections).unwrap();
        Bench { _home: home, kernel, mock }
    }

    async fn fetch(bench: &Bench, manifest: &PackageManifest, connection: &str, url: &str) -> Result<HttpResponse, String> {
        bench.kernel.fetch(&Caller { manifest, key: &manifest.name, dir: None, chain: &[] }, connection, get(url)).await
    }

    #[tokio::test]
    async fn allowed_request_gets_kernel_authorization() {
        let bench = bench(vec![answer(200, None)]);
        let response = fetch(&bench, &manifest("github"), "github", "https://api.github.com/user").await.unwrap();
        assert_eq!(response.status, 200);
        let sent = &bench.mock.requests()[0];
        assert_eq!(sent.method, "GET");
        let auth: Vec<&str> = sent.headers.iter().filter(|(key, _)| key.eq_ignore_ascii_case("authorization")).map(|(_, value)| value.as_str()).collect();
        assert_eq!(auth, [format!("Bearer {}", std::env::var("PATH").unwrap())]);
        assert!(sent.headers.iter().any(|(key, _)| key == "Accept"));
        let journal = std::fs::read_to_string(bench.kernel.paths.access_log()).unwrap();
        assert!(journal.contains("\"verdict\":\"allowed\"") && !journal.contains(&std::env::var("PATH").unwrap()));
    }

    #[tokio::test]
    async fn refusals_never_reach_the_network() {
        let bench = bench(vec![]);
        let gh = manifest("github");
        let cases = [
            (fetch(&bench, &gh, "jira", "https://api.github.com/").await, "не просил это подключение"),
            (fetch(&bench, &manifest("github, nowhere"), "nowhere", "https://api.github.com/").await, "такого подключения нет"),
            (fetch(&bench, &manifest("private"), "private", "https://api.github.com/").await, "не дал пакету"),
            (fetch(&bench, &gh, "github", "https://example.com/").await, "адрес example.com не одобрен"),
            (fetch(&bench, &gh, "github", "http://api.github.com/").await, "только https"),
            (fetch(&bench, &gh, "github", "https://api.github.com:8443/").await, "адрес api.github.com:8443 не одобрен"),
            (fetch(&bench, &gh, "github", "https://git.example.com/").await, "адрес git.example.com не одобрен"),
            (fetch(&bench, &gh, "github", "https://me:pw@api.github.com/").await, "логин и пароль"),
            (fetch(&bench, &gh, "github", "https://api.github.com.evil.io/").await, "не одобрен"),
        ];
        for (result, expected) in cases {
            assert!(result.unwrap_err().contains(expected), "{expected}");
        }
        assert!(bench.mock.requests().is_empty());
        let journal = std::fs::read_to_string(bench.kernel.paths.access_log()).unwrap();
        assert_eq!(journal.lines().filter(|line| line.contains("\"verdict\":\"denied\"")).count(), 9);
    }

    #[tokio::test]
    async fn redirect_is_checked_like_the_first_address() {
        let bench = bench(vec![answer(302, Some("/next")), answer(307, Some("https://git.example.com:8443/x")), answer(302, Some("https://codeload.github.com/zip"))]);
        let error = fetch(&bench, &manifest("github"), "github", "https://api.github.com/a").await.unwrap_err();
        assert_eq!(error, "перенаправление на codeload.github.com: адрес codeload.github.com не одобрен для подключения");
        let urls: Vec<String> = bench.mock.requests().into_iter().map(|request| request.url).collect();
        assert_eq!(urls, ["https://api.github.com/a", "https://api.github.com/next", "https://git.example.com:8443/x"]);
    }

    #[tokio::test]
    async fn a_name_leading_into_a_private_network_is_never_connected() {
        // Имя из двух адресов: частный отбрасывается, остаётся внешний.
        let resolver = PublicResolver { lookup: |_| Box::pin(async { Ok(vec!["10.0.0.7:0".parse().unwrap(), "1.1.1.1:0".parse().unwrap()]) }) };
        let found: Vec<SocketAddr> = reqwest::dns::Resolve::resolve(&resolver, "mixed.example.com".parse().unwrap()).await.unwrap().collect();
        assert_eq!(found, ["1.1.1.1:0".parse().unwrap()]);

        // Имя ведёт на слушающий порт этой машины: клиент обязан отказать, не соединяясь.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let transport = RealTransport::with_lookup(|_| Box::pin(async { Ok(vec!["127.0.0.1:0".parse().unwrap()]) }));
        let request = HttpRequest { method: "GET".into(), url: format!("http://inner.example.com:{port}/"), headers: vec![], body: None };
        let error = transport.send(&request).await.unwrap_err();
        assert!(error.contains("ведёт в локальную или частную сеть"), "{error}");
        assert_eq!(listener.accept().unwrap_err().kind(), std::io::ErrorKind::WouldBlock);
    }

    #[test]
    fn private_addresses_are_recognized() {
        for address in ["127.0.0.1", "10.1.2.3", "192.168.0.1", "172.16.5.5", "169.254.169.254", "100.64.0.1", "0.0.0.0", "::1", "0.1.2.3", "224.0.0.1", "240.0.0.1", "255.255.255.255", "fc00::1", "fe80::1", "fec0::1", "ff02::1", "::ffff:10.0.0.1", "64:ff9b::a00:1"] {
            assert!(is_private(address.parse().unwrap()), "{address}");
        }
        for address in ["140.82.112.5", "1.1.1.1", "2606:4700::1111", "64:ff9b::101:101"] {
            assert!(!is_private(address.parse().unwrap()), "{address}");
        }
    }
}
