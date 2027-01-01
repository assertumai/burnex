//! Модули страницы: виджеты и экраны пакетов (`/widgets/`), общие модули (`/shared/`), плагины (`/plugins/`).
//! Исходники собирает готовая программа esbuild из поставки, Node для этого не нужен. Правила и тексты те же,
//! что в `src/parts/ui/widgets.ts` и `daemon/server.ts`.
//!
//! Ошибка сборки — исполняемый модуль с кодом 200: `import()` браузера превращает любой другой ответ
//! в ошибку без причины, а так страница показывает её на месте виджета.

use std::collections::VecDeque;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::http::header::{ACCESS_CONTROL_ALLOW_ORIGIN, ORIGIN};
use axum::http::{HeaderMap, HeaderValue, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use burnex_document::paths::{basename, resolve};
use burnex_shellviews::assets::{MODULE_HEADERS, frame_reply};
use burnex_shellviews::routes::is_safe_segment;
use burnex_shellviews::shared::{import_map, package_of, shared_module, specifiers_of};
use burnex_shellviews::widgets::{Located, WidgetSource, locate, widget_version};
use burnex_shellviews::{Roots, plugins};
use serde_json::{Value, json};

use crate::exec::{Ended, Spawn, run};
use crate::{App, asset, node_fail, schedule};

const ERROR_HEADER: &str = "x-stepcast-widget-error";
/// Сборка одного файла занимает доли секунды; зависшая программа страницу не держит.
const LIMIT: Duration = Duration::from_secs(60);
/// Каждая правка файла оставляет запись, поэтому их число ограничено.
const HELD: usize = 200;

/// Собранный модуль либо модуль ошибки.
#[derive(Debug, Clone)]
struct Module {
    code: Arc<str>,
    failed: bool,
}

/// Место и текст ошибки сборки.
struct Failure {
    line: u64,
    column: u64,
    text: String,
}

impl Failure {
    fn plain(text: String) -> Self {
        Self { line: 0, column: 0, text }
    }

    fn module(&self, file: &str) -> Module {
        let failure = json!({ "file": file, "line": self.line, "column": self.column, "text": self.text });
        Module { code: format!("export const __burnexWidgetError = {failure};\nexport default undefined;\n").into(), failed: true }
    }
}

/// Сборщик модулей: помнит собранное по файлу и его версии.
#[derive(Default)]
pub(crate) struct Compiler {
    held: Mutex<VecDeque<(PathBuf, String, Module)>>,
    missing_named: AtomicBool,
}

/// Готовая программа esbuild: рядом с поставкой либо выше, где её поставил менеджер пакетов.
fn esbuild(engine_root: &Path) -> Result<PathBuf, String> {
    let system = if cfg!(target_os = "macos") { "darwin" } else { std::env::consts::OS };
    let arch = match std::env::consts::ARCH {
        "aarch64" => "arm64",
        "x86_64" => "x64",
        other => other,
    };
    let name = format!("node_modules/@esbuild/{system}-{arch}/bin/esbuild");
    engine_root.ancestors().map(|dir| dir.join(&name)).find(|program| program.is_file()).ok_or_else(|| {
        format!("Компилятор виджетов недоступен: зависимость \"esbuild\" не установлена или не собрана для этой платформы (нет {})", engine_root.join(name).display())
    })
}

/// Первая ошибка печати esbuild: `✘ [ERROR] <текст>`, через пустую строку — `<файл>:<строка>:<колонка>:`.
fn first_error(printed: &str) -> Failure {
    let Some((_, rest)) = printed.split_once("[ERROR] ") else { return Failure::plain(printed.trim().to_string()) };
    let (text, rest) = rest.split_once("\n\n").unwrap_or((rest, ""));
    let mut place = rest.lines().next().unwrap_or_default().trim().trim_end_matches(':').rsplitn(3, ':').map(str::parse);
    match (place.next(), place.next()) {
        (Some(Ok(column)), Some(Ok(line))) => Failure { line, column, text: text.trim().to_string() },
        _ => Failure::plain(text.trim().to_string()),
    }
}

/// Имя пакета, которому принадлежит файл: ближайший `package.json` вверх по дереву.
fn nearest_package(file: &Path) -> Option<String> {
    let manifest = file.ancestors().skip(1).map(|dir| dir.join("package.json")).find(|manifest| manifest.exists())?;
    serde_json::from_str::<Value>(&fs::read_to_string(manifest).ok()?).ok()?.get("name")?.as_str().map(str::to_string)
}

/// Общий модуль страницы, который плагин принёс с собой или берёт мимо таблицы: второй экземпляр
/// ломает страницу, а имени вне таблицы браузер не найдёт.
fn shared_fault(metafile: &Value, cwd: &str) -> Option<String> {
    let inputs = metafile.get("inputs").and_then(Value::as_object)?;
    for input in inputs.keys() {
        let file = resolve(cwd, input);
        if let Some(package) = nearest_package(Path::new(&file)) {
            let names = specifiers_of(&package);
            if !names.is_empty() {
                return Some(format!("Браузерная половина приносит собственный экземпляр общего модуля витрины: файл {file} принадлежит пакету \"{package}\", а это имя есть в таблице общих модулей. Импортируйте {names} голым именем — экземпляр даст страница, свой в бандл приносить нельзя."));
            }
        }
    }
    let known = import_map();
    let imported = inputs.values().filter_map(|input| input.get("imports")?.as_array()).flatten().filter_map(|import| import.get("path")?.as_str());
    imported.filter(|name| !name.starts_with('.') && !name.starts_with('/') && !known.contains_key(*name)).find_map(|name| {
        let package = package_of(name);
        let names = specifiers_of(package);
        (!names.is_empty()).then(|| format!("Браузерная половина импортирует \"{name}\" — подпуть пакета \"{package}\", которого нет в таблице общих модулей: карта имён страницы несёт ровно её специфаки ({names}), и браузер отказал бы этому импорту при загрузке. Возьмите нужное из {names}; подпуть сверх таблицы заводится её пополнением (docs/plugins.md), а не импортом."))
    })
}

impl Compiler {
    fn known(&self, file: &Path, version: &str) -> Option<Module> {
        let mut held = self.held.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let at = held.iter().position(|(known, of, _)| known == file && of == version)?;
        // Спрошенная запись уходит последней.
        let entry = held.remove(at)?;
        let module = entry.2.clone();
        held.push_back(entry);
        Some(module)
    }

    fn keep(&self, file: &Path, version: String, module: &Module) {
        let mut held = self.held.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        held.retain(|(known, ..)| known != file);
        held.push_back((file.to_path_buf(), version, module.clone()));
        if held.len() > HELD {
            held.pop_front();
        }
    }

    /// Собрать модуль; `build` получает программу и рабочий каталог.
    async fn module(&self, engine_root: &Path, file: &Path, version: String, build: impl AsyncFnOnce(&Path, &Path) -> Result<String, Failure>) -> Module {
        if let Some(module) = self.known(file, &version) {
            return module;
        }
        let name = file.to_string_lossy();
        let program = match esbuild(engine_root) {
            Ok(program) => program,
            Err(reason) => {
                // Не запоминается: программу могут поставить при работающем сервере.
                if !self.missing_named.swap(true, Ordering::Relaxed) {
                    eprintln!("{reason}");
                }
                return Failure::plain(reason).module(&name);
            }
        };
        let cwd = std::env::current_dir().unwrap_or_else(|_| engine_root.to_path_buf());
        let module = match build(&program, &cwd).await {
            Ok(code) => Module { code: code.into(), failed: false },
            Err(failure) => failure.module(&name),
        };
        self.keep(file, version, &module);
        module
    }

    /// Виджет — один файл: импорты остаются именами, их разрешает карта страницы. `None` — файл исчез.
    async fn widget(&self, engine_root: &Path, file: &str) -> Option<Module> {
        let version = widget_version(file)?;
        let source = tokio::fs::read(file).await.ok()?;
        let source = String::from_utf8_lossy(&source);
        let build = async |program: &Path, cwd: &Path| {
            let flags = ["--loader=tsx", "--jsx=automatic", "--format=esm"].map(str::to_string).into_iter().chain([format!("--sourcefile={file}")]);
            call(program, flags, cwd, &source).await
        };
        Some(self.module(engine_root, Path::new(file), version, build).await)
    }

    /// Браузерная половина плагина — бандл: свои файлы внутри, общие модули страницы снаружи.
    async fn plugin(&self, engine_root: &Path, plugin: &plugins::PagePlugin) -> Module {
        let build = async |program: &Path, cwd: &Path| {
            let fault = |error: std::io::Error| Failure::plain(error.to_string());
            let out = tempfile::tempdir().map_err(fault)?;
            let meta = out.path().join("meta.json");
            let flags = [plugin.browser.to_string_lossy().into_owned(), "--bundle".into(), "--format=esm".into(), "--jsx=automatic".into(), "--loader:.css=css".into(), format!("--outdir={}", out.path().join("out").display()), format!("--metafile={}", meta.display())];
            call(program, flags.into_iter().chain(import_map().keys().map(|name| format!("--external:{name}"))), cwd, "").await?;
            let metafile = serde_json::from_str(&fs::read_to_string(&meta).map_err(fault)?).map_err(|error| Failure::plain(error.to_string()))?;
            if let Some(reason) = shared_fault(&metafile, &cwd.to_string_lossy()) {
                return Err(Failure::plain(reason));
            }
            let (mut code, mut style) = (None, None);
            for file in fs::read_dir(out.path().join("out")).map_err(fault)?.flatten().map(|entry| entry.path()) {
                match file.extension().and_then(|extension| extension.to_str()) {
                    Some("js") => code = Some(fs::read_to_string(&file).map_err(fault)?),
                    Some("css") => style = Some(fs::read_to_string(&file).map_err(fault)?),
                    _ => {}
                }
            }
            let code = code.ok_or_else(|| Failure::plain("Сборка бандла не дала JS-выхода".to_string()))?;
            Ok(style.map_or(code.clone(), |style| format!("{code}\nexport const __burnexWidgetStyle = {};\n", json!(style))))
        };
        self.module(engine_root, &plugin.browser, plugin.version(), build).await
    }
}

async fn call(program: &Path, flags: impl Iterator<Item = String>, cwd: &Path, stdin: &str) -> Result<String, Failure> {
    let common = ["--log-level=error", "--color=false"].map(str::to_string);
    let argv: Vec<String> = [program.to_string_lossy().into_owned()].into_iter().chain(flags).chain(common).collect();
    match run(Spawn { argv: &argv, cwd, env: None, stdin, timeout: Some(LIMIT) }).await {
        Ended::Exited { code: Some(0), stdout, .. } => Ok(stdout),
        Ended::Exited { stderr, .. } => Err(first_error(&stderr)),
        Ended::Timeout => Err(Failure::plain(format!("esbuild не закончил за {} с", LIMIT.as_secs()))),
        Ended::NotStarted(error) => Err(Failure::plain(format!("esbuild не запустился: {error}"))),
    }
}

/// Ответ с модулем. `framed` — модуль просит рамка: у её документа нет источника, и без разрешения браузер его не отдаст.
fn module_reply(module: &Module, framed: bool) -> Response {
    let mut response = (StatusCode::OK, MODULE_HEADERS, module.code.to_string()).into_response();
    if module.failed {
        response.headers_mut().insert(ERROR_HEADER, HeaderValue::from_static("1"));
    }
    if framed {
        response.headers_mut().insert(ACCESS_CONTROL_ALLOW_ORIGIN, HeaderValue::from_static("null"));
    }
    response
}

/// Непустые сегменты адреса после первого: имя раздела уже проверено.
fn segments(uri: &Uri) -> Vec<&str> {
    uri.path().split('/').filter(|part| !part.is_empty()).skip(1).collect()
}

/// Раскодированный сегмент без окончания; `None` — другой вид адреса либо небезопасное имя.
fn segment(raw: &str, suffix: &str) -> Option<String> {
    let raw = raw.strip_suffix(suffix)?.as_bytes();
    let mut bytes = Vec::with_capacity(raw.len());
    let mut at = 0;
    while let Some(byte) = raw.get(at) {
        if *byte == b'%' {
            let digits = std::str::from_utf8(raw.get(at + 1..at + 3)?).ok().filter(|digits| digits.bytes().all(|digit| digit.is_ascii_hexdigit()))?;
            bytes.push(u8::from_str_radix(digits, 16).ok()?);
            at += 3;
        } else {
            bytes.push(*byte);
            at += 1;
        }
    }
    String::from_utf8(bytes).ok().filter(|name| is_safe_segment(name))
}

/// `/shared/<сегмент>.js`.
pub(crate) fn shared(uri: &Uri) -> Response {
    let text = match segments(uri).as_slice() {
        [name] => name.strip_suffix(".js").and_then(shared_module),
        _ => None,
    };
    match text {
        Some(text) => module_reply(&Module { code: text.into(), failed: false }, true),
        None => node_fail(StatusCode::NOT_FOUND, "Shared module not found"),
    }
}

/// `/widgets/<ключ>/<id>.js`, `/widgets/<ключ>/<пакет>/<id>.js` и та же страница рамки с `.html`.
pub(crate) async fn widget(app: &App, place: schedule::Place, uri: &Uri, headers: &HeaderMap) -> Response {
    let missing = || node_fail(StatusCode::NOT_FOUND, "Widget not found");
    let parts = segments(uri);
    let Some((last, folders)) = parts.split_last().filter(|(_, folders)| (1..=2).contains(&folders.len())) else { return missing() };
    let frame = last.ends_with(".html");
    let named = folders.iter().map(|part| segment(part, "")).chain([segment(last, if frame { ".html" } else { ".js" })]);
    let Some(named) = named.collect::<Option<Vec<String>>>() else { return missing() };
    let engine_root = place.engine_root.clone();
    let located = tokio::task::spawn_blocking(move || locate(&schedule::runs_root(&place).to_string_lossy(), &place.user_home, &place.engine_root, &named)).await;
    let Ok(Located::Found { file, source: WidgetSource { package, foreign, .. } }) = located else { return missing() };
    if frame {
        // Рамка есть только у чужого кода.
        return if foreign { asset(frame_reply(&engine_root.to_string_lossy())) } else { missing() };
    }
    // Чужой код странице не отдаётся вовсе: рамка просит модуль с `Origin: null`, страница — без него.
    if foreign && headers.get(ORIGIN).is_none_or(|origin| origin != "null") {
        let text = format!("Package {} was installed from an external source: its code runs only inside the isolated frame", package.unwrap_or_default());
        return module_reply(&Failure::plain(text).module(basename(&file)), false);
    }
    match app.compiler.widget(&engine_root, &file).await {
        Some(module) => module_reply(&module, foreign),
        None => missing(),
    }
}

/// `/plugins/<id>.js` — плагин страницы. `None` — состав плагинов знает только движок на Node.
pub(crate) async fn plugin(app: &App, place: schedule::Place, uri: &Uri) -> Option<Response> {
    let id = match segments(uri).as_slice() {
        [name] => segment(name, ".js"),
        _ => None,
    };
    let roots = Roots { home: place.user_home, project_root: None, engine_root: place.engine_root.clone() };
    let active = tokio::task::spawn_blocking(move || plugins::active(&roots)).await.ok()??;
    Some(match active.iter().find(|plugin| Some(&plugin.id) == id.as_ref()) {
        Some(plugin) => module_reply(&app.compiler.plugin(&place.engine_root, plugin).await, false),
        None => node_fail(StatusCode::NOT_FOUND, "Plugin not found"),
    })
}

#[cfg(test)]
mod tests {
    use super::{first_error, segment};

    #[test]
    fn printed_error_gives_its_place() {
        let printed = "✘ [ERROR] Expected \";\" but found \"x\"\n\n    /a b/c:d.tsx:12:7:\n      12 │ …\n\n✘ [ERROR] Second\n";
        let failure = first_error(printed);
        assert_eq!((failure.line, failure.column, failure.text.as_str()), (12, 7, "Expected \";\" but found \"x\""));
        let failure = first_error("✘ [ERROR] No place\n\n");
        assert_eq!((failure.line, failure.column, failure.text.as_str()), (0, 0, "No place"));
        assert_eq!(first_error("killed\n").text, "killed");
    }

    #[test]
    fn segment_is_decoded_and_checked() {
        assert_eq!(segment("%D1%8F%20x.js", ".js").as_deref(), Some("я x"));
        for raw in ["a", "%2e%2e.js", "a%2Fb.js", "a%5cb.js", "%zz.js", "%+1.js", "%f.js", "%ff.js", ".js"] {
            assert_eq!(segment(raw, ".js"), None, "{raw}");
        }
    }
}
