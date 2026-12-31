//! `merge-lanes --onto` против эталона на Node: сведение на вершину ветки под
//! merge lock'ом, занятый lock, ожидание чистой копии, сдвинувшаяся ветка.

mod support;

use std::fs;
use std::time::Duration;

use support::{Fixture, backlog_item, entry};

fn pipeline(lane: &str, command: &str) -> String {
    format!("version: 1\nkind: pipeline\nname: прогон-{lane}\nworkspace: {{ mode: worktree }}\njobs:\n  work-{lane}:\n    lane: {lane}\n    steps: [{{ id: шаг, run: [sh, -c, '{command}'], expect: [{{ exit_code: 0 }}] }}]\n")
}

fn backlog() -> String {
    format!("# Очередь\n\n{}\n{}", backlog_item("a-item", ""), backlog_item("b-item", ""))
}

/// Репозиторий с двумя пайплайнами в одной базе и прогоном первого.
fn fixture(a: &str, b: &str) -> Fixture {
    let fixture = Fixture::new(&pipeline("a", a), &[("burnex-b.yml", &pipeline("b", b)), ("backlog.md", &backlog()), ("shared.txt", "основа\n")]);
    fixture.item("a", "a-item", None);
    fixture
}

const ONTO: [&str; 7] = ["{run0}", "--lanes", "all", "--check", "true", "--onto", "main"];

fn hostname() -> String {
    let output = std::process::Command::new("hostname").output().expect("hostname запущен");
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

#[test]
fn merges_onto_the_checked_out_branch() {
    let fixture = fixture("echo a > a.txt", "true");
    // Живая очередь несёт незакоммиченную отметку соседа: в коммит она не попадает.
    fixture.write("backlog.md", &backlog().replace("title: Улучшение b-item", "claimed_by: run:сосед\ntitle: Улучшение b-item"));
    let (calls, state) = fixture.compare(&[&ONTO]);
    assert_eq!(calls[0].code, Some(0));
    assert_eq!(calls[0].stdout, "дорожка a: сведена, пункт «a-item» помечен done (репозитории: .)\nитог: сведено 1, не сведено 0\n");
    assert!(entry(&state, "backlog.md").contains("claimed_by: run:сосед"));
    assert!(!fixture.git(&["show", "HEAD:backlog.md"]).contains("сосед"));
    assert_eq!(fixture.read("a.txt"), "a\n");
}

#[test]
fn two_runs_from_one_base_land_one_after_another() {
    let mut fixture = fixture("echo a > a.txt", "echo b > b.txt");
    fixture.start_run("burnex-b.yml");
    fixture.item_of(1, "b", "b-item");
    let second: &[&str] = &["{run1}", "--lanes", "all", "--check", "test -f a.txt", "--onto", "main"];
    let (calls, state) = fixture.compare(&[&ONTO, second, second]);
    assert_eq!(calls[1].code, Some(0));
    assert!(calls[1].stdout.contains("дорожка b: сведена"));
    assert!(calls[2].stdout.contains("уже сведена ранее"));
    assert!(entry(&state, "git log --all --format=%H %P %an %s").contains("b-item: улучшение из очереди"));
    assert_eq!(entry(&state, "git worktree list --porcelain").matches("worktree ").count(), 3, "основная копия и деревья двух работ; интеграционные сняты");
}

#[test]
fn merges_onto_a_branch_checked_out_nowhere() {
    let fixture = fixture("echo a > a.txt", "true");
    fixture.git(&["branch", "release"]);
    let (calls, state) = fixture.compare(&[&["{run}", "--lanes", "all", "--check", "true", "--onto", "release"]]);
    assert_eq!(calls[0].code, Some(0));
    assert_eq!(fixture.read("a.txt"), "<нет файла>");
    assert!(entry(&state, "backlog.md").contains("status: done"));
}

#[test]
fn busy_merge_lock_is_reported_and_waited_for() {
    let fixture = fixture("echo a > a.txt", "true");
    let before = |fixture: &Fixture, _: usize| {
        // Lock держит живой процесс — сам тест; освобождается через несколько
        // секунд: команда к этому времени заведомо успела упереться в него.
        // Момент — нынешний: владелец, начатый до загрузки системы, считается мёртвым.
        let lock = fixture.project().join(".git/stepcast-merge.lock");
        let owner = serde_json::json!({ "pid": std::process::id(), "host": hostname(), "command": "merge-lanes --onto", "acquired_at": burnex_journal::clock::iso(burnex_journal::clock::now_ms()) });
        fs::write(&lock, format!("{owner}\n")).expect("lock записан");
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(5));
            let _ = fs::remove_file(lock);
        });
    };
    let (calls, state) = fixture.compare_with(&[&ONTO], &before);
    assert_eq!(calls[0].code, Some(0));
    assert!(calls[0].stdout.starts_with(&format!("merge lock занят владельцем merge-lanes --onto (pid {}, host {}, с <момент>): жду освобождения\n", std::process::id(), hostname())), "{}", calls[0].stdout);
    assert!(calls[0].stdout.contains("дорожка a: сведена"));
    assert_eq!(entry(&state, "служебные файлы .git"), "");
}

#[test]
fn waits_for_a_clean_copy() {
    let fixture = fixture("echo a > a.txt", "true");
    let before = |fixture: &Fixture, _: usize| {
        // Копия ветки грязна посторонним файлом; его убирают, как только
        // команда записала, что ждёт: от скорости запуска исход не зависит.
        let stray = fixture.project().join("посторонний.txt");
        fs::write(&stray, "правка\n").expect("файл записан");
        let events = fixture.run_dir().join("merge-events.jsonl");
        std::thread::spawn(move || {
            for _ in 0..600 {
                if fs::read_to_string(&events).is_ok_and(|content| content.contains("merge.dirty_waiting")) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            let _ = fs::remove_file(stray);
        });
    };
    let (calls, state) = fixture.compare_with(&[&ONTO], &before);
    assert_eq!(calls[0].code, Some(0));
    assert!(calls[0].stdout.starts_with("ждём чистую копию ветки уже 0 с: изменены посторонний.txt\nкопия ветки чиста, ждали <с> с\n"), "{}", calls[0].stdout);
    assert!(entry(&state, "merge-events.jsonl").contains("\"kind\":\"merge.dirty_resolved\",\"waited_ms\":<мс>"));
}

#[test]
fn red_check_keeps_the_claim() {
    let fixture = fixture("echo a > a.txt", "true");
    let keep: &[&str] = &["{run}", "--lanes", "all", "--check", "echo красная; exit 1", "--onto", "main", "--keep-claim"];
    let (calls, state) = fixture.compare(&[keep, &["{run}", "--lanes", "all", "--check", "false", "--onto", "main"]]);
    assert_eq!(calls[0].code, Some(1));
    assert!(calls[0].stdout.contains("не сведена, откачена — проверка после наложения красная (интеграционное дерево: "));
    assert!(entry(&state, "backlog.md").contains("status: failed"));
    assert!(entry(&state, "merge-a.json").contains("check_failed"));
}

#[test]
fn lane_editing_the_queue_is_not_merged() {
    let fixture = fixture("echo a > a.txt; echo >> backlog.md", "true");
    let (calls, _) = fixture.compare(&[&ONTO]);
    assert_eq!(calls[0].code, Some(1));
    assert!(calls[0].stdout.contains("дорожка a: не сведена — дорожка правит файлы очереди (backlog.md)"), "{}", calls[0].stdout);
}

#[test]
fn conflict_with_the_tip_keeps_the_integration_tree() {
    let fixture = fixture("echo от a > shared.txt", "true");
    fixture.write("shared.txt", "правка человека\n");
    fixture.git(&["commit", "-q", "-am", "правка человека"]);
    let (calls, state) = fixture.compare(&[&ONTO]);
    assert_eq!(calls[0].code, Some(1));
    assert!(calls[0].stdout.contains("наложение дорожки не сошлось с интеграционным деревом"));
    assert_eq!(entry(&state, "git worktree list --porcelain").matches("worktree ").count(), 3, "интеграционное дерево оставлено для разбора");
}

#[test]
fn branch_moved_under_the_merge() {
    let fixture = fixture("echo a > a.txt", "true");
    fixture.git(&["branch", "release"]);
    // Проверка сама сдвигает ветку: публикация обязана заметить чужую вершину.
    let moving = "git update-ref refs/heads/release $(git commit-tree HEAD^{tree} -p refs/heads/release -m сдвиг)";
    let (calls, state) = fixture.compare(&[&["{run}", "--lanes", "all", "--check", moving, "--onto", "release"]]);
    assert_eq!(calls[0].code, Some(1));
    assert!(calls[0].stdout.contains("дорожка a: не сведена — ветка release сдвинулась мимо сведения: ожидалась вершина "), "{}", calls[0].stdout);
    assert!(entry(&state, "merge-a.json").contains("publication_conflict"));
    assert!(entry(&state, "backlog.md").contains("status: failed"));
}

#[test]
fn refusals_of_the_mode() {
    let fixture = fixture("echo a > a.txt", "true");
    // Ветка выложена в другой рабочей копии: живая очередь там своя.
    let copy = fixture.work().join("копия");
    fixture.git(&["worktree", "add", "-q", "-b", "side", &copy.to_string_lossy()]);
    let (calls, _) = fixture.compare(&[&["{run}", "--lanes", "all", "--check", "true", "--onto", "side"], &["{run}", "--lanes", "all", "--check", "true", "--onto", "main", "--keep-claim=да"]]);
    assert_eq!(calls[0].code, Some(2));
    assert!(calls[0].stderr.starts_with("ошибка: ветка «side» выложена в другой рабочей копии: "), "{}", calls[0].stderr);
}
