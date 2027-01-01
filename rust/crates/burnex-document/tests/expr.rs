//! Общие векторы выражений: дерево разбора, обращения и значение обязаны
//! совпасть с реализацией TypeScript, отказы — слово в слово.

use burnex_document::expr::{evaluate, parse_expression, references};
use serde_json::{Value, json};

#[test]
fn expressions_answer_as_typescript_does() {
    let cases: Vec<Value> = serde_json::from_str(include_str!("../../../vectors/expr.json")).unwrap();
    let scope: Value = serde_json::from_str(include_str!("../../../vectors/expr-scope.json")).unwrap();
    assert!(cases.len() > 70);
    for case in &cases {
        let source = case["source"].as_str().unwrap();
        let got = match parse_expression(source, Some("jobs.review.if")) {
            Ok(expr) => json!({ "ok": { "ast": expr, "references": references(&expr), "value": evaluate(&expr, &scope) } }),
            Err(fault) => json!({ "error": fault }),
        };
        assert_eq!(got, case["expected"], "выражение: {source}");
    }
}
