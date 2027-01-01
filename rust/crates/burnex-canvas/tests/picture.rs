//! Раскладка и выгрузка. Геометрию соединителей и палитру сверяет с экраном
//! `rust/vectors/canvas.json`.

use burnex_canvas::{COLORS, Direction, Kind, Line, Objects, Op, Rect, Shape, Theme, apply, arrow_head, arrow_tips, label_point, layout, png, route, select, svg, tone};
use serde_json::{Value, json};

fn board(value: Value) -> Objects {
    let ops: Vec<Op> = value.as_array().unwrap().iter().map(|object| serde_json::from_value(json!({ "op": "add", "object": object })).unwrap()).collect();
    apply(&Objects::new(), ops, "claude", false).unwrap().objects
}

fn close(left: [f64; 2], right: &Value) -> bool {
    (0..2).all(|axis| (left[axis] - right[axis].as_f64().unwrap()).abs() < 1e-6)
}

#[test]
fn geometry_and_palette_match_the_shared_vectors() {
    let vectors: Value = serde_json::from_str(include_str!("../../../vectors/canvas.json")).unwrap();
    for case in vectors["routes"].as_array().unwrap() {
        let end = |end: &Value| {
            let side = |name: &str| end[name].as_f64().unwrap();
            (Rect { x: side("x"), y: side("y"), w: side("w"), h: side("h") }, serde_json::from_value::<Option<Shape>>(end["shape"].clone()).unwrap())
        };
        let line: Line = serde_json::from_value(case["line"].clone()).unwrap();
        let found = route(end(&case["from"]), end(&case["to"]), line);
        let points = case["points"].as_array().unwrap();
        assert!(found.points.len() == points.len() && found.points.iter().zip(points).all(|(left, right)| close(*left, right)), "{}: {found:?}", case["name"]);
        assert_eq!(found.curve, case["curve"], "{}", case["name"]);
        assert!(close(label_point(&found), &case["label"]), "{}", case["name"]);
        let head = arrow_head(arrow_tips(&found, burnex_canvas::Arrow::End)[0]);
        assert!(head.iter().zip(case["head"].as_array().unwrap()).all(|(left, right)| close(*left, right)), "{}: {head:?}", case["name"]);
    }
    let palette: serde_json::Map<String, Value> = COLORS
        .iter()
        .map(|color| {
            let (light, dark) = (tone(*color, Theme::Light), tone(*color, Theme::Dark));
            (serde_json::to_value(color).unwrap().as_str().unwrap().to_string(), json!([light.fill, light.line, dark.fill, dark.line]))
        })
        .collect();
    assert_eq!(Value::Object(palette), vectors["palette"]);
}

#[test]
fn layout_follows_arrows_without_overlaps_and_keeps_frames_around_their_objects() {
    let mut objects = vec![json!({ "id": "zone", "type": "frame", "x": 0, "y": 0, "w": 500, "h": 300 })];
    objects.extend(["in1", "in2"].iter().enumerate().map(|(index, id)| json!({ "id": id, "type": "shape", "shape": "rect", "x": 40, "y": 60 + index * 100 })));
    objects.extend(["api", "db", "queue", "loop"].iter().map(|id| json!({ "id": id, "type": "shape", "shape": "rect", "x": 700, "y": 700 })));
    objects.extend([("in1", "api"), ("in2", "api"), ("api", "db"), ("api", "queue"), ("queue", "loop"), ("loop", "api")].iter().map(|(from, to)| json!({ "type": "connector", "from": from, "to": to })));
    objects.push(json!({ "id": "aside", "type": "sticky", "x": -900, "y": 0 }));
    let mut all = board(json!(objects));
    for direction in [Direction::Right, Direction::Down] {
        for (id, rect) in layout(&all, None, direction) {
            let object = all.get_mut(&id).unwrap();
            (object.x, object.y, object.w, object.h) = (Some(rect.x), Some(rect.y), Some(rect.w), Some(rect.h));
        }
        let shapes: Vec<(&String, Rect)> = all.iter().filter(|(_, object)| object.kind == Kind::Shape).map(|(id, object)| (id, object.rect().unwrap())).collect();
        for (index, (left_id, left)) in shapes.iter().enumerate() {
            for (right_id, right) in &shapes[index + 1..] {
                assert!(!left.meets(*right), "{left_id} и {right_id} накладываются");
            }
        }
        let rect = |id: &str| all[id].rect().unwrap();
        assert!(rect("zone").holds(rect("in1").center()) && rect("zone").holds(rect("in2").center()) && !rect("zone").meets(rect("api")));
        let along = |id: &str| if direction == Direction::Right { rect(id).x } else { rect(id).y };
        assert!(along("in1") < along("api") && along("api") < along("db"));
        assert_eq!(rect("aside").x, -900.0);
        // Внутри рамки стрелок нет: там может быть макет, его вид сохраняется.
        assert_eq!((rect("in2").x - rect("in1").x, rect("in2").y - rect("in1").y), (0.0, 100.0));
    }
}

#[test]
fn export_escapes_text_and_draws_a_picture() {
    let all = board(json!([
        { "id": "a", "type": "sticky", "x": 0, "y": 0, "text": "<script>alert('&')</script>" },
        { "id": "b", "type": "doc", "x": 300, "y": 0, "text": "# Заголовок\n\n- пункт <b>" },
        { "id": "ab", "type": "connector", "from": "a", "to": "b", "text": "\"<\"" },
    ]));
    let picture = svg(&all, &all, Theme::Dark, &|_| None);
    assert!(!picture.contains("<script") && !picture.contains("<b>"));
    let bytes = png(&picture, 1.0).unwrap();
    assert!(bytes.starts_with(b"\x89PNG"));
    // Пустая доска тоже даёт картинку, а отбор по области оставляет только попавшее в неё.
    png(&svg(&Objects::new(), &Objects::new(), Theme::Light, &|_| None), 1.0).unwrap();
    let left = select(&all, None, Some(Rect { x: -10.0, y: -10.0, w: 50.0, h: 50.0 }));
    assert!(left.contains_key("a") && !left.contains_key("b"));
}
