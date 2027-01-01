//! Позднее раскрытие работы: подстановки `${jobs.*}`, `${run.*}` и `${env.*}`,
//! значения которых появляются только по ходу прогона. Перенос `document/late.ts`.

use burnex_document::interpolate::{Mode, Scope, interpolate_tree, interpolate_typed_tree};
use burnex_document::model::Job;
use serde_json::{Map, Value, json};

const RUN_NAMES: [&str; 4] = ["id", "dir", "workspace", "scratch"];

/// Переменные, вычеркнутые из подстановки: секрет и признак «вычеркнута по имени», иначе — по значению.
pub(crate) type Withheld = indexmap::IndexMap<String, (String, bool)>;

/// Почему значения нет: три случая выглядят одинаково, а означают разное.
fn explain(jobs: &Value, withheld: &Withheld, namespace: &str, path: &str) -> Option<String> {
    if namespace == "env" {
        let (secret, by_name) = withheld.get(path)?;
        return Some(if *by_name { format!("переменная {path} — секрет {secret}; подстановкой он не раскрывается, назовите его в secrets: командного шага") } else { format!("значение переменной {path} содержит секрет {secret}; подстановкой оно не раскрывается") });
    }
    if namespace == "run" {
        return Some(format!("Пространство run содержит только {}; величины уровня шага приходят переменными BURNEX_JOB_DIR и BURNEX_STEP_DIR", RUN_NAMES.join(", ")));
    }
    if namespace != "jobs" {
        return None;
    }
    let mut parts = path.split('.');
    let job = parts.next().unwrap_or("?");
    let Some(entry) = jobs.get(job) else { return Some(format!("Работа {job} к этому моменту не завершилась: подстановка доступна только из работы ниже по графу")) };
    if parts.next() == Some("data") {
        let published: Vec<&str> = entry["data"].as_object().into_iter().flatten().map(|(key, _)| key.as_str()).collect();
        return Some(if published.is_empty() { format!("Работа {job} данных не публиковала: их пишет сама работа командой burnex data") } else { format!("Работа {job} опубликовала данные {}", published.join(", ")) });
    }
    let status = entry["status"].as_str().unwrap_or_default();
    Some(match (entry.get("output"), status) {
        (None, "success") => format!("Работа {job} завершилась успехом, но выхода не публикует: объявите output в её определении"),
        (None, _) => format!("Работа {job} завершилась со статусом {status}, а выход упавшей работы не публикуется"),
        _ => format!("Проверьте состав выхода работы {job}"),
    })
}

/// Раскрыть отложенные подстановки в определении работы. Отказ — текст причины с подсказкой.
pub(crate) fn resolve_late(job: &Job, jobs: &Value, run: Value, env: &Value, withheld: &Withheld) -> Result<Job, String> {
    let explainer = |_: &str, namespace: &str, path: &str| explain(jobs, withheld, namespace, path);
    let scope = Scope { values: json!({ "jobs": jobs, "run": run, "env": env }), mode: Mode::Late, explain: Some(&explainer), ..Scope::default() };
    let told = |fault: burnex_base::Fault| match fault.hint {
        Some(hint) => format!("{} ({hint})", fault.message),
        None => fault.message,
    };
    let mut plain = serde_json::to_value(job).map_err(|error| error.to_string())?;
    // Блок `display` читает витрина, а не шаги: он возвращается как был.
    let display = plain.as_object_mut().and_then(|fields| fields.shift_remove("display"));
    // Входы скриптов и поля шагов плагинного вида раскрываются отдельно, с сохранением вида значения.
    let mut held: Vec<Map<String, Value>> = Vec::new();
    for step in plain["steps"].as_array_mut().into_iter().flatten() {
        let Some(fields) = step.as_object_mut() else { continue };
        let mut kept = Map::new();
        match fields.get("kind").and_then(Value::as_str) {
            Some("plugin") => {
                kept.insert("fields".into(), fields.insert("fields".into(), Value::Null).unwrap_or_default());
            }
            Some("script") => {
                for key in ["input", "uses"] {
                    if let Some(value) = fields.shift_remove(key) {
                        kept.insert(key.into(), value);
                    }
                }
            }
            _ => {}
        }
        held.push(kept);
    }
    let mut resolved = interpolate_tree(&plain, &scope, &format!("jobs.{}", job.id)).map_err(told)?.value;
    for (index, (step, kept)) in resolved["steps"].as_array_mut().into_iter().flatten().zip(held).enumerate() {
        let base = format!("jobs.{}.steps.{index}", job.id);
        if let Some(fields) = kept.get("fields") {
            let name = step["name"].as_str().unwrap_or_default().to_string();
            step["fields"] = interpolate_typed_tree(fields, &scope, &format!("{base}.{name}")).map_err(told)?.value;
            continue;
        }
        // Место объявления: у шага `uses` это `with`, у шага `script` — `input`.
        let at = format!("{base}.{}", if kept.contains_key("uses") { "with" } else { "input" });
        let input = match kept.get("input") {
            Some(input) => Some(interpolate_typed_tree(input, &scope, &at).map_err(told)?.value),
            None => None,
        };
        if let Some(mut uses) = kept.get("uses").cloned() {
            // `params` и `input` — одна величина: раскрытая один раз, она ставится обоим.
            if let Some(params) = uses.get("params").cloned() {
                uses["params"] = match (&input, kept.get("input")) {
                    (Some(input), Some(original)) if *original == params => input.clone(),
                    _ => interpolate_typed_tree(&params, &scope, &at).map_err(told)?.value,
                };
            }
            step["uses"] = uses;
        }
        if let Some(input) = input {
            step["input"] = input;
        }
    }
    if let (Some(display), Some(fields)) = (display, resolved.as_object_mut()) {
        fields.insert("display".into(), display);
    }
    serde_json::from_value(resolved).map_err(|error| format!("раскрытое определение работы не разобрано: {error}"))
}
