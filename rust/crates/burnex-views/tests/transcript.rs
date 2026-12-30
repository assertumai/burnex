//! Разбор хода агентского шага сверяется с `src/parts/ui/transcript.ts` из сборки
//! Node на одних и тех же текстах; образцы строк — из `test/ui-transcript.test.ts`.

use std::path::PathBuf;
use std::process::Command;

use serde_json::{Value, json};

fn line(value: Value) -> String {
    format!("{value}\n")
}

#[test]
fn transcript_matches_node() {
    if std::env::var_os("BURNEX_VIEWS_SKIP_PAIRS").is_some() {
        return;
    }
    let init = line(json!({ "type": "system", "subtype": "init", "session_id": "sess-1", "model": "claude-x" }));
    let reply = line(json!({ "type": "assistant", "message": { "id": "msg-1", "content": [{ "type": "text", "text": "Читаю файл." }] } }));
    let thinking = line(json!({ "type": "assistant", "message": { "id": "msg-2", "content": [{ "type": "thinking", "thinking": "Сначала гляну на структуру." }] } }));
    let tool_use = line(json!({ "type": "assistant", "message": { "id": "msg-3", "content": [{ "type": "tool_use", "id": "call-1", "name": "Read", "input": { "file_path": "a.txt" } }] } }));
    let tool_result = line(json!({ "type": "user", "message": { "content": [{ "type": "tool_result", "tool_use_id": "call-1", "content": "содержимое файла", "is_error": false }] } }));
    let tool_error = line(json!({ "type": "user", "message": { "content": [{ "type": "tool_result", "tool_use_id": "call-2", "content": "файл не найден", "is_error": true }] } }));
    let result = line(json!({ "type": "result", "subtype": "success", "result": "Готово.", "is_error": false }));
    let texts: Vec<String> = vec![
        String::new(),
        "\n".into(),
        format!("{init}{reply}{thinking}{tool_use}{tool_result}{tool_error}{result}"),
        // Незавершённая последняя строка — остаток.
        format!("{init}{}", &reply[..20]),
        format!("{init}{}", reply.trim_end()),
        // Не JSON, пустые и пробельные строки, перевод каретки.
        "просто текст\n   \n\t\n{\"type\":\"result\"}\r\n  {\"type\":\"result\",\"result\":5}  \n".into(),
        // Незнакомые записи и блоки.
        line(json!({ "type": "system", "subtype": "other" })) + &line(json!({ "type": "assistant" })) + &line(json!({ "type": "assistant", "message": { "content": "строка" } })) + &line(json!({ "type": "assistant", "message": { "content": [] } })) + &line(json!({ "type": "user", "message": { "content": [{ "type": "text", "text": "x" }] } })) + &line(json!({ "type": "ping" })) + "5\n\"строка\"\n[1,2]\ntrue\n",
        // Блоки неполной формы пропускаются; вызов без входа; несколько блоков в сообщении.
        line(json!({ "type": "assistant", "message": { "content": [
            { "type": "text", "text": 5 }, { "type": "thinking" }, { "type": "tool_use", "id": "c", "name": 7 }, { "type": "tool_use", "id": 1, "name": "n" },
            { "type": "tool_use", "id": "c1", "name": "Bash" }, { "type": "text", "text": "после" }, { "type": "tool_use", "id": "c2", "name": "Edit", "input": null }, "строка", 5
        ] } })),
        // Исходы: без содержимого, со сложным содержимым, is_error не булево, чужой идентификатор.
        format!(
            "{tool_use}{}{}{}",
            line(json!({ "type": "user", "message": { "content": [{ "type": "tool_result", "tool_use_id": "call-1" }, { "type": "tool_result", "tool_use_id": 5 }] } })),
            line(json!({ "type": "user", "message": { "content": [{ "type": "tool_result", "tool_use_id": "call-1", "content": [{ "type": "text", "text": "второй исход" }], "is_error": "true" }] } })),
            line(json!({ "type": "user", "message": { "content": [{ "type": "tool_result", "tool_use_id": "нет такого", "content": { "a": 1 }, "is_error": true }] } })),
        ),
        // Повтор идентификатора вызова: исход достаётся последнему.
        format!("{tool_use}{tool_use}{tool_result}{tool_result}{tool_result}"),
        // Исход раньше вызова.
        format!("{tool_result}{tool_use}"),
        // Числа: целое с дробной записью, наибольшее точное целое, дробное, экспонента; порядок
        // ключей; вложенность. Числа за пределами точных целых (от 2^53) и мельче 1e-5 serde_json печатает иначе, чем V8, — их здесь нет.
        "{\"type\":\"system\",\"subtype\":\"init\",\"z\":1.0,\"a\":9007199254740991,\"f\":0.1,\"e\":1e3,\"n\":-0,\"deep\":{\"list\":[1.50,2,{\"x\":null}]},\"uni\":\"\\u00e9\\ud83d\\ude00\"}\n".into(),
        "{\"type\":\"assistant\",\"message\":{\"content\":[{\"type\":\"tool_use\",\"id\":\"n\",\"name\":\"Calc\",\"input\":{\"v\":2.0,\"small\":0.25}}]}}\n".into(),
    ];
    let work = tempfile::tempdir().unwrap();
    let file = work.path().join("texts.json");
    std::fs::write(&file, serde_json::to_string(&texts).unwrap()).unwrap();
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let output = Command::new("node").arg(manifest.join("tests/transcript.mjs")).arg(manifest.join("../../../dist")).arg(&file).output().unwrap();
    assert!(output.status.success(), "эталон не отработал: {}", String::from_utf8_lossy(&output.stderr));
    let expected: Vec<Value> = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(expected.len(), texts.len());
    for (text, expected) in texts.iter().zip(&expected) {
        let parsed = burnex_views::parse_transcript(text);
        let merged = burnex_views::merge_tool_outcomes(parsed["entries"].as_array().unwrap());
        let mine = json!({ "parsed": parsed, "merged": merged });
        assert_eq!(mine.to_string(), expected.to_string(), "текст {text:?}");
    }
}
