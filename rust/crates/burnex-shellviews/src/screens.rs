//! Состав экранов: `GET /api/screens` (`src/parts/ui/shell/row.ts`,
//! `screens/*/declaration.ts`, порядок — `SCREEN_ROWS` из `src/parts/ui/rows.ts`).

use std::path::PathBuf;

use burnex_document::config::resolve::{ProjectFile, ResolveOptions, has_foreign_plugins, home_root, resolve_config};
use serde_json::{Value, json};

use crate::{NOT_PORTED, Reply, Roots};

/// Экран пакета `canvas`: уходит из состава вместе с пакетом.
const CANVAS_SCREEN: &str = "screen-canvas";

/// Состояние пакетов, которое пишет ядро: от него зависит состав экранов и адресов.
pub(crate) fn kernel_state(roots: &Roots) -> PathBuf {
    home_root(&roots.home).join("kernel/packages.json")
}

/// Работает ли экран поставки. Нечитаемое состояние отключает его: то же правило, что у ядра.
pub(crate) fn works(roots: &Roots, id: &str) -> bool {
    if id != CANVAS_SCREEN {
        return true;
    }
    match std::fs::read(kernel_state(roots)) {
        Ok(bytes) => serde_json::from_slice::<Value>(&bytes).is_ok_and(|state| state["packages"]["canvas"]["enabled"] != false),
        Err(error) => error.kind() == std::io::ErrorKind::NotFound,
    }
}

/// Экраны поставки в порядке строк состава: `id`, заголовок, параметры.
const SCREENS: [(&str, &str, &[&str]); 23] = [
    ("screen-home", "Home", &[]),
    ("screen-runs", "Runs", &[]),
    ("screen-run", "Run", &["projectKey", "runId"]),
    ("screen-pipelines", "Pipelines", &[]),
    ("screen-decisions", "Decisions", &[]),
    ("screen-widgets", "Widgets", &[]),
    ("screen-packages", "Packages", &[]),
    ("screen-backlog", "Backlog", &[]),
    ("screen-scrum", "Board", &[]),
    (CANVAS_SCREEN, "Canvas", &["projectKey", "board"]),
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

/// Строки поставки без экрана: каркас, дашборды, запуск и строки движка (`daemonBuiltinRowIds`, `daemon/kernel.ts`).
const OTHER_ROWS: [&str; 14] = ["pipeline", "backend-claude", "predicates", "step-run", "step-uses", "step-script", "step-agent", "step-review", "step-discuss", "step-decision", "secret-providers", "ui-shell", "ui-dashboards", "ui-run-launch"];

/// Занято ли имя строкой поставки: плагин с таким именем не действует.
pub(crate) fn is_shipped_row(id: &str) -> bool {
    OTHER_ROWS.contains(&id) || SCREENS.iter().any(|(screen, ..)| *screen == id)
}

/// Экраны, которым движок пайплайнов не нужен: их ведут ядро и пакет интерфейса.
pub(crate) const WITHOUT_PIPELINES: [&str; 4] = [CANVAS_SCREEN, "screen-packages", "screen-connections", "screen-projects"];

/// Состав экранов при отключённых пайплайнах. Плагины дома в него не входят: их ведёт движок.
pub fn without_pipelines(roots: &Roots) -> Value {
    json!({ "screens": shipped(roots, |id| WITHOUT_PIPELINES.contains(&id)) })
}

fn shipped(roots: &Roots, keep: impl Fn(&str) -> bool) -> Vec<Value> {
    SCREENS.iter().filter(|(id, ..)| keep(id) && works(roots, id)).map(|(id, title, params)| json!({ "id": id, "title": title, "params": params, "builtin": true })).collect()
}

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
    let mut body = json!({ "screens": shipped(roots, |_| true) });
    if let Some(reason) = build_error {
        body["buildError"] = json!(reason);
    }
    Ok(body)
}
