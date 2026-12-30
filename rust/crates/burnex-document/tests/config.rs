//! Общие векторы слияния слоёв конфигурации.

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
