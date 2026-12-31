//! Песочница на настоящих пакетах. Повторяет проверки прототипа: сеть только
//! через ядро, права, сбои, вызов между пакетами, замена версии на ходу.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use burnex_kernel::{Grant, HttpRequest, HttpResponse, Kernel, MockTransport, PartKind, Paths, Transport};
use burnex_sandbox::{Sandbox, WebRequest};

fn rust_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap()
}

/// Собирает пакет и возвращает путь к компоненту. Сборки идут по одной.
fn wasm(dir: &str, feature: Option<&str>) -> PathBuf {
    static BUILD: Mutex<()> = Mutex::new(());
    let _guard = BUILD.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let source = rust_dir().join(dir);
    let target = feature.map(|feature| format!("target-{feature}")).unwrap_or_else(|| "target".to_string());
    let mut cargo = Command::new("cargo");
    cargo.args(["build", "--quiet", "--release", "--target", "wasm32-wasip2", "--target-dir", &target]).current_dir(&source);
    if let Some(feature) = feature {
        cargo.args(["--features", feature]);
    }
    let output = cargo.output().expect("cargo запускается");
    assert!(output.status.success(), "пакет {dir} не собрался:\n{}", String::from_utf8_lossy(&output.stderr));
    let name = source.file_name().unwrap().to_string_lossy().replace('-', "_");
    source.join(target).join("wasm32-wasip2/release").join(format!("{name}.wasm"))
}

struct Bench {
    home: tempfile::TempDir,
    kernel: Arc<Kernel>,
    sandbox: Sandbox,
}

impl Bench {
    fn new(transport: Option<Arc<dyn Transport>>, connections: &str) -> Self {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::new(home.path(), None);
        std::fs::create_dir_all(home.path().join("kernel")).unwrap();
        std::fs::write(paths.connections_file(), format!("version: 1\nconnections:\n{connections}")).unwrap();
        let kernel = Arc::new(match transport {
            Some(transport) => Kernel::new(paths, vec![]).with_transport(transport),
            None => Kernel::new(paths, vec![]),
        });
        let sandbox = Sandbox::new(kernel.clone()).unwrap();
        Self { home, kernel, sandbox }
    }

    /// Кладёт пакет в домашний каталог и включает его с согласием на права.
    fn install(&self, dir: &str, feature: Option<&str>, edit: impl Fn(String) -> String) -> &Self {
        let source = rust_dir().join(dir);
        let name = source.file_name().unwrap().to_string_lossy().into_owned();
        let target = self.home.path().join("packages").join(&name);
        std::fs::create_dir_all(&target).unwrap();
        let manifest = edit(std::fs::read_to_string(source.join("package.yml")).unwrap());
        let manifest = manifest.lines().map(|line| if line.starts_with("wasm:") { format!("wasm: {name}.wasm") } else { line.to_string() }).collect::<Vec<_>>().join("\n");
        std::fs::write(target.join("package.yml"), manifest).unwrap();
        self.replace(&name, &wasm(dir, feature));
        self.kernel.enable(&name, Grant { permissions: true, native: false }).unwrap();
        self
    }

    fn replace(&self, name: &str, file: &Path) {
        std::fs::copy(file, self.home.path().join("packages").join(name).join(format!("{name}.wasm"))).unwrap();
    }

    async fn run(&self, package: &str, command: &str, input: &str) -> Result<String, String> {
        self.sandbox.run(package, PartKind::Command, command, input).await.map_err(|error| format!("{error:#}"))
    }

    fn journal(&self) -> Vec<serde_json::Value> {
        let text = std::fs::read_to_string(self.kernel.paths.access_log()).unwrap_or_default();
        text.lines().map(|line| serde_json::from_str(line).unwrap()).collect()
    }
}

fn json(status: u16, body: &str) -> HttpResponse {
    HttpResponse { status, headers: vec![], body: body.as_bytes().to_vec() }
}

const GITHUB: &str = "  github:\n    token: { env: PATH }\n    approved_hosts: [api.github.com]\n    packages: [github, probe]\n";

#[tokio::test(flavor = "multi_thread")]
async fn network_goes_only_through_the_kernel() {
    let mock = Arc::new(MockTransport::new([json(200, r#"{"login":"octocat"}"#), json(200, "{}"), json(302, "")]));
    let bench = Bench::new(Some(mock.clone()), GITHUB);
    bench.install("packages/github", None, |text| text).install("fixtures/probe", None, |text| text);

    assert_eq!(bench.run("github", "whoami", "").await.unwrap(), "octocat");
    assert!(bench.run("probe", "foreign", "").await.unwrap().starts_with("ОТКЛОНЕНО: адрес example.com не одобрен"));
    assert!(bench.run("probe", "plain-http", "").await.unwrap().starts_with("ОТКЛОНЕНО: разрешён только https"));
    assert!(bench.run("probe", "other-connection", "").await.unwrap().starts_with("ОТКЛОНЕНО: пакет не просил это подключение"));
    assert!(bench.run("probe", "smuggle-token", "").await.unwrap().starts_with("ПРОШЛО: статус 200"));
    assert!(bench.run("probe", "redirect", "").await.unwrap().starts_with("ОТКЛОНЕНО: перенаправление без адреса"));

    // До транспорта дошли три запроса, и авторизацию в каждом поставило ядро.
    let sent = mock.requests();
    assert_eq!(sent.len(), 3);
    let token = format!("Bearer {}", std::env::var("PATH").unwrap());
    for request in &sent {
        let auth: Vec<&String> = request.headers.iter().filter(|(key, _)| key.eq_ignore_ascii_case("authorization")).map(|(_, value)| value).collect();
        assert_eq!(auth, [&token]);
    }
    // Необъявленная команда до кода не доходит.
    assert!(bench.run("probe", "secret", "").await.unwrap_err().contains("нет части «secret»"));
}

#[tokio::test(flavor = "multi_thread")]
async fn package_sees_no_files_sockets_or_environment() {
    let bench = Bench::new(None, GITHUB);
    bench.install("fixtures/probe", None, |text| text);
    let files = bench.run("probe", "file", "").await.unwrap();
    assert_eq!(files.lines().filter(|line| line.starts_with("ОТКЛОНЕНО")).count(), 3, "{files}");
    let socket = bench.run("probe", "socket", "").await.unwrap();
    assert!(socket.starts_with("ОТКЛОНЕНО"), "{socket}");
    eprintln!("SOCKET: {socket} FILES: {files}");
    assert!(bench.run("probe", "env", "").await.unwrap().starts_with("ОТКЛОНЕНО"));
    // Попытка открыть сокет дошла до ядра и записана с адресом.
    let sockets: Vec<_> = bench.journal().into_iter().filter(|line| line["kind"] == "socket").collect();
    assert!(sockets.iter().any(|line| line["target"] == "1.1.1.1:443" && line["verdict"] == "denied"), "{sockets:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn faults_stop_the_call_and_nothing_else() {
    // Сервер принимает соединение и молчит: ответа не будет никогда.
    let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = silent.local_addr().unwrap().port();
    let connections = format!("{GITHUB}  hang:\n    approved_hosts: ['127.0.0.1:{port}']\n    packages: [probe]\n");
    let bench = Arc::new(Bench::new(None, &connections));
    bench.install("fixtures/probe", None, |text| text);
    assert_eq!(bench.run("probe", "ok", "").await.unwrap(), "пакет отвечает");

    let hang_url = format!("https://127.0.0.1:{port}/");
    let cases = [("panic", "", "паника в пакете"), ("loop", "", "превышен предел времени 500 мс"), ("memory", "", "превышен предел памяти 64 МБ"), ("hang", hang_url.as_str(), "превышен предел времени 500 мс")];
    for (command, input, expected) in cases {
        let started = Instant::now();
        let (fault, neighbour) = tokio::join!(bench.run("probe", command, input), async {
            // Сосед зовётся, пока сбойный вызов ещё идёт.
            tokio::time::sleep(Duration::from_millis(50)).await;
            let asked = Instant::now();
            (bench.run("probe", "ok", "").await, asked.elapsed())
        });
        let error = fault.unwrap_err();
        assert!(error.contains(expected), "{command}: {error}");
        assert!(started.elapsed() < Duration::from_millis(1500), "{command}: {:?}", started.elapsed());
        assert_eq!(neighbour.0.unwrap(), "пакет отвечает");
        assert!(neighbour.1 < Duration::from_millis(300), "{command}: сосед ждал {:?}", neighbour.1);
        assert_eq!(bench.run("probe", "ok", "").await.unwrap(), "пакет отвечает");
    }
    let failed = bench.journal().into_iter().filter(|line| line["kind"] == "call" && line["verdict"] == "failed").count();
    assert_eq!(failed, 4);
}

#[tokio::test(flavor = "multi_thread")]
async fn package_calls_library_of_another_package_only_with_permission() {
    let connections = "  github:\n    approved_hosts: [api.github.com]\n    packages: [github]\n";
    let mock = Arc::new(MockTransport::new([json(200, r#"{"login":"octocat"}"#)]));
    let bench = Bench::new(Some(mock.clone()), connections);
    bench.install("packages/github", None, |text| text).install("fixtures/versioned", None, |text| text).install("fixtures/caller", None, |text| text);
    assert_eq!(bench.run("caller", "whoami", "").await.unwrap(), "скрипт видит аккаунт octocat");
    assert_eq!(bench.run("caller", "tag", "").await.unwrap(), "caller видит one");
    let journal = bench.journal();
    // Сеть идёт от имени вызываемого пакета, в цепочке виден вызвавший.
    let http = journal.iter().find(|line| line["kind"] == "http").unwrap();
    assert_eq!((http["package"].as_str(), http["chain"][0].as_str()), (Some("github"), Some("caller")));
    assert!(journal.iter().any(|line| line["kind"] == "package" && line["target"] == "burnex:github/client@0.1.0#whoami" && line["verdict"] == "allowed"));

    // Тот же код без разрешения на пакет github.
    let denied = Bench::new(Some(mock.clone()), connections);
    denied.install("packages/github", None, |text| text).install("fixtures/versioned", None, |text| text);
    denied.install("fixtures/caller", None, |text| text.replace("packages: [github, versioned]", "packages: [versioned]"));
    let error = denied.run("caller", "whoami", "").await.unwrap_err();
    assert!(error.contains("пакету «caller» не разрешён пакет «github»"), "{error}");
    assert_eq!(denied.run("caller", "tag", "").await.unwrap(), "caller видит one");
    assert_eq!(mock.requests().len(), 1);
}

/// Транспорт с барьером: сообщает, что запрос дошёл, и держит ответ, пока его не отпустят.
#[derive(Default)]
struct Held {
    asked: tokio::sync::Notify,
    released: tokio::sync::Notify,
}

impl Transport for Held {
    fn send<'a>(&'a self, _: &'a HttpRequest) -> std::pin::Pin<Box<dyn Future<Output = Result<HttpResponse, String>> + Send + 'a>> {
        Box::pin(async {
            self.asked.notify_one();
            self.released.notified().await;
            Ok(json(200, "{}"))
        })
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn version_is_replaced_while_calls_are_running() {
    let connections = "  slow:\n    approved_hosts: [slow.example.com]\n    packages: [versioned]\n";
    // Обе версии собраны заранее: сборка посреди вызова съела бы его срок.
    let two = wasm("fixtures/versioned", Some("two"));
    let held = Arc::new(Held::default());
    let bench = Arc::new(Bench::new(Some(held.clone()), connections));
    bench.install("fixtures/versioned", None, |text| text).install("fixtures/caller", None, |text| text.replace("packages: [github, versioned]", "packages: [versioned]"));
    assert_eq!(bench.run("caller", "tag", "").await.unwrap(), "caller видит one");

    let running = tokio::spawn({
        let bench = bench.clone();
        async move { bench.run("versioned", "slow", "https://slow.example.com/").await }
    });
    held.asked.notified().await;
    bench.replace("versioned", &two);
    // Новые вызовы сразу идут в новую версию, начатый заканчивается на старой.
    assert_eq!(bench.run("versioned", "tag", "").await.unwrap(), "two");
    assert_eq!(bench.run("caller", "tag", "").await.unwrap(), "caller видит two");
    assert!(!running.is_finished(), "старый вызов кончился раньше замены: перекрытия не было");
    held.released.notify_one();
    assert_eq!(running.await.unwrap().unwrap(), "one");

    // Версия с другим типом функции сломала бы пакет caller: замена отклонена, работает прежняя.
    bench.replace("versioned", &wasm("fixtures/versioned", Some("broken")));
    assert_eq!(bench.run("versioned", "tag", "").await.unwrap(), "two");
    assert_eq!(bench.run("caller", "tag", "").await.unwrap(), "caller видит two");
    let journal = bench.journal();
    let rejected = journal.iter().rev().find(|line| line["kind"] == "load" && line["verdict"] == "failed").unwrap();
    assert!(rejected["reason"].as_str().unwrap().contains("пакет «caller» ждёт burnex:versioned/api@0.1.0#tag() -> string, пакет «versioned» даёт () -> u32"), "{rejected}");

    // Битый файл тоже не заменяет работающую версию.
    std::fs::write(bench.home.path().join("packages/versioned/versioned.wasm"), b"not wasm").unwrap();
    assert_eq!(bench.run("versioned", "tag", "").await.unwrap(), "two");
}

fn only_versioned(text: String) -> String {
    text.replace("packages: [github, versioned]", "packages: [versioned]\n  connections: [slow]")
}

/// Обе половины пары меняют тип функции: по отдельности несовместимы, вместе — рабочие.
#[tokio::test(flavor = "multi_thread")]
async fn incompatible_pair_is_updated_without_a_restart() {
    let (library, script) = (wasm("fixtures/versioned", Some("broken")), wasm("fixtures/caller", Some("broken")));
    for library_first in [true, false] {
        let bench = Bench::new(None, "");
        bench.install("fixtures/versioned", None, |text| text).install("fixtures/caller", None, only_versioned);
        assert_eq!(bench.run("caller", "tag", "").await.unwrap(), "caller видит one");
        let order = if library_first { [("versioned", &library), ("caller", &script)] } else { [("caller", &script), ("versioned", &library)] };
        bench.replace(order[0].0, order[0].1);
        assert_eq!(bench.run("caller", "tag", "").await.unwrap(), "caller видит one", "одна половина не принята: работает прежняя пара");
        bench.replace(order[1].0, order[1].1);
        assert_eq!(bench.run("caller", "tag", "").await.unwrap(), "caller видит 2");
        assert_eq!(bench.run("versioned", "tag", "").await.unwrap(), "broken");
    }
}

/// Отключённый пакет чужую замену не держит.
#[tokio::test(flavor = "multi_thread")]
async fn disabled_dependent_does_not_hold_an_update() {
    let bench = Bench::new(None, "");
    bench.install("fixtures/versioned", None, |text| text).install("fixtures/caller", None, only_versioned);
    bench.run("caller", "tag", "").await.unwrap();
    bench.kernel.disable("caller", true).unwrap();
    bench.replace("versioned", &wasm("fixtures/versioned", Some("broken")));
    assert_eq!(bench.run("versioned", "tag", "").await.unwrap(), "broken");
}

/// Начатая цепочка заканчивается на том, с чем началась; новая не начинается.
#[tokio::test(flavor = "multi_thread")]
async fn chain_survives_disabling_in_the_middle() {
    let connections = "  slow:\n    approved_hosts: [slow.example.com]\n    packages: [caller]\n";
    let held = Arc::new(Held::default());
    let bench = Arc::new(Bench::new(Some(held.clone()), connections));
    bench.install("fixtures/versioned", None, |text| text).install("fixtures/caller", None, only_versioned);
    bench.run("caller", "tag", "").await.unwrap();
    let running = tokio::spawn({
        let bench = bench.clone();
        async move { bench.run("caller", "late", "https://slow.example.com/").await }
    });
    held.asked.notified().await;
    bench.kernel.disable("versioned", true).unwrap();
    assert!(bench.run("caller", "tag", "").await.unwrap_err().contains("отключён"));
    held.released.notify_one();
    assert_eq!(running.await.unwrap().unwrap(), "caller видит one");
}

/// Прежний код не переживает смену согласия: ни сокращение прав, ни удаление пакета.
#[tokio::test(flavor = "multi_thread")]
async fn old_code_does_not_outlive_its_consent() {
    let bench = Bench::new(None, "");
    let granted = Grant { permissions: true, native: false };
    bench.install("fixtures/versioned", None, |text| text);
    assert_eq!(bench.run("versioned", "tag", "").await.unwrap(), "one");
    let folder = bench.home.path().join("packages/versioned");
    let manifest = std::fs::read_to_string(folder.join("package.yml")).unwrap();

    // Права сократили, новый компонент не загружается: старый код со старыми правами не работает.
    std::fs::write(folder.join("package.yml"), manifest.replace("connections: [slow]", "connections: []")).unwrap();
    std::fs::write(folder.join("versioned.wasm"), b"not wasm").unwrap();
    bench.kernel.enable("versioned", granted).unwrap();
    assert!(bench.run("versioned", "tag", "").await.unwrap_err().contains("не загружен"));

    // Пакет удалили и поставили одноимённый сломанный.
    std::fs::write(folder.join("package.yml"), &manifest).unwrap();
    bench.replace("versioned", &wasm("fixtures/versioned", None));
    bench.kernel.enable("versioned", granted).unwrap();
    assert_eq!(bench.run("versioned", "tag", "").await.unwrap(), "one");
    bench.kernel.remove("versioned", true).unwrap();
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("package.yml"), &manifest).unwrap();
    std::fs::write(folder.join("versioned.wasm"), b"not wasm").unwrap();
    tokio::time::sleep(Duration::from_millis(5)).await;
    bench.kernel.enable("versioned", granted).unwrap();
    assert!(bench.run("versioned", "tag", "").await.unwrap_err().contains("не загружен"));
}

/// Предел памяти общий на вызов: несколько памятей, каждая в пределе, вместе его превышают.
#[tokio::test(flavor = "multi_thread")]
async fn memory_limit_covers_every_memory_of_a_component() {
    let bench = Bench::new(None, "");
    bench.install("fixtures/versioned", None, |text| text);
    let component = |pages: u32, count: usize| format!("(component (core module $m (memory {pages})) {})", "(core instance (instantiate $m))".repeat(count));
    let file = bench.home.path().join("packages/versioned/versioned.wasm");
    for (text, expected) in [(component(640, 3), "превышен предел памяти 64 МБ"), (component(0, 500), "resource limit exceeded")] {
        std::fs::write(&file, text).unwrap();
        let error = Sandbox::new(bench.kernel.clone()).unwrap().run("versioned", PartKind::Command, "tag", "").await.unwrap_err();
        assert!(format!("{error:#}").contains(expected), "{error:#}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn enabling_checks_types_and_reuses_compiled_code() {
    let bench = Bench::new(None, "");
    bench.install("fixtures/versioned", Some("broken"), |text| text).install("fixtures/caller", None, |text| text.replace("packages: [github, versioned]", "packages: [versioned]"));
    let error = format!("{:#}", bench.sandbox.check("caller").unwrap_err());
    assert!(error.contains("ждёт burnex:versioned/api@0.1.0#tag() -> string") && error.contains("даёт () -> u32"), "{error}");

    bench.sandbox.check("versioned").unwrap();
    let cache = bench.kernel.paths.cache_dir();
    assert!(cache.join("versioned.cwasm").is_file() && cache.join("versioned.sha256").is_file());
    // Второй процесс берёт готовый скомпилированный компонент.
    let again = Sandbox::new(bench.kernel.clone()).unwrap();
    assert_eq!(again.run("versioned", PartKind::Command, "tag", "").await.unwrap(), "broken");
}

#[tokio::test(flavor = "multi_thread")]
async fn package_has_steps_endpoints_and_memory_only_through_the_kernel() {
    let bench = Bench::new(None, "");
    bench.install("fixtures/probe", None, |text| text);
    // Экземпляр живёт один вызов: счётчик растёт только потому, что лежит в хранилище ядра.
    assert_eq!(bench.run("probe", "count", "").await.unwrap(), "1");
    assert_eq!(bench.run("probe", "count", "").await.unwrap(), "2");
    let log = std::fs::read_to_string(bench.home.path().join("kernel/logs/probe.log")).unwrap();
    assert!(log.lines().count() == 2 && log.contains(" info счётчик 2"));

    assert_eq!(bench.sandbox.run("probe", PartKind::Step, "echo", "{}").await.unwrap(), "шаг echo получил {}");
    // Шаг и команда объявляются отдельно: команда не вызывается как шаг.
    assert!(bench.sandbox.run("probe", PartKind::Step, "ok", "").await.is_err());

    let request = WebRequest { method: "POST".into(), path: "a/b".into(), query: "x=1".into(), headers: vec![], body: b"body".to_vec() };
    let response = bench.sandbox.endpoint("probe", "echo", &request).await.unwrap();
    assert_eq!((response.status, String::from_utf8(response.body).unwrap()), (201, "POST echo/a/b?x=1 body".to_string()));
    assert_eq!(response.headers, [("x-probe".to_string(), "1".to_string())]);
    assert!(bench.sandbox.endpoint("probe", "secret", &request).await.is_err());
}

/// Второй пакет на другом сервисе: написан только на SDK, без правок ядра и контракта.
#[tokio::test(flavor = "multi_thread")]
async fn jira_package_works_through_its_own_connection() {
    let sites = r#"[{"id":"cloud-1","name":"acme","url":"https://acme.atlassian.net","scopes":[]}]"#;
    let found = r#"{"issues":[{"key":"BX-7","fields":{"summary":"Починить сборку","status":{"name":"In Progress"}}}]}"#;
    let mock = Arc::new(MockTransport::new([json(200, r#"{"name":"Ada"}"#), json(200, sites), json(200, found), json(201, r#"{"id":"10042"}"#), json(404, r#"{"errorMessages":["Issue does not exist"]}"#), json(200, found)]));
    let connection = "  jira:\n    token: { env: PATH }\n    approved_hosts: [api.atlassian.com]\n    packages: [jira]\n";
    let bench = Bench::new(Some(mock.clone()), connection);
    bench.install("packages/jira", None, |text| text);

    assert_eq!(bench.run("jira", "whoami", "").await.unwrap(), "Ada");
    // Сайт единственный: пакет находит его сам и запоминает в хранилище ядра.
    let issues: serde_json::Value = serde_json::from_str(&bench.run("jira", "issues", "").await.unwrap()).unwrap();
    assert_eq!(issues, serde_json::json!([{ "key": "BX-7", "summary": "Починить сборку", "status": "In Progress", "url": "https://acme.atlassian.net/browse/BX-7" }]));
    let made = bench.sandbox.run("jira", PartKind::Step, "comment", r#"{"key":"BX-7","text":"готово"}"#).await.unwrap();
    assert_eq!(made, r#"{"id":"10042","key":"BX-7"}"#);
    assert_eq!(bench.run("jira", "comment", r#"{"key":"BX-404","text":"x"}"#).await.unwrap_err(), "Jira ответила 404: Issue does not exist");
    assert_eq!(bench.run("jira", "comment", r#"{"key":"BX-7"}"#).await.unwrap_err(), "во входе нет поля text");
    let request = WebRequest { method: "GET".into(), path: String::new(), query: String::new(), headers: vec![], body: vec![] };
    assert_eq!(bench.sandbox.endpoint("jira", "issues", &request).await.unwrap().status, 200);

    let sent: Vec<(String, String)> = mock.requests().into_iter().map(|request| (request.method, request.url)).collect();
    let search = "https://api.atlassian.com/ex/jira/cloud-1/rest/api/3/search/jql?jql=assignee%20%3D%20currentUser%28%29%20AND%20statusCategory%20%21%3D%20Done%20ORDER%20BY%20updated%20DESC&fields=summary,status&maxResults=50";
    let expected = [
        ("GET", "https://api.atlassian.com/me"),
        ("GET", "https://api.atlassian.com/oauth/token/accessible-resources"),
        ("GET", search),
        ("POST", "https://api.atlassian.com/ex/jira/cloud-1/rest/api/3/issue/BX-7/comment"),
        ("POST", "https://api.atlassian.com/ex/jira/cloud-1/rest/api/3/issue/BX-404/comment"),
        ("GET", search),
    ];
    assert_eq!(sent, expected.map(|(method, url)| (method.to_string(), url.to_string())));
    // Чужое подключение пакету не дано: манифест просит только jira.
    assert!(bench.journal().iter().all(|entry| entry["package"] == "jira" && entry["verdict"] == "allowed"));
}
