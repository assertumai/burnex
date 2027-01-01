//! Команда `merge-lanes` против эталона на Node: чистое сведение, красная
//! проверка, конфликт, повторный запуск, отказы вызова.

mod support;

use support::{Fixture, backlog_item, entry};

/// Две независимые дорожки: у каждой своё дерево.
fn two_lanes(a: &str, b: &str) -> String {
    format!(
        "version: 1\nkind: pipeline\nname: две-дорожки\nworkspace: {{ mode: worktree, scope: job }}\nconcurrency: 1\nfail_fast: false\njobs:\n  work-a:\n    lane: a\n    steps: [{{ id: шаг, run: [sh, -c, '{a}'], expect: [{{ exit_code: 0 }}] }}]\n  work-b:\n    lane: b\n    steps: [{{ id: шаг, run: [sh, -c, '{b}'], expect: [{{ exit_code: 0 }}] }}]\n"
    )
}

fn backlog() -> String {
    format!("# Очередь\n\n{}\n{}", backlog_item("item-a", ""), backlog_item("item-b", ""))
}

fn fixture(a: &str, b: &str) -> Fixture {
    let fixture = Fixture::new(&two_lanes(a, b), &[("backlog.md", &backlog()), ("shared.txt", "основа\n")]);
    fixture.item("a", "item-a", Some("Пункт а"));
    fixture.item("b", "item-b", None);
    fixture
}

#[test]
fn clean_merge_commits_each_lane() {
    let fixture = fixture("echo a > a.txt", "echo b > b.txt");
    let (calls, state) = fixture.compare(&[&["{run}", "--lanes", "all", "--check", "test -f a.txt"]]);
    assert_eq!(calls[0].code, Some(0));
    assert_eq!(calls[0].stdout, "дорожка a: сведена, пункт «item-a» помечен done (репозитории: .)\nдорожка b: сведена, пункт «item-b» помечен done (репозитории: .)\nитог: сведено 2, не сведено 0\n");
    assert!(entry(&state, "git log --all --format=%H %P %an %s").contains("item-a: Пункт а"));
    assert!(entry(&state, "git log --all --format=%H %P %an %s").contains("item-b: улучшение из очереди"));
    assert!(!entry(&state, "backlog.md").contains("in_progress"));
}

#[test]
fn explicit_list_and_inline_values() {
    let fixture = fixture("echo a > a.txt", "echo b > b.txt");
    let (calls, _) = fixture.compare(&[&["--lanes=b, a", "--check=true", "{run}", "--file", "backlog.md"]]);
    assert_eq!(calls[0].code, Some(0));
    assert!(calls[0].stdout.starts_with("дорожка b: сведена"));
}

#[test]
fn red_check_rolls_the_lane_back() {
    let fixture = fixture("echo a > a.txt", "echo b > b.txt");
    let (calls, state) = fixture.compare(&[&["{run}", "--lanes", "all", "--check", "if test -f b.txt; then echo сломано >&2; echo мусор > left.tmp; exit 3; fi"]]);
    assert_eq!(calls[0].code, Some(1));
    assert!(calls[0].stdout.contains("дорожка a: сведена"));
    assert!(calls[0].stdout.contains("дорожка b: не сведена, откачена — проверка после наложения красная"));
    assert!(entry(&state, "merge-b.json").contains("\"kind\": \"check_failed\""));
    assert!(entry(&state, "backlog.md").contains("status: failed"));
}

#[test]
fn red_check_with_stdout_only_and_long_output() {
    let fixture = fixture("echo a > a.txt", "echo b > b.txt");
    let (calls, state) = fixture.compare(&[&["{run}", "--lanes", "all", "--check", "i=0; while [ $i -lt 200 ]; do echo строка вывода $i; i=$((i+1)); done; exit 1"]]);
    assert_eq!(calls[0].code, Some(1));
    assert!(entry(&state, "merge-a.json").contains('…'));
    assert!(entry(&state, "merge-b.json").contains("\"kind\": \"check_failed\""));
}

#[test]
fn conflict_stops_the_pass() {
    let fixture = fixture("echo от a > shared.txt", "echo от b > shared.txt");
    let (calls, state) = fixture.compare(&[&["{run}", "--lanes", "a,b", "--check", "true"]]);
    assert_eq!(calls[0].code, Some(1));
    assert!(calls[0].stdout.contains("дорожка b: не сведена — наложение дорожки не сошлось с текущим деревом"));
    assert!(entry(&state, "merge-b.json").contains("\"kind\": \"conflict\""));
    assert_eq!(fixture.read("shared.txt"), "от a\n");
}

#[test]
fn conflict_leaves_later_lanes_not_reached() {
    let fixture = fixture("echo от a > shared.txt", "echo b > b.txt");
    // Дерево запуска расходится с дорожкой a после старта прогона.
    fixture.write("shared.txt", "правка человека\n");
    fixture.git(&["commit", "-q", "-am", "правка человека"]);
    let (calls, state) = fixture.compare(&[&["{run}", "--lanes", "all", "--check", "true"]]);
    assert_eq!(calls[0].code, Some(1));
    assert!(calls[0].stdout.contains("дорожка b: не сведена, не пробована — сведение остановилось на дорожке «a» (конфликт наложения)"));
    assert!(entry(&state, "merge-b.json").contains("\"kind\": \"not_reached\""));
}

#[test]
fn second_run_reports_already_merged() {
    let fixture = fixture("echo a > a.txt", "echo b > b.txt");
    let call: &[&str] = &["{run}", "--lanes", "all", "--check", "true"];
    let (calls, state) = fixture.compare(&[call, call, call]);
    assert_eq!(calls[1].code, Some(0));
    assert!(calls[1].stdout.contains("дорожка a: уже сведена ранее — уже сведена (.: "));
    assert!(calls[1].stdout.ends_with("итог: сведено 0, уже было сведено 2, не сведено 0\n"));
    // Третий обход видит то же, что и второй: запись о сведении и её коммиты на месте.
    assert_eq!(calls[2].stdout, calls[1].stdout);
    let record = entry(&state, "merge-a.json");
    assert!(record.contains("\"kind\": \"merged\"") && record.contains("\"commits\""), "{record}");
}

#[test]
fn rerun_after_red_check_merges_the_rest() {
    let fixture = fixture("echo a > a.txt", "echo b > b.txt");
    let (calls, _) = fixture.compare(&[&["{run}", "--lanes", "all", "--check", "test ! -f b.txt"], &["{run}", "--lanes", "all", "--check", "true"]]);
    assert_eq!(calls[0].code, Some(1));
    // Пункт откачённой дорожки уже помечен failed: вторая попытка сводит её, но отметка остаётся первой.
    assert_eq!(calls[1].code, Some(0));
    assert!(calls[1].stdout.contains("дорожка a: уже сведена ранее"));
}

#[test]
fn unfit_empty_and_itemless_lanes() {
    let pipeline = "version: 1\nkind: pipeline\nname: разные-дорожки\ninputs:\n  skip: { type: bool, default: true }\nworkspace: { mode: worktree, scope: job }\nconcurrency: 1\nfail_fast: false\njobs:\n  work-a:\n    lane: a\n    steps: [{ id: шаг, run: [sh, -c, 'echo a > a.txt'], expect: [{ exit_code: 0 }] }]\n  work-b:\n    lane: b\n    steps: [{ id: шаг, run: [sh, -c, 'echo b > b.txt; exit 1'], expect: [{ exit_code: 0 }] }]\n  work-c:\n    lane: c\n    steps: [{ id: шаг, run: [sh, -c, 'echo c > c.txt'], expect: [{ exit_code: 0 }] }]\n  work-d:\n    lane: d\n    if: \"not inputs.skip\"\n    steps: [{ id: шаг, run: [sh, -c, 'true'], expect: [{ exit_code: 0 }] }]\n  work-e:\n    lane: e\n    steps: [{ id: шаг, run: [sh, -c, 'true'], expect: [{ exit_code: 0 }] }]\n";
    let fixture = Fixture::new(pipeline, &[("backlog.md", &format!("{}\n{}", backlog(), backlog_item("item-e", "")))]);
    fixture.item("a", "item-a", None);
    fixture.item("b", "item-b", None);
    fixture.item("e", "item-e", None);
    let (calls, state) = fixture.compare(&[&["{run}", "--lanes", "all", "--check", "true"]]);
    assert_eq!(calls[0].code, Some(0));
    assert!(calls[0].stdout.contains("дорожка b: не сведена — работы дорожки не все успешны: work-b=failed"), "{}", calls[0].stdout);
    assert!(calls[0].stdout.contains("дорожка c: пропущена — пункт очереди ей не доставался"));
    assert!(calls[0].stdout.contains("дорожка d: пропущена — слот не заполнен"));
    assert!(calls[0].stdout.contains("дорожка e: не сведена — дорожка не изменила дерево"));
    assert!(entry(&state, "merge-e.json").contains("no_contribution"));
}

#[test]
fn foreign_owner_is_not_merged() {
    let fixture = Fixture::new(&two_lanes("echo a > a.txt", "echo b > b.txt"), &[("backlog.md", &format!("# Очередь\n\n{}\n{}", backlog_item("item-a", "claimed_by: run:2020-01-01T00-00-00Z-чужой\n"), backlog_item("item-b", "")))]);
    fixture.item("a", "item-a", None);
    fixture.item("b", "item-b", None);
    // Свой владелец проставляется после старта: идентификатор прогона заранее неизвестен.
    let own = fixture.read("backlog.md").replace("status: in_progress\ntitle: Улучшение item-b", &format!("status: in_progress\nclaimed_by: run:{}\ntitle: Улучшение item-b", fixture.run_id));
    fixture.write("backlog.md", &own);
    let (calls, state) = fixture.compare(&[&["{run}", "--lanes", "all", "--check", "true"]]);
    assert_eq!(calls[0].code, Some(0));
    assert!(calls[0].stdout.contains("дорожка a: не сведена — пункт «item-a» забрал run:2020-01-01T00-00-00Z-чужой"));
    assert!(calls[0].stdout.contains("дорожка b: сведена"));
    assert!(entry(&state, "merge-a.json").contains("foreign_owner"));
}

#[test]
fn refusals_of_the_call() {
    let fixture = fixture("echo a > a.txt", "echo b > b.txt");
    let (calls, _) = fixture.compare(&[
        &["{run}", "--check", "true"],
        &["{run}", "--lanes", "a,,b", "--check", "true"],
        &["{run}", "--lanes", "a,a", "--check", "true"],
        &["{run}", "--lanes", "a,all", "--check", "true"],
        &["{run}", "--lanes", "all"],
        &["{run}", "--lanes", "all", "--check", "  "],
        &["--lanes", "all", "--check", "true"],
        &["нет-такого", "--lanes", "all", "--check", "true"],
        &["{run}", "--lanes", "a", "--check", "true"],
        &["{run}", "--lanes", "a,b,z", "--check", "true"],
        &["{run}", "--lanes", "all", "--check", "true", "--keep-claim"],
        &["{run}", "--lanes", "all", "--check", "true", "--onto", "нет-ветки"],
        &["{run}", "--lanes"],
        &["{run}", "--nope"],
        &["--help"],
        &["{run}", "лишний"],
        &["{run}", "--keep-claim=да"],
        &["{run}", "--lanes", "all", "--check", "true", "--file", "нет/очереди.md"],
    ]);
    assert!(calls[..17].iter().all(|call| call.code == Some(2)), "{calls:#?}");
    assert_eq!(calls[0].stderr, "ошибка: ключ --lanes обязателен\n");
    assert!(calls[8].stderr.starts_with("ошибка: перечень --lanes не называет дорожку «b», известную прогону\n"));
    assert!(calls[11].stderr.starts_with("ошибка: ветки «нет-ветки» нет"));
}

#[test]
fn broken_journal_and_config_are_refused() {
    let fixture = fixture("echo a > a.txt", "echo b > b.txt");
    let call: &[&str] = &["{run}", "--lanes", "all", "--check", "true"];
    std::fs::write(fixture.run_dir().join("status.json"), "{\"status\": \"ok\"}").expect("состояние записано");
    assert_eq!(fixture.compare(&[call]).0[0].code, Some(2));
    std::fs::write(fixture.run_dir().join("run.json"), "{").expect("манифест записан");
    assert_eq!(fixture.compare(&[call]).0[0].code, Some(2));
    fixture.write(".burnex/config.yml", "nope: 1\n");
    assert_eq!(fixture.compare(&[call, &["--nope"]]).0[1].code, Some(2));
}

#[test]
fn dirty_tree_and_broken_merge_are_refused() {
    let fixture = fixture("echo a > a.txt", "echo b > b.txt");
    fixture.write("чужое.txt", "правка\n");
    let (calls, _) = fixture.compare(&[&["{run}", "--lanes", "all", "--check", "true"]]);
    assert_eq!(calls[0].code, Some(2));
    assert!(calls[0].stderr.starts_with("ошибка: Дерево запуска не чисто: есть незакоммиченные либо неотслеживаемые изменения\n  где: "));

    // HEAD несёт коммит пункта, а очередь исхода не отмечает: обрыв между коммитами.
    fixture.git(&["add", "-A"]);
    fixture.git(&["commit", "-q", "-m", "item-a: оборванное сведение"]);
    let (calls, _) = fixture.compare(&[&["{run}", "--lanes", "all", "--check", "true"]]);
    assert_eq!(calls[0].code, Some(2));
    assert!(calls[0].stderr.starts_with("ошибка: сведение дорожки «a» оборвалось между коммитами"), "{}", calls[0].stderr);
}

#[test]
fn run_from_a_nested_directory() {
    let fixture = fixture("echo a > a.txt", "echo b > b.txt");
    // Команда нередко исполняется из каталога внутри проекта: сводится checkout прогона.
    let nested = fixture.project().join("вложенный");
    std::fs::create_dir_all(&nested).expect("каталог создан");
    let (calls, _) = fixture.compare_in(&nested, &[&["{run}", "--lanes", "all", "--check", "true"]], &|_, _| {});
    assert_eq!(calls[0].code, Some(0));
    assert!(calls[0].stdout.contains("итог: сведено 2, не сведено 0"));
}

#[test]
fn busy_backlog_lock_times_out() {
    let fixture = fixture("echo a > a.txt", "echo b > b.txt");
    // Очередь держит живой процесс — сам тест; lock не освобождается.
    let owner = serde_json::json!({ "pid": std::process::id(), "host": hostname(), "command": "backlog pick", "acquired_at": now() });
    std::fs::write(fixture.project().join(".git/burnex-backlog.lock"), format!("{owner}\n")).expect("lock записан");
    let (calls, state) = fixture.compare(&[&["{run}", "--lanes", "all", "--check", "true"]]);
    assert_eq!(calls[0].code, Some(2));
    assert!(calls[0].stderr.contains("очередь занята другим писателем"), "{}", calls[0].stderr);
    assert!(calls[0].stderr.contains("не освободился за 10 с (владелец: backlog pick, pid "));
    assert!(entry(&state, "git status --porcelain --untracked-files=all --branch").trim_end().ends_with("main"));
}

#[test]
fn abandoned_backlog_lock_is_broken() {
    let fixture = fixture("echo a > a.txt", "echo b > b.txt");
    // Владелец lock'а мёртв на этой машине: lock снимается, сведение идёт.
    let owner = serde_json::json!({ "pid": 2_000_000_000, "host": hostname(), "command": "backlog pick", "acquired_at": "2026-12-30T00:00:00.000Z" });
    std::fs::write(fixture.project().join(".git/burnex-backlog.lock"), format!("{owner}\n")).expect("lock записан");
    let (calls, state) = fixture.compare(&[&["{run}", "--lanes", "all", "--check", "true"]]);
    assert_eq!(calls[0].code, Some(0));
    assert_eq!(entry(&state, "служебные файлы .git"), "");
}

/// Момент захвата lock'а: владелец, начатый до загрузки системы, считается мёртвым.
fn now() -> String {
    burnex_journal::clock::iso(burnex_journal::clock::now_ms())
}

fn hostname() -> String {
    let output = std::process::Command::new("hostname").output().expect("hostname запущен");
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}
