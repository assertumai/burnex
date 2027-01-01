//! Передний сервер демона. Держит порт интерфейса, сам исполняет маршруты ядра
//! (сеанс, подключения) и endpoints пакетов, остальное пересылает серверу на Node.
//!
//! Порт петлевой, но открыт любой странице в браузере пользователя, поэтому:
//! - заголовок `Host` обязан называть петлевой адрес (подмена DNS чужим сайтом);
//! - изменяющий запрос к маршрутам ядра и пакетов несёт токен сеанса;
//! - ответ пакета отдаётся с `content-security-policy: sandbox`: страница пакета
//!   не получает прав страницы интерфейса.

#[macro_use]
extern crate burnex_base;

use std::sync::Arc;

mod canvas;
pub mod decide;
pub mod events;
mod exec;
mod files;
pub mod launch;
mod models;
mod picker;
pub mod recover;
pub mod resume;
pub mod schedule;
mod secrets;
mod shell;
mod system;
pub mod update;
mod widgets;

use anyhow::{Context, Result};
use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::{Path, Request, State};
use axum::http::header::{CONTENT_SECURITY_POLICY, HOST, ORIGIN, X_CONTENT_TYPE_OPTIONS};
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, Uri};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{any, delete, get, post};
use burnex_kernel::{Ask, EnableOutcome, Entry, Grant, Kernel, PartKind, RemoveOutcome, Scope, Status, TokenInput};
use burnex_manifest::{PIPELINES, TokenSource};
use burnex_marketplace::Source;
use burnex_sandbox::{Sandbox, WebRequest};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::net::TcpListener;

/// Заголовок с токеном сеанса.
pub const SESSION_HEADER: &str = "x-burnex-session";
const MAX_BODY_BYTES: usize = 64 * 1024 * 1024;
/// Заголовки одного соединения: дальше они не пересылаются.
const HOP_HEADERS: &[&str] = &["connection", "keep-alive", "proxy-authenticate", "proxy-authorization", "te", "trailer", "transfer-encoding", "upgrade", "host", "content-length"];

struct App {
    kernel: Arc<Kernel>,
    sandbox: Sandbox,
    upstream: Upstream,
    client: reqwest::Client,
    token: String,
    port: u16,
    /// Где лежат пайплайны и файлы поставки; без этого их маршруты ведёт только Node.
    place: Option<schedule::Place>,
    /// Наблюдатель потока событий и его слушатели.
    events: Arc<events::Hub>,
    /// Исходы проб моделей.
    models: models::Memory,
    /// Сборщик виджетов и плагинов страницы.
    compiler: widgets::Compiler,
    /// Действия над установкой и исход проверки обновления.
    system: system::Memory,
    /// Открытые на экранах доски холста.
    canvas: Arc<canvas::Hub>,
}

impl App {
    /// Работают ли пайплайны сейчас: пакет отключают и включают при работающем сервере.
    fn pipelines(&self) -> Result<()> {
        self.kernel.require_builtin(PIPELINES)
    }
}

type Shared = State<Arc<App>>;

/// Адрес сервера на Node, например `http://127.0.0.1:7718`. Меняется на ходу: движок
/// останавливается вместе с пакетом пайплайнов и поднимается заново.
#[derive(Clone, Default)]
pub struct Upstream(Arc<std::sync::RwLock<Option<String>>>);

impl Upstream {
    pub fn set(&self, address: Option<String>) {
        *self.0.write().unwrap_or_else(|poisoned| poisoned.into_inner()) = address.map(|address| address.trim_end_matches('/').to_string());
    }

    pub fn get(&self) -> Option<String> {
        self.0.read().unwrap_or_else(|poisoned| poisoned.into_inner()).clone()
    }
}

impl From<Option<String>> for Upstream {
    fn from(address: Option<String>) -> Self {
        let upstream = Self::default();
        upstream.set(address);
        upstream
    }
}

fn fail(status: StatusCode, message: impl std::fmt::Display) -> Response {
    (status, axum::Json(json!({ "error": message.to_string() }))).into_response()
}

/// Где модели `burnex-project` берут файлы.
pub(crate) fn project_place(place: &schedule::Place) -> burnex_project::Place {
    burnex_project::Place { burnex_home: place.burnex_home.clone(), user_home: place.user_home.clone(), engine_root: place.engine_root.clone() }
}

/// Ответ экрана теми же заголовками, что `sendJson` сервера Node.
pub(crate) fn node_json(status: StatusCode, body: &Value) -> Response {
    (status, [("content-type", "application/json; charset=utf-8"), ("cache-control", "no-store")], body.to_string()).into_response()
}

/// Отказ экрана: `{ "error": <текст> }` заголовками сервера Node.
pub(crate) fn node_fail(status: StatusCode, message: impl std::fmt::Display) -> Response {
    node_json(status, &json!({ "error": message.to_string() }))
}

fn session_token() -> Result<String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|error| anyhow::anyhow!("нет источника случайных чисел: {error}"))?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

/// Сравнение без раннего выхода: время ответа не выдаёт совпавшее начало токена.
fn same(left: &str, right: &str) -> bool {
    left.len() == right.len() && left.bytes().zip(right.bytes()).fold(0, |diff, (a, b)| diff | (a ^ b)) == 0
}

fn loopback(host: &str) -> bool {
    matches!(host, "127.0.0.1" | "localhost" | "[::1]")
}

/// Запрос пришёл со своей же страницы или не из браузера.
fn own_origin(headers: &HeaderMap, port: u16) -> bool {
    let Some(origin) = headers.get(ORIGIN) else { return true };
    let Some(rest) = origin.to_str().ok().and_then(|origin| origin.strip_prefix("http://")) else { return false };
    rest.rsplit_once(':').is_some_and(|(host, origin_port)| loopback(host) && origin_port == port.to_string())
}

/// Каждый запрос: `Host` называет петлевой адрес и порт сервера.
async fn guard_host(State(app): Shared, request: Request, next: Next) -> Response {
    let host = request.headers().get(HOST).and_then(|host| host.to_str().ok()).unwrap_or_default();
    let known = host.rsplit_once(':').is_some_and(|(name, port)| loopback(name) && port == app.port.to_string());
    if !known {
        return fail(StatusCode::FORBIDDEN, "запрос пришёл не на петлевой адрес демона");
    }
    next.run(request).await
}

/// Запрос к маршрутам ядра и пакетов идёт со своей страницы, изменяющий несёт ещё и токен сеанса.
/// Чтение тоже закрыто: endpoint пакета исполняет его код и ходит в сеть с токеном пользователя.
/// `Origin` у простого чтения браузер не шлёт, о чужой странице говорит `Sec-Fetch-Site`.
fn guard(app: &App, method: &Method, headers: &HeaderMap) -> Result<(), Response> {
    let cross_site = headers.get("sec-fetch-site").is_some_and(|site| site != "same-origin" && site != "none");
    if cross_site || !own_origin(headers, app.port) {
        return Err(fail(StatusCode::FORBIDDEN, "запрос пришёл с чужой страницы"));
    }
    if matches!(*method, Method::GET | Method::HEAD) {
        return Ok(());
    }
    let sent = headers.get(SESSION_HEADER).and_then(|value| value.to_str().ok()).unwrap_or_default();
    if !same(sent, &app.token) {
        return Err(fail(StatusCode::FORBIDDEN, format!("нет токена сеанса: заголовок {SESSION_HEADER}, значение даёт GET /api/kernel/session")));
    }
    Ok(())
}

/// Адреса интерфейса, которые работают и без пайплайнов.
fn serves_without_pipelines(method: &Method, path: &str) -> bool {
    match path {
        // Решение ждёт уже начатый прогон: он обязан завершиться.
        "/api/run/decision" | "/api/events" | "/api/projects" => true,
        "/api/routes" | "/api/screens" | "/api/dashboards" | "/api/packages" => method == Method::GET,
        _ => path.starts_with("/api/kernel/") || path.starts_with("/api/canvas/") || path.starts_with("/api/packages/") || burnex_shellviews::assets::place_of(path) == burnex_shellviews::assets::Place::Page,
    }
}

/// Пайплайны отключены: их экраны, запуск и возобновление отвечают отказом, интерфейс остаётся.
async fn guard_pipelines(State(app): Shared, request: Request, next: Next) -> Response {
    if !serves_without_pipelines(request.method(), request.uri().path())
        && let Err(reason) = app.pipelines()
    {
        return node_fail(StatusCode::CONFLICT, format!("{reason:#}"));
    }
    next.run(request).await
}

async fn guard_kernel(State(app): Shared, request: Request, next: Next) -> Response {
    match guard(&app, request.method(), request.headers()) {
        Ok(()) => next.run(request).await,
        Err(refusal) => refusal,
    }
}

/// Токен сеанса. Чужая страница ответ не прочтёт: заголовков CORS сервер не ставит.
async fn session(State(app): Shared) -> Response {
    ([("cache-control", "no-store")], axum::Json(json!({ "token": app.token }))).into_response()
}

fn connections_view(kernel: &Kernel) -> Result<Value> {
    let file = kernel.connections()?;
    let snapshot = kernel.snapshot()?;
    let connections: Vec<Value> = file
        .connections
        .iter()
        .map(|(name, connection)| {
            let token = match &connection.token {
                None => json!({ "kind": "none" }),
                Some(TokenSource::Env(variable)) => json!({ "kind": "env", "variable": variable }),
                Some(TokenSource::Keychain { service, .. }) => json!({ "kind": "keychain", "service": service }),
            };
            json!({ "name": name, "hosts": connection.approved_hosts, "token": token, "packages": connection.packages.iter().map(|key| snapshot.label(key)).collect::<Vec<_>>(), "check": connection.check.is_some() })
        })
        .collect();
    // Пакеты, для которых подключение можно создать: работающие и с описанием интеграции.
    let available: Vec<Value> = snapshot
        .entries
        .values()
        .filter(|entry| entry.status == Status::Active)
        .filter_map(|entry| {
            let integration = entry.package.integration().ok()?;
            Some(json!({ "package": entry.package.name(), "service": integration.service, "hosts": integration.hosts, "check": integration.check.is_some() }))
        })
        .collect();
    Ok(json!({ "connections": connections, "available": available }))
}

async fn list_connections(State(app): Shared) -> Response {
    match connections_view(&app.kernel) {
        Ok(view) => axum::Json(view).into_response(),
        Err(error) => fail(StatusCode::INTERNAL_SERVER_ERROR, format!("{error:#}")),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewConnection {
    package: String,
    /// Адреса, которые пользователь видел и одобрил на экране.
    hosts: Vec<String>,
    /// Токен: ядро кладёт его в хранилище ОС и больше никому не отдаёт.
    token: Option<String>,
    /// Имя переменной окружения с токеном — вместо токена.
    env: Option<String>,
    #[serde(default = "yes")]
    check: bool,
}

fn yes() -> bool {
    true
}

async fn create_connection(State(app): Shared, axum::Json(new): axum::Json<NewConnection>) -> Response {
    let integration = match app.kernel.integration(&new.package) {
        Ok(integration) => integration,
        Err(error) => return fail(StatusCode::NOT_FOUND, format!("{error:#}")),
    };
    // Согласие дано на показанные адреса: если пакет за это время сменил список, согласие не годится.
    if new.hosts != integration.hosts {
        return fail(StatusCode::CONFLICT, format!("пакет «{}» просит адреса {}, а одобрены {}. Обновите страницу", new.package, integration.hosts.join(", "), new.hosts.join(", ")));
    }
    let input = match (new.token, new.env) {
        (Some(_), Some(_)) => return fail(StatusCode::BAD_REQUEST, "задайте либо токен, либо переменную окружения"),
        (Some(token), None) if token.trim().is_empty() => return fail(StatusCode::BAD_REQUEST, "токен пуст"),
        (Some(token), None) => TokenInput::Secret(token.trim().to_string()),
        (None, Some(variable)) => TokenInput::Env(variable),
        (None, None) => TokenInput::None,
    };
    match app.kernel.connect(&new.package, &integration, input, new.check).await {
        Ok(name) => (StatusCode::CREATED, axum::Json(json!({ "name": name }))).into_response(),
        Err(error) => fail(StatusCode::UNPROCESSABLE_ENTITY, format!("{error:#}")),
    }
}

async fn check_connection(State(app): Shared, Path(name): Path<String>) -> Response {
    match app.kernel.check_connection(&name).await {
        Ok(()) => axum::Json(json!({ "ok": true })).into_response(),
        Err(error) => axum::Json(json!({ "ok": false, "error": format!("{error:#}") })).into_response(),
    }
}

async fn remove_connection(State(app): Shared, Path(name): Path<String>) -> Response {
    match app.kernel.disconnect(&name) {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(error) => fail(StatusCode::NOT_FOUND, format!("{error:#}")),
    }
}

fn status_view(status: &Status) -> Value {
    match status {
        Status::Active => json!({ "state": "active" }),
        Status::Disabled => json!({ "state": "disabled" }),
        Status::NeedsConsent => json!({ "state": "needs-consent" }),
        Status::Blocked(reason) => json!({ "state": "blocked", "reason": reason }),
    }
}

fn package_view(entry: &Entry) -> Value {
    let package = &entry.package;
    json!({
        "name": package.name(),
        "version": package.version(),
        "description": package.manifest.description,
        "scope": match package.scope { Scope::Builtin => "builtin", Scope::Home => "home", Scope::Added => "added", Scope::Project => "project" },
        "status": status_view(&entry.status),
        "code": package.manifest.has_code(),
        "permissions": package.manifest.permissions,
        "limits": package.manifest.limits,
        "native": package.native_parts(),
        "digest": package.consent_digest(),
    })
}

fn package_now(kernel: &Kernel, name: &str) -> Result<Value> {
    kernel.snapshot()?.entries.get(name).map(package_view).with_context(|| format!("нет пакета «{name}»"))
}

async fn list_packages(State(app): Shared) -> Response {
    match app.kernel.snapshot() {
        Ok(snapshot) => axum::Json(json!({ "packages": snapshot.entries.values().map(package_view).collect::<Vec<Value>>() })).into_response(),
        Err(error) => fail(StatusCode::INTERNAL_SERVER_ERROR, format!("{error:#}")),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Install {
    /// Папка, архив `.tar.gz`, репозиторий git или имя пакета в каталоге.
    source: String,
    catalog: Option<String>,
    sha256: Option<String>,
    #[serde(rename = "ref")]
    reference: Option<String>,
    path: Option<String>,
}

/// Поставить или обновить пакет. Код не запускается: пакет с кодом ждёт согласия на права.
async fn install_package(State(app): Shared, axum::Json(asked): axum::Json<Install>) -> Response {
    // Установку из внешних источников даёт встроенный пакет: отключён он — нет и её.
    if let Err(error) = app.kernel.target("marketplace", PartKind::Command, "install") {
        return fail(StatusCode::FORBIDDEN, format!("{error:#}"));
    }
    let installing = async {
        let work = tempfile::tempdir().context("нет временной папки")?;
        let source = match &asked.catalog {
            Some(catalog) => burnex_marketplace::from_catalog(catalog, &asked.source).await?,
            None => Source { location: asked.source.clone(), reference: asked.reference.clone(), subdir: asked.path.clone(), sha256: asked.sha256.clone(), listed: None },
        };
        let staged = burnex_marketplace::fetch(&source, work.path()).await?;
        let done = app.sandbox.install(&staged, &source.origin())?;
        let mut view = package_now(&app.kernel, &done.name)?;
        view["previous"] = json!(done.previous);
        Ok::<_, anyhow::Error>(view)
    };
    match installing.await {
        Ok(view) => (StatusCode::CREATED, axum::Json(view)).into_response(),
        Err(error) => fail(StatusCode::UNPROCESSABLE_ENTITY, format!("{error:#}")),
    }
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct Enable {
    /// Согласие на права, которые пакет просит.
    #[serde(default)]
    grant: bool,
    /// Отдельное согласие на код чужого пакета вне песочницы.
    #[serde(default)]
    native: bool,
    /// Отпечаток запроса (`digest`), который пользователь видел на экране. Без него согласие не принимается.
    digest: Option<String>,
}

async fn enable_package(State(app): Shared, Path(name): Path<String>, asked: Option<axum::Json<Enable>>) -> Response {
    let grant = asked.map(|asked| Grant { permissions: asked.grant, native: asked.native, seen: Some(asked.digest.clone().unwrap_or_default()) }).unwrap_or_default();
    match app.sandbox.enable(&name, grant) {
        Ok(EnableOutcome::NeedsConsent(Ask { permissions, limits, native, digest, .. })) => (StatusCode::CONFLICT, axum::Json(json!({ "error": "нужно согласие на права, которые пакет просит сейчас: проверьте их и подтвердите ещё раз", "permissions": permissions, "limits": limits, "native": native, "digest": digest }))).into_response(),
        Ok(EnableOutcome::Enabled(_)) => match package_now(&app.kernel, &name) {
            Ok(view) => axum::Json(view).into_response(),
            Err(error) => fail(StatusCode::INTERNAL_SERVER_ERROR, format!("{error:#}")),
        },
        Err(error) => fail(StatusCode::UNPROCESSABLE_ENTITY, format!("{error:#}")),
    }
}

async fn remove_package(State(app): Shared, Path(name): Path<String>, uri: Uri) -> Response {
    let confirmed = uri.query().is_some_and(|query| query.split('&').any(|pair| pair == "confirmed=1"));
    match app.kernel.remove(&name, confirmed) {
        Ok(RemoveOutcome::Removed) => StatusCode::NO_CONTENT.into_response(),
        Ok(RemoveOutcome::Dependents(dependents)) => (StatusCode::CONFLICT, axum::Json(json!({ "error": format!("вместе с «{name}» перестанут работать: {}", dependents.join(", ")), "dependents": dependents }))).into_response(),
        Err(error) => fail(StatusCode::UNPROCESSABLE_ENTITY, format!("{error:#}")),
    }
}

fn pairs(headers: &HeaderMap, skip: &[&str]) -> Vec<(String, String)> {
    headers
        .iter()
        .filter(|(name, _)| !skip.contains(&name.as_str()))
        .filter_map(|(name, value)| Some((name.to_string(), value.to_str().ok()?.to_string())))
        .collect()
}

/// Endpoint пакета: `/api/packages/<пакет>/<имя>[/<путь>]`.
async fn package_endpoint(State(app): Shared, Path(parts): Path<String>, method: Method, uri: Uri, headers: HeaderMap, body: Bytes) -> Response {
    let parts: Vec<&str> = parts.split('/').collect();
    let [package, name, inner @ ..] = parts.as_slice() else { return rest(State(app), method, uri, headers, body).await };
    if let Err(refusal) = guard(&app, &method, &headers) {
        return refusal;
    }
    if let Err(error) = app.kernel.target(package, PartKind::Endpoint, name) {
        return fail(StatusCode::NOT_FOUND, format!("{error:#}"));
    }
    // Пакет не видит ни токена сеанса, ни куки и авторизации страницы.
    let request = WebRequest {
        method: method.to_string(),
        path: inner.join("/"),
        query: uri.query().unwrap_or_default().to_string(),
        headers: pairs(&headers, &["cookie", "authorization", SESSION_HEADER, "host"]),
        body: body.to_vec(),
    };
    let answer = match app.sandbox.endpoint(package, name, &request).await {
        Ok(answer) => answer,
        Err(error) => return fail(StatusCode::BAD_GATEWAY, format!("{error:#}")),
    };
    let mut response = Response::new(Body::from(answer.body));
    *response.status_mut() = StatusCode::from_u16(answer.status).unwrap_or(StatusCode::BAD_GATEWAY);
    for (name, value) in answer.headers {
        let name = name.to_ascii_lowercase();
        // Разрешить чтение ответа чужой странице пакет не может.
        if HOP_HEADERS.contains(&name.as_str()) || name == "set-cookie" || name.starts_with("access-control-") {
            continue;
        }
        if let (Ok(name), Ok(value)) = (HeaderName::try_from(name), HeaderValue::try_from(value)) {
            response.headers_mut().append(name, value);
        }
    }
    // Ответ пакета не исполняется как страница интерфейса: без скриптов и со своим пустым источником.
    response.headers_mut().insert(CONTENT_SECURITY_POLICY, HeaderValue::from_static("sandbox"));
    response.headers_mut().insert(X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    response
}

/// Ответ со статикой поставки.
pub(crate) fn asset(asset: burnex_shellviews::assets::Asset) -> Response {
    let mut response = (StatusCode::from_u16(asset.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR), asset.body).into_response();
    for (name, value) in asset.headers {
        response.headers_mut().insert(name, HeaderValue::from_static(value));
    }
    response
}

/// Запрос вне экранов: страница, её модули, известный адрес с чужим методом или неизвестный адрес.
/// Движок на Node спрашивают, только когда он поднят: адрес мог объявить его плагин.
async fn rest(State(app): Shared, method: Method, uri: Uri, headers: HeaderMap, body: Bytes) -> Response {
    use burnex_shellviews::assets::{Place, dashboard_path, page_reply, place_of};
    if method != Method::GET && !own_origin(&headers, app.port) {
        return node_fail(StatusCode::FORBIDDEN, "Request came from a foreign origin");
    }
    let Some(place) = app.place.clone() else { return forward(&app, method, uri, headers, body).await };
    let target = place_of(uri.path());
    if method != Method::GET && target != Place::Api {
        return node_fail(StatusCode::METHOD_NOT_ALLOWED, "The dashboard has no such action");
    }
    match target {
        Place::Page => asset(page_reply(&dashboard_path(&place.engine_root.to_string_lossy()))),
        Place::Shared => widgets::shared(&uri),
        Place::Widget => widgets::widget(&app, place, &uri, &headers).await,
        Place::Plugin => match widgets::plugin(&app, place, &uri).await {
            Some(response) => response,
            None => forward(&app, method, uri, headers, body).await,
        },
        Place::Api if app.upstream.get().is_some() => forward(&app, method, uri, headers, body).await,
        Place::Api => node_fail(StatusCode::NOT_FOUND, format!("No such route: {method} {}", uri.path())),
    }
}

/// Известный адрес с методом, которого у него нет.
async fn no_action(State(app): Shared, method: Method, uri: Uri, headers: HeaderMap, body: Bytes) -> Response {
    if method != Method::GET && !own_origin(&headers, app.port) {
        return node_fail(StatusCode::FORBIDDEN, "Request came from a foreign origin");
    }
    if app.upstream.get().is_some() {
        return forward(&app, method, uri, headers, body).await;
    }
    node_fail(StatusCode::METHOD_NOT_ALLOWED, "The dashboard has no such action")
}

/// Вызов, который без плагинов на JavaScript не исполнить, уходит движку на Node. Ответ идёт потоком: SSE не копится.
async fn forward(app: &App, method: Method, uri: Uri, headers: HeaderMap, body: Bytes) -> Response {
    let Some(upstream) = app.upstream.get().filter(|_| app.pipelines().is_ok()) else {
        return node_fail(StatusCode::SERVICE_UNAVAILABLE, "Плагины на JavaScript исполняет движок на Node, а он не запущен. Причина — в журнале burnex");
    };
    let target = format!("{upstream}{}", uri.path_and_query().map(|path| path.as_str()).unwrap_or("/"));
    let mut request = app.client.request(method, target).body(body);
    for (name, value) in &headers {
        if !HOP_HEADERS.contains(&name.as_str()) && name.as_str() != SESSION_HEADER {
            request = request.header(name, value);
        }
    }
    let answer = match request.send().await {
        Ok(answer) => answer,
        Err(error) => return fail(StatusCode::BAD_GATEWAY, format!("сервер на Node не отвечает: {error}")),
    };
    let mut response = Response::new(Body::empty());
    *response.status_mut() = answer.status();
    for (name, value) in answer.headers() {
        if !HOP_HEADERS.contains(&name.as_str()) {
            response.headers_mut().append(name, value.clone());
        }
    }
    *response.body_mut() = Body::from_stream(answer.bytes_stream());
    response
}

/// Ответ сервера на Node в JSON; `None` — движок не поднят либо отказал.
pub(crate) async fn ask_node(app: &App, path: &str) -> Option<Value> {
    let answer = app.client.get(format!("{}{path}", app.upstream.get()?)).send().await.ok()?.error_for_status().ok()?;
    serde_json::from_str(&answer.text().await.ok()?).ok()
}

/// Экран расписаний: модель строит Rust; проект с чужими плагинами ведёт Node.
async fn schedule_screen(State(app): Shared, method: Method, uri: Uri, headers: HeaderMap, body: Bytes) -> Response {
    if let Some(place) = app.place.clone() {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |elapsed| elapsed.as_millis() as i64);
        // Модель читает файлы проектов: вне потока, который обслуживает соединения.
        if let Ok(Some(view)) = tokio::task::spawn_blocking(move || schedule::build_schedule(&place, now)).await {
            return node_json(StatusCode::OK, &view);
        }
    }
    forward(&app, method, uri, headers, body).await
}

/// Решение с экрана: проверку ведёт Rust, запись — отсоединённая команда `burnex decide` в каталоге проекта.
async fn run_decision(State(app): Shared, method: Method, uri: Uri, headers: HeaderMap, body: Bytes) -> Response {
    let Some(place) = app.place.clone() else { return forward(&app, method, uri, headers, body).await };
    if !own_origin(&headers, app.port) {
        return node_fail(StatusCode::FORBIDDEN, "Request came from a foreign origin");
    }
    // Проверка читает файлы прогона: вне потока, который обслуживает соединения.
    let accepted = tokio::task::spawn_blocking(move || decide::accept(&schedule::runs_root(&place), &body)).await;
    let launch = match accepted {
        Ok(Ok(launch)) => launch,
        Ok(Err((status, message))) => return node_fail(status, message),
        Err(error) => return node_fail(StatusCode::INTERNAL_SERVER_ERROR, error),
    };
    launch::launch_detached(&launch);
    node_json(StatusCode::ACCEPTED, &json!({ "ok": true }))
}

/// Возобновление с экрана: проверку ведёт Rust, новый прогон создаёт отсоединённая команда `burnex resume`.
/// Прогон проекта с чужими плагинами возобновляет Node.
async fn run_resume(State(app): Shared, method: Method, uri: Uri, headers: HeaderMap, body: Bytes) -> Response {
    let Some(place) = app.place.clone() else { return forward(&app, method, uri, headers, body).await };
    if !own_origin(&headers, app.port) {
        return node_fail(StatusCode::FORBIDDEN, "Request came from a foreign origin");
    }
    let asked = body.clone();
    // Проверка читает журнал и дерево проекта: вне потока, который обслуживает соединения.
    let accepted = tokio::task::spawn_blocking(move || resume::accept(&place, &schedule::runs_root(&place), &asked)).await;
    match accepted {
        Ok(Ok(resume::Accepted::Launch(launch))) => {
            launch::launch_detached(&launch);
            node_json(StatusCode::ACCEPTED, &json!({ "ok": true }))
        }
        Ok(Ok(resume::Accepted::Check(launch))) => match launch::check(&launch).await {
            Ok(()) => {
                launch::launch_detached(&launch);
                node_json(StatusCode::ACCEPTED, &json!({ "ok": true }))
            }
            Err(message) => node_fail(StatusCode::BAD_REQUEST, message),
        },
        Ok(Ok(resume::Accepted::Node)) => forward(&app, method, uri, headers, body).await,
        Ok(Err((status, message))) => node_fail(status, message),
        Err(error) => node_fail(StatusCode::INTERNAL_SERVER_ERROR, error),
    }
}

/// Запуск прогона с экрана (`POST /api/run`): проверку ведёт Rust, прогон — отсоединённая команда `burnex run`.
pub(crate) async fn run_launch(app: Arc<App>, place: schedule::Place, headers: HeaderMap, body: Bytes) -> Response {
    if !own_origin(&headers, app.port) {
        return node_fail(StatusCode::FORBIDDEN, "Request came from a foreign origin");
    }
    let accepted = tokio::task::spawn_blocking(move || {
        let runs_root = schedule::runs_root(&place);
        launch::accept(&place, &runs_root, &body).map(|accepted| (accepted, runs_root))
    }).await;
    match accepted {
        Ok(Ok((accepted, runs_root))) => {
            launch::launch_run(&accepted.launch, runs_root, accepted.project_key);
            node_json(StatusCode::ACCEPTED, &json!({ "ok": true }))
        }
        Ok(Err((status, message))) => node_fail(status, message),
        Err(error) => node_fail(StatusCode::INTERNAL_SERVER_ERROR, error),
    }
}

/// Собрать сервер. `port` — порт, на котором он будет слушать: по нему сверяются `Host` и `Origin`.
pub fn router(kernel: Arc<Kernel>, upstream: impl Into<Upstream>, port: u16, place: Option<schedule::Place>) -> Result<Router> {
    let app = Arc::new(App {
        sandbox: Sandbox::new(kernel.clone())?,
        kernel,
        upstream: upstream.into(),
        // Перенаправления отдаются браузеру как есть, срока у запроса нет: поток событий живёт часами.
        client: reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).no_proxy().build().context("клиент пересылки")?,
        token: session_token()?,
        port,
        place,
        events: events::Hub::new(events::POLL),
        models: models::Memory::default(),
        compiler: widgets::Compiler::default(),
        system: system::Memory::new(),
        canvas: Arc::default(),
    });
    let kernel_routes = Router::new()
        .route("/session", get(session))
        .route("/connections", get(list_connections).post(create_connection))
        .route("/connections/{name}", delete(remove_connection))
        .route("/connections/{name}/check", post(check_connection))
        .route("/packages", get(list_packages))
        .route("/packages/install", post(install_package))
        .route("/packages/{name}", delete(remove_package))
        .route("/packages/{name}/enable", post(enable_package))
        .layer(middleware::from_fn_with_state(app.clone(), guard_kernel));
    let screens = shell::PATHS.iter().fold(Router::new(), |router, path| router.route(path, any(shell::screen)));
    Ok(screens
        .nest("/api/kernel", kernel_routes)
        .nest("/api/canvas", canvas::routes(&app).layer(middleware::from_fn_with_state(app.clone(), guard_kernel)))
        .route("/api/packages/{*parts}", any(package_endpoint))
        .route("/api/events", any(events::stream))
        .route("/api/schedule", get(schedule_screen).fallback(no_action))
        .route("/api/run/decision", post(run_decision).fallback(no_action))
        .route("/api/design-render", get(files::design_render).fallback(no_action))
        .route("/api/vendor/mermaid.js", get(files::mermaid_bundle).fallback(no_action))
        .route("/api/system", get(system::health).fallback(no_action))
        .route("/api/system/update", get(system::update_check).post(system::update).fallback(no_action))
        .route("/api/system/autostart", post(system::autostart).fallback(no_action))
        .route("/api/system/log", get(system::log).fallback(no_action))
        .route("/api/models", get(models::list).fallback(no_action))
        .route("/api/secrets", get(secrets::list).fallback(no_action))
        .route("/api/projects/pick", post(picker::pick).fallback(no_action))
        .route("/api/run/resume", post(run_resume).fallback(no_action))
        .fallback(rest)
        .layer(axum::extract::DefaultBodyLimit::max(MAX_BODY_BYTES))
        .layer(middleware::from_fn_with_state(app.clone(), guard_pipelines))
        .layer(middleware::from_fn_with_state(app.clone(), guard_host))
        .with_state(app))
}

/// Слушать до остановки процесса.
pub async fn serve(listener: TcpListener, kernel: Arc<Kernel>, upstream: impl Into<Upstream>, place: Option<schedule::Place>) -> Result<()> {
    let port = listener.local_addr()?.port();
    axum::serve(listener, router(kernel, upstream, port, place)?).await.context("сервер остановился")
}
