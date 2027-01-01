//! Модули страницы без Node: виджеты, экраны пакетов, общие модули, плагины и отказы неизвестных адресов.
//! Каждый ответ сверяется с живым сервером на Node.

mod twin;

use std::fs;
use std::path::Path;

use serde_json::json;
use twin::{Answer, Events, Home, Server, agree, repo};

const CLOCK: &str = "import { useState } from 'react';\nimport { Card } from '@burnex/ui';\nexport default function Clock() {\n  const [at] = useState<number>(0);\n  return <Card title=\"Часы\">{at}</Card>;\n}\n";

fn manifest(name: &str) -> String {
    format!("version: 1\nkind: package\nname: {name}\ndescription: пакет {name}\npackage_version: 0.1.0\n")
}

/// Дом со всеми видами виджетов и плагинов страницы.
fn stocked() -> Home {
    let home = Home::new();
    home.write("project/.burnex/widgets/clock.tsx", CLOCK)
        .write("project/.burnex/widgets/часы 2.tsx", CLOCK)
        .write("project/.burnex/widgets/broken.tsx", "export default function Broken() {\n  return <b>;\n}\n")
        .write("project/.burnex/widgets/old.tsx", "import { Gone } from '@burnex/ui';\nimport x from 'lodash';\nexport default () => <Gone x={x} />;\n")
        .write("project/secret.tsx", "export const secret = 1;\n")
        .write("project/.burnex/packages/left/package.yml", &manifest("left"))
        .write("project/.burnex/packages/left/widgets/twin.tsx", CLOCK)
        .write("project/.burnex/packages/left/widgets/own.tsx", CLOCK)
        .write("project/.burnex/packages/left/screens/page.tsx", CLOCK)
        .write("project/.burnex/packages/right/package.yml", &manifest("right"))
        .write("project/.burnex/packages/right/widgets/twin.tsx", CLOCK)
        .write(".burnex/packages/alien/package.yml", &manifest("alien"))
        .write(".burnex/packages/alien/.burnex-install.json", &json!({ "native": [], "digest": "x" }).to_string())
        .write(".burnex/packages/alien/widgets/guest.tsx", CLOCK)
        .write(".burnex/packages/alien/widgets/guest-broken.tsx", "const a = ;\n")
        .write(".burnex/packages/alien/screens/hall.tsx", CLOCK)
        .write(".burnex/plugins/badge/plugin.json", r#"{ "version": "1", "browser": "src/main.tsx" }"#)
        .write(".burnex/plugins/badge/src/main.tsx", "import { createElement } from 'react';\nimport { label } from './label';\nimport './badge.css';\nexport const apply = () => createElement('b', null, label);\n")
        .write(".burnex/plugins/badge/src/label.ts", "export const label: string = 'метка';\n")
        .write(".burnex/plugins/badge/src/badge.css", ".badge { color: red; }\n")
        .write(".burnex/plugins/bad/plugin.json", r#"{ "browser": "main.ts" }"#)
        .write(".burnex/plugins/bad/main.ts", "export const a = ;\n")
        .write(".burnex/plugins/subpath/plugin.json", r#"{ "browser": "main.ts" }"#)
        .write(".burnex/plugins/subpath/main.ts", "import { createRoot } from 'react-dom/client';\nexport const apply = () => createRoot;\n")
        .write(".burnex/plugins/copy/plugin.json", r#"{ "browser": "main.ts" }"#)
        .write(".burnex/plugins/copy/main.ts", "import { useState } from './vendor/index.js';\nexport const apply = () => useState;\n")
        .write(".burnex/plugins/copy/vendor/package.json", r#"{ "name": "react" }"#)
        .write(".burnex/plugins/copy/vendor/index.js", "export const useState = 1;\n")
        // Имя строки поставки занять нельзя.
        .write(".burnex/plugins/screen-home/plugin.json", r#"{ "browser": "main.ts" }"#)
        .write(".burnex/plugins/screen-home/main.ts", "export const apply = 1;\n");
    std::os::unix::fs::symlink(home.path("project/secret.tsx"), home.path("project/.burnex/widgets/leak.tsx")).unwrap();
    home
}

/// Код, тело и заголовки, от которых зависит защита страницы.
fn same(what: &str, ours: &Answer, theirs: &Answer) {
    assert_eq!((ours.status, &ours.body), (theirs.status, &theirs.body), "{what}");
    for header in ["content-type", "cache-control", "x-stepcast-widget-error", "access-control-allow-origin", "content-security-policy"] {
        assert_eq!(ours.header(header), theirs.header(header), "{what}: {header}");
    }
}

fn both<'a>(ours: &'a Server, theirs: &'a Server, origin: &'a str) -> impl Fn(&str) -> Answer + 'a {
    let extra = if origin.is_empty() { String::new() } else { format!("Origin: {origin}\r\n") };
    move |target| {
        let (left, right) = (ours.send("GET", target, &extra, ""), theirs.send("GET", target, &extra, ""));
        same(target, &left, &right);
        left
    }
}

#[test]
fn widgets_are_built_without_node_as_node_builds_them() {
    let home = stocked();
    let (rust, node) = (home.rust(), home.node());
    let page = both(&rust, &node, "");

    let clock = page("/widgets/key1/clock.js");
    assert!(clock.status == 200 && clock.body.contains("from \"react/jsx-runtime\"") && clock.header("x-stepcast-widget-error").is_none(), "{}", clock.body);
    // Собранное помнится: второй ответ тот же.
    assert_eq!(page("/widgets/key1/clock.js?v=2").body, clock.body);
    page("/widgets/key1/%D1%87%D0%B0%D1%81%D1%8B%202.js");
    page("/widgets/key1/old.js");
    page("/widgets/key1/own.js");
    page("/widgets/key1/left/page.js");
    let listed = page("/api/widgets/catalog").json();
    let builtin = listed["widgets"][0]["id"].as_str().unwrap();
    assert_eq!(page(&format!("/widgets/builtin/{builtin}.js")).status, 200);

    let broken = page("/widgets/key1/broken.js");
    assert!(broken.status == 200 && broken.header("x-stepcast-widget-error") == Some("1") && broken.body.contains("\"line\":"), "{}", broken.body);

    // Правка файла доходит без перезапуска.
    home.write("project/.burnex/widgets/clock.tsx", "export default () => <i>новый</i>;\n");
    assert_ne!(page("/widgets/key1/clock.js").body, clock.body);

    for missing in ["/widgets/key1/none.js", "/widgets/key1/clock", "/widgets/key1/clock.html", "/widgets/key1/left/page.html", "/widgets/none/clock.js", "/widgets/key1/twin.js", "/widgets/key1/leak.js", "/widgets/key1/%2e%2e%2f%2e%2e%2fsecret.js", "/widgets/key1/%zz.js", "/widgets/key1/none/page.js", "/widgets/key1/a/b/c.js", "/widgets/builtin/none.js", "/widgets/builtin/left/page.js", "/widgets/key1.js", "/widgets/"] {
        assert_eq!(page(missing).status, 404, "{missing}");
    }
}

#[test]
fn foreign_code_lives_only_in_the_frame() {
    let home = stocked();
    let (rust, node) = (home.rust(), home.node());
    let (page, frame) = (both(&rust, &node, ""), both(&rust, &node, "null"));
    for name in ["guest", "alien/hall"] {
        let refused = page(&format!("/widgets/key1/{name}.js"));
        assert!(refused.header("x-stepcast-widget-error") == Some("1") && refused.body.contains("isolated frame") && refused.header("access-control-allow-origin").is_none());
        let given = frame(&format!("/widgets/key1/{name}.js"));
        assert!(given.header("x-stepcast-widget-error").is_none() && given.header("access-control-allow-origin") == Some("null"));
        let document = page(&format!("/widgets/key1/{name}.html"));
        assert!(document.header("content-security-policy").unwrap().starts_with("sandbox allow-scripts") && document.body.contains("<head><script type=\"importmap\">"));
    }
    assert_eq!(frame("/widgets/key1/guest-broken.js").header("x-stepcast-widget-error"), Some("1"));
    // Своему коду разрешение рамки не выдаётся.
    assert!(frame("/widgets/key1/clock.js").header("access-control-allow-origin").is_none());
}

#[test]
fn shared_modules_and_page_plugins_are_the_same() {
    let home = stocked();
    let (rust, node) = (home.rust(), home.node());
    let page = both(&rust, &node, "");
    for segment in ["react", "react-dom", "jsx-runtime", "cordis", "burnex-slots", "burnex-ui"] {
        assert_eq!(page(&format!("/shared/{segment}.js")).status, 200, "{segment}");
    }
    for missing in ["/shared/none.js", "/shared/react", "/shared/a/react.js", "/shared/", "/plugins/none.js", "/plugins/badge", "/plugins/a/badge.js", "/plugins/screen-home.js", "/plugins/%2e%2e.js"] {
        assert_eq!(page(missing).status, 404, "{missing}");
    }
    let badge = page("/plugins/badge.js");
    assert!(badge.body.contains("__burnexWidgetStyle") && badge.header("x-stepcast-widget-error").is_none(), "{}", badge.body);
    for (name, reason) in [("bad", "Unexpected"), ("subpath", "react-dom/client"), ("copy", "собственный экземпляр")] {
        let refused = page(&format!("/plugins/{name}.js"));
        assert!(refused.header("x-stepcast-widget-error") == Some("1") && refused.body.contains(reason), "{}", refused.body);
    }
    // Правка соседнего файла половины меняет бандл.
    home.write(".burnex/plugins/badge/src/label.ts", "export const label = 'другая метка';\n");
    assert_ne!(page("/plugins/badge.js").body, badge.body);
}

#[test]
fn composition_comes_with_events_as_from_node() {
    let home = stocked();
    let (rust, node) = (home.rust(), home.node());
    let (mut ours, mut theirs) = (rust.events("/api/events"), node.events("/api/events"));
    let widgets = |left: &mut Events, right: &mut Events| {
        let (left, right) = (left.next("widgets")["projects"].clone(), right.next("widgets")["projects"].clone());
        assert_eq!(left.to_string(), right.to_string());
        left
    };
    // Порядок событий первого обмена — часть сверки: виджеты раньше плагинов, плагины раньше экранов.
    let first = widgets(&mut ours, &mut theirs);
    assert_eq!(first[0]["screens"].as_array().unwrap().len(), 2);
    let ids = |event: &serde_json::Value| event["plugins"].as_array().unwrap().iter().map(|plugin| plugin["id"].clone()).collect::<Vec<_>>();
    let (left, right) = (ours.next("plugins"), theirs.next("plugins"));
    assert_eq!(ids(&left), ids(&right));
    assert_eq!(ids(&left), ["bad", "badge", "copy", "subpath"]);
    assert_eq!(ours.next("screens").to_string(), theirs.next("screens").to_string());

    // Правка виджета, затем плагина доходит до обоих.
    home.write("project/.burnex/widgets/clock.tsx", "export default () => null;\n");
    assert_ne!(widgets(&mut ours, &mut theirs), first);
    home.write(".burnex/plugins/badge/src/label.ts", "export const label = 'другая метка';\n");
    assert_eq!(ids(&ours.next("plugins")), ids(&theirs.next("plugins")));
}

#[test]
fn unknown_addresses_and_methods_are_refused_as_node_refuses_them() {
    let home = Home::new();
    let (rust, node) = (home.rust(), home.node());
    for (method, target, status) in [("GET", "/api/none", 404), ("POST", "/api/none", 404), ("GET", "/api", 404), ("PUT", "/api/overview", 405), ("POST", "/api/events", 405), ("GET", "/api/run/decision", 405), ("DELETE", "/api/schedule", 405), ("GET", "/api/projects/pick", 405), ("POST", "/runs", 405), ("POST", "/widgets/key1/clock.js", 405)] {
        let what = format!("{method} {target}");
        let (ours, theirs) = (rust.own(method, target, ""), node.own(method, target, ""));
        agree(&what, &ours, &theirs, |_| {});
        assert_eq!(ours.status, status, "{what}");
    }
    for target in ["/api/none", "/runs", "/api/overview"] {
        let foreign = |server: &Server| server.send("POST", target, "Origin: https://example.com\r\n", "");
        agree(target, &foreign(&rust), &foreign(&node), |_| {});
    }
    same("/runs", &rust.get("/runs"), &node.get("/runs"));
}

#[test]
fn missing_builder_is_named_in_place_of_the_widget() {
    let home = stocked();
    // Поставка без esbuild: остальное на месте.
    for (name, source) in [("release/dist/src/bin.js", "dist/src/bin.js"), ("release/dist/ui-web/index.html", "dist/ui-web/index.html"), ("release/package.json", "package.json")] {
        home.write(name, &fs::read_to_string(repo().join(source)).unwrap());
    }
    link(&repo().join("src"), &home.path("release/src"));
    let rust = home.rust_from(&home.path("release/dist/src/bin.js"));
    for target in ["/widgets/key1/clock.js", "/plugins/badge.js"] {
        let answer = rust.get(target);
        assert!(answer.status == 200 && answer.header("x-stepcast-widget-error") == Some("1") && answer.body.contains("Компилятор виджетов недоступен"), "{}", answer.body);
    }
    assert_eq!(rust.get("/").status, 200);
    assert_eq!(rust.get("/api/overview").status, 200);
    // Программу поставили при работающем сервере — виджет собирается.
    link(&repo().join("node_modules"), &home.path("release/node_modules"));
    assert!(rust.get("/widgets/key1/clock.js").header("x-stepcast-widget-error").is_none());
}

fn link(from: &Path, to: &Path) {
    std::os::unix::fs::symlink(from, to).unwrap();
}
