//! `burnex render design <файл> --format html|openspec [--out <путь>]` — проектный
//! документ `burnex:design-doc` в офлайн-HTML или OpenSpec `design.md`.
//! Перенос `commands/render.ts` и `render/designDoc.ts`.
//!
//! Движку остаются: HTML документа с диаграммами (в страницу встраиваются бандл
//! Mermaid и код починки подписей из сборки движка) и документ, не прошедший
//! схему или разбор JSON (текст отказа принадлежит ajv и V8).

use std::fs;
use std::path::{Path, PathBuf};

use burnex_document::ajv;
use burnex_document::paths::{dirname, resolve};
use burnex_journal::atomic_write;
use serde_json::Value;

use crate::args::Parsed;
use crate::{Call, Halt, Outcome, Output, Refusal};

const FORMATS: [&str; 2] = ["html", "openspec"];

/// Поля, которые дописывает движок поверх тела документа; схема их не знает.
const ENGINE_FIELDS: [&str; 3] = ["agreed", "unresolved", "changed_by_aggregator"];

const STYLE: &str = r#"
:root { color-scheme: light dark; --fg: #1d1d1f; --muted: #6b6b70; --bg: #ffffff; --panel: #f5f5f7; --line: #dcdce0; --accent: #2f5bd3; --warn-bg: #fff4e0; --warn-fg: #7a4b00; --mark-bg: #eef2ff; }
@media (prefers-color-scheme: dark) { :root { --fg: #ececf1; --muted: #a0a0aa; --bg: #17171a; --panel: #222227; --line: #3a3a42; --accent: #8aa8ff; --warn-bg: #3b2c12; --warn-fg: #ffd18a; --mark-bg: #262c45; } }
* { box-sizing: border-box; }
body { margin: 0; background: var(--bg); color: var(--fg); font: 15px/1.55 -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, sans-serif; }
main { max-width: 920px; margin: 0 auto; padding: 32px 16px 64px; }
h1 { font-size: 1.7em; line-height: 1.25; margin: 0 0 16px; }
h2 { font-size: 1.25em; margin: 36px 0 12px; padding-bottom: 6px; border-bottom: 1px solid var(--line); }
h3 { font-size: 1.05em; margin: 0 0 8px; }
p, li { white-space: pre-wrap; overflow-wrap: anywhere; }
a { color: var(--accent); }
.note { background: var(--warn-bg); color: var(--warn-fg); border-radius: 8px; padding: 10px 14px; margin: 0 0 10px; }
.note.changed { background: var(--mark-bg); color: var(--fg); }
.decision, .diagram { background: var(--panel); border: 1px solid var(--line); border-radius: 10px; padding: 14px 16px; margin: 0 0 14px; }
.decision .choice { font-weight: 600; }
.badge { display: inline-block; font-size: 0.78em; font-weight: 600; border-radius: 999px; padding: 1px 8px; margin-left: 8px; vertical-align: middle; }
.badge.changed { background: var(--mark-bg); color: var(--accent); }
.badge.unresolved { background: var(--warn-bg); color: var(--warn-fg); }
.label { color: var(--muted); font-size: 0.85em; text-transform: uppercase; letter-spacing: 0.04em; margin: 10px 0 4px; }
.rejected li { margin: 4px 0; }
.by { color: var(--muted); }
pre { overflow-x: auto; background: var(--bg); border: 1px solid var(--line); border-radius: 8px; padding: 12px; font: 13px/1.45 ui-monospace, SFMono-Regular, Menlo, monospace; white-space: pre; }
pre.mermaid { text-align: center; background: transparent; border: none; white-space: pre; }
.diagram-error { color: var(--warn-fg); background: var(--warn-bg); border-radius: 6px; padding: 6px 10px; font-size: 0.9em; }
.refs { color: var(--muted); font-size: 0.9em; }
"#;

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or_default()
}

fn items<'a>(value: &'a Value, key: &str) -> &'a [Value] {
    value[key].as_array().map(Vec::as_slice).unwrap_or_default()
}

fn words<'a>(value: &'a Value, key: &str) -> Vec<&'a str> {
    items(value, key).iter().filter_map(Value::as_str).collect()
}

fn escape_html(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for symbol in text.chars() {
        match symbol {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            other => out.push(other),
        }
    }
    out
}

/// Якорь страницы из идентификатора: всё, кроме латиницы, цифр, `_` и `-`, — дефис на единицу UTF-16.
fn anchor(id: &str) -> String {
    id.chars().map(|symbol| if symbol.is_ascii_alphanumeric() || symbol == '_' || symbol == '-' { symbol.to_string() } else { "-".repeat(symbol.len_utf16()) }).collect()
}

fn not_agreed_note(document: &Value) -> Option<String> {
    if document["agreed"] != false {
        return None;
    }
    let points = words(document, "unresolved");
    Some(if points.is_empty() { "Итог не согласован.".to_string() } else { format!("Итог не согласован. Несогласованные точки: {}.", points.join(", ")) })
}

fn changed_note(document: &Value) -> Option<String> {
    let changed = words(document, "changed_by_aggregator");
    (!changed.is_empty()).then(|| format!("Изменено агрегатором: {}.", changed.join(", ")))
}

fn trim_end_newlines(text: &str) -> &str {
    text.trim_end_matches('\n')
}

fn decision_html(decision: &Value, document: &Value) -> String {
    let id = text(decision, "id");
    let mut badges = String::new();
    if words(document, "changed_by_aggregator").contains(&id) {
        badges.push_str("<span class=\"badge changed\">изменено агрегатором</span>");
    }
    if words(document, "unresolved").contains(&id) {
        badges.push_str("<span class=\"badge unresolved\">не согласовано</span>");
    }
    let rejected: String = items(decision, "rejected").iter().map(|item| format!("<li>{} <span class=\"by\">({})</span> — {}</li>", escape_html(text(item, "summary")), escape_html(text(item, "by")), escape_html(text(item, "reason")))).collect();
    let rejected = if rejected.is_empty() { String::new() } else { format!("<div class=\"label\">Отклонено</div><ul class=\"rejected\">{rejected}</ul>") };
    format!(
        "<section class=\"decision\" id=\"{}\"><h3>{}. {}{badges}</h3><p class=\"choice\">{}</p><p>{}</p>{rejected}</section>",
        anchor(id),
        escape_html(id),
        escape_html(text(decision, "question")),
        escape_html(text(decision, "choice")),
        escape_html(text(decision, "rationale")),
    )
}

/// Страница документа без диаграмм: скриптов в ней нет.
fn render_html(document: &Value) -> String {
    let notes: String = [(not_agreed_note(document), ""), (changed_note(document), " changed")].into_iter().filter_map(|(note, class)| Some(format!("<p class=\"note{class}\">{}</p>", escape_html(&note?)))).collect();
    let mut sections = vec![
        format!("<h2>Context</h2><p>{}</p>", escape_html(text(document, "summary"))),
        format!("<h2>Decisions</h2>{}", items(document, "decisions").iter().map(|decision| decision_html(decision, document)).collect::<String>()),
    ];
    let risks: String = items(document, "risks").iter().map(|risk| format!("<li><strong>{}</strong> → {}</li>", escape_html(text(risk, "risk")), escape_html(text(risk, "mitigation")))).collect();
    if !risks.is_empty() {
        sections.push(format!("<h2>Risks / Trade-offs</h2><ul>{risks}</ul>"));
    }
    let questions: String = words(document, "open_questions").iter().map(|question| format!("<li>{}</li>", escape_html(question))).collect();
    if !items(document, "open_questions").is_empty() {
        sections.push(format!("<h2>Open Questions</h2><ul>{questions}</ul>"));
    }
    let title = escape_html(text(document, "title"));
    format!(
        "<!doctype html>\n<html lang=\"ru\">\n<head>\n<meta charset=\"utf-8\">\n<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n<title>{title}</title>\n<style>{STYLE}</style>\n</head>\n<body>\n<main>\n<h1>{title}</h1>\n{notes}\n{}\n</main>\n\n</body>\n</html>\n",
        sections.join("\n"),
    )
}

/// Ограда блока кода: длиннее самой длинной череды обратных кавычек в источнике.
fn fence(source: &str) -> String {
    let longest = source.split(|symbol| symbol != '`').map(str::len).max().unwrap_or(0);
    "`".repeat(longest.max(2) + 1)
}

fn render_openspec(document: &Value) -> String {
    let mut lines = vec![format!("# {}", text(document, "title")), String::new()];
    let notes: Vec<String> = [not_agreed_note(document), changed_note(document)].into_iter().flatten().collect();
    if !notes.is_empty() {
        lines.extend(notes.iter().enumerate().map(|(index, note)| if index == 0 && document["agreed"] == false { format!("> **{note}**") } else { format!("> {note}") }));
        lines.push(String::new());
    }
    lines.extend(["## Context", "", text(document, "summary"), "", "## Decisions", ""].map(str::to_string));
    for decision in items(document, "decisions") {
        lines.extend([format!("### {}. {}", text(decision, "id"), text(decision, "question")), String::new(), format!("**Решение:** {}", text(decision, "choice")), String::new(), text(decision, "rationale").to_string(), String::new()]);
        let rejected = items(decision, "rejected");
        if !rejected.is_empty() {
            lines.extend(["**Отклонено:**".to_string(), String::new()]);
            lines.extend(rejected.iter().map(|item| format!("- {} ({}) — {}", text(item, "summary"), text(item, "by"), text(item, "reason"))));
            lines.push(String::new());
        }
    }
    let diagrams = items(document, "diagrams");
    if !diagrams.is_empty() {
        lines.extend(["## Diagrams".to_string(), String::new()]);
        for diagram in diagrams {
            let marker = fence(text(diagram, "source"));
            lines.extend([format!("### {}. {}", text(diagram, "id"), text(diagram, "title")), String::new()]);
            let decisions = words(diagram, "decisions");
            if !decisions.is_empty() {
                lines.extend([format!("Точки решения: {}.", decisions.join(", ")), String::new()]);
            }
            lines.extend([format!("{marker}mermaid"), trim_end_newlines(text(diagram, "source")).to_string(), marker, String::new()]);
        }
    }
    let risks = items(document, "risks");
    if !risks.is_empty() {
        lines.extend(["## Risks / Trade-offs".to_string(), String::new()]);
        lines.extend(risks.iter().map(|risk| format!("- **[{}]** → {}", text(risk, "risk"), text(risk, "mitigation"))));
        lines.push(String::new());
    }
    let questions = words(document, "open_questions");
    if !questions.is_empty() {
        lines.extend(["## Open Questions".to_string(), String::new()]);
        lines.extend(questions.iter().map(|question| format!("- {question}")));
        lines.push(String::new());
    }
    format!("{}\n", trim_end_newlines(&lines.join("\n")))
}

/// Схема документа из поставки движка.
fn schema(call: &Call) -> Option<Value> {
    let bin = PathBuf::from(call.env.get("BURNEX_NODE_BIN")?).canonicalize().ok()?;
    let root = bin.ancestors().find(|dir| dir.join("package.json").is_file())?;
    serde_json::from_str(&fs::read_to_string(root.join("schema/design-doc.schema.json")).ok()?).ok()
}

/// Прочитать документ и проверить его форму.
fn read_document(path: &str, call: &Call) -> Outcome<Value> {
    if !Path::new(path).exists() {
        return Err(Refusal::new(format!("Файл документа не найден: {path}")).file(path).into());
    }
    let document: Value = fs::read_to_string(path).ok().and_then(|text| serde_json::from_str(&text).ok()).ok_or(Halt::Delegate)?;
    let Some(record) = document.as_object() else { return Err(Halt::Delegate) };
    let body: Value = record.iter().filter(|(key, _)| !ENGINE_FIELDS.contains(&key.as_str())).map(|(key, field)| (key.clone(), field.clone())).collect::<serde_json::Map<String, Value>>().into();
    let schema = schema(call).ok_or(Halt::Delegate)?;
    if !ajv::validate(&schema, &body).is_empty() {
        return Err(Halt::Delegate);
    }
    let fail = |message: String, at: &str| {
        Halt::Refuse(Refusal { message, at: Some(at.to_string()), file: Some(path.to_string()), hint: Some("Рендер принимает документ формы burnex:design-doc — выход шага discuss с output_schema: burnex:design-doc".to_string()) })
    };
    if record.get("agreed").is_some_and(|agreed| !agreed.is_boolean()) {
        return Err(fail("Поле agreed — не boolean".to_string(), "agreed"));
    }
    for key in ["unresolved", "changed_by_aggregator"] {
        if record.get(key).is_some_and(|list| !list.as_array().is_some_and(|list| list.iter().all(Value::is_string))) {
            return Err(fail(format!("Поле {key} — не массив строк"), key));
        }
    }
    Ok(document)
}

/// Рендер итога шага для экрана (`GET /api/design-render`): документ уже разобран, `format` — `html` либо
/// `openspec`. `None` — документ ведёт движок: не объект, не прошёл схему, HTML с диаграммами.
/// Отказ — текст и место в документе.
pub fn render_design(document: &Value, format: &str, engine_root: &Path) -> Option<Result<String, (String, String)>> {
    let record = document.as_object()?;
    let body: Value = record.iter().filter(|(key, _)| !ENGINE_FIELDS.contains(&key.as_str())).map(|(key, field)| (key.clone(), field.clone())).collect::<serde_json::Map<String, Value>>().into();
    let schema: Value = serde_json::from_str(&fs::read_to_string(engine_root.join("schema/design-doc.schema.json")).ok()?).ok()?;
    if !ajv::validate(&schema, &body).is_empty() {
        return None;
    }
    if record.get("agreed").is_some_and(|agreed| !agreed.is_boolean()) {
        return Some(Err(("Поле agreed — не boolean".to_string(), "agreed".to_string())));
    }
    for key in ["unresolved", "changed_by_aggregator"] {
        if record.get(key).is_some_and(|list| !list.as_array().is_some_and(|list| list.iter().all(Value::is_string))) {
            return Some(Err((format!("Поле {key} — не массив строк"), key.to_string())));
        }
    }
    match format {
        "openspec" => Some(Ok(render_openspec(document))),
        "html" if items(document, "diagrams").is_empty() => Some(Ok(render_html(document))),
        _ => None,
    }
}

pub(crate) fn run(args: &Parsed, call: &Call, output: &mut Output) -> Outcome<i32> {
    let kind = args.positional(0);
    if kind != Some("design") {
        return Err(Refusal::new(format!("неизвестный вид рендера «{}», ожидался один из: design", kind.unwrap_or_default())).into());
    }
    let Some(file) = args.positional(1) else {
        return Err(Refusal::new("не указан файл документа").hint("burnex render design <файл> --format html|openspec").into());
    };
    let format = match args.text("format") {
        Some(format) if FORMATS.contains(&format) => format,
        other => {
            let message = other.map_or_else(|| "не указан --format".to_string(), |format| format!("неизвестный формат «{format}»"));
            return Err(Refusal::new(message).hint(format!("--format принимает: {}", FORMATS.join(", "))).into());
        }
    };
    let cwd = call.cwd.to_string_lossy();
    let document = read_document(&resolve(&cwd, file), call)?;
    let rendered = match format {
        "openspec" => render_openspec(&document),
        _ if !items(&document, "diagrams").is_empty() => return Err(Halt::Delegate),
        _ => render_html(&document),
    };
    match args.text("out").filter(|out| !out.is_empty()) {
        Some(out) => {
            let target = resolve(&cwd, out);
            fs::create_dir_all(dirname(&target))?;
            atomic_write(Path::new(&target), &rendered)?;
            output.out(target);
        }
        None => output.out(rendered.strip_suffix('\n').unwrap_or(&rendered)),
    }
    Ok(0)
}
