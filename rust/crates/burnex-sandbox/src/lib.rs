//! Песочница пакетов: код пакета исполняется как компонент WASM.
//!
//! На каждый вызов создаётся новый экземпляр со своей памятью и своими
//! пределами. Пакет не видит файлов, сети и окружения: наружу он ходит только
//! через функции ядра и через библиотеки пакетов, которые ему разрешены.

mod signature;

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant, SystemTime};

use anyhow::{Context, Result, anyhow, bail, ensure};
use burnex_kernel::{Caller, EnableOutcome, Grant, HttpRequest, Kernel, Package, PartKind, Snapshot, Status, Verdict, key_file};
use burnex_manifest::PackageManifest;
use sha2::{Digest, Sha256};
use tokio::sync::Semaphore;
use wasmtime::component::types::ComponentItem;
use wasmtime::component::{Component, HasSelf, InstancePre, Linker, ResourceTable, Val};
use wasmtime::{Config, Engine, ResourceLimiter, Store, Trap};
use wasmtime_wasi::sockets::SocketAddrUse;
use wasmtime_wasi::{WasiCtx, WasiCtxBuilder, WasiCtxView, WasiView};

wasmtime::component::bindgen!({
    path: "../../sdk/wit",
    world: "parts",
    imports: { default: async },
    exports: { default: async },
});

use burnex::kernel::{http, log, store};

pub use burnex::kernel::web::{Request as WebRequest, Response as WebResponse};

/// Шаг часов движка: так часто вычисление в пакете уступает управление.
const TICK: Duration = Duration::from_millis(10);
/// Сколько пакетов может вызвать друг друга по цепочке.
const MAX_DEPTH: u32 = 8;
/// Сколько исходных вызовов исполняется одновременно. Остальные ждут.
const MAX_CONCURRENT: usize = 64;

/// Сколько частей одного вида может быть у одного экземпляра. Настоящему пакету хватает
/// единиц; без предела тысячи пустых памятей и таблиц сами занимают память хоста.
const MAX_PARTS: usize = 64;
/// Сколько всего записей может быть в таблицах экземпляра.
const MAX_TABLE_ENTRIES: usize = 100_000;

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

    /// Исполнить команду или шаг пакета. Вход и выход — строки.
    pub async fn run(&self, package: &str, kind: PartKind, part: &str, input: &str) -> Result<String> {
        ensure!(kind != PartKind::Endpoint, "endpoint вызывается запросом, а не строкой");
        let output = self
            .invoke(package, kind, part, async |bindings, store| match kind {
                PartKind::Step => bindings.call_step(store, part, input).await,
                _ => bindings.call_command(store, part, input).await,
            })
            .await?;
        output.map_err(|error| anyhow!(error))
    }

    /// Вызвать endpoint пакета.
    pub async fn endpoint(&self, package: &str, name: &str, request: &WebRequest) -> Result<WebResponse> {
        self.invoke(package, PartKind::Endpoint, name, async |bindings, store| bindings.call_endpoint(store, name, request).await).await
    }

    async fn invoke<T>(&self, package: &str, kind: PartKind, part: &str, call_part: impl AsyncFnOnce(&Parts, &mut Store<State>) -> wasmtime::Result<T>) -> Result<T> {
        self.inner.kernel.target(package, kind, part)?;
        let _permit = self.inner.permits.acquire().await.context("песочница остановлена")?;
        let snapshot = self.inner.kernel.snapshot()?;
        let compiled = self.inner.compiled(package, &snapshot)?;
        let suppliers = Arc::new(self.inner.suppliers(&compiled, &snapshot));
        let limit = Duration::from_millis(compiled.manifest.limits.call_ms);
        let call = Call { manifest: compiled.manifest.clone(), dir: compiled.dir.clone(), key: compiled.key.clone(), chain: Vec::new(), deadline: Instant::now() + limit, depth: 0, suppliers };
        let mut store = self.inner.store(&compiled, call.clone());
        let work = async {
            let instance = compiled.pre.instantiate_async(&mut store).await?;
            let bindings = Parts::new(&mut store, &instance)?;
            call_part(&bindings, &mut store).await
        };
        let outcome = tokio::time::timeout_at(call.deadline.into(), work).await;
        self.inner.settle(&call, &store, outcome)
    }
}

impl Inner {
    fn store(self: &Arc<Self>, compiled: &Compiled, call: Call) -> Store<State> {
        // Пустой контекст WASI: ни папок, ни окружения, ни вывода, ни разрешения имён.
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
        let memory = MemoryLimit { max_bytes: compiled.manifest.limits.memory_mb as usize * 1024 * 1024, used: 0, tables: 0, hit: false };
        let state = State { ctx: builder.build(), table: ResourceTable::new(), memory, call, inner: self.clone() };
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
        let built = self.build(package, dir, &file, stamp, snapshot).and_then(|fresh| {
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

    fn build(self: &Arc<Self>, package: &Package, dir: &std::path::Path, file: &std::path::Path, stamp: Stamp, snapshot: &Snapshot) -> Result<Compiled> {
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
            let supplier = self.ensure(&import.target, snapshot).with_context(|| format!("пакет «{name}» зовёт пакет «{}»", import.target))?;
            check_import(name, import, &supplier)?;
        }
        let pre = linker.instantiate_pre(&component).map_err(|error| anyhow!("пакет «{name}»: импорты не связаны: {error}"))?;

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
    fn component(&self, key: &str, file: &std::path::Path) -> Result<Component> {
        let bytes = std::fs::read(file).with_context(|| format!("не прочитан {}", file.display()))?;
        let digest: String = Sha256::digest(&bytes).iter().map(|byte| format!("{byte:02x}")).collect();
        let cache = self.kernel.paths.cache_dir();
        let base = key_file(key);
        let (ready, mark): (PathBuf, PathBuf) = (cache.join(format!("{base}.cwasm")), cache.join(format!("{base}.sha256")));
        if std::fs::read_to_string(&mark).is_ok_and(|saved| saved == digest) {
            // Файл записан этим же ядром в домашний каталог пользователя; чужой или устаревший движок отклонит сам.
            if let Ok(component) = unsafe { Component::deserialize_file(&self.engine, &ready) } {
                return Ok(component);
            }
        }
        let compiled = self.engine.precompile_component(&bytes).map_err(|error| anyhow!("{error:#}"))?;
        let component = unsafe { Component::deserialize(&self.engine, &compiled) }.map_err(|error| anyhow!("{error:#}"))?;
        // Кеш — ускорение, не обязательство: сбой записи загрузку не роняет.
        let _ = std::fs::create_dir_all(&cache);
        let _ = std::fs::remove_file(&mark);
        let temporary = cache.join(format!("{base}.{}.tmp", std::process::id()));
        if std::fs::write(&temporary, &compiled).and_then(|()| std::fs::rename(&temporary, &ready)).is_ok() {
            let _ = std::fs::write(&mark, &digest);
        }
        Ok(component)
    }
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
    let call = Call { manifest: compiled.manifest.clone(), dir: compiled.dir.clone(), key: compiled.key.clone(), chain, deadline: own.min(caller.deadline), depth: caller.depth + 1, suppliers: caller.suppliers.clone() };
    inner.call_export(compiled, call, &interface, &function, params, results).await
}
