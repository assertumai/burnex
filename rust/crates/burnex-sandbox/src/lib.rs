//! Песочница пакетов: код пакета исполняется как компонент WASM.
//!
//! На каждый вызов создаётся новый экземпляр со своей памятью и своими
//! пределами. Пакет не видит сети и окружения, а файлы — только в разрешённых папках:
//! наружу он ходит через функции ядра и через библиотеки пакетов, которые ему разрешены.

mod host;
mod signature;

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant, SystemTime};

use anyhow::{Context, Result, anyhow, bail, ensure};
use burnex_kernel::{Caller, EnableOutcome, Grant, HttpRequest, Installed, Kernel, Package, PartKind, Snapshot, Status, Verdict, key_file};
use burnex_manifest::PackageManifest;
use sha2::{Digest, Sha256};
use tokio::sync::Semaphore;
use wasmtime::component::types::ComponentItem;
use wasmtime::component::{Component, HasSelf, Instance, InstancePre, Linker, ResourceTable, ResourceTableError, Val};
use wasmtime::{Config, Engine, ResourceLimiter, Store, Trap};
use wasmtime_wasi::sockets::SocketAddrUse;
use wasmtime_wasi::{WasiCtx, WasiCtxBuilder, WasiCtxView, WasiView};

wasmtime::component::bindgen!({
    path: "../../sdk/wit",
    world: "parts",
    imports: { default: async },
    exports: { default: async },
});

use burnex::kernel::{events, exec, http, log, secrets, store};

pub use host::find_program;
pub use burnex::kernel::web::{Request as WebRequest, Response as WebResponse};

/// Шаг часов движка: так часто вычисление в пакете уступает управление.
const TICK: Duration = Duration::from_millis(10);
/// Сколько событий один вызов может отправить.
const MAX_EVENTS: usize = 100;
/// Сколько пакетов может вызвать друг друга по цепочке.
const MAX_DEPTH: u32 = 8;
/// Сколько исходных вызовов исполняется одновременно. Остальные ждут.
const MAX_CONCURRENT: usize = 64;

/// Сколько частей одного вида может быть у одного экземпляра. Настоящему пакету хватает
/// единиц; без предела тысячи пустых памятей и таблиц сами занимают память хоста.
const MAX_PARTS: usize = 64;
/// Сколько всего записей может быть в таблицах экземпляра.
const MAX_TABLE_ENTRIES: usize = 100_000;
/// Сколько файлов, сокетов и других объектов WASI вызов держит разом: у процесса их число ограничено.
const MAX_HANDLES: usize = 128;

/// Отказывает пакету в памяти сверх предела и запоминает, что отказ был:
/// по одной ловушке панику от нехватки памяти не отличить. Предел общий на вызов:
/// памяти компонента складываются, сколько бы их ни было.
struct MemoryLimit {
    max_bytes: usize,
    used: usize,
    tables: usize,
    hit: bool,
}

impl ResourceLimiter for MemoryLimit {
    fn memory_growing(&mut self, current: usize, desired: usize, _maximum: Option<usize>) -> wasmtime::Result<bool> {
        let used = self.used.saturating_add(desired.saturating_sub(current));
        if used > self.max_bytes {
            self.hit = true;
            return Ok(false);
        }
        self.used = used;
        Ok(true)
    }

    fn table_growing(&mut self, current: usize, desired: usize, _maximum: Option<usize>) -> wasmtime::Result<bool> {
        let tables = self.tables.saturating_add(desired.saturating_sub(current));
        if tables > MAX_TABLE_ENTRIES {
            return Ok(false);
        }
        self.tables = tables;
        Ok(true)
    }

    fn instances(&self) -> usize {
        MAX_PARTS
    }

    fn tables(&self) -> usize {
        MAX_PARTS
    }

    fn memories(&self) -> usize {
        MAX_PARTS
    }
}

/// Контекст одного вызова: чей он, кто его начал и до какого срока.
#[derive(Clone)]
struct Call {
    manifest: Arc<PackageManifest>,
    /// Папка пакета.
    dir: Arc<PathBuf>,
    /// Ключ пакета на этой машине: по нему лежат его данные и журнал.
    key: Arc<str>,
    /// Пакеты от исходного вызова до вызвавшего этот.
    chain: Vec<String>,
    /// Срок на всю цепочку: вложенный вызов не живёт дольше исходного.
    deadline: Instant,
    depth: u32,
    /// Пакеты, до которых цепочка может дойти, — в версиях на её начало. Замена или
    /// отключение посреди цепочки начатый вызов не обрывает: новое увидит следующий.
    suppliers: Arc<Suppliers>,
    /// События всей цепочки: подписчики получат их, когда вызов закончится.
    events: Arc<Mutex<Vec<Emitted>>>,
}

/// Отправленное событие: `<пакет>/<событие>` и содержимое.
struct Emitted {
    name: String,
    payload: String,
}

/// Пакет цепочки либо причина, по которой он не загрузился.
type Suppliers = HashMap<String, Result<Arc<Compiled>, String>>;

struct State {
    ctx: WasiCtx,
    table: ResourceTable,
    memory: MemoryLimit,
    call: Call,
    inner: Arc<Inner>,
}

impl WasiView for State {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView { ctx: &mut self.ctx, table: &mut self.table }
    }
}

impl http::Host for State {
    async fn fetch(&mut self, connection: String, req: http::Request) -> Result<http::Response, String> {
        let request = HttpRequest { method: req.method, url: req.url, headers: req.headers, body: req.body };
        let caller = Caller { manifest: &self.call.manifest, key: &self.call.key, dir: Some(self.call.dir.as_path()), chain: &self.call.chain };
        let response = self.inner.kernel.fetch(&caller, &connection, request).await?;
        Ok(http::Response { status: response.status, headers: response.headers, body: response.body })
    }
}

/// В интерфейсе `web` только типы запроса и ответа endpoint.
impl burnex::kernel::web::Host for State {}

impl log::Host for State {
    async fn write(&mut self, level: log::Level, message: String) {
        let level = match level {
            log::Level::Debug => "debug",
            log::Level::Info => "info",
            log::Level::Warn => "warn",
            log::Level::Error => "error",
        };
        self.inner.kernel.package_log(&self.call.key, level, &message);
    }
}

impl store::Host for State {
    async fn get(&mut self, key: String) -> Option<String> {
        self.inner.kernel.store_get(&self.call.key, &key).ok().flatten()
    }

    async fn set(&mut self, key: String, value: String) -> Result<(), String> {
        self.inner.kernel.store_set(&self.call.key, &key, Some(&value)).map_err(|error| format!("{error:#}"))
    }

    async fn delete(&mut self, key: String) {
        let _ = self.inner.kernel.store_set(&self.call.key, &key, None);
    }

    async fn keys(&mut self) -> Vec<String> {
        self.inner.kernel.store_keys(&self.call.key).unwrap_or_default()
    }
}

impl events::Host for State {
    async fn emit(&mut self, name: String, payload: String) -> Result<(), String> {
        let manifest = &self.call.manifest;
        if !manifest.parts.events.contains_key(&name) {
            let reason = "событие не объявлено в parts.events";
            self.record("event", &name, Verdict::Denied, reason);
            return Err(format!("«{name}»: {reason}"));
        }
        let mut events = self.call.events.lock().unwrap();
        if events.len() >= MAX_EVENTS {
            return Err(format!("за один вызов можно отправить не больше {MAX_EVENTS} событий"));
        }
        events.push(Emitted { name: format!("{}/{name}", manifest.name), payload });
        Ok(())
    }
}

impl secrets::Host for State {
    async fn get(&mut self, name: String) -> Result<String, String> {
        if !self.call.manifest.permissions.secrets.contains(&name) {
            let reason = "пакет не просил этот секрет в permissions.secrets";
            self.record("secret", &name, Verdict::Denied, reason);
            return Err(format!("«{name}»: {reason}"));
        }
        let value = self.inner.kernel.secret(&name);
        match &value {
            Ok(_) => self.record("secret", &name, Verdict::Allowed, ""),
            Err(reason) => self.record("secret", &name, Verdict::Failed, reason),
        }
        value
    }
}

impl exec::Host for State {
    async fn run(&mut self, program: String, args: Vec<String>, stdin: Vec<u8>) -> Result<exec::Output, String> {
        if !self.call.manifest.permissions.programs.contains(&program) {
            let reason = "пакет не просил эту программу в permissions.programs";
            self.record("program", &program, Verdict::Denied, reason);
            return Err(format!("«{program}»: {reason}"));
        }
        let cwd = self.inner.kernel.paths.project.as_deref().unwrap_or(&self.call.dir);
        let output = host::run_program(&program, &args, &stdin, cwd).await;
        // Аргументы в журнал не идут: среди них может быть значение секрета.
        match &output {
            Ok(_) => self.record("program", &program, Verdict::Allowed, ""),
            Err(reason) => self.record("program", &program, Verdict::Failed, reason),
        }
        output
    }
}

impl State {
    fn record(&self, kind: &str, target: &str, verdict: Verdict, reason: &str) {
        let manifest = &self.call.manifest;
        self.inner.kernel.access.record(&manifest.name, &manifest.package_version.to_string(), &self.call.chain, kind, target, verdict, reason);
    }
}

/// Файл компонента на диске: по времени и размеру видно, что его заменили.
type Stamp = (SystemTime, u64);

/// Импорт функции из библиотеки другого пакета.
struct Import {
    target: String,
    interface: String,
    function: String,
    signature: String,
}

struct Compiled {
    manifest: Arc<PackageManifest>,
    dir: Arc<PathBuf>,
    key: Arc<str>,
    pre: InstancePre<State>,
    stamp: Stamp,
    /// Согласие, под которым код загружен.
    consent: Option<String>,
    imports: Vec<Import>,
    /// Функции библиотек пакета: интерфейс, имя и подпись.
    exports: BTreeMap<(String, String), String>,
}

struct Slot {
    current: Arc<Compiled>,
    /// Состояние пакетов, в котором замена не загрузилась. Пока оно то же, повтор даст то же;
    /// изменился любой пакет — замена пробуется снова: ей могло не хватать соседа.
    rejected: Option<World>,
}

/// Файлы компонентов всех работающих пакетов.
type World = Vec<(String, Option<Stamp>)>;

fn stamp_of(file: &std::path::Path) -> Option<Stamp> {
    std::fs::metadata(file).and_then(|meta| Ok((meta.modified()?, meta.len()))).ok()
}

fn world(snapshot: &Snapshot) -> World {
    let active = snapshot.entries.values().filter(|entry| entry.status == Status::Active);
    active.filter_map(|entry| Some((entry.package.name().to_string(), stamp_of(&entry.package.dir.as_ref()?.join(entry.package.manifest.wasm.as_ref()?))))).collect()
}

struct Inner {
    kernel: Arc<Kernel>,
    engine: Engine,
    slots: Mutex<HashMap<String, Slot>>,
    /// Загрузка идёт по одной: два вызова не компилируют один пакет дважды.
    loading: Mutex<()>,
    permits: Semaphore,
}

#[derive(Clone)]
pub struct Sandbox {
    inner: Arc<Inner>,
}

impl Sandbox {
    pub fn new(kernel: Arc<Kernel>) -> Result<Self> {
        let mut config = Config::new();
        config.epoch_interruption(true);
        let engine = Engine::new(&config).map_err(|error| anyhow!("движок песочницы не создан: {error}"))?;
        // Часы движка. Поток заканчивается, когда движка не стало.
        let clock = engine.weak();
        std::thread::spawn(move || {
            while let Some(engine) = clock.upgrade() {
                engine.increment_epoch();
                drop(engine);
                std::thread::sleep(TICK);
            }
        });
        let inner = Inner { kernel, engine, slots: Mutex::default(), loading: Mutex::default(), permits: Semaphore::new(MAX_CONCURRENT) };
        Ok(Self { inner: Arc::new(inner) })
    }

    /// Проверка при включении: компонент компилируется, все его импорты связываются,
    /// типы библиотек совпадают с тем, что дают другие пакеты. Код не запускается.
    pub fn check(&self, package: &str) -> Result<()> {
        let snapshot = self.inner.kernel.snapshot()?;
        self.inner.compiled(package, &snapshot).map(drop)
    }

    /// Поставить пакет из подготовленной папки. Компонент проверяется до замены: негодное
    /// обновление не встаёт на место рабочей версии.
    pub fn install(&self, staged: &std::path::Path, origin: &str) -> Result<Installed> {
        self.inner.kernel.install(staged, origin, |candidate| self.inner.verify(candidate))
    }

    /// Включить пакет. Пакет с кодом при включении проверяется: компонент компилируется,
    /// импорты связываются, типы библиотек сверяются. Не прошёл проверку — остаётся отключённым.
    pub fn enable(&self, name: &str, grant: Grant) -> Result<EnableOutcome> {
        let kernel = &self.inner.kernel;
        let outcome = kernel.enable(name, grant)?;
        let has_code = kernel.snapshot()?.entries.get(name).is_some_and(|entry| entry.package.manifest.has_code());
        if has_code
            && outcome == EnableOutcome::Enabled(Status::Active)
            && let Err(error) = self.check(name)
        {
            kernel.disable(name, true)?;
            bail!("пакет «{name}» не включён: {error:#}");
        }
        Ok(outcome)
    }

    /// Исполнить часть пакета, у которой вход и выход — строки. У проверки и события выход пуст.
    pub async fn run(&self, package: &str, kind: PartKind, part: &str, input: &str) -> Result<String> {
        self.call_text(package, kind, export_of(kind)?, part, input).await?.map_err(|error| anyhow!(error))
    }

    async fn call_text(&self, package: &str, kind: PartKind, export: &str, part: &str, input: &str) -> Result<Result<String, String>> {
        self.invoke(package, kind, part, async |instance, store| {
            if matches!(kind, PartKind::Check | PartKind::Event) {
                let function = instance.get_typed_func::<(&str, &str), (Result<(), String>,)>(&mut *store, export)?;
                return Ok(function.call_async(store, (part, input)).await?.0.map(|()| String::new()));
            }
            let function = instance.get_typed_func::<(&str, &str), (Result<String, String>,)>(&mut *store, export)?;
            Ok(function.call_async(store, (part, input)).await?.0)
        })
        .await
    }

    /// Событие, которым агент пакета объясняет строку своего вывода; пустая строка — ничего.
    pub async fn agent_event(&self, package: &str, agent: &str, line: &str) -> Result<String> {
        self.invoke(package, PartKind::Agent, agent, async |instance, store| {
            let function = instance.get_typed_func::<(&str, &str), (String,)>(&mut *store, "agent-parse")?;
            Ok(function.call_async(store, (agent, line)).await?.0)
        })
        .await
    }

    /// Вызвать endpoint пакета.
    pub async fn endpoint(&self, package: &str, name: &str, request: &WebRequest) -> Result<WebResponse> {
        self.invoke(package, PartKind::Endpoint, name, async |instance, store| Parts::new(&mut *store, instance)?.call_endpoint(store, name, request).await).await
    }

    /// Сообщить подписчикам о событии встроенного пакета: `<пакет>/<событие>`.
    pub async fn publish(&self, event: &str, payload: &str) {
        self.deliver(vec![Emitted { name: event.to_string(), payload: payload.to_string() }]).await;
    }

    /// Вызов части и события, которые за него отправлены. Событие сообщает о случившемся,
    /// поэтому доходит и тогда, когда сам вызов кончился отказом.
    async fn invoke<T>(&self, package: &str, kind: PartKind, part: &str, call_part: impl AsyncFnOnce(&Instance, &mut Store<State>) -> wasmtime::Result<T>) -> Result<T> {
        let events = Arc::default();
        let outcome = self.invoke_quietly(package, kind, part, &events, call_part).await;
        let sent = std::mem::take(&mut *events.lock().unwrap());
        if !sent.is_empty() {
            self.deliver(sent).await;
        }
        outcome
    }

    /// Передать события подписчикам по очереди. Отказ подписчика остаётся в журнале обращений
    /// и отправителя не касается. Ответные события идут следом, пока цепочка не длиннее предела.
    async fn deliver(&self, sent: Vec<Emitted>) {
        let mut queue: VecDeque<(Emitted, u32)> = sent.into_iter().map(|event| (event, 0)).collect();
        while let Some((event, depth)) = queue.pop_front() {
            let Ok(snapshot) = self.inner.kernel.snapshot() else { return };
            for entry in snapshot.entries.values().filter(|entry| entry.status == Status::Active && entry.package.manifest.permissions.events.contains(&event.name)) {
                let (name, version) = (entry.package.name(), entry.package.version());
                let record = |verdict, reason: &str| self.inner.kernel.access.record(name, &version, &[], "event", &event.name, verdict, reason);
                if depth >= MAX_DEPTH {
                    record(Verdict::Denied, &format!("цепочка событий длиннее {MAX_DEPTH}"));
                    continue;
                }
                let events = Arc::default();
                let outcome = self
                    .invoke_quietly(name, PartKind::Event, &event.name, &events, async |instance, store| {
                        let function = instance.get_typed_func::<(&str, &str), (Result<(), String>,)>(&mut *store, "event")?;
                        Ok(function.call_async(store, (&event.name, &event.payload)).await?.0)
                    })
                    .await;
                match outcome {
                    Ok(Ok(())) => record(Verdict::Allowed, ""),
                    Ok(Err(reason)) => record(Verdict::Failed, &reason),
                    Err(error) => record(Verdict::Failed, &format!("{error:#}")),
                }
                queue.extend(std::mem::take(&mut *events.lock().unwrap()).into_iter().map(|event| (event, depth + 1)));
            }
        }
    }

    async fn invoke_quietly<T>(&self, package: &str, kind: PartKind, part: &str, events: &Arc<Mutex<Vec<Emitted>>>, call_part: impl AsyncFnOnce(&Instance, &mut Store<State>) -> wasmtime::Result<T>) -> Result<T> {
        self.inner.kernel.target(package, kind, part)?;
        let _permit = self.inner.permits.acquire().await.context("песочница остановлена")?;
        let snapshot = self.inner.kernel.snapshot()?;
        let compiled = self.inner.compiled(package, &snapshot)?;
        let suppliers = Arc::new(self.inner.suppliers(&compiled, &snapshot));
        let limit = Duration::from_millis(compiled.manifest.limits.call_ms);
        let call = Call { manifest: compiled.manifest.clone(), dir: compiled.dir.clone(), key: compiled.key.clone(), chain: Vec::new(), deadline: Instant::now() + limit, depth: 0, suppliers, events: events.clone() };
        let mut store = self.inner.store(&compiled, call.clone());
        let work = async {
            let instance = compiled.pre.instantiate_async(&mut store).await?;
            call_part(&instance, &mut store).await
        };
        let outcome = tokio::time::timeout_at(call.deadline.into(), work).await;
        self.inner.settle(&call, &store, outcome)
    }
}

impl Inner {
    fn store(self: &Arc<Self>, compiled: &Compiled, call: Call) -> Store<State> {
        // Контекст WASI без окружения, вывода и разрешения имён; папки — только разрешённые.
        // Сокеты включены только затем, чтобы попытка соединения дошла до проверки адреса:
        // там она пишется в журнал и отклоняется. Без этого пакет получил бы отказ, о котором ядро не знает.
        let mut builder = WasiCtxBuilder::new();
        let (kernel, manifest, chain) = (self.kernel.clone(), call.manifest.clone(), call.chain.clone());
        builder.allow_tcp(true).allow_udp(true).socket_addr_check(move |address, usage| {
            // Привязка к произвольному локальному порту предшествует соединению и сама никуда не ведёт.
            let implicit_bind = matches!(usage, SocketAddrUse::TcpBind | SocketAddrUse::UdpBind) && address.ip().is_unspecified() && address.port() == 0;
            if !implicit_bind {
                let reason = "прямые соединения пакетам запрещены: сеть только через ядро";
                kernel.access.record(&manifest.name, &manifest.package_version.to_string(), &chain, "socket", &address.to_string(), Verdict::Denied, reason);
            }
            Box::pin(async move { implicit_bind })
        });
        for access in &call.manifest.permissions.files {
            if let Err((verdict, reason)) = host::open_folder(&mut builder, &self.kernel.paths, access) {
                self.kernel.access.record(&call.manifest.name, &call.manifest.package_version.to_string(), &call.chain, "files", &access.path, verdict, &reason);
            }
        }
        let memory = MemoryLimit { max_bytes: compiled.manifest.limits.memory_mb as usize * 1024 * 1024, used: 0, tables: 0, hit: false };
        let mut table = ResourceTable::new();
        table.set_max_capacity(MAX_HANDLES);
        let state = State { ctx: builder.build(), table, memory, call, inner: self.clone() };
        let mut store = Store::new(&self.engine, state);
        store.limiter(|state| &mut state.memory);
        // На каждом шаге часов вычисление уступает управление: срок вызова снимает его, а соседи не ждут.
        store.epoch_deadline_async_yield_and_update(1);
        store
    }

    /// Итог вызова: успех или причина сбоя. Сбой пишется в журнал; экземпляр после него выброшен.
    fn settle<T>(&self, call: &Call, store: &Store<State>, outcome: Result<wasmtime::Result<T>, tokio::time::error::Elapsed>) -> Result<T> {
        let manifest = &call.manifest;
        let reason = match outcome {
            Ok(Ok(value)) => return Ok(value),
            Err(_) => format!("превышен предел времени {} мс", manifest.limits.call_ms),
            Ok(Err(_)) if store.data().memory.hit => format!("превышен предел памяти {} МБ", manifest.limits.memory_mb),
            Ok(Err(trap)) => match trap.downcast_ref::<Trap>() {
                Some(Trap::UnreachableCodeReached) => "паника в пакете".to_string(),
                Some(other) => format!("ловушка: {other}"),
                None if matches!(trap.downcast_ref::<ResourceTableError>(), Some(ResourceTableError::Full)) => format!("превышен предел открытых файлов и сокетов: {MAX_HANDLES}"),
                None => format!("{trap:#}"),
            },
        };
        self.kernel.access.record(&manifest.name, &manifest.package_version.to_string(), &call.chain, "call", "сбой вызова", Verdict::Failed, &reason);
        bail!("вызов в пакет «{}» остановлен: {reason}", manifest.name)
    }

    /// Вызов функции библиотеки пакета из другого пакета.
    async fn call_export(self: &Arc<Self>, compiled: Arc<Compiled>, call: Call, interface: &str, function: &str, params: &[Val], results: &mut [Val]) -> Result<()> {
        let mut store = self.store(&compiled, call.clone());
        let work = async {
            let instance = compiled.pre.instantiate_async(&mut store).await?;
            let index = instance
                .get_export_index(&mut store, None, interface)
                .and_then(|interface| instance.get_export_index(&mut store, Some(&interface), function))
                .ok_or_else(|| wasmtime::Error::msg(format!("пакет «{}» не открывает {interface}#{function}", compiled.manifest.name)))?;
            let func = instance.get_func(&mut store, index).ok_or_else(|| wasmtime::Error::msg("экспорт не функция"))?;
            func.call_async(&mut store, params, results).await
        };
        let outcome = tokio::time::timeout_at(call.deadline.into(), work).await;
        self.settle(&call, &store, outcome)
    }

    /// Готовый к вызову пакет. Файл компонента сверяется на каждом вызове: замена на диске
    /// подхватывается без перезапуска. Идущие вызовы заканчиваются на старой версии.
    fn compiled(self: &Arc<Self>, name: &str, snapshot: &Snapshot) -> Result<Arc<Compiled>> {
        let _loading = self.loading.lock().unwrap();
        // Загруженное под прежним согласием, у отключённого и удалённого пакета больше не нужно:
        // иначе одноимённый пакет или новые права достались бы старому коду.
        self.slots.lock().unwrap().retain(|name, slot| {
            snapshot.entries.get(name).is_some_and(|entry| entry.status == Status::Active && *entry.package.key() == *slot.current.key && entry.package.consent == slot.current.consent)
        });
        self.ensure(name, snapshot)
    }

    /// Все пакеты, до которых вызов может дойти по разрешённым библиотекам.
    fn suppliers(self: &Arc<Self>, first: &Arc<Compiled>, snapshot: &Snapshot) -> Suppliers {
        let mut found = Suppliers::new();
        let mut queue = vec![first.clone()];
        while let Some(package) = queue.pop() {
            for import in package.imports.iter().filter(|import| package.manifest.permissions.packages.contains(&import.target)) {
                let supplier = found.entry(import.target.clone()).or_insert_with(|| {
                    let loaded = self.compiled(&import.target, snapshot).map_err(|error| format!("{error:#}"));
                    queue.extend(loaded.clone().ok());
                    loaded
                });
                // Прежняя версия, оставленная вместо сломанной новой, могла разойтись с соседом.
                if let Err(error) = supplier.as_ref().map_or(Ok(()), |ready| check_import(&package.manifest.name, import, ready)) {
                    *supplier = Err(format!("{error:#}"));
                }
            }
        }
        found
    }

    fn ensure(self: &Arc<Self>, name: &str, snapshot: &Snapshot) -> Result<Arc<Compiled>> {
        let Some(entry) = snapshot.entries.get(name) else { bail!("нет пакета «{name}»") };
        ensure!(entry.status == Status::Active, "пакет «{name}» не работает");
        let package = &entry.package;
        let (Some(dir), Some(wasm)) = (&package.dir, &package.manifest.wasm) else { bail!("у пакета «{name}» нет кода для песочницы") };
        let file = dir.join(wasm);
        let previous = {
            let slots = self.slots.lock().unwrap();
            slots.get(name).map(|slot| (slot.current.clone(), slot.rejected.clone()))
        };
        let stamp = match (stamp_of(&file), &previous) {
            (Some(stamp), _) => stamp,
            // Файл пропал посреди пересборки: работаем на загруженной версии.
            (None, Some((current, _))) => return Ok(current.clone()),
            (None, None) => bail!("пакет «{name}» не собран: нет файла {}", file.display()),
        };
        if let Some((current, rejected)) = &previous {
            let manifest_same = *current.manifest == package.manifest;
            if (current.stamp == stamp && manifest_same) || rejected.as_ref().is_some_and(|rejected| *rejected == world(snapshot)) {
                return Ok(current.clone());
            }
        }

        let version = package.version();
        let built = self.build(package, dir, &file, stamp, snapshot, false).and_then(|fresh| {
            self.check_dependents(name, &fresh, snapshot)?;
            Ok(fresh)
        });
        match (built, previous) {
            (Ok(fresh), previous) => {
                let fresh = Arc::new(fresh);
                self.slots.lock().unwrap().insert(name.to_string(), Slot { current: fresh.clone(), rejected: None });
                if previous.is_some() {
                    self.kernel.access.record(name, &version, &[], "load", "замена версии", Verdict::Allowed, "");
                }
                Ok(fresh)
            }
            // Новая версия не загрузилась: старая остаётся работать.
            (Err(error), Some((current, _))) => {
                self.slots.lock().unwrap().insert(name.to_string(), Slot { current: current.clone(), rejected: Some(world(snapshot)) });
                self.kernel.access.record(name, &version, &[], "load", "замена версии", Verdict::Failed, &format!("{error:#}"));
                Ok(current)
            }
            (Err(error), None) => Err(error),
        }
    }

    /// Пакет, который ещё не встал на место: компонент компилируется, импорты связываются,
    /// типы сверяются с работающими соседями. Сосед, которого пока нет, установке не мешает.
    fn verify(self: &Arc<Self>, candidate: &Package) -> Result<()> {
        let (Some(dir), Some(wasm)) = (&candidate.dir, &candidate.manifest.wasm) else { return Ok(()) };
        let file = dir.join(wasm);
        let stamp = stamp_of(&file).with_context(|| format!("нет файла {}", file.display()))?;
        let snapshot = self.kernel.snapshot()?;
        let _loading = self.loading.lock().unwrap();
        self.build(candidate, dir, &file, stamp, &snapshot, true).map(drop)
    }

    /// Замена версии не должна сломать тех, кто уже пользуется библиотекой пакета.
    /// Зависимый, чей файл на диске тоже заменён, не в счёт: он загрузится следом и сверится сам.
    /// Иначе обновление пары, где изменился тип функции, не прошло бы ни с какой стороны.
    fn check_dependents(&self, name: &str, fresh: &Compiled, snapshot: &Snapshot) -> Result<()> {
        let slots = self.slots.lock().unwrap();
        let on_disk = world(snapshot);
        let unchanged = |dependent: &String, slot: &Slot| on_disk.iter().any(|(name, stamp)| name == dependent && *stamp == Some(slot.current.stamp));
        for (dependent, slot) in slots.iter().filter(|(dependent, slot)| unchanged(dependent, slot)) {
            for import in slot.current.imports.iter().filter(|import| import.target == name) {
                check_import(dependent, import, fresh)?;
            }
        }
        Ok(())
    }

    fn build(self: &Arc<Self>, package: &Package, dir: &std::path::Path, file: &std::path::Path, stamp: Stamp, snapshot: &Snapshot, staged: bool) -> Result<Compiled> {
        let (name, key, manifest) = (package.name(), package.key(), Arc::new(package.manifest.clone()));
        let component = self.component(key, file).with_context(|| format!("пакет «{name}» не загружен"))?;
        let mut linker: Linker<State> = Linker::new(&self.engine);
        wasmtime_wasi::p2::add_to_linker_async(&mut linker).map_err(|error| anyhow!("{error}"))?;
        Parts::add_to_linker::<State, HasSelf<State>>(&mut linker, |state| state).map_err(|error| anyhow!("{error}"))?;

        let mut imports = Vec::new();
        for (import, item) in component.component_type().imports(&self.engine) {
            if import.starts_with("wasi:") || import.starts_with("burnex:kernel/") {
                continue;
            }
            let target = import.strip_prefix("burnex:").and_then(|rest| rest.split('/').next());
            let (Some(target), ComponentItem::ComponentInstance(interface)) = (target, item.ty) else {
                bail!("пакет «{name}» импортирует «{import}»: ядро такого не даёт");
            };
            let mut slot = linker.instance(import).map_err(|error| anyhow!("{error}"))?;
            for (function, export) in interface.exports(&self.engine) {
                let ComponentItem::ComponentFunc(ty) = export.ty else {
                    continue;
                };
                let signature = signature::of_function(&ty);
                ensure!(!signature.contains("resource"), "пакет «{name}»: {import}#{function} передаёт объект. Между пакетами проходят только данные");
                imports.push(Import { target: target.to_string(), interface: import.to_string(), function: function.to_string(), signature });
                let (weak, target, interface_name, function_name) = (Arc::downgrade(self), target.to_string(), import.to_string(), function.to_string());
                slot.func_new_async(function, move |store, _ty, params, results| {
                    let (weak, target, interface, function) = (weak.clone(), target.clone(), interface_name.clone(), function_name.clone());
                    let caller = store.data().call.clone();
                    Box::new(async move { call_package(weak, caller, target, interface, function, params, results).await.map_err(|error| wasmtime::Error::msg(format!("{error:#}"))) })
                })
                .map_err(|error| anyhow!("{error}"))?;
            }
        }
        // Типы сверяются сейчас, а не в момент вызова. Пакет, который не разрешён в манифесте,
        // не сверяется: вызов к нему ядро отклонит.
        for import in imports.iter().filter(|import| manifest.permissions.packages.contains(&import.target)) {
            if staged && snapshot.entries.get(&import.target).is_none_or(|entry| entry.status != Status::Active) {
                continue;
            }
            let supplier = self.ensure(&import.target, snapshot).with_context(|| format!("пакет «{name}» зовёт пакет «{}»", import.target))?;
            check_import(name, import, &supplier)?;
        }
        let pre = linker.instantiate_pre(&component).map_err(|error| anyhow!("пакет «{name}»: импорты не связаны: {error}"))?;

        // Объявленная часть без кода видна при включении, а не посреди прогона.
        let parts = &manifest.parts;
        let declared = [(!parts.checks.is_empty(), "check"), (!parts.agents.is_empty(), "agent-launch"), (!parts.agents.is_empty(), "agent-parse"), (!parts.secrets.is_empty(), "secret"), (!manifest.permissions.events.is_empty(), "event")];
        for (_, function) in declared.into_iter().filter(|(declared, _)| *declared) {
            let given = component.component_type().exports(&self.engine).any(|(export, _)| export == function);
            ensure!(given, "пакет «{name}» объявляет часть, но его код не экспортирует функцию {function}");
        }

        let mut exports = BTreeMap::new();
        for (export, item) in component.component_type().exports(&self.engine) {
            let ComponentItem::ComponentInstance(interface) = item.ty else { continue };
            for (function, item) in interface.exports(&self.engine) {
                if let ComponentItem::ComponentFunc(ty) = item.ty {
                    exports.insert((export.to_string(), function.to_string()), signature::of_function(&ty));
                }
            }
        }
        Ok(Compiled { manifest, dir: Arc::new(dir.to_path_buf()), key: Arc::from(key), pre, stamp, consent: package.consent.clone(), imports, exports })
    }

    /// Компонент пакета. Скомпилированный вид лежит в домашнем каталоге и берётся оттуда,
    /// пока файл пакета не изменился: компиляция занимает десятки миллисекунд, загрузка готового — доли.
    /// Отпечаток исходного файла стоит в имени: демон и команда, загружающие разные версии, не подменят
    /// друг другу код.
    fn component(&self, key: &str, file: &std::path::Path) -> Result<Component> {
        let bytes = std::fs::read(file).with_context(|| format!("не прочитан {}", file.display()))?;
        let digest: String = Sha256::digest(&bytes).iter().map(|byte| format!("{byte:02x}")).collect();
        let cache = self.kernel.paths.cache_dir();
        let base = key_file(key);
        let ready = cache.join(format!("{base}.{digest}.cwasm"));
        // Файл записан этим же ядром в домашний каталог пользователя; чужой или устаревший движок отклонит сам.
        if ready.is_file()
            && let Ok(component) = unsafe { Component::deserialize_file(&self.engine, &ready) }
        {
            return Ok(component);
        }
        let compiled = self.engine.precompile_component(&bytes).map_err(|error| anyhow!("{error:#}"))?;
        let component = unsafe { Component::deserialize(&self.engine, &compiled) }.map_err(|error| anyhow!("{error:#}"))?;
        // Кеш — ускорение, не обязательство: сбой записи загрузку не роняет.
        let _ = std::fs::create_dir_all(&cache);
        let temporary = cache.join(format!("{base}.{}.tmp", std::process::id()));
        if std::fs::write(&temporary, &compiled).is_ok() {
            self.kernel.paths.forget_compiled(key);
            let _ = std::fs::rename(&temporary, &ready);
        }
        Ok(component)
    }
}

/// Функция компонента, которой пакет отвечает за часть этого вида.
fn export_of(kind: PartKind) -> Result<&'static str> {
    Ok(match kind {
        PartKind::Endpoint => bail!("endpoint вызывается запросом, а не строкой"),
        PartKind::Agent => "agent-launch",
        kind => kind.label(),
    })
}

fn check_import(dependent: &str, import: &Import, supplier: &Compiled) -> Result<()> {
    let name = &supplier.manifest.name;
    match supplier.exports.get(&(import.interface.clone(), import.function.clone())) {
        None => bail!("пакет «{dependent}» ждёт {}#{}, пакет «{name}» такой функции не даёт", import.interface, import.function),
        Some(given) if *given != import.signature => {
            bail!("пакет «{dependent}» ждёт {}#{}{}, пакет «{name}» даёт {given}", import.interface, import.function, import.signature)
        }
        Some(_) => Ok(()),
    }
}

/// Один пакет зовёт библиотеку другого. Права проверяются по паре «кто зовёт, кого зовёт»;
/// права вызываемого вызывающему не переходят: сеть идёт от имени вызываемого пакета.
async fn call_package(inner: Weak<Inner>, caller: Call, target: String, interface: String, function: String, params: &[Val], results: &mut [Val]) -> Result<()> {
    let inner = inner.upgrade().context("песочница остановлена")?;
    let from = &caller.manifest;
    let what = format!("{interface}#{function}");
    let record = |verdict, reason: &str| inner.kernel.access.record(&from.name, &from.package_version.to_string(), &caller.chain, "package", &what, verdict, reason);
    if !from.permissions.packages.contains(&target) {
        let reason = format!("пакету «{}» не разрешён пакет «{target}»", from.name);
        record(Verdict::Denied, &reason);
        bail!(reason);
    }
    if caller.depth + 1 > MAX_DEPTH {
        let reason = format!("цепочка вызовов длиннее {MAX_DEPTH} пакетов");
        record(Verdict::Denied, &reason);
        bail!(reason);
    }
    let compiled = match caller.suppliers.get(&target) {
        Some(Ok(compiled)) => compiled.clone(),
        problem => {
            let reason = problem.and_then(|problem| problem.as_ref().err()).cloned().unwrap_or_else(|| format!("пакет «{target}» не загружен"));
            record(Verdict::Failed, &reason);
            bail!(reason);
        }
    };
    record(Verdict::Allowed, "");
    let own = Instant::now() + Duration::from_millis(compiled.manifest.limits.call_ms);
    let mut chain = caller.chain.clone();
    chain.push(from.name.clone());
    let call = Call { manifest: compiled.manifest.clone(), dir: compiled.dir.clone(), key: compiled.key.clone(), chain, deadline: own.min(caller.deadline), depth: caller.depth + 1, suppliers: caller.suppliers.clone(), events: caller.events.clone() };
    inner.call_export(compiled, call, &interface, &function, params, results).await
}
