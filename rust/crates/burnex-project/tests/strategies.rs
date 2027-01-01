//! Экраны стратегий: чтение, сохранение новой и удаление совпадают с движком на Node.

mod common;

use std::fs;
use std::path::Path;

use burnex_document::config::resolve::{ResolveOptions, resolve_config};
use burnex_document::strategy::StrategyKind;
use burnex_project::pipelines::project_pipelines;
use burnex_project::strategies::{delete_strategy, read_strategies, save_strategy};
use common::{NOW, place, reference, repo, root, same, write};
use serde_json::{Value, json};

fn model(kind: StrategyKind, home: &Path, project: &Path) -> Option<Value> {
    let resolved = resolve_config(&ResolveOptions { cwd: project.to_path_buf(), home: home.to_path_buf(), ..ResolveOptions::default() }).ok()?;
    let (pipelines, _) = project_pipelines(&place(home), "abc", &project.to_string_lossy(), &resolved.config)?;
    let views: Vec<Value> = pipelines.into_iter().map(|pipeline| pipeline.view).collect();
    read_strategies(kind, &place(home), Some(project), &views, NOW)
}

/// Проекты общих векторов со стратегиями: годные, негодные, домашнего слоя.
#[test]
fn shared_strategy_projects_look_the_same() {
    let cases: Vec<Value> = serde_json::from_str(&fs::read_to_string(repo().join("rust/vectors/expand.json")).unwrap()).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let base = root(&dir);
    let (mut asked, mut places) = (Vec::new(), Vec::new());
    for (index, case) in cases.iter().enumerate() {
        let files = case["files"].as_object().unwrap();
        if !files.keys().any(|name| name.contains("-strategies/")) {
            continue;
        }
        let at = base.join(index.to_string());
        let (home, work) = (at.join("home"), at.join("work"));
        fs::create_dir_all(home.join(".burnex")).unwrap();
        for (name, text) in files {
            let text = text.as_str().unwrap().replace("<root>", &at.to_string_lossy());
            write(&at.join(name), &text);
            if name == "work/pipeline.yml" {
                write(&work.join("burnex.yml"), &text);
            }
        }
        // Домашний слой: та же стратегия ещё раз — перекрытая проектной — и своя.
        for kind in ["review", "discussion"] {
            let project_dir = work.join(format!(".burnex/{kind}-strategies"));
            for entry in fs::read_dir(&project_dir).into_iter().flatten().flatten().filter(|entry| entry.path().extension().is_some_and(|extension| extension == "yml")) {
                let text = fs::read_to_string(entry.path()).unwrap();
                write(&home.join(format!(".burnex/{kind}-strategies")).join(entry.file_name()), &text);
                write(&home.join(format!(".burnex/{kind}-strategies/other.yml")), &text);
            }
            asked.push(json!({ "kind": kind, "home": home, "projectRoot": work, "key": "abc" }));
            places.push((case["name"].as_str().unwrap(), if kind == "review" { StrategyKind::Review } else { StrategyKind::Discussion }, home.clone(), work.clone()));
        }
    }
    let expected = reference(&base, "strategiesMany", &json!({ "cases": asked }));
    let mut compared = 0;
    for ((name, kind, home, work), expected) in places.iter().zip(expected.as_array().unwrap()) {
        let Some(actual) = model(*kind, home, work) else { continue };
        same(&actual, expected, name);
        compared += 1;
    }
    assert!(compared >= 60, "сверено экранов: {compared}");
}

const TEAM: &str = "version: 1\nkind: review-strategy\nname: team\nreviewers:\n  - id: logic\n    focus: Логика\naggregator:\n  agent: claude\n";

#[test]
fn strategies_are_saved_and_deleted_the_same() {
    let dir = tempfile::tempdir().unwrap();
    let base = root(&dir);
    let (home, work) = (base.join("home"), base.join("work"));
    fs::create_dir_all(home.join(".burnex")).unwrap();
    write(&work.join(".burnex/review-strategies/team.yml"), TEAM);
    let document = |name: &str| json!({ "version": 1, "kind": "review-strategy", "name": name, "reviewers": [{ "id": "logic", "focus": "Логика: 1" }, { "id": "style", "model": "5" }], "aggregator": { "agent": "claude" } });
    let saves = [
        (Some(&work), json!({ "layer": "project", "name": "fresh", "document": document("fresh"), "create": true })),
        (Some(&work), json!({ "layer": "project", "name": "fresh", "document": document("fresh"), "create": true })),
        (Some(&work), json!({ "layer": "home", "name": "homey", "document": document("homey"), "create": true })),
        (Some(&work), json!({ "layer": "home", "name": "wrong", "document": document("other"), "create": true })),
        (Some(&work), json!({ "layer": "home", "name": "extra", "document": { "version": 1, "kind": "review-strategy", "name": "extra", "nope": 1, "reviewers": [{ "id": "a" }], "aggregator": {} }, "create": true })),
        (Some(&work), json!({ "layer": "home", "name": "dup", "document": { "version": 1, "kind": "review-strategy", "name": "dup", "reviewers": [{ "id": "a" }, { "id": "a" }], "aggregator": {} }, "create": true })),
        (Some(&work), json!({ "layer": "home", "name": "Bad Name", "document": document("x"), "create": true })),
        (Some(&work), json!({ "layer": "project", "name": "absent", "document": document("absent") })),
        (None, json!({ "layer": "project", "name": "nowhere", "document": document("nowhere"), "create": true })),
    ];
    for (project, save) in &saves {
        let project = project.map(|path| path.as_path());
        let expected = reference(&home, "changeStrategy", &json!({ "kind": "review", "home": home, "projectRoot": project, "save": save }));
        // Что сохранил Node, убирается: Rust сохраняет с того же состояния.
        let path = expected["body"]["path"].as_str().map(str::to_string);
        let written = path.as_ref().map(|path| fs::read_to_string(path).unwrap());
        if let Some(path) = &path {
            fs::remove_file(path).unwrap();
        }
        let actual = match save_strategy(StrategyKind::Review, &place(&home), project, save).unwrap() {
            Ok(body) => json!({ "status": 200, "body": body }),
            Err((status, body)) => json!({ "status": status, "body": body }),
        };
        same(&actual, &expected, &save.to_string());
        assert_eq!(path.as_ref().map(|path| fs::read_to_string(path).unwrap()), written, "{save}");
        assert!(!Path::new(&format!("{}.tmp", path.unwrap_or_else(|| home.join("x").to_string_lossy().into_owned()))).exists());
    }
    // Правка существующего файла оставляет его комментарии и вид записи.
    let own = "# наша команда\nversion: 1\nkind: review-strategy\nname: team\nreviewers:\n  # смысл\n  - id: logic # первый\n    focus: \"Логика\"\n  - id: style\naggregator:\n  agent: claude\n";
    let path = work.join(".burnex/review-strategies/team.yml");
    for document in [document("team"), document("other"), json!({ "version": 1, "kind": "review-strategy", "name": "team", "reviewers": [{ "id": "logic", "focus": "Всё" }], "aggregator": { "agent": "claude", "effort": "high" } })] {
        let save = json!({ "layer": "project", "name": "team", "document": document });
        write(&path, own);
        let expected = reference(&home, "changeStrategy", &json!({ "kind": "review", "home": home, "projectRoot": work, "save": save }));
        let written = fs::read_to_string(&path).unwrap();
        write(&path, own);
        let actual = match save_strategy(StrategyKind::Review, &place(&home), Some(&work), &save).unwrap() {
            Ok(body) => json!({ "status": 200, "body": body }),
            Err((status, body)) => json!({ "status": status, "body": body }),
        };
        same(&actual, &expected, &save.to_string());
        assert_eq!(fs::read_to_string(&path).unwrap(), written, "{save}");
    }
    write(&path, "reviewers: [\n");
    let broken = save_strategy(StrategyKind::Review, &place(&home), Some(&work), &json!({ "layer": "project", "name": "team", "document": document("team") })).unwrap().unwrap_err();
    assert!(broken.0 == 400 && broken.1["error"].as_str().unwrap().starts_with("The file cannot be edited by the form"), "{broken:?}");
    assert_eq!(fs::read_to_string(&path).unwrap(), "reviewers: [\n");
    write(&path, TEAM);
    let bad = save_strategy(StrategyKind::Review, &place(&home), Some(&work), &json!({ "layer": "elsewhere", "name": "x", "document": {} })).unwrap().unwrap_err();
    assert_eq!(bad, (400, json!({ "error": "Request body must name a layer, a strategy name and its document" })));

    for (project, layer, name) in [(Some(&work), "project", "fresh"), (Some(&work), "project", "fresh"), (Some(&work), "home", "Bad"), (None, "project", "team"), (Some(&work), "home", "homey")] {
        let project = project.map(|path| path.as_path());
        let file = if layer == "home" { home.join(".burnex/review-strategies") } else { work.join(".burnex/review-strategies") }.join(format!("{name}.yml"));
        let before = fs::read_to_string(&file).ok();
        let expected = reference(&home, "changeStrategy", &json!({ "kind": "review", "home": home, "projectRoot": project, "delete": { "layer": layer, "name": name } }));
        if let Some(text) = &before {
            write(&file, text);
        }
        let actual = match delete_strategy(StrategyKind::Review, &place(&home), project, Some(layer), Some(name)) {
            Ok(body) => json!({ "status": 200, "body": body }),
            Err((status, body)) => json!({ "status": status, "body": body }),
        };
        same(&actual, &expected, name);
        assert_eq!(file.exists(), before.is_some() && expected["status"] != 200, "{name}");
    }
    assert_eq!(delete_strategy(StrategyKind::Review, &place(&home), None, Some("nope"), Some("x")).unwrap_err().0, 400);
}
