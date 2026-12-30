//! Состав экранов: `GET /api/screens` (`src/parts/ui/shell/row.ts`,
//! `screens/*/declaration.ts`, порядок — `SCREEN_ROWS` из `src/parts/ui/rows.ts`).

use burnex_document::config::resolve::{ProjectFile, ResolveOptions, has_foreign_plugins, resolve_config};
use serde_json::{Value, json};

use crate::{NOT_PORTED, Reply, Roots};

/// Экраны поставки в порядке строк состава: `id`, заголовок, параметры.
const SCREENS: [(&str, &str, &[&str]); 22] = [
    ("screen-home", "Home", &[]),
    ("screen-runs", "Runs", &[]),
    ("screen-run", "Run", &["projectKey", "runId"]),
    ("screen-pipelines", "Pipelines", &[]),
    ("screen-decisions", "Decisions", &[]),
    ("screen-widgets", "Widgets", &[]),
    ("screen-packages", "Packages", &[]),
    ("screen-backlog", "Backlog", &[]),
    ("screen-scrum", "Board", &[]),
    ("screen-usage", "Usage", &["period"]),
    ("screen-cleanup", "Cleanup", &[]),
    ("screen-agents", "Agents", &["tab"]),
    ("screen-review-strategies", "Review strategies", &["name"]),
    ("screen-discussion-strategies", "Discussion strategies", &["name"]),
    ("screen-secrets", "Secrets", &[]),
    ("screen-connections", "Connections", &[]),
    ("screen-projects", "Projects", &[]),
    ("screen-schedule", "Schedule", &[]),
    ("screen-system", "System", &[]),
    ("screen-routes", "Routes", &[]),
    ("screen-navigation", "Navigation", &[]),
    ("screen-proposals", "Proposals", &[]),
];

/// Состав строк демона над домашним слоем без кода плагинов: `Ok(None)` —
/// собран, `Ok(Some(причина))` — конфигурация дома не собралась и действует
/// запасной состав поставки. Плагины дома или пакетов меняют состав кодом
/// Node — такой дом отдаётся Node (`NOT_PORTED`).
pub(crate) fn home_kernel(roots: &Roots) -> Result<Option<String>, (u16, String)> {
    let options = ResolveOptions { cwd: roots.home.clone(), home: roots.home.clone(), global_path: None, project: ProjectFile::Skip, flags: Vec::new() };
    match resolve_config(&options) {
        Ok(resolved) if has_foreign_plugins(&resolved, &roots.home) => Err((NOT_PORTED, "Состав строк с плагинами собирает Node".to_string())),
        Ok(_) => Ok(None),
        Err(fault) => Ok(Some(fault.message)),
    }
}

/// `GET /api/screens`: действующий состав экранов и причина отказа сборки.
pub fn screens_get(roots: &Roots) -> Reply {
    let build_error = home_kernel(roots)?;
    let screens: Vec<Value> = SCREENS.iter().map(|(id, title, params)| json!({ "id": id, "title": title, "params": params, "builtin": true })).collect();
    let mut body = json!({ "screens": screens });
    if let Some(reason) = build_error {
        body["buildError"] = json!(reason);
    }
    Ok(body)
}
