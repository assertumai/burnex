//! Ядро прототипа: загружает пакеты из папок с манифестом, проверяет права,
//! ходит в сеть вместо пакета, подставляет токен из кейчейна, ограничивает
//! время и память вызова и заменяет версию пакета без перезапуска.
//!
//! Что пакету разрешено, решают два файла: манифест пакета говорит, что он
//! просит, файл подключений пользователя говорит, что ему дали. Действует
//! пересечение. Всё остальное запрещено и попадает в журнал.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, anyhow, bail};
use serde::Deserialize;
use wasmtime::component::types::ComponentItem;
use wasmtime::component::{Component, HasSelf, Instance, Linker, ResourceTable, Val, bindgen};
use wasmtime::{Config, Engine, ResourceLimiter, Store, Trap};
use wasmtime_wasi::{WasiCtx, WasiCtxBuilder, WasiCtxView, WasiView};

bindgen!({ path: "../wit", world: "burnex-package" });

use burnex::kernel::http::{Host as HttpHost, Request, Response};

const MAX_REDIRECTS: usize = 5;
const MAX_BODY_BYTES: u64 = 5 * 1024 * 1024;
/// Шаг часов, по которым ядро прерывает вызов, вышедший за предел времени.
const TICK: Duration = Duration::from_millis(10);
/// Заголовки, которые пакет задавать не вправе: их ставит только ядро.
const KERNEL_HEADERS: [&str; 4] = ["authorization", "cookie", "host", "proxy-authorization"];

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct Permissions {
    #[serde(default)]
    connections: Vec<String>,
    #[serde(default)]
    packages: Vec<String>,
}

/// Пределы одного вызова в пакет. Время считается целиком, вместе с сетью.
#[derive(Deserialize, Clone, Copy)]
#[serde(deny_unknown_fields, default)]
pub struct Limits {
    pub call_ms: u64,
    pub memory_mb: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self { call_ms: 30_000, memory_mb: 64 }
    }
}

impl Limits {
    fn ticks(&self) -> u64 {
        self.call_ms / TICK.as_millis() as u64 + 1
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub name: String,
    pub version: String,
    /// Путь к собранному компоненту относительно папки пакета.
    wasm: Option<String>,
    #[serde(default)]
    permissions: Permissions,
    #[serde(default)]
    pub limits: Limits,
    #[serde(default)]
    pub commands: BTreeMap<String, String>,
    /// Шаги пайплайна. Движка пайплайнов в прототипе нет, шаг запускает ядро.
    #[serde(default)]
    pub steps: BTreeMap<String, String>,
    /// Endpoints пакета: `GET /api/packages/<пакет>/<имя>`.
    #[serde(default)]
    pub api: BTreeMap<String, String>,
    /// Виджеты: файл `widgets/<имя>.html` в папке пакета.
    #[serde(default)]
    pub widgets: BTreeMap<String, String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Keychain {
    service: String,
    account: String,
}

/// Подключение принадлежит пользователю, а не пакету: одобренные адреса и
/// список пакетов лежат здесь, а не в `integration.yml`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Connection {
    /// Без записи кейчейна запрос уходит без авторизации.
    keychain: Option<Keychain>,
    /// Хост или `хост:порт`. Без порта разрешён только 443.
    approved_hosts: Vec<String>,
    packages: Vec<String>,
    #[serde(skip)]
    token: OnceLock<String>,
}

/// Заготовленные ответы вместо сети: для проверки пакета без GitHub.
#[derive(Default)]
pub struct Mock {
    pub responses: VecDeque<(u16, String)>,
    pub requests: Vec<(String, String, Option<String>)>,
}

/// Отказывает пакету в памяти сверх предела и запоминает, что отказ был:
/// по одной ловушке панику от нехватки памяти не отличить.
struct MemoryLimit {
    max_bytes: usize,
    hit: bool,
}

impl ResourceLimiter for MemoryLimit {
    fn memory_growing(&mut self, _current: usize, desired: usize, _maximum: Option<usize>) -> wasmtime::Result<bool> {
        if desired > self.max_bytes {
            self.hit = true;
            return Ok(false);
        }
        Ok(true)
    }

    fn table_growing(&mut self, _current: usize, desired: usize, _maximum: Option<usize>) -> wasmtime::Result<bool> {
        Ok(desired <= 100_000)
    }
}

struct State {
    ctx: WasiCtx,
    table: ResourceTable,
    manifest: Arc<Manifest>,
    kernel: Arc<Kernel>,
    memory: MemoryLimit,
}

impl WasiView for State {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView { ctx: &mut self.ctx, table: &mut self.table }
    }
}

impl HttpHost for State {
    fn fetch(&mut self, connection: String, req: Request) -> Result<Response, String> {
        self.kernel.fetch(&self.manifest, &connection, req)
    }
}

struct Loaded {
    store: Store<State>,
    instance: Instance,
    package: BurnexPackage,
    manifest: Arc<Manifest>,
}

impl Loaded {
    /// Заводит часы на один вызов. Без этого прерывание сработало бы сразу.
    fn arm(&mut self) {
        self.store.set_epoch_deadline(self.manifest.limits.ticks());
    }
}

pub struct Kernel {
    engine: Engine,
    root: PathBuf,
    connections: HashMap<String, Connection>,
    loaded: Mutex<HashMap<String, Arc<Mutex<Loaded>>>>,
    http: ureq::Agent,
    mock: Option<Mutex<Mock>>,
}

pub fn read_manifest(dir: &Path) -> Result<Manifest> {
    let path = dir.join("package.yml");
    let text = std::fs::read_to_string(&path).with_context(|| format!("нет манифеста {}", path.display()))?;
    yaml_serde::from_str(&text).with_context(|| format!("манифест {} не разобран", path.display()))
}

impl Kernel {
    pub fn new(root: &Path, mock: Option<Mock>) -> Result<Arc<Self>> {
        let path = root.join("connections.yml");
        let connections = match std::fs::read_to_string(&path) {
            Ok(text) => yaml_serde::from_str(&text).with_context(|| format!("{} не разобран", path.display()))?,
            Err(_) => HashMap::new(),
        };
        // Перенаправления ядро разбирает само: каждый следующий адрес
        // проверяется так же, как первый.
        let http = ureq::Agent::config_builder().max_redirects(0).http_status_as_error(false).build().new_agent();

        let mut config = Config::new();
        config.epoch_interruption(true);
        let engine = Engine::new(&config).map_err(|error| anyhow!("движок не создан: {error}"))?;
        // Часы движка: поток живёт, пока жив процесс.
        let clock = engine.clone();
        std::thread::spawn(move || {
            loop {
                std::thread::sleep(TICK);
                clock.increment_epoch();
            }
        });

        Ok(Arc::new(Self {
            engine,
            root: root.to_path_buf(),
            connections,
            loaded: Mutex::new(HashMap::new()),
            http,
            mock: mock.map(Mutex::new),
        }))
    }

    pub fn mock_requests(&self) -> Vec<(String, String, Option<String>)> {
        self.mock.as_ref().map(|mock| mock.lock().unwrap().requests.clone()).unwrap_or_default()
    }

    fn journal(&self, package: &str, what: &str, verdict: &str) {
        let secs = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        let line = format!("{secs} пакет={package} {what} → {verdict}");
        eprintln!("[журнал] {line}");
        let dir = self.root.join("results");
        let _ = std::fs::create_dir_all(&dir);
        if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(dir.join("access.log")) {
            let _ = writeln!(file, "{line}");
        }
    }

    fn deny(&self, package: &str, what: &str, reason: &str) -> String {
        self.journal(package, what, &format!("отклонено: {reason}"));
        reason.to_string()
    }

    /// Адрес годится, только если это HTTPS и пользователь одобрил его для
    /// подключения. Нестандартный порт должен быть одобрен явно.
    fn check_url(connection: &Connection, url: &str) -> Result<ureq::http::Uri, String> {
        let uri: ureq::http::Uri = url.parse().map_err(|_| "адрес не разобран".to_string())?;
        if uri.scheme_str() != Some("https") {
            return Err("разрешён только https".to_string());
        }
        let host = uri.host().unwrap_or_default().to_ascii_lowercase();
        let wanted = match uri.port_u16() {
            Some(port) if port != 443 => format!("{host}:{port}"),
            _ => host,
        };
        if !connection.approved_hosts.iter().any(|approved| approved.eq_ignore_ascii_case(&wanted)) {
            return Err(format!("адрес {wanted} не одобрен для подключения"));
        }
        Ok(uri)
    }

    fn token<'a>(&self, connection: &'a Connection) -> Result<Option<&'a str>, String> {
        let Some(keychain) = &connection.keychain else {
            return Ok(None);
        };
        if let Some(token) = connection.token.get() {
            return Ok(Some(token));
        }
        let out = Command::new("security")
            .args(["find-generic-password", "-s", &keychain.service, "-a", &keychain.account, "-w"])
            .output()
            .map_err(|_| "кейчейн недоступен".to_string())?;
        if !out.status.success() {
            // stderr команды в сообщение не идёт: в нём подробности связки ключей.
            return Err("токена нет в кейчейне".to_string());
        }
        let token = String::from_utf8_lossy(&out.stdout).trim().to_string();
        Ok(Some(connection.token.get_or_init(|| token)))
    }

    fn fetch(&self, manifest: &Manifest, name: &str, req: Request) -> Result<Response, String> {
        let package = manifest.name.as_str();
        let method = req.method.to_ascii_uppercase();
        let what = format!("подключение={name} {method} {}", req.url);
        if !manifest.permissions.connections.iter().any(|c| c == name) {
            return Err(self.deny(package, &what, "пакет не просил это подключение в манифесте"));
        }
        let Some(connection) = self.connections.get(name) else {
            return Err(self.deny(package, &what, "такого подключения нет"));
        };
        if !connection.packages.iter().any(|p| p == package) {
            return Err(self.deny(package, &what, "пользователь не дал пакету это подключение"));
        }

        let mut url = req.url.clone();
        let mut method = method;
        let mut body = req.body.clone();
        for _ in 0..=MAX_REDIRECTS {
            let uri = Self::check_url(connection, &url).map_err(|reason| self.deny(package, &what, &reason))?;

            if let Some(mock) = &self.mock {
                let mut mock = mock.lock().unwrap();
                mock.requests.push((method.clone(), url.clone(), body.clone()));
                let Some((status, text)) = mock.responses.pop_front() else {
                    return Err(self.deny(package, &what, "заготовленные ответы кончились"));
                };
                return Ok(Response { status, body: text });
            }

            let token = self.token(connection).map_err(|reason| self.deny(package, &what, &reason))?;
            let mut builder = ureq::http::Request::builder().method(method.as_str()).uri(uri.clone()).header("user-agent", "burnex-proto");
            if let Some(token) = token {
                builder = builder.header("authorization", format!("Bearer {token}"));
            }
            for (key, value) in &req.headers {
                if !KERNEL_HEADERS.contains(&key.to_ascii_lowercase().as_str()) {
                    builder = builder.header(key.as_str(), value.as_str());
                }
            }
            let request = builder
                .body(body.clone().unwrap_or_default())
                .map_err(|_| self.deny(package, &what, "запрос не собран"))?;
            // Сетевой вызов не может длиться дольше, чем вызов в пакет: иначе
            // зависший сервер держал бы пакет, и часы движка его бы не достали.
            let request = self
                .http
                .configure_request(request)
                .timeout_global(Some(Duration::from_millis(manifest.limits.call_ms)))
                .build();
            let mut response = self
                .http
                .run(request)
                .map_err(|error| self.deny(package, &what, &format!("сеть: {error}")))?;
            let status = response.status().as_u16();

            if (300..400).contains(&status) {
                let Some(location) = response.headers().get("location").and_then(|v| v.to_str().ok()) else {
                    return Err(self.deny(package, &what, "перенаправление без адреса"));
                };
                // Относительный адрес остаётся на том же хосте, абсолютный проверяется заново.
                let next = if location.starts_with('/') {
                    format!("https://{}{location}", uri.authority().map(|a| a.as_str()).unwrap_or_default())
                } else {
                    location.to_string()
                };
                if let Err(reason) = Self::check_url(connection, &next) {
                    let host = next.parse::<ureq::http::Uri>().ok().and_then(|u| u.host().map(str::to_string));
                    let reason = format!("перенаправление на {}: {reason}", host.unwrap_or_default());
                    return Err(self.deny(package, &what, &reason));
                }
                if status != 307 && status != 308 {
                    method = "GET".to_string();
                    body = None;
                }
                url = next;
                continue;
            }

            let text = response
                .body_mut()
                .with_config()
                .limit(MAX_BODY_BYTES)
                .read_to_string()
                .map_err(|error| self.deny(package, &what, &format!("ответ не прочитан: {error}")))?;
            self.journal(package, &what, &format!("разрешено, статус {status}, {} байт", text.len()));
            return Ok(Response { status, body: text });
        }
        Err(self.deny(package, &what, "слишком много перенаправлений"))
    }

    /// Ищет пакет по имени в `packages/` и `scripts/`.
    fn dir_of(&self, name: &str) -> Result<PathBuf> {
        ["packages", "scripts"]
            .iter()
            .map(|kind| self.root.join(kind).join(name))
            .find(|dir| dir.join("package.yml").exists())
            .ok_or_else(|| anyhow!("пакет {name} не найден"))
    }

    /// Манифест читается с диска каждый раз: после замены версии он другой.
    pub fn manifest(&self, name: &str) -> Result<Arc<Manifest>> {
        let manifest = Arc::new(read_manifest(&self.dir_of(name)?)?);
        if manifest.name != name {
            bail!("в манифесте имя {}, а папка называется {name}", manifest.name);
        }
        Ok(manifest)
    }

    /// Собирает новый экземпляр пакета с диска: свой Store, своя память.
    fn build(self: &Arc<Self>, name: &str) -> Result<Loaded> {
        let manifest = self.manifest(name)?;
        let dir = self.dir_of(name)?;
        let wasm = match &manifest.wasm {
            Some(path) => dir.join(path),
            None => dir.join("target/wasm32-wasip2/release").join(format!("{}.wasm", name.replace('-', "_"))),
        };
        let component = Component::from_file(&self.engine, &wasm)
            .map_err(|error| anyhow!("пакет {name} не собран, {}: {error}", wasm.display()))?;

        let mut linker: Linker<State> = Linker::new(&self.engine);
        wasmtime_wasi::p2::add_to_linker_sync(&mut linker)?;
        BurnexPackage::add_to_linker::<_, HasSelf<_>>(&mut linker, |state| state)?;
        self.link_packages(&mut linker, &manifest, &component)?;

        // Пустой WasiCtx: ни папок, ни сети, ни переменных окружения, ни вывода.
        let state = State {
            ctx: WasiCtxBuilder::new().build(),
            table: ResourceTable::new(),
            manifest: manifest.clone(),
            kernel: self.clone(),
            memory: MemoryLimit { max_bytes: manifest.limits.memory_mb * 1024 * 1024, hit: false },
        };
        let mut store = Store::new(&self.engine, state);
        store.limiter(|state| &mut state.memory);
        store.set_epoch_deadline(manifest.limits.ticks());
        let instance = linker.instantiate(&mut store, &component)?;
        let package = BurnexPackage::new(&mut store, &instance)?;
        Ok(Loaded { store, instance, package, manifest })
    }

    fn load(self: &Arc<Self>, name: &str) -> Result<Arc<Mutex<Loaded>>> {
        if let Some(found) = self.loaded.lock().unwrap().get(name) {
            return Ok(found.clone());
        }
        let loaded = Arc::new(Mutex::new(self.build(name)?));
        self.loaded.lock().unwrap().insert(name.to_string(), loaded.clone());
        Ok(loaded)
    }

    /// Замена без перезапуска. Новая версия собирается рядом и встаёт на
    /// место старой одним присваиванием. Идущий вызов держит старый экземпляр
    /// и заканчивается на нём, следующие вызовы попадают в новый. Если новая
    /// версия не загрузилась, старая остаётся работать.
    pub fn reload(self: &Arc<Self>, name: &str) -> Result<String> {
        let fresh = self.build(name)?;
        let version = fresh.manifest.version.clone();
        self.loaded.lock().unwrap().insert(name.to_string(), Arc::new(Mutex::new(fresh)));
        self.journal(name, "замена версии", &format!("загружена {version}"));
        Ok(version)
    }

    /// Связывает импорты вида `burnex:<пакет>/<интерфейс>` с экспортами другого
    /// пакета. Ядро не знает типов чужого интерфейса: значения идут как есть.
    /// Если в манифесте нет разрешения на пакет, функция есть, но отвечает отказом.
    fn link_packages(self: &Arc<Self>, linker: &mut Linker<State>, manifest: &Arc<Manifest>, component: &Component) -> Result<()> {
        for (import, item) in component.component_type().imports(&self.engine) {
            let Some(target) = import.strip_prefix("burnex:").and_then(|rest| rest.split('/').next()) else {
                continue;
            };
            if target == "kernel" {
                continue;
            }
            let ComponentItem::ComponentInstance(interface) = item.ty else {
                continue;
            };
            let allowed = manifest.permissions.packages.iter().any(|p| p == target);
            let mut slot = linker.instance(import)?;
            for (function, export) in interface.exports(&self.engine) {
                if !matches!(export.ty, ComponentItem::ComponentFunc(_)) {
                    continue;
                }
                let kernel = self.clone();
                let caller = manifest.name.clone();
                let (target, import, function_name) = (target.to_string(), import.to_string(), function.to_string());
                slot.func_new(function, move |_store, _ty, params, results| {
                    let what = format!("вызов {import}#{function_name}");
                    if !allowed {
                        let reason = format!("пакету {caller} не разрешён пакет {target}");
                        kernel.journal(&caller, &what, &format!("отклонено: {reason}"));
                        return Err(wasmtime::Error::msg(reason));
                    }
                    kernel.journal(&caller, &what, "разрешено");
                    kernel
                        .call_export(&target, &import, &function_name, params, results)
                        .map_err(|error| wasmtime::Error::msg(format!("{error:#}")))
                })?;
            }
        }
        Ok(())
    }

    fn call_export(self: &Arc<Self>, package: &str, interface: &str, function: &str, params: &[Val], results: &mut [Val]) -> Result<()> {
        let loaded = self.load(package)?;
        let mut guard = loaded.lock().unwrap();
        guard.arm();
        let outcome = {
            let Loaded { store, instance, .. } = &mut *guard;
            let index = instance
                .get_export_index(&mut *store, None, interface)
                .and_then(|iface| instance.get_export_index(&mut *store, Some(&iface), function))
                .ok_or_else(|| anyhow!("пакет {package} не открывает {interface}#{function}"))?;
            let func = instance.get_func(&mut *store, &index).context("экспорт не функция")?;
            func.call(&mut *store, params, results)
        };
        outcome.map_err(|trap| self.fault(package, &loaded, &*guard, trap))
    }

    /// Вызов оборвался ловушкой: паника, предел времени или памяти. Экземпляр
    /// после этого негоден, ядро его выбрасывает, следующий вызов поднимет новый.
    fn fault(&self, name: &str, loaded: &Arc<Mutex<Loaded>>, guard: &Loaded, trap: wasmtime::Error) -> anyhow::Error {
        let limits = guard.manifest.limits;
        let reason = if guard.store.data().memory.hit {
            format!("превышен предел памяти {} МБ", limits.memory_mb)
        } else {
            match trap.downcast_ref::<Trap>() {
                Some(Trap::Interrupt) => format!("превышен предел времени {} мс", limits.call_ms),
                Some(Trap::UnreachableCodeReached) => "паника в пакете".to_string(),
                Some(other) => format!("ловушка: {other}"),
                None => format!("{trap:#}"),
            }
        };
        let mut map = self.loaded.lock().unwrap();
        if map.get(name).is_some_and(|current| Arc::ptr_eq(current, loaded)) {
            map.remove(name);
        }
        drop(map);
        self.journal(name, "сбой вызова", &format!("остановлен: {reason}, экземпляр выброшен"));
        anyhow!("вызов в пакет {name} остановлен: {reason}")
    }

    fn invoke(self: &Arc<Self>, name: &str, entry: &str, input: &str) -> Result<String> {
        let loaded = self.load(name)?;
        let mut guard = loaded.lock().unwrap();
        guard.arm();
        let outcome = {
            let Loaded { store, package, .. } = &mut *guard;
            package.call_run(store, entry, input)
        };
        match outcome {
            Ok(result) => result.map_err(|error| anyhow!(error)),
            Err(trap) => Err(self.fault(name, &loaded, &*guard, trap)),
        }
    }

    fn declared(&self, name: &str, kind: &str, entry: &str, pick: impl Fn(&Manifest) -> &BTreeMap<String, String>) -> Result<()> {
        let manifest = self.manifest(name)?;
        let known = pick(&manifest);
        if !known.contains_key(entry) {
            bail!("у пакета {name} нет {kind} {entry}. Объявлены: {}", known.keys().cloned().collect::<Vec<_>>().join(", "));
        }
        Ok(())
    }

    /// Команда пакета: должна быть объявлена в манифесте, иначе код не запускается.
    pub fn run(self: &Arc<Self>, name: &str, command: &str, input: &str) -> Result<String> {
        self.declared(name, "команды", command, |m| &m.commands)?;
        self.invoke(name, command, input)
    }

    /// Шаг пакета. В настоящем Burnex его вызывал бы движок пайплайнов.
    pub fn step(self: &Arc<Self>, name: &str, step: &str, input: &str) -> Result<String> {
        self.declared(name, "шага", step, |m| &m.steps)?;
        self.invoke(name, step, input)
    }

    /// Endpoint пакета: то же правило, что у команд, но список свой.
    pub fn api(self: &Arc<Self>, name: &str, endpoint: &str, input: &str) -> Result<String> {
        self.declared(name, "endpoint", endpoint, |m| &m.api)?;
        self.invoke(name, endpoint, input)
    }

    pub fn widget(&self, name: &str, widget: &str) -> Result<String> {
        if !self.manifest(name)?.widgets.contains_key(widget) {
            bail!("у пакета {name} нет виджета {widget}");
        }
        Ok(std::fs::read_to_string(self.dir_of(name)?.join("widgets").join(format!("{widget}.html")))?)
    }
}
