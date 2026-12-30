//! Функции очереди и годность дорожки на векторах, снятых эталоном на Node
//! (`tests/vectors/domain.json`): разбор файла очереди и его отказы, правка
//! полей, перенос блока пункта, причина в одну строку, владелец, вердикты.

use burnex_journal::JobRecord;
use burnex_lanes::backlog::{one_line, parse, parse_run_owner, tail_line, with_fields, with_own_block};
use burnex_lanes::{LaneOutcome, evaluate_lane, known_lanes};
use serde_json::{Value, json};

fn vectors() -> Value {
    serde_json::from_str(include_str!("vectors/domain.json")).expect("векторы читаются")
}

fn list<'a>(vectors: &'a Value, name: &str) -> &'a Vec<Value> {
    vectors[name].as_array().expect("перечень векторов")
}

fn text<'a>(value: &'a Value, name: &str) -> &'a str {
    value[name].as_str().expect("строка вектора")
}

#[test]
fn parse_matches_the_reference() {
    let vectors = vectors();
    for vector in list(&vectors, "parsed") {
        let content = text(vector, "text");
        let got = match parse(content) {
            Ok(entries) => json!({ "text": content, "entries": entries.iter().map(|entry| json!({
                "slug": entry.slug,
                "headingLine": entry.heading_line,
                "lastFieldLine": entry.last_field_line,
                "fields": entry.fields.iter().map(|(name, position)| json!([name, position.line, position.value])).collect::<Vec<_>>(),
            })).collect::<Vec<_>>() }),
            Err(fault) => json!({ "text": content, "error": { "message": fault.message, "at": fault.at } }),
        };
        assert_eq!(&got, vector, "разбор очереди:\n{content}");
    }
}

fn outcome(result: Result<String, burnex_base::Fault>) -> Value {
    match result {
        Ok(content) => json!({ "ok": content }),
        Err(fault) => json!({ "error": fault.message }),
    }
}

#[test]
fn field_edits_match_the_reference() {
    let vectors = vectors();
    for vector in list(&vectors, "fields") {
        let values: Vec<(&str, &str)> = vector["values"].as_array().expect("поля").iter().map(|pair| (pair[0].as_str().expect("имя"), pair[1].as_str().expect("значение"))).collect();
        assert_eq!(outcome(with_fields(text(vector, "text"), text(vector, "slug"), &values)), vector["result"], "правка {values:?} пункта {}", text(vector, "slug"));
    }
    for vector in list(&vectors, "own") {
        assert_eq!(outcome(with_own_block(text(vector, "tip"), text(vector, "live"), text(vector, "slug"))), vector["result"], "перенос блока {}", text(vector, "slug"));
    }
}

#[test]
fn reasons_and_owners_match_the_reference() {
    let vectors = vectors();
    for vector in list(&vectors, "lines") {
        let (value, limit) = (text(vector, "value"), vector["limit"].as_i64().expect("предел"));
        assert_eq!(tail_line(value, limit), text(vector, "tail"), "хвост длиной {limit}");
        assert_eq!(one_line(value), text(vector, "one"));
    }
    for vector in list(&vectors, "owners") {
        assert_eq!(json!(parse_run_owner(text(vector, "owner"))), vector["id"], "владелец {}", text(vector, "owner"));
    }
}

#[test]
fn lane_verdicts_match_the_reference() {
    let vectors = vectors();
    for vector in list(&vectors, "verdicts") {
        let jobs: Vec<JobRecord> = serde_json::from_value(vector["jobs"].clone()).expect("работы читаются");
        assert_eq!(json!(known_lanes(&jobs)), vector["known"]);
        for (lane, expected) in vector["lanes"].as_object().expect("вердикты") {
            let got = match evaluate_lane(&jobs, lane) {
                LaneOutcome::Ready => json!({ "kind": "ready" }),
                LaneOutcome::Empty => json!({ "kind": "empty" }),
                LaneOutcome::Unknown { known } => json!({ "kind": "unknown", "known": known }),
                LaneOutcome::Unfit { jobs } => json!({ "kind": "unfit", "jobs": jobs.iter().map(|job| json!({ "id": job.id, "status": job.status })).collect::<Vec<_>>() }),
            };
            assert_eq!(&got, expected, "дорожка {lane} среди {}", vector["jobs"]);
        }
    }
}
