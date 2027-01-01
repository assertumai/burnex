//! Маршруты и меню: модель Rust отвечает тем же JSON и так же меняет файлы
//! слоёв, что модули нынешнего движка (`routesFile.ts`).

mod common;

use burnex_shellviews::routes::{nav_post, nav_reset_post, routes_get, routes_post};
use burnex_shellviews::{Reply, Roots};
use common::World;
use serde_json::json;

fn get(roots: &Roots, _body: &str) -> Reply {
    routes_get(roots)
}

pub fn package(world: &World, layer: &str, name: &str) {
    world.write(&format!("{layer}/.burnex/packages/{name}/package.yml"), &format!("version: 1\nkind: package\nname: {name}\ndescription: пакет {name}\npackage_version: 0.1.0\n"));
}

const HOME_LAYER: &str = r#"routes:
  - id: screen-runs
    nav: { title: Прогоны, order: 5, group: null }
  - id: screen-usage
    enabled: false
  - id: release
    path: /release/:version?
    target: { dashboard: release }
    params: { version: "${params.version}", kind: fixed }
    values: { version: [a, b] }
    nav: { title: Release, group: mine, active_for: [screen-run], icon: "text:R", hidden: true }
nav_groups:
  - id: mine
    title: Моё
    order: 15
  - id: work
    order: 1
"#;

const PROJECT_LAYER: &str = r#"routes:
  - id: release
    nav: { hidden: false, order: 2.5 }
  - id: screen-pipelines
    path: /p
  - id: tools
    path: /tools
    target: { package_screen: tools/page }
  - id: off
    path: /off
    target: { widget: w }
    nav: { title: Off }
    enabled: false
nav_groups:
  - id: mine
    title: Проектное
  - id: extra
"#;

#[test]
fn empty_home_gives_builtin_table() {
    let world = World::new();
    let reply = world.agree("routes_get", false, None, &get);
    assert!(reply["body"]["routes"].as_array().unwrap().len() > 10);
    world.agree("routes_get", true, None, &get);
}

#[test]
fn layers_merge_by_leaves() {
    let world = World::new();
    world.write("home/.burnex/routes.yml", HOME_LAYER).write("project/.burnex/routes.yml", PROJECT_LAYER);
    let reply = world.agree("routes_get", true, None, &get);
    assert_eq!(reply["body"]["disabled"].as_array().unwrap().len(), 2);
    world.agree("routes_get", false, None, &get);
}

#[test]
fn package_layers_and_their_failures() {
    let world = World::new();
    for (layer, name) in [("home", "alpha"), ("project", "beta"), ("project", "gamma"), ("project", "delta"), ("home", "beta")] {
        package(&world, layer, name);
    }
    world
        .write("home/.burnex/packages/alpha/routes.yml", "routes:\n  - id: alpha-page\n    path: /alpha\n    target: { widget: alpha }\n    nav: { title: Alpha }\nnav_groups:\n  - id: pkg\n    title: Пакеты\n")
        .write("home/.burnex/packages/beta/routes.yml", "routes:\n  - id: shadowed\n    path: /shadowed\n    target: { widget: s }\n")
        .write("project/.burnex/packages/beta/routes.yml", "routes:\n  - id: twin\n    path: /twin-b\n    target: { widget: b }\n  - id: beta-own\n    path: /beta\n    target: { widget: b }\n")
        .write("project/.burnex/packages/gamma/routes.yml", "routes:\n  - id: twin\n    path: /twin-g\n    target: { widget: g }\n")
        .write("project/.burnex/packages/delta/routes.yml", "routes:\n  - id: broken\n    pth: /x\n");
    let reply = world.agree("routes_get", true, None, &get);
    assert_eq!(reply["body"]["packageFailures"].as_array().unwrap().len(), 2);
}

#[test]
fn build_refusals_name_the_reason() {
    let cases = [
        "routes: [\n",
        "",
        "routes: 5\n",
        "rotes: []\n",
        "routes:\n  - id: a\n    path: x\n    target: { screen: s }\n",
        "routes:\n  - id: a\n    path: /x\n    target: { screen: s, widget: w }\n",
        "routes:\n  - id: a\n    path: /x\n    target: { page: s }\n",
        "routes:\n  - id: a\n    path: /x\n    target: s\n",
        "routes:\n  - path: /x\n",
        "routes:\n  - id: ''\n",
        "routes:\n  - id: a\n    path: /x\n    target: { screen: s }\n    params: { 'bad-key': v }\n",
        "routes:\n  - id: a\n    path: /x\n    target: { screen: s }\n    values: { v: [] }\n",
        "routes:\n  - id: a\n    path: /x\n    target: { screen: s }\n    nav: { icon: 'https://x/y.png' }\n",
        "routes:\n  - id: a\n    path: /x\n    target: { screen: s }\n    nav: { order: first, extra: 1 }\n",
        "routes:\n  - id: a\n    path: /x\n    target: { screen: s }\n    nav: { group: 5 }\n",
        "routes:\n  - id: a\n    enabled: yes please\n",
        "routes: []\nnav_groups:\n  - title: T\n",
        "routes:\n  - id: a\n    nav: { title: Only nav }\n",
        "routes:\n  - id: a\n    path: /api/x\n    target: { screen: s }\n",
        "routes:\n  - id: a\n    path: /widgets/x\n    target: { screen: s }\n",
        "routes:\n  - id: a\n    path: /x/:one\n    target: { screen: s }\n    params: { p: \"${params.one}-${params.two}\" }\n",
        "routes:\n  - id: a\n    path: /x\n    target: { screen: s }\n    params: { p: \"${params.two}\" }\n",
        "routes:\n  - id: a\n    path: /runs/:a/:b\n    target: { screen: s }\n",
        "routes:\n  - id: a\n    path: /q/:x?\n    target: { screen: s }\n  - id: b\n    path: /q/:y?\n    target: { screen: s }\n",
        "routes:\n  - id: a\n    path: /x\n    target: { screen: s }\n    nav: { icon: 'data:image/png;base64,AAAA' }\n",
    ];
    for text in cases {
        let world = World::new();
        world.write("home/.burnex/routes.yml", text);
        world.agree("routes_get", false, None, &get);
        let world = World::new();
        world.write("project/.burnex/routes.yml", text);
        world.agree("routes_get", true, None, &get);
    }
}

#[test]
fn post_writes_a_row_into_the_layer() {
    let world = World::new();
    let row = json!({ "layer": "home", "route": { "nav": { "order": 3, "title": "Мой" }, "target": { "widget": "w" }, "path": "/mine/:id", "id": "mine", "params": { "id": "${params.id}" }, "values": { "id": ["a", "b"] }, "enabled": true } });
    world.agree("routes_post", false, Some(&row.to_string()), &routes_post);

    // Файл слоя уже есть: строка добавляется, прежняя заменяется, листья меню остаются.
    world.write("home/.burnex/routes.yml", "routes:\n  - id: mine\n    path: /mine\n    target:\n      widget: w\n    nav:\n      title: Старый\n      icon: text:M\n      hidden: true\n      active_for:\n        - screen-run\n  - id: other\n    nav:\n      order: 1\n");
    world.agree("routes_post", false, Some(&row.to_string()), &routes_post);
    world.agree("routes_post", false, Some(&json!({ "layer": "home", "route": { "id": "mine", "path": "/m2", "enabled": false } }).to_string()), &routes_post);
    world.agree("routes_post", false, Some(&json!({ "layer": "home", "route": { "id": "third", "path": "/third", "target": { "screen": "screen-home" }, "nav": { "group": null, "icon": "data:image/png;base64,AAAA" } } }).to_string()), &routes_post);
    world.agree("routes_post", false, Some(&json!({ "layer": "home", "route": { "id": "other", "nav": { "hidden": false } } }).to_string()), &routes_post);

    // Слой проекта.
    world.agree("routes_post", true, Some(&json!({ "layer": "project", "route": { "id": "p", "path": "/p", "target": { "dashboard": "d" } } }).to_string()), &routes_post);
    world.agree("routes_get", true, None, &get);
}

#[test]
fn post_refusals() {
    let world = World::new();
    let big = format!("{{\"layer\":\"home\",\"route\":{{\"id\":\"{}\"}}}}", "x".repeat(70_000));
    let bodies = [
        "{".to_string(),
        String::new(),
        "[]".to_string(),
        json!({ "layer": "builtin", "route": { "id": "a" } }).to_string(),
        json!({ "layer": "home", "route": { "id": "a", "path": "x" } }).to_string(),
        json!({ "layer": "home", "route": { "id": "a" }, "extra": 1 }).to_string(),
        json!({ "layer": "home", "route": { "id": "a", "nav": { "icon": "javascript:alert(1)" } } }).to_string(),
        json!({ "layer": "home", "route": { "id": "a", "params": { "a-b": "x" } } }).to_string(),
        json!({ "layer": "project", "route": { "id": "a" } }).to_string(),
        big,
    ];
    for body in &bodies {
        world.agree("routes_post", false, Some(body), &routes_post);
    }
    // Файл слоя не по форме не переписывается.
    world.write("home/.burnex/routes.yml", "routes:\n  - id: a\n    pth: /x\n");
    world.agree("routes_post", false, Some(&json!({ "layer": "home", "route": { "id": "a" } }).to_string()), &routes_post);
    world.write("home/.burnex/routes.yml", "rows: 1\n");
    world.agree("nav_post", false, Some(&json!({ "layer": "home", "patch": {} }).to_string()), &nav_post);
    world.agree("nav_reset_post", false, Some(&json!({ "layer": "home" }).to_string()), &nav_reset_post);
}

#[test]
fn nav_patch_edits_only_named_leaves() {
    let world = World::new();
    let patch = |value: serde_json::Value| json!({ "layer": "home", "patch": value }).to_string();
    world.agree(
        "nav_post",
        false,
        Some(&patch(json!({
            "routes": [
                { "id": "screen-runs", "title": "Прогоны", "order": 7, "group": null, "icon": "text:П", "hidden": true },
                { "id": "screen-home", "group": "mine" },
            ],
            "groups": [{ "id": "mine", "title": "Моё", "order": 3 }, { "id": "bare" }],
        }))),
        &nav_post,
    );
    assert!(world.read("home/.burnex/routes.yml").is_some());
    world.agree("routes_get", false, None, &get);
    world.agree(
        "nav_post",
        false,
        Some(&patch(json!({
            "routes": [{ "id": "screen-runs", "title": null, "order": null, "icon": null, "hidden": false }, { "id": "screen-home", "group": null, "order": 1.5 }],
            "groups": [{ "id": "mine", "title": null }, { "id": "new", "order": 9 }],
            "removeGroups": ["bare", "absent"],
        }))),
        &nav_post,
    );
    // Снятие листа, которого в слое нет: строка без `nav` — отказ библиотеки `yaml`, код 500.
    world.agree("nav_post", false, Some(&patch(json!({ "routes": [{ "id": "screen-pipelines", "title": null }] }))), &nav_post);
    world.agree("nav_post", false, Some(&patch(json!({ "groups": [{ "id": "ghost", "title": null }] }))), &nav_post);
    // Всё снято — строки из одного `id` и пустые секции уходят из файла.
    world.agree("nav_post", false, Some(&patch(json!({ "routes": [{ "id": "screen-runs", "hidden": null }, { "id": "screen-home", "order": null }], "removeGroups": ["mine", "new"] }))), &nav_post);
    world.agree("nav_post", false, Some(&patch(json!({}))), &nav_post);

    for body in ["{}", "{\"layer\":\"home\"}", &patch(json!({ "routes": [{ "id": "a", "active_for": [] }] })), &patch(json!({ "routes": [{ "id": "a", "icon": "http://x" }] })), &patch(json!({ "routes": [{ "id": "" }] }))] {
        world.agree("nav_post", false, Some(body), &nav_post);
    }
    world.agree("nav_post", false, Some(&json!({ "layer": "project", "patch": {} }).to_string()), &nav_post);
    world.agree("nav_post", true, Some(&json!({ "layer": "project", "patch": { "routes": [{ "id": "screen-runs", "title": "Проект" }] } }).to_string()), &nav_post);
}

#[test]
fn nav_patch_rolls_back_when_the_table_breaks() {
    let world = World::new();
    // Правка заводит строку нового `id` без пути и цели: таблица не собирается, файл возвращается.
    let body = json!({ "layer": "home", "patch": { "routes": [{ "id": "nowhere", "title": "Нет пути" }] } }).to_string();
    world.agree("nav_post", false, Some(&body), &nav_post);
    assert!(world.read("home/.burnex/routes.yml").is_none());
    world.write("home/.burnex/routes.yml", "routes:\n  - id: screen-runs\n    nav:\n      title: Было\n");
    world.agree("nav_post", false, Some(&body), &nav_post);
    assert_eq!(world.read("home/.burnex/routes.yml").unwrap(), "routes:\n  - id: screen-runs\n    nav:\n      title: Было\n");
}

#[test]
fn reset_removes_menu_settings_of_the_layer() {
    let world = World::new();
    world.agree("nav_reset_post", false, Some("{\"layer\":\"home\"}"), &nav_reset_post);
    world.write(
        "home/.burnex/routes.yml",
        "routes:\n  - id: screen-runs\n    nav:\n      title: Прогоны\n      order: 4\n      active_for:\n        - screen-run\n  - id: screen-home\n    nav:\n      hidden: true\n  - id: mine\n    path: /mine\n    target:\n      widget: w\n    nav:\n      title: Моё\n      group: g\n      icon: text:M\nnav_groups:\n  - id: g\n    title: Группа\n",
    );
    world.agree("nav_reset_post", false, Some("{\"layer\":\"home\"}"), &nav_reset_post);
    world.agree("nav_reset_post", false, Some("{\"layer\":\"project\"}"), &nav_reset_post);
    world.agree("nav_reset_post", true, Some("{\"layer\":\"project\"}"), &nav_reset_post);
    world.agree("nav_reset_post", false, Some("{\"layer\":\"home\",\"x\":1}"), &nav_reset_post);
}

/// Файл слоя с комментариями и своей записью правится на месте и читается после правки так же, как у Node.
#[test]
fn files_with_own_formatting_are_edited_in_place() {
    let world = World::new();
    let long = format!("routes:\n  - id: screen-runs\n    nav:\n      title: {}\n", "очень длинное название пункта меню ".repeat(4).trim());
    for (text, kept) in [
        ("# мои маршруты\nroutes:\n  - id: screen-runs # прогоны\n    nav:\n      title: Мои\n", "# мои маршруты\nroutes:\n  - id: screen-runs # прогоны\n    nav:\n      title: Мои\n"),
        ("routes:\n  - id: screen-runs\n    nav: { title: Мои }\n", "routes:\n  - id: screen-runs\n    nav: { title: Мои }\n"),
        ("routes: []\n", "routes:\n"),
        ("routes:\n  - id: \"screen-runs\"\n    nav:\n      title: Мои\n", "routes:\n  - id: \"screen-runs\"\n    nav:\n      title: Мои\n"),
        (long.as_str(), long.as_str()),
    ] {
        world.write("home/.burnex/routes.yml", text);
        let roots = world.roots(false);
        routes_post(&roots, &json!({ "layer": "home", "route": { "id": "x", "path": "/x", "target": { "widget": "w" } } }).to_string()).unwrap();
        nav_post(&roots, &json!({ "layer": "home", "patch": { "routes": [{ "id": "screen-home", "title": "Дом" }] } }).to_string()).unwrap();
        let written = world.read("home/.burnex/routes.yml").unwrap();
        assert!(written.starts_with(kept) && written.contains("- id: x\n") && written.contains("title: Дом\n"), "{written}");
        nav_reset_post(&roots, "{\"layer\":\"home\"}").unwrap();
        let reset = world.read("home/.burnex/routes.yml").unwrap();
        assert!(!reset.contains("title") && reset.contains("- id: x\n"), "{reset}");
        assert_eq!(reset.contains("# мои маршруты"), text.contains("# мои маршруты"));
    }
    // Негодный файл не переписывается.
    world.write("home/.burnex/routes.yml", "routes: [\n");
    let reply = nav_reset_post(&world.roots(false), "{\"layer\":\"home\"}").unwrap_err();
    assert!(reply.0 == 400 && reply.1.contains("is not valid YAML, write cancelled"), "{reply:?}");
    assert_eq!(world.read("home/.burnex/routes.yml").unwrap(), "routes: [\n");
}

/// Строки, которым печать YAML выбирает кавычки: текст файла после записи
/// совпадает с текстом `Document` библиотеки `yaml`.
#[test]
fn odd_strings_are_written_like_node() {
    let world = World::new();
    let odd = ["yes", "No", "123", "1e3", "0x1f", "0o7", "1.50", "null", "~", "true", "a: b", "a #b", " lead", "trail ", "'q'", "\"dq\"", "@x", "`x", "x\ty", "-", "- x", "?", "? x", ":", "x:", "[a]", "{a}", "a,b", "&a", "*a", "!a", "|", ">", "%x", "эмодзи 😀", "tab\there", "back\\slash", "=", ".5", "+1", "-.inf", ".nan", "2026-01-02", "12:30", "a\u{a0}b", "#x", "", "x # y"];
    for (index, chunk) in odd.chunks(6).enumerate() {
        let routes: Vec<serde_json::Value> = chunk.iter().enumerate().filter(|(_, title)| !title.is_empty()).map(|(at, title)| json!({ "id": format!("r{index}x{at}"), "title": title, "group": title, "icon": format!("text:{title}") })).collect();
        let groups: Vec<serde_json::Value> = chunk.iter().filter(|title| !title.is_empty()).map(|title| json!({ "id": title, "title": title, "order": 1.25 })).collect();
        // Строки заведены без пути: таблица не соберётся, файл вернётся — сравнивается ответ.
        world.agree("nav_post", false, Some(&json!({ "layer": "home", "patch": { "routes": routes, "groups": groups } }).to_string()), &nav_post);
        for (at, title) in chunk.iter().enumerate() {
            let row = json!({ "layer": "home", "route": { "id": format!("r{index}x{at}"), "path": format!("/r{index}/{at}/:p?"), "target": { "widget": title.trim().replace(['/', ' '], "") + "w" }, "params": { "p": title, "q": "${params.p}" }, "values": { "p": ["a", if title.is_empty() { "b" } else { title }] }, "nav": { "order": -0.5 } } });
            world.agree("routes_post", false, Some(&row.to_string()), &routes_post);
        }
        let routes: Vec<serde_json::Value> = chunk.iter().enumerate().filter(|(_, title)| !title.is_empty()).map(|(at, title)| json!({ "id": format!("r{index}x{at}"), "title": title, "group": title, "icon": format!("text:{title}") })).collect();
        let groups: Vec<serde_json::Value> = chunk.iter().filter(|title| !title.is_empty()).map(|title| json!({ "id": title, "title": title, "order": 1.25 })).collect();
        world.agree("nav_post", false, Some(&json!({ "layer": "home", "patch": { "routes": routes, "groups": groups } }).to_string()), &nav_post);
    }
    let reply = world.agree("routes_get", false, None, &get);
    let own: Vec<&serde_json::Value> = reply["body"]["routes"].as_array().unwrap().iter().filter(|route| route["sources"]["navTitle"]["layer"] == json!("home")).collect();
    assert_eq!(own.len(), odd.len() - 1, "{}", world.read("home/.burnex/routes.yml").unwrap_or_default());
}
