//! Раздача статики интерфейса (`src/parts/ui/daemon/assets.ts` и развилка
//! адресов из `daemon/server.ts`): страница витрины с отпечатком сборки, её
//! заголовки и то, куда уходит запрос не к API.

use std::fs;

use serde_json::json;
use sha2::{Digest, Sha256};

use crate::shared::import_map;

/// Имя метатега с отпечатком сборки страницы.
pub const BUILD_META: &str = "burnex-build";

/// Рамку витрина открывает только со своего адреса (`PAGE_POLICY`, `daemon/assets.ts`).
pub const PAGE_POLICY: &str = "frame-src 'self'";

/// Документ рамки: чужой код в ней живёт без прав страницы и без сети (`FRAME_POLICY`, `daemon/assets.ts`).
pub const FRAME_POLICY: &str = "sandbox allow-scripts allow-popups allow-popups-to-escape-sandbox; default-src 'none'; script-src 'self' 'unsafe-inline'; style-src 'unsafe-inline'; img-src data:; base-uri 'none'; form-action 'none'; frame-ancestors 'self'";

/// Страница витрины и отпечаток её сборки.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DashboardPage {
    pub html: String,
    /// Первые 16 знаков SHA-256 исходного файла.
    pub build: String,
}

/// Файл страницы в поставке движка: `<корень>/dist/ui-web/index.html`.
pub fn dashboard_path(engine_root: &str) -> String {
    format!("{}/dist/ui-web/index.html", engine_root.trim_end_matches('/'))
}

/// Конец первого тега, начинающегося с `prefix` (без учёта регистра).
fn tag_end(source: &str, prefix: &str) -> Option<usize> {
    let lower = source.to_ascii_lowercase();
    let start = lower.find(prefix)?;
    lower[start..].find('>').map(|offset| start + offset + 1)
}

/// Страница с вписанным отпечатком: метатег встаёт сразу за `<head>`, без
/// него — за `<!doctype>`, иначе в начало. `None` — файла нет (витрина не собрана).
pub fn dashboard_page(file: &str) -> Option<DashboardPage> {
    let source = fs::read_to_string(file).ok()?;
    let digest = Sha256::digest(source.as_bytes());
    let build: String = digest.iter().take(8).map(|byte| format!("{byte:02x}")).collect();
    let at = tag_end(&source, "<head").or_else(|| tag_end(&source, "<!doctype")).unwrap_or(0);
    let html = format!("{}<meta name=\"{BUILD_META}\" content=\"{build}\">{}", &source[..at], &source[at..]);
    Some(DashboardPage { html, build })
}

/// Ответ со статикой: код, заголовки, тело.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Asset {
    pub status: u16,
    pub headers: Vec<(&'static str, &'static str)>,
    pub body: String,
}

/// Ответ на любой не-API адрес: страница витрины либо 503, если она не собрана.
pub fn page_reply(file: &str) -> Asset {
    html_reply(dashboard_page(file).map(|page| page.html), PAGE_POLICY)
}

/// Страница изолированной рамки: в ней живут виджеты и экраны пакетов из внешнего источника.
/// Карта общих модулей стоит до первого модульного скрипта.
pub fn frame_reply(engine_root: &str) -> Asset {
    let page = fs::read_to_string(format!("{}/dist/ui-web/widget-frame.html", engine_root.trim_end_matches('/'))).ok();
    let map = json!({ "imports": import_map() });
    html_reply(page.map(|page| page.replacen("<head>", &format!("<head><script type=\"importmap\">{map}</script>"), 1)), FRAME_POLICY)
}

fn html_reply(html: Option<String>, policy: &'static str) -> Asset {
    match html {
        Some(body) => Asset { status: 200, headers: vec![("content-type", "text/html; charset=utf-8"), ("cache-control", "no-store"), ("content-security-policy", policy)], body },
        None => Asset { status: 503, headers: vec![("content-type", "text/plain; charset=utf-8")], body: "The dashboard is not built. Run npm run build:ui.\n".to_string() },
    }
}

/// Заголовки ответа JSON (`sendJson`); длину тела добавляет сервер.
pub const JSON_HEADERS: [(&str, &str); 2] = [("content-type", "application/json; charset=utf-8"), ("cache-control", "no-store")];

/// Заголовки модуля JavaScript под `/widgets/`, `/plugins/`, `/shared/`.
pub const MODULE_HEADERS: [(&str, &str); 2] = [("content-type", "text/javascript; charset=utf-8"), ("cache-control", "no-store")];

/// Куда уходит запрос по его пути.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    Api,
    Widget,
    Shared,
    Plugin,
    Page,
}

/// Развилка адресов сервера: API, модули виджетов, общие модули, плагины, иначе — страница.
pub fn place_of(pathname: &str) -> Place {
    if pathname == "/api" || pathname.starts_with("/api/") {
        Place::Api
    } else if pathname.starts_with("/widgets/") {
        Place::Widget
    } else if pathname.starts_with("/shared/") {
        Place::Shared
    } else if pathname.starts_with("/plugins/") {
        Place::Plugin
    } else {
        Place::Page
    }
}

/// Отказ до обработчика: запрос записи с чужого источника (403) и запись не
/// по адресу API (405). `origin_host` — имя узла из заголовка `Origin`
/// (`None` — заголовка нет; `Some(None)` — заголовок не разбирается как адрес).
pub fn gate(method: &str, pathname: &str, origin_host: Option<Option<&str>>) -> Option<(u16, &'static str)> {
    let foreign = match origin_host {
        None => false,
        Some(host) => !matches!(host, Some("127.0.0.1" | "localhost")),
    };
    if method != "GET" && foreign {
        return Some((403, "Request came from a foreign origin"));
    }
    if method != "GET" && place_of(pathname) != Place::Api {
        return Some((405, "The dashboard has no such action"));
    }
    None
}
