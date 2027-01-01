//! Общие векторы загрузки документа: ранние отказы и проверка схемой.

use burnex_document::load::check_document;
use burnex_document::schema::Kind;
use serde_json::{Value, json};

const SCHEMA_REFUSAL: &str = "Документ не соответствует схеме: ";

#[test]
fn documents_load_as_typescript_loads_them() {
    let cases: Vec<Value> = serde_json::from_str(include_str!("../../../vectors/load.json")).unwrap();
    assert!(cases.len() > 130);
    let (mut wrong, mut worded_differently) = (Vec::new(), Vec::new());
    for case in &cases {
        let kind = if case["kind"] == "job" { Kind::Job } else { Kind::Pipeline };
        let got = match check_document(kind, &case["document"], "/work/file.yml") {
            Ok(document) => json!({ "ok": document }),
            Err(fault) => json!({ "error": fault }),
        };
        let expected = &case["expected"];
        if &got == expected {
            continue;
        }
        // Отказ схемы в том же месте, но другими словами — известное расхождение, оно считается отдельно.
        let schema_refusal = |side: &Value| side.pointer("/error/message").and_then(Value::as_str).is_some_and(|message| message.starts_with(SCHEMA_REFUSAL));
        if schema_refusal(&got) && schema_refusal(expected) && got["error"]["at"] == expected["error"]["at"] {
            worded_differently.push(format!("{} ≠ {}", got["error"]["message"], expected["error"]["message"]));
        } else {
            wrong.push(format!("{}\n  получено: {got}\n  ждали:    {expected}", case["document"].to_string().chars().take(160).collect::<String>()));
        }
    }
    assert!(wrong.is_empty(), "{} расхождений:\n{}", wrong.len(), wrong.join("\n"));
    assert!(worded_differently.is_empty(), "отказов схемы другими словами {}:\n{}", worded_differently.len(), worded_differently.join("\n"));
}
