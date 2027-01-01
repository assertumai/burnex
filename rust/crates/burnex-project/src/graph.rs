//! Раскладка графа работ для витрины: столбцы, строки, рёбра. Правила те же,
//! что в `src/parts/ui/graph.ts`.

use std::collections::{HashMap, HashSet};

use serde_json::{Map, Value, json};

fn text<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

/// Зависимость с таким итогом снимает работу, ждущую итога `on`.
fn cancels(status: Option<&str>, on: &str) -> bool {
    match (on, status) {
        ("always", _) | (_, None | Some("running" | "pending")) => false,
        ("success", Some(status)) => status != "success",
        (_, Some(status)) => status == "success",
    }
}

fn declared(job: &Value) -> Vec<&str> {
    job.get("needs").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).collect()
}

fn depth<'a>(id: &'a str, needs_of: &HashMap<&'a str, Vec<&'a str>>, column: &mut HashMap<&'a str, usize>, seen: &HashSet<&'a str>) -> usize {
    if let Some(cached) = column.get(id) {
        return *cached;
    }
    // Цикл в зависимостях — не повод зависнуть: звено считается началом.
    if seen.contains(id) {
        return 0;
    }
    let mut inner = seen.clone();
    inner.insert(id);
    let mut value = 0;
    for need in needs_of.get(id).into_iter().flatten() {
        value = value.max(depth(need, needs_of, column, &inner) + 1);
    }
    column.insert(id, value);
    value
}

/// Граф работ. Вход — список работ: `id`, `needs`, необязательные `on`, `if`,
/// `status`, `display`, `loop`.
pub fn layout_jobs(jobs: &[Value]) -> Value {
    let ids: Vec<&str> = jobs.iter().map(|job| text(job, "id").unwrap_or_default()).collect();
    let known: HashSet<&str> = ids.iter().copied().collect();
    let terminal: HashSet<&str> = jobs.iter().zip(&ids).filter(|(job, _)| declared(job).contains(&"all")).map(|(_, id)| *id).collect();
    let main: Vec<&str> = ids.iter().copied().filter(|id| !terminal.contains(id)).collect();
    let mut needs_of: HashMap<&str, Vec<&str>> = HashMap::new();
    for (job, id) in jobs.iter().zip(&ids) {
        let needs = if terminal.contains(id) { main.clone() } else { declared(job).into_iter().filter(|need| known.contains(need) && need != id).collect() };
        needs_of.insert(id, needs);
    }
    let mut column = HashMap::new();
    for id in &ids {
        depth(id, &needs_of, &mut column, &HashSet::new());
    }
    let status_of: HashMap<&str, Option<&str>> = jobs.iter().zip(&ids).map(|(job, id)| (*id, text(job, "status"))).collect();

    let mut rows: Vec<(usize, usize)> = Vec::new();
    let (mut nodes, mut edges) = (Vec::new(), Vec::new());
    for (job, id) in jobs.iter().zip(&ids) {
        let at = column.get(id).copied().unwrap_or(0);
        let row = match rows.iter_mut().find(|(column, _)| *column == at) {
            Some((_, taken)) => {
                *taken += 1;
                *taken - 1
            }
            None => {
                rows.push((at, 1));
                0
            }
        };
        let needs = &needs_of[id];
        let on = text(job, "on").unwrap_or("success");
        let blocked: Vec<&str> = if text(job, "status") == Some("skipped") { needs.iter().copied().filter(|need| cancels(status_of.get(need).copied().flatten(), on)).collect() } else { Vec::new() };
        for need in needs {
            edges.push(json!({ "from": need, "to": id, "blocking": blocked.contains(need) }));
        }
        let mut node = Map::new();
        node.insert("id".into(), json!(id));
        node.insert("column".into(), json!(at));
        node.insert("row".into(), json!(row));
        node.insert("needs".into(), json!(needs));
        node.insert("on".into(), json!(on));
        if let Some(condition) = job.get("if") {
            node.insert("if".into(), condition.clone());
        }
        node.insert("conditional".into(), json!(job.get("if").is_some() || on != "success"));
        for key in ["status", "display", "loop"] {
            if let Some(value) = job.get(key) {
                node.insert(key.into(), value.clone());
            }
        }
        node.insert("blockedBy".into(), json!(blocked));
        nodes.push(Value::Object(node));
    }
    json!({ "nodes": nodes, "edges": edges, "columns": rows.len() })
}
