//! Общие векторы расписаний, шаблонов и выходов работ.

use burnex_document::cron::{is_satisfiable, next_occurrence, parse_cron};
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
fn next_occurrence_answers_as_typescript_does() {
    let cases: Vec<Value> = serde_json::from_str(include_str!("../../../vectors/cron-next.json")).unwrap();
    assert!(cases.len() > 10);
    let moment = |text: &Value| text.as_str().unwrap().parse::<jiff::Timestamp>().unwrap().as_millisecond();
    for case in &cases {
        let (source, timezone) = (case["source"].as_str().unwrap(), case["timezone"].as_str().unwrap());
        let found = next_occurrence(&parse_cron(source).unwrap(), timezone, moment(&case["after"]));
        let expected = match case["expected"].get("at") {
            Some(at) => Ok(moment(at)),
            None => Err(case["expected"]["error"].as_str().unwrap().to_string()),
        };
        assert_eq!(found, expected, "расписание {source:?}, пояс {timezone}, после {}", case["after"]);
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

#[test]
fn params_resolve_as_typescript_does() {
    use burnex_base::units::{js_number, js_to_number};
    use burnex_document::params::{ParamContext, resolve_params};

    let vectors: Value = serde_json::from_str(include_str!("../../../vectors/params.json")).unwrap();
    for case in vectors["numbers"].as_array().unwrap() {
        let text = case["text"].as_str().unwrap();
        assert_eq!(json!(js_number(js_to_number(text))), case["expected"], "Number({text:?})");
    }
    for case in vectors["printed"].as_array().unwrap() {
        let bytes: Vec<u8> = serde_json::from_value(case["bits"].clone()).unwrap();
        let value = f64::from_le_bytes(bytes.try_into().unwrap());
        assert_eq!(json!(js_number(value)), case["expected"], "String({})", case["value"]);
    }
    let cases = vectors["cases"].as_array().unwrap();
    assert!(cases.len() > 25);
    for case in cases {
        let context = ParamContext { file: "/work/file.yml", what: case["what"].as_str().unwrap(), owner: case["owner"].as_str() };
        let got = match resolve_params(case["declared"].as_object().unwrap(), case["provided"].as_object().unwrap(), context) {
            Ok(resolved) => json!({ "ok": resolved }),
            Err(fault) => json!({ "error": fault }),
        };
        assert_eq!(got.to_string(), case["expected"].to_string(), "переданы: {}", case["provided"]);
    }
}

#[test]
fn job_graphs_are_built_as_typescript_builds_them() {
    use burnex_document::graph::{JobNode, build_graph, execution_order, loop_entry_points, loop_exit, loop_members_in_order, loop_of};

    let cases: Vec<Value> = serde_json::from_str(include_str!("../../../vectors/graph.json")).unwrap();
    assert!(cases.len() > 12);
    for case in &cases {
        let jobs: Vec<JobNode> = serde_json::from_value(case["jobs"].clone()).unwrap();
        let loops: Vec<Vec<String>> = serde_json::from_value(case["loops"].clone()).unwrap();
        let trees: Vec<String> = serde_json::from_value(case["trees"].clone()).unwrap();
        let (graph, problems) = build_graph(&jobs);
        let got = json!({
            "main": graph.main,
            "terminal": graph.terminal,
            "dependencies": graph.dependencies.iter().collect::<Vec<_>>(),
            "dependents": graph.dependents.iter().collect::<Vec<_>>(),
            "upstream": graph.upstream.iter().collect::<Vec<_>>(),
            "problems": problems,
            "order": execution_order(&graph),
            "loops": loops.iter().map(|members| json!({
                "members": loop_members_in_order(&graph, members),
                "entry": loop_entry_points(&graph, members),
                "exit": loop_exit(&graph, members, |id| trees.iter().any(|tree| tree == id)),
            })).collect::<Vec<_>>(),
            "loopOf": jobs.iter().map(|job| loop_of(&loops, &job.id).and_then(|found| loops.iter().position(|members| members == found)).map(|index| format!("loop-{index}"))).collect::<Vec<_>>(),
        });
        assert_eq!(got, case["expected"], "работы: {}", case["jobs"]);
    }
}
