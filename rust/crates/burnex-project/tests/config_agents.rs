//! Отчёт `burnex config --pipeline`: строки об агентах совпадают с выводом
//! движка на Node на проектах общих векторов раскрытия.

mod common;

use std::fs;

use burnex_document::config::resolve::{ResolveOptions, has_foreign_plugins, resolve_config};
use burnex_project::config_agents::agents_report;
use common::{engine, place, repo, root, write};
use serde_json::Value;

#[test]
fn agents_report_matches_the_engine() {
    let cases: Vec<Value> = serde_json::from_str(&fs::read_to_string(repo().join("rust/vectors/expand.json")).unwrap()).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let base = root(&dir);
    let mut compared = 0;
    for (index, case) in cases.iter().enumerate() {
        // Отчёт интересен там, где есть агентские шаги: остальные проекты дали бы одну и ту же строку.
        let files = case["files"].as_object().unwrap();
        if case["expected"]["ok"]["modelOrigins"].as_object().is_none_or(|origins| origins.is_empty()) {
            continue;
        }
        let at = base.join(index.to_string());
        let (home, work) = (at.join("home"), at.join("work"));
        fs::create_dir_all(home.join(".burnex")).unwrap();
        fs::create_dir_all(&work).unwrap();
        for (name, text) in files {
            write(&at.join(name), &text.as_str().unwrap().replace("<root>", &at.to_string_lossy()));
        }
        let Ok(resolved) = resolve_config(&ResolveOptions { cwd: work.clone(), home: home.clone(), ..ResolveOptions::default() }) else { continue };
        if has_foreign_plugins(&resolved, &work) {
            continue;
        }
        let (stdout, stderr, code) = engine(&home, &work, &["config", "--pipeline", "pipeline.yml"]);
        let actual = agents_report(&place(&home), &resolved, &work, "pipeline.yml");
        if code != 0 {
            assert!(actual.is_err(), "{}: {stderr}", case["name"]);
            continue;
        }
        let lines: Vec<&str> = stdout.lines().collect();
        let start = lines.iter().position(|line| line.starts_with("Политика выбора агента: ")).unwrap() - 1;
        // Перечень плагинов после отчёта печатает сама команда `config`.
        let end = lines.iter().position(|line| line.starts_with("Плагины (")).map_or(lines.len(), |plugins| plugins - 1);
        assert_eq!(actual.unwrap(), lines[start..end], "{}", case["name"]);
        compared += 1;
    }
    assert!(compared >= 20, "сверено отчётов: {compared}");
}
