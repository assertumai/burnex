//! Схемы документов: Rust принимает и отклоняет те же документы, что zod,
//! и читает YAML в то же дерево, что движок на Node.

use burnex_document::schema::{Kind, conforms, explain, pattern_matches, schema_of};
use serde_json::Value;

fn kind(name: &str) -> Kind {
    match name {
        "pipeline" => Kind::Pipeline,
        "job" => Kind::Job,
        _ => Kind::Config,
    }
}

fn accepted(case: &Value) -> bool {
    case["valid"] == true
}

fn vectors() -> Value {
    serde_json::from_str(include_str!("../../../vectors/schema.json")).unwrap()
}

#[test]
fn every_schema_pattern_is_known() {
    fn walk(node: &Value, unknown: &mut Vec<String>) {
        match node {
            Value::Object(fields) => {
                if let Some(pattern) = fields.get("pattern").and_then(Value::as_str)
                    && pattern_matches(pattern, "").is_none()
                {
                    unknown.push(pattern.to_string());
                }
                fields.values().for_each(|child| walk(child, unknown));
            }
            Value::Array(items) => items.iter().for_each(|child| walk(child, unknown)),
            _ => {}
        }
    }
    let mut unknown = Vec::new();
    for kind in [Kind::Pipeline, Kind::Job, Kind::Config] {
        assert!(schema_of(kind).is_object());
        walk(schema_of(kind), &mut unknown);
    }
    assert!(unknown.is_empty(), "шаблоны без разбора: {unknown:?}");
}

#[test]
fn documents_are_judged_as_zod_judges_them() {
    let vectors = vectors();
    let documents = vectors["documents"].as_array().unwrap();
    assert!(documents.len() > 100);
    let wrong: Vec<String> = documents
        .iter()
        .filter(|case| conforms(kind(case["schema"].as_str().unwrap()), &case["document"]) != accepted(case))
        .map(|case| format!("{} ждали {}: {}", case["schema"], case["valid"], case["document"]))
        .collect();
    assert!(wrong.is_empty(), "{} расхождений:\n{}", wrong.len(), wrong.join("\n"));
}

#[test]
fn repository_files_parse_and_validate_as_on_node() {
    let vectors = vectors();
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let files = vectors["files"].as_array().unwrap();
    assert!(files.len() > 15);
    for case in files {
        let file = case["file"].as_str().unwrap();
        let text = std::fs::read_to_string(root.join(file)).unwrap();
        let parsed: Value = yaml_serde::from_str(&text).unwrap_or_else(|error| panic!("{file}: {error}"));
        assert_eq!(parsed, case["parsed"], "{file}: дерево YAML расходится");
        assert_eq!(conforms(kind(case["schema"].as_str().unwrap()), &parsed), accepted(case), "{file}");
    }
}

#[test]
fn refusals_are_worded_as_the_engine_words_them() {
    let vectors = vectors();
    let refused: Vec<&Value> = vectors["documents"].as_array().unwrap().iter().filter(|case| !accepted(case)).collect();
    assert!(refused.len() > 60);
    let differ: Vec<String> = refused
        .iter()
        .filter_map(|case| {
            let failure = explain(schema_of(kind(case["schema"].as_str().unwrap())), &case["document"])?;
            let got = serde_json::json!({ "message": failure.message, "at": failure.at });
            (got != case["failure"]).then(|| format!("{got} ≠ {}", case["failure"]))
        })
        .collect();
    assert!(differ.is_empty(), "отказов другими словами {}:\n{}", differ.len(), differ.join("\n"));
}
