//! Общие векторы подстановок: итог, список подстановок с местами и отказы
//! обязаны совпасть с реализацией TypeScript.

use std::collections::BTreeMap;

use burnex_document::interpolate::{Scope, has_placeholder, interpolate, interpolate_tree, interpolate_typed_tree, placeholder_namespaces};
use serde_json::{Value, json};

fn outcome<T: serde::Serialize>(result: Result<T, burnex_base::Fault>) -> Value {
    match result {
        Ok(value) => json!({ "ok": value }),
        Err(fault) => json!({ "error": fault }),
    }
}

#[test]
fn substitutions_answer_as_typescript_does() {
    let vectors: Value = serde_json::from_str(include_str!("../../../vectors/interpolate.json")).unwrap();
    let scopes: BTreeMap<String, Scope> = serde_json::from_value(vectors["scopes"].clone()).unwrap();

    let strings = vectors["strings"].as_array().unwrap();
    assert!(strings.len() > 100);
    for case in strings {
        let (scope, template) = (case["scope"].as_str().unwrap(), case["template"].as_str().unwrap());
        let label = format!("область {scope}, строка {template:?}");
        assert_eq!(json!(has_placeholder(template)), case["placeholder"], "{label}");
        assert_eq!(json!(placeholder_namespaces(template)), case["namespaces"], "{label}");
        assert_eq!(outcome(interpolate(template, &scopes[scope], Some("jobs.build.steps.code.prompt"))), case["expected"], "{label}");
    }

    let trees = vectors["trees"].as_array().unwrap();
    assert!(trees.len() > 60);
    for case in trees {
        let scope = &scopes[case["scope"].as_str().unwrap()];
        let got = match case["kind"].as_str().unwrap() {
            "text" => interpolate_tree(&case["tree"], scope, "jobs.build"),
            _ => interpolate_typed_tree(&case["tree"], scope, ""),
        };
        assert_eq!(outcome(got), case["expected"], "область {}, вид {}, дерево {}", case["scope"], case["kind"], case["tree"]);
    }
}
