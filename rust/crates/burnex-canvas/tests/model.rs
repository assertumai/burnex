//! Модель доски: пачки, проверка увиденного, привязка соединителей.

use burnex_canvas::{Applied, Objects, Op, Refusal, apply};
use serde_json::{Value, json};

fn ops(value: Value) -> Vec<Op> {
    serde_json::from_value(value).unwrap()
}

fn done(before: &Objects, by: &str, value: Value) -> Applied {
    apply(before, ops(value), by, false).unwrap()
}

fn conflicts(before: &Objects, value: Value) -> Vec<burnex_canvas::Conflict> {
    match apply(before, ops(value), "claude", false) {
        Err(Refusal::Conflict(conflicts)) => conflicts,
        other => panic!("ждали конфликт: {other:?}"),
    }
}

fn refusal(before: &Objects, value: Value) -> String {
    match apply(before, ops(value), "claude", false) {
        Err(Refusal::Invalid(reason)) => reason,
        other => panic!("ждали отказ: {other:?}"),
    }
}

fn scheme() -> Objects {
    done(
        &Objects::new(),
        "human",
        json!([
            { "op": "add", "object": { "id": "a", "type": "shape", "shape": "rect", "text": "A", "x": 0, "y": 0 } },
            { "op": "add", "object": { "id": "b", "type": "shape", "shape": "rect", "text": "B", "x": 400, "y": 0 } },
            { "op": "add", "object": { "id": "ab", "type": "connector", "from": "a", "to": "b" } },
        ]),
    )
    .objects
}

#[test]
fn edits_by_rev_are_signed_and_stale_rev_is_refused_with_the_current_object() {
    let board = scheme();
    let rev = board["a"].rev();
    let after = done(&board, "claude", json!([{ "op": "update", "id": "a", "rev": rev, "set": { "text": "API", "color": "blue" } }])).objects;
    assert_eq!(after["a"].by.as_deref(), Some("claude"));
    assert_eq!(after["b"].by.as_deref(), Some("human"));
    assert_ne!(after["a"].rev(), rev);

    let found = conflicts(&after, json!([{ "op": "update", "id": "a", "rev": rev, "set": { "text": "Моё" } }]));
    assert_eq!((found[0].id.as_str(), &found[0].current["text"]), ("a", &json!("API")));
    assert!(found[0].reason.contains("claude"));
    assert!(refusal(&after, json!([{ "op": "update", "id": "a", "set": { "text": "Моё" } }])).contains("rev"));
    assert!(apply(&after, ops(json!([{ "op": "update", "id": "a", "rev": rev, "set": { "text": "Моё" } }])), "claude", true).is_ok());
}

#[test]
fn previous_values_merge_edits_of_different_fields() {
    let board = scheme();
    let moved = done(&board, "human", json!([{ "op": "update", "id": "a", "was": { "x": 0 }, "set": { "x": 50 } }])).objects;
    let recolored = done(&moved, "claude", json!([{ "op": "update", "id": "a", "was": { "color": null }, "set": { "color": "red" } }])).objects;
    assert_eq!((recolored["a"].x, recolored["a"].color.is_some()), (Some(50.0), true));
    let found = conflicts(&recolored, json!([{ "op": "update", "id": "a", "was": { "x": 0 }, "set": { "x": 10 } }]));
    assert!(found[0].reason.contains('x'));
    // Удаление сверяет объект целиком: правка поля, которого автор не видел, его останавливает.
    conflicts(&recolored, json!([{ "op": "delete", "id": "a", "was": moved["a"].content() }]));
    done(&recolored, "human", json!([{ "op": "delete", "id": "a", "was": recolored["a"].content() }]));
}

#[test]
fn a_batch_applies_whole_or_not_at_all() {
    let board = scheme();
    let found = conflicts(
        &board,
        json!([
            { "op": "update", "id": "a", "rev": board["a"].rev(), "set": { "x": 5 } },
            { "op": "update", "id": "b", "rev": "00000000", "set": { "x": 5 } },
            { "op": "delete", "id": "ghost", "rev": "00000000" },
            { "op": "add", "object": { "id": "ab", "type": "sticky" } },
        ]),
    );
    assert_eq!(found.iter().map(|conflict| conflict.op).collect::<Vec<_>>(), [1, 2, 3]);
}

#[test]
fn deleting_an_object_takes_its_connectors_and_returns_them() {
    let board = scheme();
    let after = done(&board, "human", json!([{ "op": "delete", "id": "a", "was": board["a"].content() }, { "op": "delete", "id": "ab", "was": board["ab"].content() }]));
    assert_eq!(after.objects.keys().collect::<Vec<_>>(), ["b"]);
    assert_eq!(after.removed.keys().collect::<Vec<_>>(), ["a", "ab"]);
    // Обратная пачка возвращает всё как было.
    let back: Vec<Value> = after.removed.iter().map(|(id, object)| json!({ "op": "add", "object": object.view(id) })).collect();
    assert_eq!(done(&after.objects, "human", json!(back)).objects, board);
}

#[test]
fn connectors_need_existing_ends() {
    let board = scheme();
    assert!(refusal(&board, json!([{ "op": "add", "object": { "type": "connector", "from": "a", "to": "ghost" } }])).contains("ghost"));
    assert!(refusal(&board, json!([{ "op": "add", "object": { "type": "connector", "from": "a", "to": "ab" } }])).contains("соединитель"));
    assert!(refusal(&board, json!([{ "op": "add", "object": { "type": "connector", "from": "a", "to": "a" } }])).contains('a'));
    done(&board, "claude", json!([{ "op": "add", "object": { "type": "connector", "from": "a", "to": [10, 20.04] } }]));
}

#[test]
fn wrong_fields_are_refused() {
    let none = Objects::new();
    for object in [
        json!({ "type": "sticky", "shape": "rect" }),
        json!({ "type": "sticky", "colour": "red" }),
        json!({ "type": "sticky", "color": "magenta" }),
        json!({ "type": "sticky", "w": 0 }),
        json!({ "type": "sticky", "x": 1e12, "y": 0 }),
        json!({ "type": "shape" }),
        json!({ "type": "image", "src": "../../secret.png" }),
        json!({ "type": "draw", "points": "M0 0" }),
        json!({ "type": "sticky", "id": "../x" }),
    ] {
        refusal(&none, json!([{ "op": "add", "object": object }]));
    }
    let board = scheme();
    refusal(&board, json!([{ "op": "update", "id": "a", "rev": board["a"].rev(), "set": { "type": "sticky" } }]));
}

#[test]
fn objects_without_a_place_stand_in_a_column_right_of_the_rest() {
    let after = done(
        &scheme(),
        "claude",
        json!([
            { "op": "add", "object": { "id": "one", "type": "sticky" } },
            { "op": "add", "object": { "id": "frame", "type": "frame", "x": 0, "y": 200, "w": 900, "h": 300 } },
            { "op": "add", "object": { "id": "two", "type": "sticky" } },
        ]),
    )
    .objects;
    let (one, two) = (after["one"].rect().unwrap(), after["two"].rect().unwrap());
    assert_eq!((one.x, one.y, two.x), (960.0, 0.0, 960.0));
    assert!(two.y >= one.y + one.h);
}
