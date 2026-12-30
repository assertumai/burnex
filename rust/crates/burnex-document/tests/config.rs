//! Общие векторы слияния слоёв конфигурации.

mod common;

use std::collections::BTreeMap;

use burnex_document::config::merge::{Layer, MergeOptions, Source, describe_source, flatten, matches_key_pattern, merge_layers, unflatten};
use serde_json::{Value, json};

#[test]
fn config_layers_merge_as_typescript_does() {
    let vectors: Value = serde_json::from_str(include_str!("../../../vectors/config-merge.json")).unwrap();
    let mut sources: BTreeMap<String, Source> = BTreeMap::new();
    for (name, entry) in vectors["sources"].as_object().unwrap() {
        let source: Source = serde_json::from_value(entry["source"].clone()).unwrap();
        assert_eq!(json!(describe_source(&source)), entry["described"]);
        assert_eq!(serde_json::to_value(&source).unwrap(), entry["source"]);
        sources.insert(name.clone(), source);
    }
    let options: MergeOptions = serde_json::from_value(vectors["options"].clone()).unwrap();

    for case in vectors["merges"].as_array().unwrap() {
        let layers: Vec<Layer> = case["layers"].as_array().unwrap().iter().map(|layer| Layer { source: sources[layer["source"].as_str().unwrap()].clone(), values: layer["values"].clone() }).collect();
        let got = match merge_layers(&layers, &options) {
            Ok(merged) => json!({ "ok": {
                "values": merged.values.iter().collect::<Vec<_>>(),
                "provenance": merged.provenance.iter().collect::<Vec<_>>(),
                "denyContributions": merged.deny_contributions.iter().collect::<Vec<_>>(),
                "tree": unflatten(&merged.values),
            } }),
            Err(fault) => json!({ "error": fault }),
        };
        assert_eq!(got, case["expected"], "слои: {}", case["layers"]);
    }
    for case in vectors["flatten"].as_array().unwrap() {
        assert_eq!(json!(flatten(&case["values"])), case["expected"], "{}", case["values"]);
    }
    for case in vectors["patterns"].as_array().unwrap() {
        let got = match matches_key_pattern(case["path"].as_str().unwrap(), case["pattern"].as_str().unwrap()) {
            Ok(fits) => json!({ "ok": fits }),
            Err(fault) => json!({ "error": fault }),
        };
        assert_eq!(got, case["expected"], "{case}");
    }
}

mod resolve {
    use burnex_document::config::resolve::{ProjectFile, ResolveOptions, resolve_config};
    use serde_json::{Value, json};

    fn put(dir: std::path::PathBuf, text: &Value) {
        if let Some(text) = text.as_str() {
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("config.yml"), text).unwrap();
        }
    }

    #[test]
    fn config_resolves_as_typescript_does() {
        let cases: Vec<Value> = serde_json::from_str(include_str!("../../../vectors/config-resolve.json")).unwrap();
        assert!(cases.len() > 12);
        for case in &cases {
            let root = tempfile::tempdir().unwrap();
            let (home, cwd) = (root.path().join("home"), root.path().join("work"));
            std::fs::create_dir_all(&home).unwrap();
            std::fs::create_dir_all(&cwd).unwrap();
            put(home.join(".burnex"), &case["home"]);
            put(cwd.join(".burnex"), &case["project"]);
            put(cwd.join(".stepcast"), &case["legacyProject"]);
            let flags = case["flags"].as_array().unwrap().iter().map(|flag| (flag[0].as_str().unwrap().to_string(), flag[1].clone())).collect();
            let project = if case.get("projectPath").is_some_and(Value::is_null) { ProjectFile::Skip } else { ProjectFile::Cabinet };
            let got = match resolve_config(&ResolveOptions { cwd: cwd.clone(), home: home.clone(), global_path: None, project, flags }) {
                Ok(resolved) => json!({ "ok": {
                    "values": resolved.merged.values.iter().collect::<Vec<_>>(),
                    "provenance": resolved.merged.provenance.iter().collect::<Vec<_>>(),
                    "denyContributions": resolved.merged.deny_contributions.iter().collect::<Vec<_>>(),
                    "runsRoot": resolved.runs_root().unwrap(),
                    "config": resolved.config,
                } }),
                Err(fault) => json!({ "error": fault }),
            };
            let masked = got.to_string().replace(home.to_str().unwrap(), "<home>").replace(cwd.to_str().unwrap(), "<cwd>");
            let mut got: Value = serde_json::from_str(&masked).unwrap();
            let mut expected = case["expected"].clone();
            // Текст отказа разбора YAML у каждой библиотеки свой: сверяется начало.
            for side in [&mut got, &mut expected] {
                if let Some(message) = side.pointer("/error/message").and_then(Value::as_str)
                    && let Some((head, _)) = message.split_once("YAML: ")
                {
                    side["error"]["message"] = json!(head);
                }
            }
            if let Some(found) = crate::common::diff(&got, &expected) {
                panic!("случай {}: {found}", case["name"]);
            }
        }
    }
}
