//! Сведение составного прогона (`project.nested_repos`) против эталона на Node: вклад
//! дорожки ложится, проверяется, коммитится и откатывается по каждому репозиторию.

mod support;

use support::{Fixture, backlog_item, entry};

const CONFIG: &str = "project:\n  nested_repos:\n    - { dir: web, check: \"test ! -f красное\" }\n    - { dir: api, check: \"true\" }\n";
const PUBLISHED: &str = "  source: commit\n  preserve_local_changes: true\n  live_files:\n    - { path: backlog.md, writeback: always, commit_on_success: true }\n    - { path: web/notes.md, writeback: always, commit_on_success: false }\n";

fn pipeline(workspace: &str, a: &str, b: &str) -> String {
    let job = |lane: &str, command: &str| format!("  work-{lane}:\n    lane: {lane}\n    steps: [{{ id: шаг, run: [sh, -c, '{command}'], expect: [{{ exit_code: 0 }}] }}]\n");
    format!("version: 1\nkind: pipeline\nname: составной\nworkspace:\n  mode: worktree\n  scope: job\n{workspace}concurrency: 1\nfail_fast: false\njobs:\n{}{}", job("a", a), job("b", b))
}

/// `ignored` — корень не ведёт части записями gitlink.
fn fixture(workspace: &str, a: &str, b: &str, ignored: bool) -> Fixture {
    let backlog = format!("# Очередь\n\n{}\n{}", backlog_item("item-a", ""), backlog_item("item-b", ""));
    let fixture = Fixture::composite(&pipeline(workspace, a, b), &[("backlog.md", &backlog), ("shared.txt", "основа\n"), (".burnex/config.yml", CONFIG), (".gitignore", if ignored { "web/\napi/\n" } else { "" })], &["web", "api"]);
    fixture.item("a", "item-a", Some("Пункт а"));
    fixture.item("b", "item-b", None);
    fixture
}

const ALL: [&str; 5] = ["{run}", "--lanes", "all", "--check", "true"];
const EVERYWHERE: &str = "echo a > a.txt; echo a > web/a.txt; echo a >> api/part.txt";
const ONE_PART: &str = "echo b > web/b.txt";

#[test]
fn each_touched_repository_is_committed() {
    for (workspace, ignored) in [("", true), ("", false), (PUBLISHED, true)] {
        let fixture = fixture(workspace, EVERYWHERE, ONE_PART, ignored);
        let (calls, state) = fixture.compare(&[&ALL, &ALL]);
        assert!(calls[0].stdout.contains("дорожка a: сведена, пункт «item-a» помечен done (репозитории: api, web"), "{calls:#?}");
        assert!(entry(&state, "api: git log --all --format=%H %P %an %s").contains("item-a: Пункт а"));
        // Изолированное сведение видит отметку первой дорожки в очереди как чужую правку — у обоих движков.
        if workspace.is_empty() {
            assert_eq!(calls[0].code, Some(0), "{calls:#?}");
            assert!(entry(&state, "web: git log --all --format=%H %P %an %s").contains("item-b: улучшение из очереди"));
            assert!(!entry(&state, "backlog.md").contains("in_progress"));
        }
    }
}

#[test]
fn red_check_of_a_part_rolls_every_repository_back() {
    for workspace in ["", PUBLISHED] {
        let fixture = fixture(workspace, "echo a > a.txt; echo a > web/красное; echo a > api/a.txt", ONE_PART, true);
        // Причина отказа несёт случайное имя интеграционного каталога: коммит дорожки b с нею разошёлся бы.
        if !workspace.is_empty() {
            std::fs::remove_file(fixture.run_dir().join("item-b.json")).expect("пункт снят");
        }
        let (calls, _) = fixture.compare(&[&ALL]);
        assert_eq!(calls[0].code, Some(1), "{calls:#?}");
        assert!(calls[0].stdout.contains("дорожка a: не сведена, откачена"), "{calls:#?}");
        assert!(calls[0].stdout.contains(if workspace.is_empty() { "дорожка b: сведена" } else { "дорожка b: пропущена" }), "{calls:#?}");
    }
}

#[test]
fn conflict_in_a_part_stops_the_merge() {
    for workspace in ["", PUBLISHED] {
        let fixture = fixture(workspace, "echo a > shared.txt; echo a > web/part.txt", "echo b > web/part.txt", true);
        let (calls, _) = fixture.compare(&[&ALL]);
        if workspace.is_empty() {
            assert!(calls[0].stdout.contains("дорожка b: не сведена — наложение дорожки не сошлось"), "{calls:#?}");
        } else {
            assert_eq!(calls[0].code, Some(2), "{calls:#?}");
        }
    }
}

#[test]
fn local_change_of_a_part_returns_what_was_published() {
    let fixture = fixture(PUBLISHED, EVERYWHERE, ONE_PART, true);
    fixture.write("web/a.txt", "своё\n");
    let (calls, state) = fixture.compare(&[&ALL]);
    assert_eq!(calls[0].code, Some(1), "{calls:#?}");
    assert!(!entry(&state, "git for-each-ref").is_empty());
}

#[test]
fn refusals_of_the_composition() {
    let fixture = fixture("", EVERYWHERE, ONE_PART, true);
    let onto = ["{run}", "--lanes", "all", "--check", "true", "--onto", "main"];
    assert_eq!(fixture.compare(&[&onto]).0[0].code, Some(2));
    // Грязная часть; часть без команды проверки; другой состав; каталог, который не репозиторий.
    fixture.write("web/чужое.txt", "правка\n");
    assert!(fixture.compare(&[&ALL]).0[0].stderr.contains("есть в: web"));
    std::fs::remove_file(fixture.project().join("web/чужое.txt")).expect("файл удалён");
    for (config, refusal) in [
        ("project:\n  nested_repos: [web, api]\n", "не объявлена команда проверки"),
        ("project:\n  nested_repos: [web]\n", "не совпадает с действующим"),
        ("project:\n  nested_repos: [web, нет]\n", "не существует"),
        ("project:\n  nested_repos: [web, .burnex]\n", "принадлежит репозиторию"),
        ("project: {}\n", "не совпадает с действующим"),
    ] {
        fixture.write(".burnex/config.yml", config);
        fixture.git(&["add", "-A"]);
        fixture.git(&["commit", "-q", "-m", "состав"]);
        let (calls, _) = fixture.compare(&[&ALL]);
        assert_eq!(calls[0].code, Some(2), "{config}: {calls:#?}");
        assert!(calls[0].stderr.contains(refusal), "{config}: {calls:#?}");
    }
}

#[test]
fn interrupted_merge_names_repositories_without_a_commit() {
    let fixture = fixture("", EVERYWHERE, ONE_PART, true);
    fixture.write("web/a.txt", "a\n");
    let web = fixture.project().join("web");
    fixture.git_in(&web, &["add", "-A"]);
    fixture.git_in(&web, &["commit", "-q", "-m", "item-a: Пункт а"]);
    let (calls, _) = fixture.compare(&[&ALL]);
    assert!(calls[0].stderr.contains("закоммичен в web, но не в ., api"), "{calls:#?}");
}
