//! Реестр проектов витрины и раскладка графа: то же, что у движка на Node.

mod common;

use std::fs;
use std::path::Path;

use burnex_project::graph::layout_jobs;
use burnex_project::projects::{add_project, build_projects, change_projects, remove_project};
use common::{NOW, reference, root, same, write};
use serde_json::{Value, json};

fn registry(runs: &Path) -> Option<String> {
    fs::read_to_string(runs.join("added-projects.json")).ok()
}

fn restore(runs: &Path, text: &Option<String>) {
    match text {
        Some(text) => write(&runs.join("added-projects.json"), text),
        None => drop(fs::remove_file(runs.join("added-projects.json"))),
    }
}

#[test]
fn projects_registry_behaves_the_same() {
    let dir = tempfile::tempdir().unwrap();
    let base = root(&dir);
    let (home, runs) = (base.join("home"), base.join("home/.burnex/runs"));
    let (git, nested, plain) = (base.join("git"), base.join("git/sub/dir"), base.join("plain"));
    for dir in [&runs, &nested, &plain, &git.join(".git")] {
        fs::create_dir_all(dir).unwrap();
    }
    let overview = |what: &str| same(&build_projects(&runs, NOW), &reference(&home, "projects", &json!({ "runsRoot": runs })), what);
    overview("реестра нет");

    // Добавление: корень проекта, повтор, отказы.
    let file = base.join("file.txt");
    write(&file, "x");
    for path in [nested.to_string_lossy().into_owned(), format!("  {}  ", plain.display()), git.to_string_lossy().into_owned(), "relative/path".to_string(), base.join("нет").to_string_lossy().into_owned(), file.to_string_lossy().into_owned()] {
        let before = registry(&runs);
        let expected = reference(&home, "addProject", &json!({ "runsRoot": runs, "path": path }));
        let after = registry(&runs);
        restore(&runs, &before);
        let actual = match add_project(&runs, &path, NOW) {
            Ok(view) => json!({ "ok": view }),
            Err(refusal) => json!({ "error": refusal.message, "burnex": refusal.status == 400 }),
        };
        same(&actual, &expected, &path);
        assert_eq!(registry(&runs), after, "{path}");
    }

    // Прогоны проекта и запись без времени добавления.
    let mut entries: Value = serde_json::from_str(&registry(&runs).unwrap()).unwrap();
    let key = entries.as_object().unwrap().keys().next().unwrap().clone();
    for run in ["20260101-000000-aaaa", "20260102-000000-bbbb", "latest"] {
        fs::create_dir_all(runs.join(&key).join(run)).unwrap();
    }
    write(&runs.join(&key).join("note.txt"), "x");
    entries["zzz"] = json!({ "path": base.join("нет") });
    entries["bad"] = json!({ "added_at": NOW });
    restore(&runs, &Some(entries.to_string()));
    overview("прогоны и запись без времени");

    for key in [key.as_str(), "absent"] {
        let before = registry(&runs);
        let expected = reference(&home, "removeProject", &json!({ "runsRoot": runs, "key": key }));
        let after = registry(&runs);
        restore(&runs, &before);
        let actual = match remove_project(&runs, key) {
            Ok(()) => json!({ "ok": null }),
            Err(refusal) => json!({ "error": refusal.message, "burnex": refusal.status == 400 }),
        };
        same(&actual, &expected, key);
        assert_eq!(registry(&runs), after, "{key}");
    }
    overview("после снятия");

    // Тело запроса экрана: формат и ответ — модель после изменения.
    assert_eq!(change_projects(&runs, "POST", "{", NOW).unwrap_err().message, "Request body is not valid JSON");
    assert_eq!(change_projects(&runs, "POST", r#"{"path":"/x","extra":1}"#, NOW).unwrap_err().message, "Request body does not match the format: path");
    assert_eq!(change_projects(&runs, "DELETE", "", NOW).unwrap_err().message, "Request body does not match the format: key");
    let added = change_projects(&runs, "POST", &json!({ "path": plain }).to_string(), NOW).unwrap();
    assert_eq!(added, build_projects(&runs, NOW));

    // Повреждённый реестр — как его отсутствие.
    restore(&runs, &Some("[1, 2]".to_string()));
    overview("реестр не объект");
}

#[test]
fn graph_layout_is_the_same() {
    let dir = tempfile::tempdir().unwrap();
    let home = root(&dir);
    let cases = [
        json!([]),
        json!([{ "id": "a", "needs": [] }, { "id": "b", "needs": ["a", "ghost", "b"], "on": "failure", "status": "skipped" }, { "id": "c", "needs": ["a"], "if": "inputs.x", "status": "skipped", "display": { "title": "В" } }, { "id": "end", "needs": ["all"], "on": "always" }]),
        json!([{ "id": "a", "needs": ["b"], "status": "success" }, { "id": "b", "needs": ["a"], "status": "failed" }, { "id": "c", "needs": ["a", "b"], "status": "skipped", "loop": { "id": "l", "iterations": 1, "maxIterations": 3, "status": "running" } }, { "id": "d", "needs": ["c"], "status": "running" }]),
        json!([{ "id": "x", "needs": ["all"] }, { "id": "y", "needs": ["all"] }, { "id": "z", "needs": [] }, { "id": "w", "needs": ["z"], "on": "failure", "status": "skipped" }]),
    ];
    for jobs in cases {
        same(&layout_jobs(jobs.as_array().unwrap()), &reference(&home, "graph", &json!({ "jobs": jobs })), &jobs.to_string());
    }
}
