//! Команда `widgets`: виджеты проекта, их импорты и то, чего общие модули страницы не дают.

use std::path::Path;

use anyhow::Result;
use burnex_base::cli::parse;
use burnex_shellviews::widgets::widgets_summary;
use serde_json::Value;

fn words<'a>(items: &'a Value, word: impl Fn(&'a Value) -> String) -> String {
    items.as_array().into_iter().flatten().map(word).collect::<Vec<_>>().join(", ")
}

pub fn run(burnex_home: &Path, args: &[String], cwd: &Path) -> Result<i32> {
    // Отказ конфигурации звучит раньше отказа разбора.
    crate::checks::resolve_at(cwd, burnex_home, Vec::new())?;
    let args = parse("widgets", args)?;
    let root = burnex_journal::find_project_root(cwd);
    let summary = widgets_summary(&root.to_string_lossy(), &crate::checks::user_home());
    if args.on("json") {
        println!("{}", serde_json::to_string_pretty(&summary)?);
        return Ok(0);
    }
    let text = |value: &Value| value.as_str().unwrap_or_default().to_string();
    let widgets = summary["widgets"].as_array().map(Vec::as_slice).unwrap_or_default();
    if widgets.is_empty() {
        println!("виджетов нет");
        return Ok(0);
    }
    for widget in widgets {
        let (id, layer) = (text(&widget["id"]), text(&widget["source"]["layer"]));
        if let Some(error) = widget["error"].as_str() {
            println!("{id} [{layer} packages] — ошибка: {error}");
            continue;
        }
        let source = widget["source"]["package"].as_str().map_or(layer.clone(), |package| format!("package {package} ({layer})"));
        let imports = words(&widget["imports"], text);
        let missing = words(&widget["unresolved"], |item| if item["kind"] == "specifier" { text(&item["name"]) } else { format!("{} (из {})", text(&item["name"]), text(&item["specifier"])) });
        let imports = if imports.is_empty() { "—" } else { &imports };
        let state = if missing.is_empty() { "ok".to_string() } else { format!("устарел: {missing}") };
        println!("{id} ({}) [{source}] — импорт: {imports} — {state}", text(&widget["file"]));
    }
    println!("версия таблицы общих модулей: {}", summary["tableVersion"]);
    Ok(0)
}
