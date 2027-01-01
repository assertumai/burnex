//! Общие векторы величин: ожидаемые ответы посчитала реализация TypeScript.

use burnex_base::Fault;
use burnex_base::units::{self, Amount};
use serde_json::{Value, json};

fn number(value: f64) -> Value {
    json!(value)
}

#[test]
fn units_answer_as_typescript_does() {
    let cases: Vec<Value> = serde_json::from_str(include_str!("../../../vectors/units.json")).unwrap();
    assert!(cases.len() > 100);
    for case in &cases {
        let name = case["fn"].as_str().unwrap();
        let args = case["args"].as_array().unwrap();
        let text = |index: usize| args.get(index).and_then(Value::as_str);
        let got: Result<Value, Fault> = if name.starts_with("format") {
            let value = args[0].as_f64().unwrap();
            Ok(Value::String(match name {
                "formatTokens" => units::format_tokens(value),
                "formatMoney" => units::format_money(value),
                "formatDuration" => units::format_duration(value),
                "formatBytes" => units::format_bytes(value),
                other => panic!("нет функции {other}"),
            }))
        } else {
            let input = Amount::of(&args[0]).unwrap();
            match name {
                "parseTokens" => units::parse_tokens(input, text(1)),
                "parseDuration" => units::parse_duration(input, text(1)),
                "parseMoney" => units::parse_money(input, text(1)),
                "parseCount" => units::parse_count(input, text(1), text(2)),
                "parsePercent" => units::parse_percent(input, text(1), text(2)),
                "parseExitCode" => units::parse_exit_code(input, text(1), text(2)),
                other => panic!("нет функции {other}"),
            }
            .map(number)
        };
        let expected = &case["expected"];
        match (got, expected.get("ok"), expected.get("error")) {
            (Ok(got), Some(want), _) => {
                let same = match (got.as_f64(), want.as_f64()) {
                    (Some(got), Some(want)) => got == want,
                    _ => got == *want,
                };
                assert!(same, "{name}{args:?}: получено {got}, ожидалось {want}");
            }
            (Err(fault), _, Some(want)) => assert_eq!(serde_json::to_value(&fault).unwrap(), *want, "{name}{args:?}"),
            (got, _, _) => panic!("{name}{args:?}: получено {got:?}, ожидалось {expected}"),
        }
    }
}

#[test]
fn json_is_refused_in_the_words_of_v8() {
    let cases: Vec<Value> = serde_json::from_str(include_str!("../../../vectors/json-errors.json")).unwrap();
    let wrong: Vec<String> = cases.iter().filter_map(|case| {
        let got = json!(burnex_base::parse_json(case["text"].as_str().unwrap()).err());
        (got != case["error"]).then(|| format!("{}: {got}, а V8: {}", case["text"], case["error"]))
    }).collect();
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
