//! Ответы экрана прогона не в JSON: рендер итога шага (`GET /api/design-render`)
//! и бандл Mermaid поставки (`GET /api/vendor/mermaid.js`). Правила и заголовки
//! те же, что в `src/parts/ui/screens/run/server.ts`.

use axum::extract::{Query, State};
use axum::http::{HeaderMap, Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};

use crate::{Shared, forward, node_fail, schedule};

fn text_reply(headers: [(&'static str, String); 3], text: String) -> Response {
    (StatusCode::OK, headers, text).into_response()
}

/// Итог шага в офлайн-HTML или OpenSpec `design.md` — вложением для скачивания.
pub(crate) async fn design_render(State(app): Shared, uri: Uri, headers: HeaderMap) -> Response {
    let Some(place) = app.place.clone() else { return forward(&app, Method::GET, uri, headers, Default::default()).await };
    let Ok(Query(query)) = Query::<Vec<(String, String)>>::try_from_uri(&uri) else { return node_fail(StatusCode::BAD_REQUEST, "Malformed query string") };
    let rendered = tokio::task::spawn_blocking(move || {
        let runs_root = schedule::runs_root(&place);
        burnex_views::design_output(&runs_root, &query).map(|found| {
            let text = burnex_runcmd::render_design(&found.output, &found.format, &place.engine_root);
            (found, text)
        })
    })
    .await;
    match rendered {
        Ok(Err((status, message))) => node_fail(StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_REQUEST), message),
        Ok(Ok((_, Some(Err((message, at)))))) => node_fail(StatusCode::UNPROCESSABLE_ENTITY, format!("{message} ({at})")),
        Ok(Ok((found, Some(Ok(text))))) => {
            let html = found.format == "html";
            let filename = format!("{}-{}{}", found.job, found.step, if html { ".html" } else { ".design.md" });
            let kind = if html { "text/html; charset=utf-8" } else { "text/markdown; charset=utf-8" };
            text_reply([("content-type", kind.to_string()), ("content-disposition", format!("attachment; filename=\"{filename}\"")), ("cache-control", "no-store".to_string())], text)
        }
        Ok(Ok((_, None))) => node_fail(StatusCode::UNPROCESSABLE_ENTITY, "Документ не отрисовать: он не подходит под схему burnex:design-doc либо в поставке нет бандла Mermaid"),
        Err(error) => node_fail(StatusCode::INTERNAL_SERVER_ERROR, error),
    }
}

/// Бандл Mermaid из поставки движка (`dist/vendor/mermaid.min.js`): страница подгружает его, когда показывает диаграмму.
pub(crate) async fn mermaid_bundle(State(app): Shared, uri: Uri, headers: HeaderMap) -> Response {
    let Some(place) = app.place.clone() else { return forward(&app, Method::GET, uri, headers, Default::default()).await };
    let bundle = place.engine_root.join("dist/vendor/mermaid.min.js");
    match tokio::fs::read(&bundle).await {
        // Бандл меняется только с релизом, а релиз перезапускает демон.
        Ok(bytes) => (StatusCode::OK, [("content-type", "text/javascript; charset=utf-8"), ("cache-control", "private, max-age=3600")], String::from_utf8_lossy(&bytes).into_owned()).into_response(),
        Err(_) => node_fail(StatusCode::NOT_FOUND, "The Mermaid bundle is not part of this build — rebuild burnex"),
    }
}
