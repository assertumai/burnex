//! Общие векторы раскрытия пайплайна: TypeScript раскрыл маленькие проекты,
//! Rust обязан выдать то же — модель, подстановки, происхождение и отказы.

mod common;

use std::path::{Path, PathBuf};

use burnex_document::config::resolve::{ProjectFile, ResolveOptions, resolve_config};
use burnex_document::expand::{ExpandOptions, expand_pipeline};
use serde_json::{Map, Value, json};

fn engine_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..").canonicalize().unwrap()
}

/// Обезличить пути и отпечатки, зависящие от места на диске.
fn mask(value: &Value, root: &str, engine: &str) -> Value {
    fn hide(value: &mut Value) {
        match value {
            Value::Object(fields) => {
                for (key, inner) in fields.iter_mut() {
                    if key == "profileContextFingerprint" { *inner = json!("<отпечаток>") } else { hide(inner) }
                }
            }
            Value::Array(items) => items.iter_mut().for_each(hide),
            _ => {}
        }
    }
    let mut value = value.clone();
    hide(&mut value);
    serde_json::from_str(&serde_json::to_string(&value).unwrap().replace(root, "<root>").replace(engine, "<engine>")).unwrap()
}

fn expand_case(case: &Value, engine: &str) -> Value {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_string_lossy().into_owned();
    let (home, work) = (dir.path().join("home"), dir.path().join("work"));
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&work).unwrap();
    for (path, text) in case["files"].as_object().unwrap() {
        let file = dir.path().join(path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text.as_str().unwrap()).unwrap();
    }
    let outcome = (|| {
        let resolved = resolve_config(&ResolveOptions { cwd: work.clone(), home: home.clone(), global_path: None, project: ProjectFile::default(), flags: Vec::new() })?;
        let work = work.to_string_lossy();
        expand_pipeline(&ExpandOptions {
            pipeline_path: &format!("{work}/pipeline.yml"),
            config: &resolved.config,
            inputs: case.get("inputs").and_then(Value::as_object).unwrap_or(&Map::new()),
            engine_root: engine,
            home: &home.to_string_lossy(),
            project_root: Some(&work),
        })
    })();
    let got = match outcome {
        Ok(expanded) => json!({ "ok": expanded }),
        Err(fault) => json!({ "error": fault }),
    };
    mask(&got, &root, engine)
}

#[test]
fn pipelines_expand_as_typescript_does() {
    let cases: Vec<Value> = serde_json::from_str(include_str!("../../../vectors/expand.json")).unwrap();
    let engine = engine_root().to_string_lossy().into_owned();
    let only = std::env::var("EXPAND_CASE").ok();
    let mut failures = Vec::new();
    for case in &cases {
        let name = case["name"].as_str().unwrap();
        if only.as_ref().is_some_and(|only| !name.contains(only.as_str())) {
            continue;
        }
        let got = expand_case(case, &engine);
        if let Some(difference) = common::diff(&got, &case["expected"]) {
            failures.push(format!("{name}: {difference}"));
        }
    }
    assert!(failures.is_empty(), "расхождений: {} из {}\n{}", failures.len(), cases.len(), failures.join("\n"));
}

/// Раскрыть пайплайн репозитория из его места; дом пользователя пуст.
fn expand_repo(path: &str, inputs: &Map<String, Value>, engine: &str) -> (Value, String) {
    let home = tempfile::tempdir().unwrap();
    let pipeline = format!("{engine}/{path}");
    let cwd = burnex_document::expand::find_project_root(Path::new(&pipeline).parent().unwrap().to_str().unwrap());
    let outcome = (|| {
        let resolved = resolve_config(&ResolveOptions { cwd: PathBuf::from(&cwd), home: home.path().to_path_buf(), global_path: None, project: ProjectFile::default(), flags: Vec::new() })?;
        expand_pipeline(&ExpandOptions { pipeline_path: &pipeline, config: &resolved.config, inputs, engine_root: engine, home: &home.path().to_string_lossy(), project_root: Some(&cwd) })
    })();
    let got = match outcome {
        Ok(expanded) => json!({ "ok": expanded }),
        Err(fault) => json!({ "error": fault }),
    };
    (got, home.path().to_string_lossy().into_owned())
}

#[test]
fn repository_pipelines_expand_as_typescript_does() {
    let cases: Vec<Value> = serde_json::from_str(include_str!("../../../vectors/expand-repo.json")).unwrap();
    let engine = engine_root().to_string_lossy().into_owned();
    let mut failures = Vec::new();
    for case in &cases {
        let path = case["path"].as_str().unwrap();
        let (got, home) = expand_repo(path, case["inputs"].as_object().unwrap(), &engine);
        let got = mask(&serde_json::from_str(&serde_json::to_string(&got).unwrap().replace(&home, "<home>")).unwrap(), "\u{0}", &engine);
        if let Some(difference) = common::diff(&got, &case["expected"]) {
            failures.push(format!("{path}: {difference}"));
        }
    }
    assert!(failures.is_empty(), "расхождений: {} из {}\n{}", failures.len(), cases.len(), failures.join("\n"));
}

/// Эталон поставляемых пайплайнов, снятый движком на TypeScript до переноса:
/// шаги и происхождение модели и effort прежние.
#[test]
fn shipped_pipelines_match_the_baseline() {
    let baseline: Value = serde_json::from_str(include_str!("../../../../test/fixtures/pipelines/shipped-baseline.json")).unwrap();
    let engine = engine_root().to_string_lossy().into_owned();
    for (name, expected) in baseline.as_object().unwrap() {
        let (got, _) = expand_repo(&format!("src/builtin/pipelines/{name}.yml"), &Map::new(), &engine);
        let got = mask(&got, "\u{0}", &engine);
        let expanded = &got["ok"];
        assert!(expanded.is_object(), "{name}: {got}");
        let mut ids = Vec::new();
        for job in expanded["pipeline"]["jobs"].as_array().unwrap() {
            for step in job["steps"].as_array().unwrap() {
                let id = format!("{}/{}", job["id"].as_str().unwrap(), step["id"].as_str().unwrap());
                let before = &expected[&id];
                assert_eq!(common::diff(step, &before["step"]), None, "{name}: {id}");
                assert_eq!(expanded["modelOrigins"].get(&id).unwrap_or(&Value::Null), &before["modelOrigin"], "{name}: {id}: модель");
                assert_eq!(expanded["effortOrigins"].get(&id).unwrap_or(&Value::Null), &before["effortOrigin"], "{name}: {id}: effort");
                ids.push(id);
            }
        }
        assert_eq!(ids, expected.as_object().unwrap().keys().cloned().collect::<Vec<_>>(), "{name}");
        assert_eq!(expanded["unusedAgentEntries"], json!([]), "{name}");
    }
}
