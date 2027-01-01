//! Доски на диске: вид файла, атомарность, одновременные правки, изображения.

use std::fs;

use burnex_canvas::{Op, Refusal, Store};
use serde_json::{Value, json};
use tempfile::TempDir;

const PNG: &[u8] = b"\x89PNG\r\n\x1a\nbody";

fn ops(value: Value) -> Vec<Op> {
    serde_json::from_value(value).unwrap()
}

fn store() -> (TempDir, Store) {
    let dir = TempDir::new().unwrap();
    let store = Store::new(dir.path());
    (dir, store)
}

#[test]
fn the_file_is_readable_and_survives_a_round_trip() {
    let (dir, store) = store();
    let board = store.create("Схема оплаты", None).unwrap();
    assert_eq!(board.id, "shema-oplaty");
    store.apply(&board.id, ops(json!([{ "op": "add", "object": { "id": "note", "type": "sticky", "x": 10, "y": 20.55, "text": "первая\nвторая: «да»" } }])), "claude", false).unwrap();
    let file = dir.path().join("canvas/shema-oplaty/board.yml");
    assert_eq!(
        fs::read_to_string(&file).unwrap(),
        "version: 1\nkind: canvas\ntitle: Схема оплаты\nobjects:\n  note:\n    type: sticky\n    x: 10\n    y: 20.6\n    w: 180\n    h: 180\n    text: |-\n      первая\n      вторая: «да»\n    z: 1\n    by: claude\n"
    );
    let read = store.read(&board.id).unwrap();
    assert_eq!(read.objects["note"].text(), "первая\nвторая: «да»");
    // Пустая пачка файла не трогает.
    let (same, _) = store.apply(&board.id, vec![], "claude", false).unwrap();
    assert_eq!(same.version, read.version);
}

#[test]
fn boards_are_listed_renamed_and_deleted() {
    let (dir, store) = store();
    assert!(store.list().is_empty());
    for _ in 0..2 {
        store.create("План", None).unwrap();
    }
    assert!(store.create("План", Some("plan")).is_err());
    assert!(store.create("План", Some("../plan")).is_err());
    assert!(store.create("  ", None).is_err());
    store.rename("plan", "Новый план").unwrap();
    fs::write(dir.path().join("canvas/plan-2/board.yml"), "version: 9").unwrap();
    let list = store.list();
    assert_eq!(list[0]["title"], "Новый план");
    assert!(list[1]["error"].is_string(), "{list:?}");
    store.delete("plan").unwrap();
    assert!(matches!(store.read("plan"), Err(Refusal::NotFound(_))));
    for name in ["..", ".", "", "plan/../plan-2"] {
        assert!(store.read(name).is_err() && store.delete(name).is_err());
    }
    assert!(dir.path().join("canvas/plan-2").exists());
}

#[test]
fn simultaneous_batches_all_land_and_a_race_for_one_field_has_one_winner() {
    let (_dir, store) = store();
    store.create("Общая", Some("common")).unwrap();
    store.apply("common", ops(json!([{ "op": "add", "object": { "id": "race", "type": "sticky", "text": "" } }])), "human", false).unwrap();
    let rev = store.read("common").unwrap().objects["race"].rev();
    let winners: usize = std::thread::scope(|scope| {
        let threads: Vec<_> = (0..8)
            .map(|writer| {
                let (store, rev) = (&store, &rev);
                scope.spawn(move || {
                    for index in 0..10 {
                        store.apply("common", ops(json!([{ "op": "add", "object": { "id": format!("w{writer}-{index}"), "type": "sticky" } }])), "claude", false).unwrap();
                    }
                    match store.apply("common", ops(json!([{ "op": "update", "id": "race", "rev": rev, "set": { "text": format!("{writer}") } }])), "claude", false) {
                        Ok(_) => 1,
                        Err(Refusal::Conflict(_)) => 0,
                        Err(error) => panic!("{error}"),
                    }
                })
            })
            .collect();
        threads.into_iter().map(|thread| thread.join().unwrap()).sum()
    });
    assert_eq!(winners, 1);
    assert_eq!(store.read("common").unwrap().objects.len(), 81);
}

#[test]
fn images_are_checked_and_links_are_not_followed() {
    let (dir, store) = store();
    store.create("Снимки", Some("shots")).unwrap();
    let name = store.add_image("shots", PNG).unwrap();
    assert_eq!(store.add_image("shots", PNG).unwrap(), name);
    assert_eq!(store.image("shots", &name).unwrap().1, "image/png");
    assert!(store.add_image("shots", b"<svg onload=alert(1)>").is_err());
    assert!(store.image("shots", "board.yml").is_none());

    let secret = dir.path().join("secret.png");
    fs::write(&secret, PNG).unwrap();
    std::os::unix::fs::symlink(&secret, dir.path().join("canvas/shots/0123456789abcdef.png")).unwrap();
    assert!(store.image("shots", "0123456789abcdef.png").is_none());
    assert!(store.apply("shots", ops(json!([{ "op": "add", "object": { "type": "image", "src": "0123456789abcdef.png" } }])), "claude", false).is_err());
    store.apply("shots", ops(json!([{ "op": "add", "object": { "type": "image", "src": name } }])), "claude", false).unwrap();
}
