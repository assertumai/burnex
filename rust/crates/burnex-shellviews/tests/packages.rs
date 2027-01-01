//! Экраны и пакеты: модель Rust отвечает тем же JSON, что состав строк и
//! сводка пакетов нынешнего движка.

mod common;

use burnex_shellviews::packages::packages_get;
use burnex_shellviews::screens::screens_get;
use burnex_shellviews::{NOT_PORTED, Reply, Roots};
use common::World;

fn screens(roots: &Roots, _body: &str) -> Reply {
    screens_get(roots)
}

fn packages(roots: &Roots, _body: &str) -> Reply {
    packages_get(roots)
}

fn manifest(name: &str, rest: &str) -> String {
    format!("version: 1\nkind: package\nname: {name}\ndescription: пакет {name}\npackage_version: 0.1.0\n{rest}")
}

#[test]
fn screens_of_the_shipped_composition() {
    let world = World::new();
    let reply = world.agree("screens_get", false, None, &screens);
    assert_eq!(reply["body"]["screens"].as_array().unwrap().len(), 23);
    world.write("home/.burnex/config.yml", "version: 1\n");
    world.agree("screens_get", false, None, &screens);
}

#[test]
fn screens_with_a_broken_home_config_fall_back() {
    let world = World::new();
    world.write("home/.burnex/config.yml", "version: 1\nunknown_key: 1\n");
    let reply = world.agree("screens_get", false, None, &screens);
    assert!(reply["body"]["buildError"].is_string());
}

#[test]
fn home_plugins_are_left_to_node() {
    let world = World::new();
    world.write("home/.burnex/plugins/mine/plugin.yml", "id: mine\n");
    assert_eq!(screens_get(&world.roots(false)).unwrap_err().0, NOT_PORTED);
    assert_eq!(packages_get(&world.roots(false)).unwrap_err().0, NOT_PORTED);
}

#[test]
fn page_plugins_do_not_need_node() {
    let world = World::new();
    world.write("home/.burnex/plugins/badge/plugin.json", r#"{ "browser": "main.ts" }"#).write("home/.burnex/plugins/badge/main.ts", "export const apply = 1;\n");
    world.agree("screens_get", false, None, &screens);
    world.agree("packages_get", false, None, &packages);
    // Половина за пределами каталога и лишние поля: манифест негоден, состав собирает движок.
    for manifest in [r#"{ "browser": "../../config.yml" }"#, r#"{ "browser": "main.ts", "extra": 1 }"#, r#"{ "browser": "main.ts", "server": "main.ts" }"#, r#"{ "version": "1" }"#, "{"] {
        world.write("home/.burnex/config.yml", "version: 1\n").write("home/.burnex/plugins/badge/plugin.json", manifest);
        assert_eq!(screens_get(&world.roots(false)).unwrap_err().0, NOT_PORTED, "{manifest}");
    }
}

#[test]
fn packages_of_an_empty_home() {
    let world = World::new();
    world.agree("packages_get", false, None, &packages);
    world.agree("packages_get", true, None, &packages);
}

#[test]
fn packages_summary_and_problems() {
    let world = World::new();
    world
        .write("project/.burnex/packages/alpha/package.yml", &manifest("alpha", "needs:\n  packages: [beta, missing]\n  mcp: [github]\n  secrets: [TOKEN]\n  backends: [claude]\n"))
        .write("project/.burnex/packages/alpha/pipelines/build.yml", "x: 1\n")
        .write("project/.burnex/packages/alpha/pipelines/build.yaml", "x: 1\n")
        .write("project/.burnex/packages/alpha/pipelines/notes.txt", "x\n")
        .write("project/.burnex/packages/alpha/steps/lint/step.yml", "x: 1\n")
        .write("project/.burnex/packages/alpha/steps/empty/readme.md", "x\n")
        .write("project/.burnex/packages/alpha/scripts/run.sh", "echo\n")
        .write("project/.burnex/packages/alpha/scripts/lib/inner.sh", "echo\n")
        .write("project/.burnex/packages/alpha/widgets/chart.tsx", "export default 1\n")
        .write("project/.burnex/packages/alpha/widgets/twin.tsx", "export default 1\n")
        .write("project/.burnex/packages/alpha/screens/page.tsx", "export default 1\n")
        .write("project/.burnex/packages/beta/screens/page.tsx", "export default 1\n")
        .write("project/.burnex/packages/alpha/dashboards/twin.yml", "cells: []\n")
        .write("project/.burnex/packages/alpha/dashboards/bad.yml", "cells: 1\n")
        .write("project/.burnex/packages/alpha/dashboards/Zeta.yml", "cells: 2\n")
        .write("project/.burnex/packages/alpha/dashboards/_under.yml", "cells: 3\n")
        .write("project/.burnex/packages/alpha/routes.yml", "routes:\n  - id: twin-route\n    path: /a\n    target: { widget: chart }\n  - id: a-own\n    path: /a-own\n    target: { widget: chart }\n")
        .write("project/.burnex/packages/beta/package.yml", &manifest("beta", ""))
        .write("project/.burnex/packages/beta/widgets/twin.tsx", "export default 1\n")
        .write("project/.burnex/packages/beta/dashboards/twin.yml", "cells: []\n")
        .write("project/.burnex/packages/beta/routes.yml", "routes:\n  - id: twin-route\n    path: /b\n    target: { widget: chart }\n")
        .write("project/.burnex/packages/gamma/package.yml", &manifest("gamma", ""))
        .write("project/.burnex/packages/gamma/routes.yml", "routes: nope\n")
        .write("project/.burnex/packages/broken/package.yml", "version: 1\nkind: package\nname: other\n")
        .write("project/.burnex/packages/broken/dashboards/x.yml", "cells: []\n")
        .write("project/.burnex/packages/nomanifest/steps/s/step.yml", "x: 1\n")
        .write("project/.burnex/packages/.hidden/package.yml", "x\n")
        .write("project/.burnex/packages/file.txt", "x\n")
        .write("home/.burnex/packages/beta/package.yml", &manifest("beta", ""))
        .write("home/.burnex/packages/beta/dashboards/shadow.yml", "cells: []\n")
        .write("home/.burnex/packages/home-one/package.yml", &manifest("home-one", ""))
        .write("home/.burnex/packages/home-one/dashboards/hb.yml", "title: ''\ncells: []\n")
        .write("home/.burnex/packages/home-one/routes.yml", "routes: [\n")
        .write("home/.burnex/packages/home-two/package.yml", &manifest("home-two", "needs:\n  packages: [home-one, alpha]\n"));
    let reply = world.agree("packages_get", true, None, &packages);
    assert!(reply["body"]["problems"].as_array().unwrap().len() >= 6);
    world.agree("packages_get", false, None, &packages);
}

#[test]
fn packages_with_a_broken_route_table_and_config() {
    let world = World::new();
    world
        .write("home/.burnex/config.yml", "version: 1\nunknown_key: 1\n")
        .write("home/.burnex/routes.yml", "routes: 1\n")
        .write("home/.burnex/packages/one/package.yml", &manifest("one", ""))
        .write("home/.burnex/packages/one/routes.yml", "routes: 1\n");
    world.agree("packages_get", false, None, &packages);
}
