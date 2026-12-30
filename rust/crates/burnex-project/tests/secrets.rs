//! Экран секретов: объявления и их использование совпадают с движком на Node.
//! Провайдеры в случаях — только файл окружения во временном каталоге и
//! неизвестный: связка ключей не затрагивается.

mod common;

use burnex_document::config::resolve::{ResolveOptions, resolve_config};
use burnex_project::secrets::declared_secrets;
use common::{NOW, place, reference, root, same, write};
use serde_json::json;

const FIRST: &str = "version: 1\nkind: pipeline\nname: first\nsecrets:\n  one: { provider: env-file, env: TOKEN, path: ./secrets.env, key: A }\n  two: { provider: env-file, env: OTHER, path: ./secrets.env, key: B }\n  ghost: { provider: vault, env: GHOST }\njobs:\n  a:\n    steps:\n      - id: go\n        run: [make]\n        secrets: [one]\n      - id: ask\n        agent: codex\n        prompt: Сделай\n      - id: both\n        run: [make]\n        secrets: [one, two]\n        expect:\n          - judge: Сделано\n";
const SECOND: &str = "version: 1\nkind: pipeline\nname: second\nsecrets:\n  one: { provider: env-file, env: TOKEN, path: ./secrets.env, key: A }\n  two: { provider: env-file, env: OTHER, path: ./secrets.env, key: C }\njobs:\n  b:\n    steps:\n      - id: go\n        run: [make]\n        secrets: [one]\n";

#[test]
fn declared_secrets_look_the_same() {
    let dir = tempfile::tempdir().unwrap();
    let base = root(&dir);
    let (home, first, second, empty) = (base.join("home"), base.join("first"), base.join("second"), base.join("empty"));
    write(&home.join(".burnex/config.yml"), "plugins:\n  - burnex/backends/codex\nbackends:\n  claude:\n    credentials:\n      KEY: { provider: env-file, path: ./keys.env, key: K }\n  codex:\n    credentials:\n      CODEX_KEY: { provider: vault }\n  local:\n    command: local-llm\n    credentials:\n      LOCAL: { provider: env-file, path: ./keys.env, key: L }\n");
    write(&first.join("burnex.yml"), FIRST);
    write(&first.join("secrets.env"), "A=1\n");
    write(&first.join(".burnex/pipelines/second.yml"), SECOND);
    write(&first.join(".burnex/pipelines/broken.yml"), "version: 1\nkind: pipeline\nname: broken\njobs:\n  only:\n    steps:\n      - id: say\n        run: 5\n");
    write(&second.join(".burnex/config.yml"), "nonsense: 1\n");
    write(&second.join("burnex.yml"), SECOND);
    std::fs::create_dir_all(&empty).unwrap();
    let runs = home.join(".burnex/runs");
    write(&runs.join("added-projects.json"), &json!({ "bbb": { "path": second }, "aaa": { "path": first }, "ccc": { "path": empty }, "ddd": { "path": base.join("gone") } }).to_string());

    let expected = reference(&home, "secrets", &json!({ "home": home, "cwd": empty, "runsRoot": runs }));
    assert_eq!(expected["projects"].as_array().unwrap().len(), 3);
    assert_eq!(expected["projects"][0]["secrets"].as_array().unwrap().len(), 4, "{expected}");
    let daemon = resolve_config(&ResolveOptions { cwd: empty.clone(), home: home.clone(), ..ResolveOptions::default() }).unwrap().config;
    same(&declared_secrets(&place(&home), &runs, &daemon, NOW).unwrap(), &expected, "секреты");

    // Проект с чужим плагином ведёт Node.
    write(&first.join(".burnex/config.yml"), "plugins:\n  - ./plugin.js\n");
    write(&first.join("plugin.js"), "export default {};\n");
    assert_eq!(declared_secrets(&place(&home), &runs, &daemon, NOW), None);
}
