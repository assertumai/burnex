//! Поток событий `GET /api/events` (Server-Sent Events) и наблюдатель, который
//! его кормит (`src/parts/ui/shell/row.ts` — `handleEvents`,
//! `src/parts/ui/daemon/watcher.ts`).
//!
//! Наблюдатель один на сервер, слушателей много. Он опрашивает файловую
//! систему раз в секунду — тем же шагом и по тем же местам, что наблюдатель
//! Node: уведомления приходят не на всех файловых системах, а пропущенный
//! прогон хуже секундной задержки. Опрос идёт, пока открыто хоть одно
//! соединение; без слушателей задача опроса завершается.
//!
//! Поток ведёт Rust, только когда состав событий не зависит от ядра плагинов
//! Node: у дома нет чужих плагинов (`plugins` — пустой состав, `screens` —
//! экраны поставки), а у показанных проектов и их пакетов нет виджетов
//! (`widgets` — пустые разделы). Иначе соединение целиком пересылается Node.
//! Плагин или виджет, появившийся при открытом соединении, поток закрывает:
//! страница переподключается сама, и новое соединение ведёт уже Node.

use std::convert::Infallible;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::extract::{Query, State};
use axum::http::header::{CACHE_CONTROL, CONNECTION, CONTENT_TYPE};
use axum::http::{HeaderMap, Method, Uri};
use axum::response::Response;
use burnex_document::config::resolve::{cabinet_dir, home_root};
use burnex_document::packages::build_package_index;
use burnex_manifest::{CANVAS, PIPELINES};
use burnex_shellviews::{NOT_PORTED, Roots};
use futures_util::StreamExt;
use serde_json::{Value, json};
use tokio::sync::broadcast;

use crate::{Shared, forward, schedule};

/// Шаг опроса: каталоги меняются редко (`DEFAULT_INTERVAL_MS`).
pub const POLL: Duration = Duration::from_millis(1000);

/// Сколько тактов ждут медленного слушателя; отставший дальше получает только свежие.
const BACKLOG_OF_FRAMES: usize = 64;

/// Раскладка колонок доски: едет отпечатком очереди (`BOARD_FILE`).
const BOARD_FILE: &str = ".burnex/board.yml";

/// Поля прогона, у каждого свой файл `run-<поле>.json` (`RUN_DATA_KEYS`).
const RUN_DATA_KEYS: [&str; 2] = ["description", "result"];

/// За чем следит наблюдатель.
#[derive(Debug, Clone)]
pub struct Env {
    pub roots: Roots,
    pub runs_root: PathBuf,
}

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |elapsed| elapsed.as_millis() as i64)
}

fn text_of(value: &Value) -> Arc<str> {
    Arc::from(value.to_string())
}

// --- отпечаток ----------------------------------------------------------------

/// Отпечаток наблюдаемого состояния по частям: пересобирается по ним разное.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
struct Mark {
    runs: String,
    backlog: String,
    widgets: String,
    routes: String,
    dashboards: String,
    proposals: String,
    packages: String,
}

/// Время правки и размер файла; отсутствие файла — законное состояние отпечатка.
fn stamp(path: &Path) -> String {
    match fs::metadata(path) {
        Ok(meta) => format!("{}.{}:{}", meta.mtime(), meta.mtime_nsec(), meta.len()),
        Err(_) => "-".to_string(),
    }
}

/// То же с номером файла: различает замену файла и быстрые записи.
fn identity(path: &Path) -> String {
    match fs::metadata(path) {
        Ok(meta) => format!("{}:{}.{}:{}", meta.ino(), meta.mtime(), meta.mtime_nsec(), meta.len()),
        Err(_) => "-".to_string(),
    }
}

fn has_subdirs(dir: &Path) -> bool {
    fs::read_dir(dir).into_iter().flatten().flatten().any(|entry| entry.path().is_dir())
}

fn has_widget_files(dir: &Path) -> bool {
    fs::read_dir(dir).into_iter().flatten().flatten().any(|entry| entry.file_name().to_string_lossy().ends_with(".tsx"))
}

/// Есть ли у проекта виджеты: свой каталог `widgets/` либо каталог любого
/// пакета проекта или дома. Состав с версиями и признаком устаревания
/// собирает только Node.
fn has_widgets(project: &str, global_path: &str) -> bool {
    has_widget_files(&cabinet_dir(Path::new(project)).join("widgets")) || build_package_index(Some(project), global_path).packages.iter().any(|entry| ["widgets", "screens"].iter().any(|kind| has_widget_files(&Path::new(&entry.dir).join(kind))))
}

/// Отпечаток и признак «состав зависит от Node»: каталог плагинов дома или
/// виджеты проекта.
fn mark(env: &Env) -> (Mark, bool) {
    let home = home_root(&env.roots.home);
    let global_path = home.join("config.yml").to_string_lossy().into_owned();
    let mut foreign = has_subdirs(&home.join("plugins"));
    let (mut runs, mut backlog, mut widgets, mut proposals) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());

    // Хранилище расхода: экран расхода обновляется и после снятия статистики
    // прогона, которого в корне уже нет.
    for name in ["usage.sqlite", "usage.ndjson"] {
        runs.push(format!("usage:{}", identity(&env.runs_root.join(name))));
    }

    for project in burnex_backlog::ui::shown_projects(&env.runs_root) {
        let key = &project.key;
        // Путь неизвестен — читать очередь неоткуда: отпечатывать по проекту нечего.
        if let Some(path) = &project.path {
            let root = Path::new(path);
            // Оба файла очереди и раскладка колонок доски: перенос пункта в архив
            // и новая колонка обязаны доехать до вкладки тем же тактом.
            for name in ["backlog.md", "archived.md", BOARD_FILE] {
                backlog.push(format!("{key}/{name}:{}", stamp(&root.join(name))));
            }
            // Блокировка очереди: её взятие файлов очереди не трогает, а смерть
            // владельца не меняет и самого lock-файла.
            backlog.push(format!("{key}/lock:{}", burnex_backlog::ui::read_backlog_lock(path)));
            // Запись идёт на каждый проект с известным путём: проект без
            // виджетов тоже раздел состава, а отсутствующий каталог проекта
            // отличен от «каталог есть, виджетов нет».
            let state = if !root.exists() {
                "?"
            } else {
                foreign = foreign || has_widgets(path, &global_path);
                "-"
            };
            widgets.push(format!("{key}:{state}"));
            proposals.push(format!("{key}:{}", burnex_knowledge::ui::proposals_dir_fingerprint(root)));
        }

        for run in burnex_views::reader::list_runs(&env.runs_root, key) {
            let paths = burnex_views::reader::Paths::new(&env.runs_root, key, &run);
            // Прогон без состояния всё равно входит в отпечаток: иначе его
            // появление осталось бы незамеченным до первой записи состояния.
            // Признак уборки — каталог `jobs`: `burnex gc` состояния не трогает.
            runs.push(format!("{key}/{run}:{}:{}", stamp(&paths.status()), u8::from(paths.jobs().exists())));
            for field in RUN_DATA_KEYS {
                runs.push(format!("{field}:{}", identity(&paths.dir.join(format!("run-{field}.json")))));
            }
        }
    }

    let fingerprint = Mark {
        runs: runs.join("|"),
        backlog: backlog.join("|"),
        widgets: widgets.join("|"),
        routes: burnex_shellviews::routes::routes_fingerprint(&env.roots),
        dashboards: burnex_shellviews::dashboards::dashboards_fingerprint(&env.roots),
        proposals: proposals.join("|"),
        packages: burnex_shellviews::packages::packages_fingerprint(&burnex_shellviews::packages::package_index(&env.roots)),
    };
    (fingerprint, foreign)
}

// --- наблюдатель --------------------------------------------------------------

/// Значение с номером сборки: поток шлёт его заново, только когда наблюдатель
/// собрал новое (у Node — сравнение по ссылке).
#[derive(Debug, Clone)]
pub struct Part {
    pub build: u64,
    pub text: Arc<str>,
}

/// Всё, что наблюдатель знает на такт: готовые тела событий.
#[derive(Debug, Clone)]
pub struct Frame {
    pub overview: Arc<str>,
    pub backlog: Part,
    pub widgets: Part,
    pub proposals: Part,
    pub routes: Arc<str>,
    pub dashboards: Arc<str>,
    pub screens: Arc<str>,
    /// Состав стал зависеть от Node: соединение закрывается.
    pub foreign: bool,
}

pub struct Watcher {
    env: Env,
    mark: Mark,
    /// Состав проектов обзора: второе условие пересборки очереди.
    projects: String,
    frame: Frame,
    /// Последняя успешно собранная таблица маршрутов: отказ сборки её не заменяет.
    routes_good: Option<(Value, Value)>,
    builds: u64,
}

/// Ключ и корень каждого проекта обзора (`projectList`).
fn project_list(overview: &Value) -> String {
    let parts: Vec<String> = overview["projects"].as_array().into_iter().flatten().map(|project| format!("{}:{}", project["key"].as_str().unwrap_or_default(), project["path"].as_str().unwrap_or("-"))).collect();
    parts.join("|")
}

fn backlog_view(env: &Env) -> Value {
    burnex_backlog::ui::backlog_overview(&burnex_backlog::ui::shown_projects(&env.runs_root), &burnex_shellviews::exit_log::iso_from_ms(now_ms()))
}

/// Состав виджетов без единого виджета: раздел на каждый показанный проект,
/// чей каталог существует (`buildWidgets`).
fn widgets_view(env: &Env) -> Value {
    let projects: Vec<Value> = burnex_backlog::ui::shown_projects(&env.runs_root)
        .into_iter()
        .filter(|project| project.path.as_deref().is_some_and(|path| Path::new(path).exists()))
        .map(|project| json!({ "projectKey": project.key, "widgets": [] }))
        .collect();
    json!({ "projects": projects, "generatedAt": burnex_shellviews::exit_log::iso_from_ms(now_ms()) })
}

fn proposals_view(env: &Env) -> Option<Value> {
    burnex_knowledge::ui::build_proposals(&env.runs_root).ok().map(|overview| burnex_knowledge::ui::proposals_stream_payload(&overview))
}

/// Состав экранов; `None` — его собирает Node (дом с плагинами).
fn screens_view(env: &Env) -> Option<Arc<str>> {
    match burnex_shellviews::screens::screens_get(&env.roots) {
        Ok(view) => Some(text_of(&view)),
        Err((NOT_PORTED, _)) => None,
        Err((_, reason)) => Some(text_of(&json!({ "screens": [], "buildError": reason }))),
    }
}

impl Watcher {
    /// Первая сборка. `None` — поток ведёт Node: состав зависит от его ядра
    /// плагинов либо модель не собралась.
    pub fn start(env: Env) -> Option<Self> {
        let (fingerprint, foreign) = mark(&env);
        if foreign {
            return None;
        }
        let overview = burnex_views::overview(&env.runs_root, now_ms()).ok()?;
        let part = |build: u64, value: &Value| Part { build, text: text_of(value) };
        let frame = Frame {
            backlog: part(0, &backlog_view(&env)),
            widgets: part(1, &widgets_view(&env)),
            proposals: part(2, &proposals_view(&env)?),
            routes: Arc::from(""),
            dashboards: text_of(&burnex_shellviews::dashboards::dashboards_get(&env.roots).ok()?),
            screens: screens_view(&env)?,
            overview: text_of(&overview),
            foreign: false,
        };
        let mut watcher = Self { projects: project_list(&overview), env, mark: fingerprint, frame, routes_good: None, builds: 3 };
        // Отказ файла поставки — отказ подъёма витрины: такой дом ведёт Node.
        watcher.build_routes(true)?;
        Some(watcher)
    }

    /// Собрать таблицу маршрутов. Отказ сборки оставляет последнюю успешную
    /// таблицу и кладёт рядом причину; у первой сборки прежней таблицы нет.
    fn build_routes(&mut self, first: bool) -> Option<()> {
        let event = match burnex_shellviews::routes::routes_get(&self.env.roots) {
            Ok(view) if view.get("buildError").is_none() => {
                self.routes_good = Some((view["routes"].clone(), view["navGroups"].clone()));
                json!({ "routes": view["routes"], "navGroups": view["navGroups"] })
            }
            Ok(view) => self.failed_routes(view["buildError"].clone()),
            Err(_) if first => return None,
            Err((_, reason)) => self.failed_routes(json!(reason)),
        };
        self.frame.routes = text_of(&event);
        Some(())
    }

    fn failed_routes(&self, reason: Value) -> Value {
        let (routes, groups) = self.routes_good.clone().unwrap_or((json!([]), json!([])));
        json!({ "routes": routes, "navGroups": groups, "buildError": reason })
    }

    fn next_build(&mut self) -> u64 {
        self.builds += 1;
        self.builds
    }

    pub fn frame(&self) -> Frame {
        self.frame.clone()
    }

    pub fn env(&self) -> &Env {
        &self.env
    }

    /// Состав экранов на момент нового соединения: Node спрашивает его у ядра
    /// на каждое подключение, не дожидаясь такта. `false` — состав ведёт Node.
    pub fn refresh(&mut self) -> bool {
        match screens_view(&self.env) {
            Some(screens) => self.frame.screens = screens,
            None => self.frame.foreign = true,
        }
        !self.frame.foreign
    }

    /// Один опрос. `Some` — такт: отпечаток сдвинулся, слушатели получают кадр.
    /// Каждая часть пересобирается только по своей части отпечатка.
    pub fn poll(&mut self) -> Option<Frame> {
        let (next, foreign) = mark(&self.env);
        if foreign {
            self.frame.foreign = true;
            return Some(self.frame());
        }
        if next == self.mark {
            return None;
        }
        let previous = std::mem::replace(&mut self.mark, next);
        if previous.runs != self.mark.runs
            && let Ok(overview) = burnex_views::overview(&self.env.runs_root, now_ms())
        {
            self.frame.overview = text_of(&overview);
            // Очередь строится по проектам обзора: новый проект обязан получить свой раздел.
            let projects = project_list(&overview);
            if projects != self.projects {
                self.projects = projects;
                self.frame.backlog = Part { build: self.next_build(), text: text_of(&backlog_view(&self.env)) };
            }
        }
        if previous.backlog != self.mark.backlog {
            self.frame.backlog = Part { build: self.next_build(), text: text_of(&backlog_view(&self.env)) };
        }
        if previous.widgets != self.mark.widgets {
            self.frame.widgets = Part { build: self.next_build(), text: text_of(&widgets_view(&self.env)) };
        }
        if previous.routes != self.mark.routes {
            self.build_routes(false);
        }
        if previous.dashboards != self.mark.dashboards
            && let Ok(view) = burnex_shellviews::dashboards::dashboards_get(&self.env.roots)
        {
            self.frame.dashboards = text_of(&view);
        }
        if previous.proposals != self.mark.proposals
            && let Some(view) = proposals_view(&self.env)
        {
            self.frame.proposals = Part { build: self.next_build(), text: text_of(&view) };
        }
        // Состав экранов Node спрашивает у ядра на каждый такт.
        self.refresh();
        Some(self.frame())
    }
}

// --- события соединения ---------------------------------------------------------

/// Что соединение уже получило: событие уходит только при отличии от отправленного.
#[derive(Debug, Default)]
pub struct Sent {
    backlog: Option<u64>,
    widgets: Option<u64>,
    proposals: Option<u64>,
    routes: Option<Arc<str>>,
    dashboards: Option<Arc<str>>,
    plugins: bool,
    screens: Option<Arc<str>>,
}

pub(crate) fn event(out: &mut String, name: &str, data: &str) {
    out.push_str("event: ");
    out.push_str(name);
    out.push_str("\ndata: ");
    out.push_str(data);
    out.push_str("\n\n");
}

/// Отпечаток страницы — один раз на соединение, первым событием.
pub fn build_event(build: &str) -> String {
    let mut out = String::new();
    event(&mut out, "build", &json!({ "build": build }).to_string());
    out
}

fn changed(sent: &mut Option<Arc<str>>, current: &Arc<str>) -> bool {
    if sent.as_deref() == Some(&**current) {
        return false;
    }
    *sent = Some(current.clone());
    true
}

fn rebuilt(sent: &mut Option<u64>, current: &Part) -> bool {
    if *sent == Some(current.build) {
        return false;
    }
    *sent = Some(current.build);
    true
}

/// События одного такта в порядке Node: обзор — всегда, очередь, виджеты и
/// предложения — когда наблюдатель собрал новые, маршруты, дашборды, плагины и
/// экраны — когда изменилось содержимое; снимок наблюдаемого прогона — всегда.
/// Плагины и экраны идут последними: Node спрашивает их у ядра и шлёт микрозадачей позже.
pub fn render(frame: &Frame, sent: &mut Sent, run: Option<&str>) -> String {
    let mut out = String::new();
    event(&mut out, "overview", &frame.overview);
    if rebuilt(&mut sent.backlog, &frame.backlog) {
        event(&mut out, "backlog", &frame.backlog.text);
    }
    if rebuilt(&mut sent.widgets, &frame.widgets) {
        event(&mut out, "widgets", &frame.widgets.text);
    }
    if rebuilt(&mut sent.proposals, &frame.proposals) {
        event(&mut out, "proposals", &frame.proposals.text);
    }
    if changed(&mut sent.routes, &frame.routes) {
        event(&mut out, "routes", &frame.routes);
    }
    if changed(&mut sent.dashboards, &frame.dashboards) {
        event(&mut out, "dashboards", &frame.dashboards);
    }
    if let Some(snapshot) = run {
        event(&mut out, "run", snapshot);
    }
    // Состав браузерных строк у дома без плагинов пуст и не меняется.
    if !sent.plugins {
        sent.plugins = true;
        event(&mut out, "plugins", r#"{"plugins":[]}"#);
    }
    if changed(&mut sent.screens, &frame.screens) {
        event(&mut out, "screens", &frame.screens);
    }
    out
}

/// Снимок наблюдаемого прогона (`?run=<проект>/<прогон>`): по каталогу, без
/// него — по записи хранилища расхода. Негодный адрес и убранный прогон события не дают.
pub fn run_snapshot(runs_root: &Path, query: &[(String, String)]) -> Option<String> {
    burnex_views::run(runs_root, query).ok().map(|snapshot| snapshot.to_string())
}

// --- подписка -------------------------------------------------------------------

struct Live {
    id: u64,
    watcher: Watcher,
    sender: broadcast::Sender<Frame>,
}

/// Наблюдатель сервера и его слушатели.
pub struct Hub {
    period: Duration,
    live: Mutex<Option<Live>>,
    started: std::sync::atomic::AtomicU64,
}

/// Подписка одного соединения: кадр на момент подключения и такты после него.
pub struct Subscription {
    pub frame: Frame,
    pub frames: broadcast::Receiver<Frame>,
    pub env: Env,
}

impl Hub {
    pub fn new(period: Duration) -> Arc<Self> {
        Arc::new(Self { period, live: Mutex::new(None), started: std::sync::atomic::AtomicU64::new(0) })
    }

    fn lock(&self) -> MutexGuard<'_, Option<Live>> {
        self.live.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Идёт ли опрос: без слушателей наблюдателя нет.
    pub fn watching(&self) -> bool {
        self.lock().is_some()
    }

    /// Подписать соединение; первое поднимает наблюдателя и задачу опроса.
    /// `None` — поток ведёт Node. Читает файлы: звать вне потока соединений.
    pub fn subscribe(self: &Arc<Self>, env: impl FnOnce() -> Option<Env>, runtime: &tokio::runtime::Handle) -> Option<Subscription> {
        let mut live = self.lock();
        if let Some(current) = live.as_mut() {
            if !current.watcher.refresh() {
                // Прежние слушатели увидят закрытый канал и переподключатся к Node.
                *live = None;
                return None;
            }
            return Some(Subscription { frame: current.watcher.frame(), frames: current.sender.subscribe(), env: current.watcher.env().clone() });
        }
        let watcher = Watcher::start(env()?)?;
        let (sender, frames) = broadcast::channel(BACKLOG_OF_FRAMES);
        let id = self.started.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let subscription = Subscription { frame: watcher.frame(), frames, env: watcher.env().clone() };
        *live = Some(Live { id, watcher, sender });
        runtime.spawn(poll_loop(self.clone(), id));
        Some(subscription)
    }

    /// Один шаг задачи опроса; `false` — задаче пора завершиться: слушателей
    /// не осталось, наблюдателя сменили либо состав ушёл Node.
    fn step(&self, id: u64) -> bool {
        let mut live = self.lock();
        let Some(current) = live.as_mut().filter(|current| current.id == id) else { return false };
        if current.sender.receiver_count() == 0 {
            *live = None;
            return false;
        }
        if let Some(frame) = current.watcher.poll() {
            let foreign = frame.foreign;
            // Отказ отправки значит лишь, что слушатели ушли: следующий шаг это увидит.
            let _ = current.sender.send(frame);
            if foreign {
                *live = None;
                return false;
            }
        }
        true
    }
}

async fn poll_loop(hub: Arc<Hub>, id: u64) {
    let mut ticker = tokio::time::interval_at(tokio::time::Instant::now() + hub.period, hub.period);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        ticker.tick().await;
        let stepping = hub.clone();
        // Опрос читает файлы: вне потока, который обслуживает соединения.
        match tokio::task::spawn_blocking(move || stepping.step(id)).await {
            Ok(true) => {}
            Ok(false) => break,
            Err(_) => {
                // Опрос упал: наблюдатель снимается, слушатели переподключатся.
                let mut live = hub.lock();
                if live.as_ref().is_some_and(|current| current.id == id) {
                    *live = None;
                }
                break;
            }
        }
    }
}

// --- обработчик -----------------------------------------------------------------

/// Состояние тела ответа: первый обмен, затем по блоку событий на такт.
struct Connection {
    first: Option<String>,
    frames: broadcast::Receiver<Frame>,
    sent: Sent,
    runs_root: PathBuf,
    query: Arc<Vec<(String, String)>>,
}

async fn next_block(mut connection: Connection) -> Option<(Result<Bytes, Infallible>, Connection)> {
    if let Some(first) = connection.first.take() {
        return Some((Ok(Bytes::from(first)), connection));
    }
    loop {
        match connection.frames.recv().await {
            // Состав ушёл Node: поток закрывается, страница переподключится.
            Ok(frame) if frame.foreign => return None,
            Ok(frame) => {
                let (runs_root, query) = (connection.runs_root.clone(), connection.query.clone());
                let run = tokio::task::spawn_blocking(move || run_snapshot(&runs_root, &query)).await.ok().flatten();
                let block = render(&frame, &mut connection.sent, run.as_deref());
                return Some((Ok(Bytes::from(block)), connection));
            }
            Err(broadcast::error::RecvError::Lagged(_)) => {}
            Err(broadcast::error::RecvError::Closed) => return None,
        }
    }
}

/// `GET /api/events`. Соединение, чей состав зависит от ядра плагинов Node,
/// пересылается ему целиком. Закрытое клиентом соединение роняет тело ответа,
/// а с ним подписку: отдельной задачи у соединения нет.
pub(crate) async fn stream(State(app): Shared, method: Method, uri: Uri, headers: HeaderMap, body: Bytes) -> Response {
    let (Some(place), true, Ok(Query(query))) = (app.place.clone(), method == Method::GET, Query::<Vec<(String, String)>>::try_from_uri(&uri)) else {
        return forward(&app, method, uri, headers, body).await;
    };
    if app.pipelines().is_err() {
        return stream_without_pipelines(app, place).await;
    }
    let query = Arc::new(query);
    let (hub, project, asked, runtime) = (app.events.clone(), app.kernel.paths.project.clone(), query.clone(), tokio::runtime::Handle::current());
    // Первая сборка читает файлы: вне потока, который обслуживает соединения.
    let opened = tokio::task::spawn_blocking(move || {
        let engine_root = place.engine_root.clone();
        let env = || Some(Env { runs_root: schedule::runs_root(&place)?, roots: Roots { home: place.user_home.clone(), project_root: project, engine_root: place.engine_root.clone() } });
        let subscription = hub.subscribe(env, &runtime)?;
        let page = burnex_shellviews::assets::dashboard_page(&burnex_shellviews::assets::dashboard_path(&engine_root.to_string_lossy()));
        let run = run_snapshot(&subscription.env.runs_root, &asked);
        Some((subscription, page.map(|page| page.build), run))
    })
    .await
    .ok()
    .flatten();
    let Some((subscription, build, run)) = opened else { return forward(&app, method, uri, headers, body).await };

    let mut sent = Sent::default();
    let mut first = build.as_deref().map(build_event).unwrap_or_default();
    first.push_str(&render(&subscription.frame, &mut sent, run.as_deref()));
    let switched = switched(app.clone(), [PIPELINES].as_slice());
    let connection = Connection { first: Some(first), frames: subscription.frames, sent, runs_root: subscription.env.runs_root, query };
    event_stream(futures_util::stream::unfold(connection, next_block).take_until(Box::pin(switched)))
}

/// Пакет отключили или включили при открытом соединении: оно закрывается, страница
/// переподключается сама и получает другой состав.
async fn switched(app: Arc<crate::App>, packages: &[&str]) {
    let working = || packages.iter().map(|name| app.kernel.require_builtin(name).is_ok()).collect::<Vec<_>>();
    let before = working();
    while working() == before {
        tokio::time::sleep(POLL).await;
    }
}

/// Поток без пайплайнов: наблюдать не за чем, страница получает адреса и экраны один раз.
async fn stream_without_pipelines(app: Arc<crate::App>, place: schedule::Place) -> Response {
    let roots = Roots { home: place.user_home, project_root: app.kernel.paths.project.clone(), engine_root: place.engine_root };
    let page = burnex_shellviews::assets::dashboard_page(&burnex_shellviews::assets::dashboard_path(&roots.engine_root.to_string_lossy()));
    let mut first = page.map(|page| build_event(&page.build)).unwrap_or_default();
    if let Ok(routes) = burnex_shellviews::routes::without_pipelines(&roots) {
        event(&mut first, "routes", &json!({ "routes": routes["routes"], "navGroups": routes["navGroups"] }).to_string());
    }
    event(&mut first, "plugins", r#"{"plugins":[]}"#);
    event(&mut first, "screens", &burnex_shellviews::screens::without_pipelines(&roots).to_string());
    let once = futures_util::stream::once(async move { Ok::<_, Infallible>(Bytes::from(first)) });
    event_stream(once.chain(futures_util::stream::pending()).take_until(Box::pin(switched(app, [CANVAS, PIPELINES].as_slice()))))
}

pub(crate) fn event_stream(blocks: impl futures_util::Stream<Item = Result<Bytes, Infallible>> + Send + 'static) -> Response {
    let mut response = Response::new(Body::from_stream(blocks));
    let headers = response.headers_mut();
    headers.insert(CONTENT_TYPE, "text/event-stream; charset=utf-8".parse().expect("постоянный заголовок"));
    headers.insert(CACHE_CONTROL, "no-store".parse().expect("постоянный заголовок"));
    headers.insert(CONNECTION, "keep-alive".parse().expect("постоянный заголовок"));
    response
}
