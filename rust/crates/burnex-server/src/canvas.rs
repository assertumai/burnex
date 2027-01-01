//! Маршруты холста `/api/canvas/` и живые доски.
//!
//! Открытая на экране доска живёт в памяти: снимок при подключении, дальше — разница.
//! Файл опрашивается, пока доску кто-то слушает: его правят команды агентов, а после
//! `git checkout` — и сам git. Правка с экрана попадает в поток сразу.

use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use axum::Router;
use axum::body::Bytes;
use axum::extract::{Query, Request, State};
use axum::http::header::{CACHE_CONTROL, CONTENT_DISPOSITION, CONTENT_SECURITY_POLICY, CONTENT_TYPE, X_CONTENT_TYPE_OPTIONS};
use axum::http::{HeaderValue, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch, post};
use burnex_canvas::{Board, Direction, HUMAN, Object, Objects, Op, Refusal, Store, Theme, layout, layout_ops, png, select, svg};
use burnex_document::config::resolve::cabinet_dir;
use burnex_manifest::CANVAS;
use futures_util::StreamExt;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::broadcast;

use crate::{App, Shared, events, node_fail, node_json, schedule};

/// Шаг опроса открытой доски: правка агента видна сразу, а сверяется одна запись каталога.
const POLL: Duration = Duration::from_millis(250);
/// Сколько правок ждут медленную вкладку; отставшая дальше переподключается за снимком.
const BACKLOG: usize = 64;

// --- живая доска ---------------------------------------------------------------

/// Время правки, размер и номер файла: запись через переименование меняет номер.
type Stamp = Option<(i64, i64, u64, u64)>;

fn stamp(file: &Path) -> Stamp {
    fs::metadata(file).ok().map(|meta| (meta.mtime(), meta.mtime_nsec(), meta.len(), meta.ino()))
}

struct Live {
    store: Store,
    board: String,
    file: PathBuf,
    stamp: Stamp,
    state: Result<Board, String>,
    /// Номер последней правки. Растёт и через перезапуск сервера: начинается с часов.
    seq: u64,
    sender: broadcast::Sender<Arc<str>>,
}

fn frame(name: &str, data: &Value) -> Arc<str> {
    let mut out = String::new();
    events::event(&mut out, name, &data.to_string());
    Arc::from(out)
}

fn fields<'a>(objects: impl IntoIterator<Item = (&'a String, &'a Object)>) -> Value {
    Value::Object(objects.into_iter().map(|(id, object)| (id.clone(), Value::Object(object.fields()))).collect())
}

fn clock() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |elapsed| elapsed.as_millis() as u64)
}

impl Live {
    fn open(store: Store, board: &str) -> Result<Self, Refusal> {
        let file = store.file(board)?;
        let stamp = stamp(&file);
        let state = match store.read(board) {
            Err(refusal @ Refusal::NotFound(_)) => return Err(refusal),
            read => read.map_err(|error| error.to_string()),
        };
        Ok(Self { store, board: board.to_string(), file, stamp, state, seq: clock(), sender: broadcast::channel(BACKLOG).0 })
    }

    /// Первое событие соединения.
    fn snapshot(&self) -> Arc<str> {
        match &self.state {
            Ok(board) => frame("state", &json!({ "seq": self.seq, "title": board.title, "objects": fields(&board.objects) })),
            Err(reason) => frame("broken", &json!({ "error": reason })),
        }
    }

    /// Сверить память с файлом и разослать разницу.
    fn sync(&mut self) {
        // Отпечаток берётся до чтения: правка, вставшая между ними, попадёт в следующую сверку.
        let now = stamp(&self.file);
        if now == self.stamp {
            return;
        }
        self.stamp = now;
        let next = match self.store.read(&self.board) {
            Err(Refusal::NotFound(_)) => {
                self.state = Err("доска удалена".into());
                let _ = self.sender.send(frame("deleted", &json!({})));
                return;
            }
            read => read.map_err(|error| error.to_string()),
        };
        if next == self.state {
            return;
        }
        self.seq += 1;
        let before = std::mem::replace(&mut self.state, next);
        let event = match (&before, &self.state) {
            (Ok(before), Ok(after)) => {
                let set = after.objects.iter().filter(|(id, object)| before.objects.get(*id) != Some(object));
                let removed: Vec<&String> = before.objects.keys().filter(|id| !after.objects.contains_key(*id)).collect();
                frame("change", &json!({ "seq": self.seq, "title": after.title, "set": fields(set), "removed": removed }))
            }
            _ => self.snapshot(),
        };
        // Отказ отправки значит лишь, что слушателей нет.
        let _ = self.sender.send(event);
    }
}

/// Доски, открытые на экранах, по файлу.
#[derive(Default)]
pub(crate) struct Hub(Mutex<HashMap<PathBuf, Arc<Mutex<Live>>>>);

fn hold<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl Hub {
    fn subscribe(self: &Arc<Self>, store: Store, board: &str, runtime: &tokio::runtime::Handle) -> Result<(Arc<str>, broadcast::Receiver<Arc<str>>), Refusal> {
        let file = store.file(board)?;
        let mut boards = hold(&self.0);
        let live = match boards.get(&file) {
            Some(live) => live.clone(),
            None => {
                let live = Arc::new(Mutex::new(Live::open(store, board)?));
                boards.insert(file.clone(), live.clone());
                runtime.spawn(watch(self.clone(), file));
                live
            }
        };
        let mut live = hold(&live);
        live.sync();
        Ok((live.snapshot(), live.sender.subscribe()))
    }

    /// Разослать только что записанное. Номер — тот, с которым правка уже в потоке;
    /// у доски без слушателей это часы: снимок будущего соединения возьмёт не меньше.
    fn written(&self, file: &Path) -> u64 {
        let live = hold(&self.0).get(file).cloned();
        live.map_or_else(clock, |live| {
            let mut live = hold(&live);
            live.sync();
            live.seq
        })
    }

    /// Один опрос; `false` — слушателей не осталось.
    fn step(&self, file: &Path) -> bool {
        let live = {
            let mut boards = hold(&self.0);
            let Some(live) = boards.get(file).cloned() else { return false };
            if hold(&live).sender.receiver_count() == 0 {
                boards.remove(file);
                return false;
            }
            live
        };
        hold(&live).sync();
        true
    }
}

async fn watch(hub: Arc<Hub>, file: PathBuf) {
    loop {
        tokio::time::sleep(POLL).await;
        let (stepping, path) = (hub.clone(), file.clone());
        match tokio::task::spawn_blocking(move || stepping.step(&path)).await {
            Ok(true) => {}
            Ok(false) => return,
            Err(_) => {
                // Опрос упал: слушатели увидят закрытый канал и переподключатся.
                hold(&hub.0).remove(&file);
                return;
            }
        }
    }
}

// --- проекты -------------------------------------------------------------------

/// Показанные витриной проекты и проект, в котором запущен сервер.
fn projects(app: &App) -> Vec<(String, PathBuf)> {
    let shown = app.place.as_ref().and_then(schedule::runs_root).map(|runs_root| burnex_backlog::ui::shown_projects(&runs_root)).unwrap_or_default();
    let mut projects: Vec<(String, PathBuf)> = shown.into_iter().filter_map(|project| Some((project.key, PathBuf::from(project.path?)))).filter(|(_, path)| path.is_dir()).collect();
    if let Some(own) = &app.kernel.paths.project {
        let same = |path: &Path| path == own || path.canonicalize().is_ok_and(|path| own.canonicalize().is_ok_and(|own| path == own));
        if !projects.iter().any(|(_, path)| same(path)) {
            projects.push((burnex_journal::project_key(own), own.clone()));
        }
    }
    projects
}

/// Доска запроса: `?project=<ключ>&board=<имя>`. Путь берётся из списка проектов, а не из запроса.
#[derive(Deserialize)]
struct Target {
    project: String,
    #[serde(default)]
    board: String,
}

impl Target {
    fn store(&self, app: &App) -> Result<Store, Refusal> {
        let (_, path) = projects(app).into_iter().find(|(key, _)| *key == self.project).ok_or_else(|| Refusal::NotFound(format!("нет проекта «{}»", self.project)))?;
        Ok(Store::new(&cabinet_dir(&path)))
    }
}

// --- ответы --------------------------------------------------------------------

fn refused(refusal: &Refusal) -> Response {
    let status = match refusal {
        Refusal::NotFound(_) => StatusCode::NOT_FOUND,
        Refusal::Invalid(_) => StatusCode::BAD_REQUEST,
        Refusal::Conflict(conflicts) => return node_json(StatusCode::CONFLICT, &json!({ "error": refusal.to_string(), "conflicts": conflicts })),
        Refusal::Internal(_) => StatusCode::INTERNAL_SERVER_ERROR,
    };
    node_fail(status, refusal)
}

/// Работа с файлами — вне потока, который обслуживает соединения.
async fn blocking<T: Send + 'static>(work: impl FnOnce() -> Result<T, Refusal> + Send + 'static) -> Result<T, Response> {
    match tokio::task::spawn_blocking(work).await {
        Ok(Ok(done)) => Ok(done),
        Ok(Err(refusal)) => Err(refused(&refusal)),
        Err(_) => Err(node_fail(StatusCode::INTERNAL_SERVER_ERROR, "обработчик холста упал")),
    }
}

async fn answer(status: StatusCode, work: impl FnOnce() -> Result<Value, Refusal> + Send + 'static) -> Response {
    blocking(work).await.map_or_else(|refusal| refusal, |view| node_json(status, &view))
}

/// Файл доски чужого происхождения: страницей интерфейса он не исполняется.
fn file_response(bytes: Vec<u8>, mime: &'static str, cache: &'static str) -> Response {
    let mut response = bytes.into_response();
    let headers = response.headers_mut();
    for (name, value) in [(CONTENT_TYPE, mime), (CACHE_CONTROL, cache), (CONTENT_SECURITY_POLICY, "sandbox; default-src 'none'; style-src 'unsafe-inline'; img-src data:"), (X_CONTENT_TYPE_OPTIONS, "nosniff")] {
        headers.insert(name, HeaderValue::from_static(value));
    }
    response
}

async fn guard_canvas(State(app): Shared, request: Request, next: Next) -> Response {
    match app.kernel.require_builtin(CANVAS) {
        Ok(()) => next.run(request).await,
        Err(reason) => node_fail(StatusCode::CONFLICT, format!("{reason:#}")),
    }
}

pub(crate) fn routes(app: &Arc<App>) -> Router<Arc<App>> {
    Router::new()
        .route("/boards", get(list).post(create))
        .route("/board", patch(rename).delete(remove))
        .route("/events", get(stream))
        .route("/apply", post(apply))
        .route("/layout", post(arrange))
        .route("/image", get(image).post(add_image))
        .route("/export", get(export))
        .layer(middleware::from_fn_with_state(app.clone(), guard_canvas))
}

// --- маршруты ------------------------------------------------------------------

async fn list(State(app): Shared) -> Response {
    answer(StatusCode::OK, move || {
        let view = |(key, path): (String, PathBuf)| json!({ "key": key, "path": path, "boards": Store::new(&cabinet_dir(&path)).list() });
        Ok(json!({ "projects": projects(&app).into_iter().map(view).collect::<Vec<_>>() }))
    })
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Title {
    title: String,
}

async fn create(State(app): Shared, Query(target): Query<Target>, axum::Json(asked): axum::Json<Title>) -> Response {
    answer(StatusCode::CREATED, move || {
        let board = target.store(&app)?.create(&asked.title, None)?;
        Ok(json!({ "board": board.id, "title": board.title }))
    })
    .await
}

async fn rename(State(app): Shared, Query(target): Query<Target>, axum::Json(asked): axum::Json<Title>) -> Response {
    answer(StatusCode::OK, move || {
        let store = target.store(&app)?;
        let board = store.rename(&target.board, &asked.title)?;
        app.canvas.written(&store.file(&target.board)?);
        Ok(json!({ "board": board.id, "title": board.title }))
    })
    .await
}

async fn remove(State(app): Shared, Query(target): Query<Target>) -> Response {
    answer(StatusCode::OK, move || {
        let store = target.store(&app)?;
        store.delete(&target.board)?;
        app.canvas.written(&store.file(&target.board)?);
        Ok(json!({ "deleted": target.board }))
    })
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Batch {
    ops: Vec<Op>,
}

/// Правка с экрана: тем же путём, что у агента, с подписью человека.
async fn apply(State(app): Shared, Query(target): Query<Target>, axum::Json(batch): axum::Json<Batch>) -> Response {
    answer(StatusCode::OK, move || {
        let store = target.store(&app)?;
        let (_, done) = store.apply(&target.board, batch.ops, HUMAN, false)?;
        let seq = app.canvas.written(&store.file(&target.board)?);
        Ok(json!({ "seq": seq, "removed": fields(&done.removed) }))
    })
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Arrange {
    /// Объекты, которые раскладываются; без них — всё, что связано стрелками.
    only: Option<BTreeSet<String>>,
    #[serde(default)]
    down: bool,
}

/// Операции раскладки. Применяет их экран обычной правкой: так раскладку можно отменить.
async fn arrange(State(app): Shared, Query(target): Query<Target>, axum::Json(asked): axum::Json<Arrange>) -> Response {
    answer(StatusCode::OK, move || {
        let board = target.store(&app)?.read(&target.board)?;
        let direction = if asked.down { Direction::Down } else { Direction::Right };
        Ok(json!({ "ops": layout_ops(&board.objects, &layout(&board.objects, asked.only.as_ref(), direction)) }))
    })
    .await
}

async fn add_image(State(app): Shared, Query(target): Query<Target>, body: Bytes) -> Response {
    answer(StatusCode::CREATED, move || Ok(json!({ "src": target.store(&app)?.add_image(&target.board, &body)? }))).await
}

#[derive(Deserialize)]
struct Named {
    project: String,
    board: String,
    name: String,
}

async fn image(State(app): Shared, Query(Named { project, board, name }): Query<Named>) -> Response {
    let found = blocking(move || {
        let store = Target { project, board: board.clone() }.store(&app)?;
        store.image(&board, &name).ok_or_else(|| Refusal::NotFound(format!("у доски нет изображения {name}")))
    });
    // Имя изображения — отпечаток содержимого: устареть оно не может.
    found.await.map_or_else(|refusal| refusal, |(bytes, mime)| file_response(bytes, mime, "private, max-age=31536000, immutable"))
}

#[derive(Deserialize)]
struct Export {
    project: String,
    board: String,
    format: String,
    #[serde(default)]
    theme: String,
    /// Выделенные объекты через запятую; без них — вся доска.
    ids: Option<String>,
}

async fn export(State(app): Shared, Query(asked): Query<Export>) -> Response {
    let (format, board) = (asked.format.clone(), asked.board.clone());
    let drawn = blocking(move || {
        let store = Target { project: asked.project, board: asked.board.clone() }.store(&app)?;
        let board = store.read(&asked.board)?;
        let ids: Option<BTreeSet<String>> = asked.ids.map(|ids| ids.split(',').map(str::to_string).collect());
        let shown: Objects = select(&board.objects, ids.as_ref(), None);
        let theme = if asked.theme == "dark" { Theme::Dark } else { Theme::Light };
        let picture = svg(&board.objects, &shown, theme, &|src| store.image(&board.id, src));
        match asked.format.as_str() {
            "svg" => Ok((picture.into_bytes(), "image/svg+xml")),
            "png" => Ok((png(&picture, 2.0)?, "image/png")),
            other => Err(Refusal::Invalid(format!("формат «{other}»: есть svg и png"))),
        }
    });
    match drawn.await {
        Ok((bytes, mime)) => {
            let mut response = file_response(bytes, mime, "no-store");
            // Имя доски уже проверено чтением: латиница, цифры и дефис.
            if let Ok(name) = HeaderValue::from_str(&format!("attachment; filename=\"{board}.{format}\"")) {
                response.headers_mut().insert(CONTENT_DISPOSITION, name);
            }
            response
        }
        Err(refusal) => refusal,
    }
}

/// Поток доски: `state` — снимок, `change` — разница, `broken` — файл не читается,
/// `deleted` — доски больше нет. Отключение пакета поток закрывает.
async fn stream(State(app): Shared, Query(target): Query<Target>) -> Response {
    let (opening, runtime) = (app.clone(), tokio::runtime::Handle::current());
    let opened = blocking(move || opening.canvas.subscribe(target.store(&opening)?, &target.board, &runtime)).await;
    let (snapshot, frames) = match opened {
        Ok(opened) => opened,
        Err(refusal) => return refusal,
    };
    let first = futures_util::stream::once(async move { format!("retry: 1000\n\n{snapshot}") });
    let rest = futures_util::stream::unfold(frames, |mut frames| async move {
        // Отставшая вкладка закрывается и берёт новый снимок.
        let frame = frames.recv().await.ok()?;
        Some((frame.to_string(), frames))
    });
    let disabled = async move {
        while app.kernel.require_builtin(CANVAS).is_ok() {
            tokio::time::sleep(events::POLL).await;
        }
    };
    events::event_stream(first.chain(rest).map(|text| Ok(Bytes::from(text))).take_until(Box::pin(disabled)))
}
