//! Экран пайплайнов и реестр проектов: модель Rust совпадает с моделью движка
//! на Node на одних и тех же каталогах.

mod common;

use std::fs;
use std::path::Path;

use burnex_document::config::resolve::{ResolveOptions, resolve_config};
use burnex_project::pipelines::build_pipelines;
use common::{NOW, place, reference, repo, root, same, write};
use serde_json::{Value, json};

fn daemon_model(home: &Path, cwd: &Path, runs: &Path) -> Option<Value> {
    let resolved = resolve_config(&ResolveOptions { cwd: cwd.to_path_buf(), home: home.to_path_buf(), ..ResolveOptions::default() }).ok()?;
    build_pipelines(&place(home), runs, Some(&resolved.config), NOW)
}

/// Проекты общих векторов раскрытия: каждый показан экраном так же, как у Node.
#[test]
fn shared_expand_projects_look_the_same() {
    let cases: Vec<Value> = serde_json::from_str(&fs::read_to_string(repo().join("rust/vectors/expand.json")).unwrap()).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let base = root(&dir);
    let mut asked = Vec::new();
    for (index, case) in cases.iter().enumerate() {
        let at = base.join(index.to_string());
        let (home, work) = (at.join("home"), at.join("work"));
        fs::create_dir_all(home.join(".burnex")).unwrap();
        fs::create_dir_all(&work).unwrap();
        for (name, text) in case["files"].as_object().unwrap() {
            let text = text.as_str().unwrap().replace("<root>", &at.to_string_lossy());
            write(&at.join(name), &text);
            // Экран ищет пайплайны в кабинете проекта: тот же документ кладётся и туда.
            if name == "work/pipeline.yml" {
                write(&work.join("burnex.yml"), &text);
            }
        }
        write(&home.join(".burnex/runs/added-projects.json"), &json!({ "abc": { "path": work, "added_at": NOW }, "gone": { "path": at.join("нет") } }).to_string());
        asked.push(json!({ "home": home, "cwd": work, "runsRoot": home.join(".burnex/runs") }));
    }
    let expected = reference(&base, "pipelinesMany", &json!({ "cases": asked }));
    let mut compared = 0;
    for (index, (case, expected)) in cases.iter().zip(expected.as_array().unwrap()).enumerate() {
        let at = base.join(index.to_string());
        let (home, work) = (at.join("home"), at.join("work"));
        let Some(actual) = daemon_model(&home, &work, &home.join(".burnex/runs")) else { continue };
        same(&actual, expected, case["name"].as_str().unwrap());
        compared += 1;
    }
    assert!(compared > 120, "сверено проектов: {compared}");
}

const LANES: &str = "kind: pipeline\nname: p\ninputs:\n  item: { type: string, required: true }\n  n: { type: int, required: true }\nenv: { B: x, \"7\": y }\njobs:\n  implement-a:\n    lane: a\n    steps: [{ id: code, prompt: hi }]\n  implement-b:\n    lane: b\n    needs: [implement-a]\n    on: failure\n    steps: [{ id: code, prompt: hi, model: opus, external: false }, { id: sh, run: echo hi, external: true }]\n  last:\n    needs: all\n    if: inputs.n == 1\n    steps: [{ id: ask, decision: { prompt: Да?, outcomes: { yes: continue, no: reject } } }]\nloops:\n  again:\n    jobs: [implement-a, implement-b]\n    max_iterations: 3\n";
const PLAIN: &str = "version: 1\nkind: pipeline\nname: plain\njobs:\n  only:\n    steps:\n      - id: say\n        run: [echo, привет]\n";

fn package(dir: &Path, name: &str, pipelines: &[(&str, &str)]) {
    write(&dir.join(name).join("package.yml"), &format!("version: 1\nkind: package\nname: {name}\ndescription: Пример\npackage_version: 0.1.0\n"));
    for (file, text) in pipelines {
        write(&dir.join(name).join("pipelines").join(file), text);
    }
}

/// Дорожки, записи выбора двух слоёв, пакеты, нечитаемая конфигурация проекта, проект без пайплайнов.
#[test]
fn lanes_entries_packages_and_broken_projects_look_the_same() {
    let dir = tempfile::tempdir().unwrap();
    let base = root(&dir);
    let (home, first, second, empty) = (base.join("home"), base.join("first"), base.join("second"), base.join("empty"));
    write(&home.join(".burnex/config.yml"), "plugins:\n  - burnex/backends/codex\ndefaults: { model: sonnet }\npipeline_agents:\n  p: { agent: codex }\nstep_agents:\n  p:\n    implement:\n      code: { model: sonnet }\n    implement-a:\n      code: { model: haiku }\n");
    write(&first.join(".burnex/config.yml"), "defaults: { effort: high }\nagent_policy: fallback\nagents:\n  doc: { backend: claude, model: opus }\npipeline_agents:\n  p: { effort: high }\n");
    write(&first.join("burnex.yml"), LANES);
    write(&first.join(".burnex/pipelines/plain.yaml"), PLAIN);
    write(&first.join(".burnex/pipelines/broken.yml"), "version: 1\nkind: pipeline\nname: broken\njobs:\n  only:\n    steps:\n      - id: say\n        run: 5\n");
    write(&first.join(".burnex/pipelines/notes.yml"), "просто заметки\nkind: job\n");
    write(&first.join(".burnex/pipelines/spaced.yml"), "kind:\n\n   pipeline  \njobs: {}\n");
    package(&first.join(".burnex/packages"), "own", &[("ship.yml", PLAIN), ("ship.yaml", LANES)]);
    package(&home.join(".burnex/packages"), "shared", &[("nightly.yaml", PLAIN), ("job.yml", "kind: job\n")]);
    write(&second.join(".burnex/config.yml"), "nonsense: 1\n");
    write(&second.join("stepcast.yml"), PLAIN);
    fs::create_dir_all(&empty).unwrap();
    let runs = home.join(".burnex/runs");
    write(&runs.join("added-projects.json"), &json!({ "bbb": { "path": second }, "aaa": { "path": first, "added_at": NOW }, "ccc": { "path": empty }, "ddd": { "path": 5 } }).to_string());

    let params = json!({ "home": home, "cwd": home, "runsRoot": runs });
    let expected = reference(&home, "pipelines", &params);
    assert_eq!(expected["pipelines"].as_array().unwrap().len(), 9);
    same(&daemon_model(&home, &home, &runs).unwrap(), &expected, "проекты");

    // Без реестра показаны все каталоги корня прогонов, путь — из указателя.
    fs::remove_file(runs.join("added-projects.json")).unwrap();
    fs::create_dir_all(runs.join("k1")).unwrap();
    fs::create_dir_all(runs.join("k2")).unwrap();
    write(&runs.join("projects.json"), &json!({ "k1": { "path": first } }).to_string());
    same(&daemon_model(&home, &home, &runs).unwrap(), &reference(&home, "pipelines", &params), "указатель");

    // Без конфигурации демона список пуст; проект с чужим плагином ведёт Node.
    assert_eq!(build_pipelines(&place(&home), &runs, None, NOW), Some(json!({ "pipelines": [], "generatedAt": NOW })));
    write(&first.join(".burnex/config.yml"), "plugins:\n  - ./own-plugin.mjs\n");
    assert_eq!(daemon_model(&home, &home, &runs), None);
}
