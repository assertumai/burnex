//! Изолированное сведение (`workspace.source: commit`, `preserve_local_changes`)
//! против эталона на Node: интеграционное дерево и публикация поверх локальных
//! правок checkout'а.

mod support;

use support::{Fixture, backlog_item, entry};

fn pipeline(live: &str, jobs: &str) -> String {
    format!("version: 1\nkind: pipeline\nname: поверх-грязного-дерева\nworkspace:\n  mode: worktree\n  scope: job\n  source: commit\n  preserve_local_changes: true\n  live_files:\n{live}concurrency: 1\nfail_fast: false\njobs:\n{jobs}")
}

fn job(lane: &str, command: &str) -> String {
    format!("  work-{lane}:\n    lane: {lane}\n    steps: [{{ id: шаг, run: [sh, -c, '{command}'], expect: [{{ exit_code: 0 }}] }}]\n")
}

const QUEUE: &str = "    - { path: backlog.md, writeback: always, commit_on_success: true }\n";
const NOTES: &str = "    - { path: notes.md, writeback: always, commit_on_success: false }\n";

fn backlog() -> String {
    format!("# Очередь\n\n{}\n{}", backlog_item("item-a", ""), backlog_item("item-b", ""))
}

fn fixture(live: &str, jobs: &str) -> Fixture {
    let fixture = Fixture::new(&pipeline(live, jobs), &[("backlog.md", &backlog()), ("shared.txt", "основа\n"), ("local.txt", "основа\n"), ("staged.txt", "основа\n"), ("notes.md", "заметки\n")]);
    fixture.item("a", "item-a", Some("Пункт а"));
    fixture
}

const ALL: [&str; 5] = ["{run}", "--lanes", "all", "--check", "true"];

#[test]
fn publishes_over_local_changes() {
    let fixture = fixture(QUEUE, &job("a", "echo a > a.txt"));
    // Локальные слои checkout'а: правка в индексе, правка в дереве, новый файл.
    fixture.write("staged.txt", "в индексе\n");
    fixture.git(&["add", "staged.txt"]);
    fixture.write("local.txt", "в дереве\n");
    fixture.write("новый.txt", "неотслеживаемый\n");
    let (calls, state) = fixture.compare(&[&ALL, &ALL]);
    assert_eq!(calls[0].code, Some(0));
    assert_eq!(calls[0].stdout, "дорожка a: сведена, пункт «item-a» помечен done (репозитории: .)\nитог: сведено 1, не сведено 0\n");
    assert_eq!(fixture.read("a.txt"), "a\n");
    assert_eq!(fixture.read("local.txt"), "в дереве\n");
    assert!(entry(&state, "git diff --cached").contains("в индексе"));
    assert!(entry(&state, "backlog.md").contains("status: done"));
    assert!(calls[1].stdout.contains("уже сведена ранее"));
}

#[test]
fn local_change_conflicting_with_the_result() {
    let fixture = fixture(QUEUE, &job("a", "echo от a > shared.txt"));
    fixture.write("shared.txt", "правка человека\n");
    let (calls, state) = fixture.compare(&[&ALL]);
    assert_eq!(calls[0].code, Some(1));
    assert!(calls[0].stdout.contains("дорожка a: не сведена — результат сохранён в интеграционном дереве, но конфликтует с локальными изменениями: Конфликт локальных unstaged-изменений с результатом: shared.txt"), "{}", calls[0].stdout);
    assert_eq!(fixture.read("shared.txt"), "правка человека\n");
    assert_eq!(entry(&state, "git worktree list --porcelain").matches("worktree ").count(), 3, "интеграционное дерево оставлено для разбора");
    assert!(entry(&state, "backlog.md").contains("status: failed"));
}

#[test]
fn red_check_in_the_integration_tree() {
    let fixture = fixture(QUEUE, &job("a", "echo a > a.txt"));
    fixture.write("local.txt", "в дереве\n");
    let (calls, state) = fixture.compare(&[&["{run}", "--lanes", "all", "--check", "echo красная >&2; exit 1"]]);
    assert_eq!(calls[0].code, Some(1));
    assert!(calls[0].stdout.contains("не сведена, откачена — проверка после наложения красная (интеграционное дерево: "));
    assert_eq!(fixture.read("a.txt"), "<нет файла>");
    assert!(entry(&state, "git worktree list --porcelain").matches("worktree ").count() == 2, "интеграционное дерево снято, дерево работы осталось");
}

#[test]
fn two_lanes_one_after_another() {
    let fixture = fixture(QUEUE, &format!("{}{}", job("a", "echo a > a.txt"), job("b", "echo b > b.txt")));
    fixture.item("b", "item-b", None);
    let (calls, state) = fixture.compare(&[&ALL]);
    assert!(calls[0].stdout.contains("дорожка a: сведена"), "{}", calls[0].stdout);
    assert!(entry(&state, "merge-b.json").contains("\"lane\": \"b\""));
}

#[test]
fn live_file_written_back_without_commit() {
    let fixture = fixture(&format!("{QUEUE}{NOTES}"), &job("a", "echo a > a.txt"));
    // Проверка правит живой файл заметок в интеграционном дереве: он возвращается в checkout, но не в коммит.
    let (calls, state) = fixture.compare(&[&["{run}", "--lanes", "all", "--check", "echo из проверки >> notes.md"]]);
    assert_eq!(calls[0].code, Some(0), "{calls:#?}");
    assert_eq!(entry(&state, "notes.md"), "заметки\nиз проверки\n");
    assert!(!fixture.git(&["show", "HEAD:notes.md"]).contains("из проверки"));
}

#[test]
fn queue_must_be_a_committed_live_file() {
    let fixture = fixture(NOTES, &job("a", "echo a > a.txt"));
    let (calls, _) = fixture.compare(&[&ALL, &["{run}", "--lanes", "all", "--check", "true", "--onto", "main"], &["{run}", "--lanes", "all", "--check", "true", "--file", "notes.md"]]);
    assert_eq!(calls[0].code, Some(2));
    assert!(calls[0].stderr.starts_with("ошибка: Файл очереди не объявлен живым файлом pipeline: backlog.md\n"), "{}", calls[0].stderr);
    assert!(calls[1].stderr.starts_with("ошибка: --onto не поддерживает живые файлы помимо файла очереди: notes.md\n"), "{}", calls[1].stderr);
    assert!(calls[2].stderr.starts_with("ошибка: Файл очереди notes.md должен коммититься при успехе\n"), "{}", calls[2].stderr);
}
