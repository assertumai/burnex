//! Общие векторы расписаний, шаблонов и выходов работ.

use burnex_document::cron::{is_satisfiable, parse_cron};
use burnex_document::glob::{matches_any_glob, matches_glob, matches_name_glob};
use burnex_document::outputs::{OutputPolicy, needs_var_name, parse_job_outputs};
use serde_json::{Value, json};

#[test]
fn cron_answers_as_typescript_does() {
    let cases: Vec<Value> = serde_json::from_str(include_str!("../../../vectors/cron.json")).unwrap();
    assert!(cases.len() > 40);
    for case in &cases {
        let source = case["source"].as_str().unwrap();
        let got = match parse_cron(source) {
            Ok(mask) => json!({ "ok": { "satisfiable": is_satisfiable(&mask), "mask": mask } }),
            Err(reason) => json!({ "error": reason }),
        };
        assert_eq!(got, case["expected"], "расписание: {source:?}");
    }
}

#[test]
fn globs_answer_as_typescript_does() {
    let vectors: Value = serde_json::from_str(include_str!("../../../vectors/glob.json")).unwrap();
    for case in vectors["paths"].as_array().unwrap() {
        let (pattern, path) = (case["pattern"].as_str().unwrap(), case["path"].as_str().unwrap());
        assert_eq!(json!(matches_glob(path, pattern)), case["matches"], "путь {path:?}, шаблон {pattern:?}");
    }
    for case in vectors["any"].as_array().unwrap() {
        let patterns: Vec<String> = serde_json::from_value(case["patterns"].clone()).unwrap();
        assert_eq!(json!(matches_any_glob(case["path"].as_str().unwrap(), &patterns)), case["expected"], "{case}");
    }
    for case in vectors["names"].as_array().unwrap() {
        let (pattern, name) = (case["pattern"].as_str().unwrap(), case["name"].as_str().unwrap());
        assert_eq!(json!(matches_name_glob(name, pattern)), case["matches"], "имя {name:?}, шаблон {pattern:?}");
    }
}

#[test]
fn job_outputs_answer_as_typescript_does() {
    let vectors: Value = serde_json::from_str(include_str!("../../../vectors/outputs.json")).unwrap();
    let policy: OutputPolicy = serde_json::from_value(vectors["policy"].clone()).unwrap();
    for case in vectors["names"].as_array().unwrap() {
        assert_eq!(json!(needs_var_name(case["job"].as_str().unwrap(), case["key"].as_str().unwrap())), case["variable"]);
    }
    let cases = vectors["cases"].as_array().unwrap();
    assert!(cases.len() > 30);
    for case in cases {
        let text = case["text"].as_str().unwrap();
        let got = match parse_job_outputs("build", text, &policy) {
            Ok(outputs) => json!({ "ok": outputs.into_iter().map(|(key, value)| json!([key, value])).collect::<Vec<_>>() }),
            Err(reason) => json!({ "error": reason }),
        };
        assert_eq!(got, case["expected"], "файл выходов: {:?}", text.chars().take(60).collect::<String>());
    }
}
