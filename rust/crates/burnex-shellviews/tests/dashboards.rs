//! Дашборды: модель Rust отвечает тем же JSON и так же пишет файл слоя, что
//! модули нынешнего движка (`dashboardsFile.ts`).

mod common;

use burnex_shellviews::dashboards::{dashboard_fingerprint, dashboards_get, dashboards_post};
use burnex_shellviews::{Reply, Roots};
use common::World;
use serde_json::{Value, json};

fn get(roots: &Roots, _body: &str) -> Reply {
    dashboards_get(roots)
}

fn package(world: &World, layer: &str, name: &str) {
    world.write(&format!("{layer}/.burnex/packages/{name}/package.yml"), &format!("version: 1\nkind: package\nname: {name}\ndescription: пакет {name}\npackage_version: 0.1.0\n"));
}

const BOARD: &str = "title: Обзор\ngrid:\n  columns: 6\ncells:\n  - id: a\n    widget: runs\n    at:\n      column: 0\n      row: 0\n      width: 3\n      height: 2\n    title: Прогоны\n    params:\n      limit: 5\n      live: true\n      project: ${params.project}\n  - id: b\n    widget: usage\n    at:\n      column: 3\n      row: 0\n      width: 3\n      height: 1\n";

fn cell(id: &str, column: i64, row: i64) -> Value {
    json!({ "id": id, "widget": "w", "at": { "column": column, "row": row, "width": 2, "height": 1 } })
}

fn fingerprint(world: &World, rel: &str) -> Option<Value> {
    dashboard_fingerprint(&world.root.join(rel).to_string_lossy()).map(|(mtime, size)| json!({ "mtimeMs": if mtime.fract() == 0.0 { json!(mtime as u64) } else { json!(mtime) }, "size": size as u64 }))
}

#[test]
fn empty_home_has_no_dashboards() {
    let world = World::new();
    let reply = world.agree("dashboards_get", false, None, &get);
    assert_eq!(reply["body"], json!({ "dashboards": [], "failures": [] }));
    world.agree("dashboards_get", true, None, &get);
}

#[test]
fn layers_packages_and_failures() {
    let world = World::new();
    for (layer, name) in [("home", "alpha"), ("project", "beta"), ("project", "gamma")] {
        package(&world, layer, name);
    }
    world
        .write("home/.burnex/dashboards/main.yml", BOARD)
        .write("home/.burnex/dashboards/home-only.yml", "cells: []\n")
        .write("home/.burnex/dashboards/notes.txt", "не дашборд\n")
        .write("home/.burnex/dashboards/nested/inner.yml", "cells: []\n")
        .write("project/.burnex/dashboards/main.yml", "title: Проектный\ncells:\n  - { id: x, widget: w, at: { column: 0, row: 0, width: 12, height: 1 }, params: { flag: false, n: 1.5, s: '' } }\n")
        .write("project/.burnex/dashboards/repeat.yml", "cells:\n  - { id: x, widget: w, at: { column: 0, row: 0, width: 1, height: 1 } }\n  - { id: x, widget: w, at: { column: 1, row: 0, width: 1, height: 1 } }\n")
        .write("project/.burnex/dashboards/wide.yml", "grid: { columns: 4 }\ncells:\n  - { id: x, widget: w, at: { column: 2, row: 0, width: 3, height: 1 } }\n")
        .write("project/.burnex/dashboards/overlap.yml", "cells:\n  - { id: x, widget: w, at: { column: 0, row: 0, width: 2, height: 2 } }\n  - { id: y, widget: w, at: { column: 1, row: 1, width: 2, height: 2 } }\n")
        .write("project/.burnex/dashboards/syntax.yml", "cells: [\n")
        .write("project/.burnex/dashboards/empty.yml", "")
        .write("project/.burnex/dashboards/key.yml", "cells: []\nextra: 1\n")
        .write("project/.burnex/dashboards/at.yml", "cells:\n  - { id: x, widget: w, at: { column: -1, row: 0.5, width: 0, height: 1 } }\n")
        .write("project/.burnex/dashboards/param.yml", "cells:\n  - { id: x, widget: w, at: { column: 0, row: 0, width: 1, height: 1 }, params: { p: [1] } }\n")
        .write("project/.burnex/dashboards/grid.yml", "grid: { columns: 0 }\ncells: []\n")
        .write("project/.burnex/dashboards/nocells.yml", "title: T\n")
        .write("project/.burnex/dashboards/title.yml", "title: ''\ncells: []\n")
        .write("home/.burnex/packages/alpha/dashboards/pkg.yml", "cells: []\n")
        .write("home/.burnex/packages/alpha/dashboards/main.yml", "cells: []\n")
        .write("project/.burnex/packages/beta/dashboards/twin.yml", "cells: []\n")
        .write("project/.burnex/packages/gamma/dashboards/twin.yml", "cells: []\n")
        .write("project/.burnex/packages/gamma/dashboards/own.yml", "title: Из пакета\ncells: []\n");
    let reply = world.agree("dashboards_get", true, None, &get);
    assert!(reply["body"]["failures"].as_array().unwrap().len() >= 10);
    world.agree("dashboards_get", false, None, &get);
}

#[test]
fn post_creates_and_edits_a_plain_file() {
    let world = World::new();
    let post = |world: &World, project: bool, body: &dyn Fn(&World) -> Value| world.agree_with("dashboards_post", project, &|world| Some(body(world).to_string()), &dashboards_post);

    // Новый дашборд в слое home.
    post(&world, false, &|_| json!({ "layer": "home", "id": "new", "document": { "title": "Новый", "cells": [cell("a", 0, 0), { "id": "b", "widget": "w", "at": { "height": 1, "width": 2, "row": 1, "column": 0 }, "params": { "s": "x", "n": 2, "f": true }, "title": "Б" }] } }));
    assert!(world.read("home/.burnex/dashboards/new.yml").is_some());

    // Правка: ячейка подвинута, одна добавлена, одна убрана, заголовок снят, сетка сменена.
    let rel = "home/.burnex/dashboards/new.yml";
    post(&world, false, &|world| {
        json!({ "layer": "home", "id": "new", "baseFingerprint": fingerprint(world, rel), "document": { "grid": { "columns": 8 }, "cells": [{ "id": "b", "widget": "w2", "at": { "column": 4, "row": 1, "width": 2, "height": 1 }, "params": { "n": 3, "extra": "y" } }, cell("c", 0, 0)] } })
    });
    post(&world, false, &|world| json!({ "layer": "home", "id": "new", "baseFingerprint": fingerprint(world, rel), "document": { "title": "Снова", "grid": { "columns": 8 }, "cells": [cell("c", 0, 0), { "id": "b", "widget": "w2", "at": { "column": 4, "row": 1, "width": 2, "height": 1 } }] } }));
    world.agree("dashboards_get", false, None, &get);

    // Файл ручной записи простого вида: ключи остаются на местах.
    world.write("project/.burnex/dashboards/main.yml", BOARD);
    let rel = "project/.burnex/dashboards/main.yml";
    post(&world, true, &|world| {
        json!({ "layer": "project", "id": "main", "baseFingerprint": fingerprint(world, rel), "document": { "title": "Обзор", "grid": { "columns": 6 }, "cells": [
            { "id": "b", "widget": "usage", "at": { "column": 3, "row": 2, "width": 3, "height": 1 } },
            { "id": "a", "widget": "runs", "at": { "column": 0, "row": 0, "width": 3, "height": 2 }, "title": "Прогоны", "params": { "limit": 6, "live": true, "project": "${params.project}" } },
        ] } })
    });
}

#[test]
fn post_refusals() {
    let world = World::new();
    world.write("home/.burnex/dashboards/have.yml", "cells: []\n");
    let bodies = [
        "{".to_string(),
        String::new(),
        json!({ "layer": "home", "id": "", "document": { "cells": [] } }).to_string(),
        json!({ "layer": "home", "id": "x", "document": { "cells": [{ "id": "a" }] } }).to_string(),
        json!({ "layer": "home", "id": "x", "document": { "cells": [] }, "baseFingerprint": { "mtimeMs": 1 } }).to_string(),
        json!({ "layer": "home", "id": "x", "document": { "cells": [], "grid": { "columns": 1.5 } } }).to_string(),
        // Проверки сетки записываемого документа.
        json!({ "layer": "home", "id": "x", "document": { "cells": [cell("a", 0, 0), cell("a", 4, 0)] } }).to_string(),
        json!({ "layer": "home", "id": "x", "document": { "grid": { "columns": 3 }, "cells": [cell("a", 2, 0)] } }).to_string(),
        json!({ "layer": "home", "id": "x", "document": { "cells": [cell("a", 0, 0), cell("b", 1, 0)] } }).to_string(),
        // Идентификатор и слой.
        json!({ "layer": "home", "id": "../up", "document": { "cells": [] } }).to_string(),
        json!({ "layer": "project", "id": "x", "document": { "cells": [] } }).to_string(),
        // Отпечаток: файл есть, а правка началась «с пустого»; файла нет, а отпечаток назван.
        json!({ "layer": "home", "id": "have", "document": { "cells": [] } }).to_string(),
        json!({ "layer": "home", "id": "absent", "document": { "cells": [] }, "baseFingerprint": { "mtimeMs": 1, "size": 2 } }).to_string(),
        json!({ "layer": "home", "id": "have", "document": { "cells": [] }, "baseFingerprint": { "mtimeMs": 1, "size": 2 } }).to_string(),
        json!({ "layer": "home", "id": "gone", "package": "nope", "document": { "cells": [] } }).to_string(),
    ];
    for body in &bodies {
        world.agree("dashboards_post", false, Some(body), &dashboards_post);
    }
    // Файл не по форме не переписывается.
    world.write("home/.burnex/dashboards/bad.yml", "cells: 1\n");
    world.agree_with("dashboards_post", false, &|world| Some(json!({ "layer": "home", "id": "bad", "baseFingerprint": fingerprint(world, "home/.burnex/dashboards/bad.yml"), "document": { "cells": [] } }).to_string()), &dashboards_post);
}

#[test]
fn package_dashboard_is_saved_as_a_project_copy() {
    let world = World::new();
    package(&world, "project", "beta");
    world.write("project/.burnex/packages/beta/dashboards/own.yml", "title: Из пакета\ncells: []\n");
    let source = "project/.burnex/packages/beta/dashboards/own.yml";
    let body = |world: &World| Some(json!({ "layer": "project", "id": "own", "package": "beta", "baseFingerprint": fingerprint(world, source), "document": { "title": "Копия", "cells": [cell("a", 0, 0)] } }).to_string());
    world.agree_with("dashboards_post", true, &body, &dashboards_post);
    assert!(world.read("project/.burnex/dashboards/own.yml").is_some());
    // Копия уже лежит в свободном слое: в витрине теперь она, запись от пакетного отказывает.
    world.agree_with("dashboards_post", true, &body, &dashboards_post);
    world.agree("dashboards_get", true, None, &get);
}

#[test]
fn fingerprint_matches_node_stat() {
    let world = World::new();
    world.write("home/.burnex/dashboards/have.yml", "cells: []\n");
    let path = world.root.join("home/.burnex/dashboards/have.yml");
    let expected = world.reference("fingerprint", false, json!({ "path": path }));
    assert_eq!(fingerprint(&world, "home/.burnex/dashboards/have.yml").unwrap(), expected["body"]);
}

/// Файл с комментариями или потоковой записью правится на месте: запись пользователя остаётся.
#[test]
fn files_with_own_formatting_are_edited_in_place() {
    let world = World::new();
    let save = |text: &str, cells: Value| {
        world.write("home/.burnex/dashboards/own.yml", text);
        let body = json!({ "layer": "home", "id": "own", "baseFingerprint": fingerprint(&world, "home/.burnex/dashboards/own.yml"), "document": { "cells": cells } }).to_string();
        dashboards_post(&world.roots(false), &body).unwrap();
        world.read("home/.burnex/dashboards/own.yml").unwrap()
    };
    let own = "# моя сетка\ncells:\n  # главное\n  - id: a\n    widget: w\n    at: { column: 0, row: 0, width: 1, height: 1 }\n";
    let moved = json!({ "id": "a", "widget": "w", "at": { "column": 2, "row": 0, "width": 1, "height": 1 } });
    assert_eq!(save(own, json!([moved])), format!("{}grid:\n  columns: 12\n", own.replace("column: 0", "column: 2")));
    let both = save(own, json!([moved, cell("b", 4, 4)]));
    assert!(both.starts_with(&own.replace("column: 0", "column: 2")) && both.contains("\n  - id: b\n"), "{both}");
    assert!(save("cells: []\n", json!([cell("b", 4, 4)])).starts_with("cells:\n  - id: b\n"));
}
