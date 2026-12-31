//! Общие векторы раскрытия пайплайна: TypeScript раскрыл маленькие проекты,
//! Rust обязан выдать то же — модель, подстановки, происхождение и отказы.

mod common;

use std::path::{Path, PathBuf};

use burnex_document::config::resolve::{ProjectFile, ResolveOptions, resolve_config};
use burnex_document::expand::{ExpandOptions, expand_pipeline};
use burnex_document::lint::{LintOptions, adapters, lint_pipeline};
use burnex_document::lock::{job_lock_material, parse_lock, serialize_lock};
use burnex_document::model::ExpandedPipeline;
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
        let expanded = expand_pipeline(&ExpandOptions {
            pipeline_path: &format!("{work}/pipeline.yml"),
            config: &resolved.config,
            inputs: case.get("inputs").and_then(Value::as_object).unwrap_or(&Map::new()),
            engine_root: engine,
            home: &home.to_string_lossy(),
            project_root: Some(&work),
        })?;
        let lint = lint_of(&expanded, &resolved, &work);
        Ok::<_, burnex_base::Fault>((expanded, lint))
    })();
    let lock = outcome.as_ref().ok().map(|(expanded, _)| lock_of(expanded, engine));
    let lint = outcome.as_ref().ok().map(|(_, lint)| mask(lint, &root, engine));
    let got = match outcome {
        Ok((expanded, _)) => json!({ "ok": expanded }),
        Err(fault) => json!({ "error": fault }),
    };
    json!({ "expected": mask(&got, &root, engine), "lock": lock.map(|lock| mask(&lock, &root, engine)), "lint": lint })
}

/// Текст замка и, по работам, текст, от которого берётся хеш работы.
fn lint_of(expanded: &ExpandedPipeline, resolved: &burnex_document::config::resolve::Resolved, cwd: &str) -> Value {
    let adapters = adapters(&resolved.shipped_plugins);
    json!(lint_pipeline(expanded, &LintOptions { config: &resolved.config, cwd: Some(cwd), adapters: &adapters }))
}

fn lock_of(expanded: &ExpandedPipeline, engine: &str) -> Value {
    let pipeline = &expanded.pipeline;
    let materials: Map<String, Value> = pipeline.jobs.iter().map(|job| (job.id.clone(), json!(steady(&job_lock_material(pipeline, job, engine))))).collect();
    let yaml = serialize_lock(pipeline);
    if std::env::var("DUMP_LOCK").is_ok() {
        eprintln!("{yaml}");
    }
    json!({ "yaml": steady(&yaml), "read": parse_lock(&yaml), "materials": materials })
}

/// Отпечаток контекста профиля берётся от абсолютных путей и зависит от места на диске.
fn steady(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.find("profile_context_fingerprint") {
        let Some(mark) = rest[at..].find("sha256:").filter(|mark| *mark <= "profile_context_fingerprint\": \"".len()) else {
            out.push_str(&rest[..at + 1]);
            rest = &rest[at + 1..];
            continue;
        };
        let end = at + mark + "sha256:".len();
        out.push_str(&rest[..end]);
        out.push_str("<отпечаток>");
        rest = &rest[end + 64..];
    }
    out + rest
}

/// Первое расхождение двух текстов: строка и её вид в обоих.
fn text_diff(got: &str, expected: &str) -> Option<String> {
    if got == expected {
        return None;
    }
    let (mut ours, mut theirs) = (got.lines(), expected.lines());
    let mut line = 1;
    loop {
        match (ours.next(), theirs.next()) {
            (Some(a), Some(b)) if a == b => line += 1,
            (a, b) => return Some(format!("строка {line}:\n  Rust:       {a:?}\n  TypeScript: {b:?}")),
        }
    }
}

fn lock_diff(got: &Value, expected: &Value) -> Option<String> {
    if expected.is_null() && got.is_null() {
        return None;
    }
    if let Some(difference) = text_diff(got["yaml"].as_str().unwrap_or_default(), expected["yaml"].as_str().unwrap_or_default()) {
        return Some(format!("замок, {difference}"));
    }
    if let Some(difference) = common::diff(&got["read"], &expected["read"]) {
        return Some(format!("чтение замка: {difference}"));
    }
    for (job, material) in expected["materials"].as_object().into_iter().flatten() {
        let ours = got["materials"][job].as_str().unwrap_or_default();
        let theirs = material.as_str().unwrap_or_default();
        if ours != theirs {
            let at = ours.bytes().zip(theirs.bytes()).position(|(a, b)| a != b).unwrap_or(ours.len().min(theirs.len()));
            let from = (0..=at.saturating_sub(80)).rev().find(|index| ours.is_char_boundary(*index) && theirs.is_char_boundary(*index)).unwrap_or(0);
            let cut = |text: &str| text[from..].chars().take(200).collect::<String>();
            return Some(format!("хеш работы {job}:\n  Rust:       {}\n  TypeScript: {}", cut(ours), cut(theirs)));
        }
    }
    None
}

#[test]
fn pipelines_expand_as_typescript_does() {
    let cases: Vec<Value> = serde_json::from_str(include_str!("../../../vectors/expand.json")).unwrap();
    let engine = engine_root().to_string_lossy().into_owned();
    let only = std::env::var("EXPAND_CASE").ok();
    let chosen: Vec<&Value> = cases.iter().filter(|case| only.as_ref().is_none_or(|only| case["name"].as_str().unwrap().contains(only.as_str()))).collect();
    assert!(!chosen.is_empty(), "EXPAND_CASE не называет ни одного случая");
    let mut failures = Vec::new();
    for case in chosen {
        let name = case["name"].as_str().unwrap();
        let got = expand_case(case, &engine);
        let lint = || common::diff(&got["lint"], case.get("lint").unwrap_or(&Value::Null)).map(|difference| format!("lint: {difference}"));
        if let Some(difference) = common::diff(&got["expected"], &case["expected"]).or_else(|| lock_diff(&got["lock"], case.get("lock").unwrap_or(&Value::Null))).or_else(lint) {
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
        let expanded = expand_pipeline(&ExpandOptions { pipeline_path: &pipeline, config: &resolved.config, inputs, engine_root: engine, home: &home.path().to_string_lossy(), project_root: Some(&cwd) })?;
        let lint = lint_of(&expanded, &resolved, &cwd);
        Ok::<_, burnex_base::Fault>((expanded, lint))
    })();
    let lock = outcome.as_ref().ok().map(|(expanded, _)| lock_of(expanded, engine));
    let got = match outcome {
        Ok((expanded, lint)) => json!({ "ok": expanded, "lock": lock, "lint": lint }),
        Err(fault) => json!({ "error": fault }),
    };
    (got, home.path().to_string_lossy().into_owned())
}

#[test]
fn repository_pipelines_expand_as_typescript_does() {
    let cases: Vec<Value> = serde_json::from_str(include_str!("../../../vectors/expand-repo.json")).unwrap();
    let engine = engine_root().to_string_lossy().into_owned();
    let main = burnex_document::expand::find_project_root(&engine);
    let mut failures = Vec::new();
    for case in &cases {
        let path = case["path"].as_str().unwrap();
        let (got, home) = expand_repo(path, case["inputs"].as_object().unwrap(), &engine);
        let got = mask(&serde_json::from_str(&serde_json::to_string(&got).unwrap().replace(&home, "<home>")).unwrap(), "\u{0}", &engine);
        // В связанном рабочем дереве корнем проекта считается главный репозиторий: для сверки это то же место.
        let got: Value = serde_json::from_str(&got.to_string().replace(&main, "<engine>")).unwrap();
        let (mut got, lock) = (got.clone(), got["lock"].clone());
        got.as_object_mut().unwrap().remove("lock");
        let lint = got.as_object_mut().unwrap().remove("lint").unwrap_or(Value::Null);
        let lint = || common::diff(&lint, &case["lint"]).map(|difference| format!("lint: {difference}"));
        if let Some(difference) = common::diff(&got, &case["expected"]).or_else(|| lock_diff(&lock, &case["lock"])).or_else(lint) {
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
