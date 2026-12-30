//! Парные случаи команды `backlog`: один и тот же каталог готовится дважды,
//! в одном работает эталон (`node dist/src/bin.js backlog …`), в другом — этот
//! крейт; сверяются stdout, stderr, код возврата и все файлы каталога.

mod common;

use std::fs;
use std::os::unix::fs::PermissionsExt;

use common::{Outcome, Sandbox, reference_available};
use serde_json::json;

const QUEUE: &str = "# Очередь улучшений

Вводный текст. Пример пункта:

```
## example-item

status: todo
это не поле
```

## first-item

status: todo
title: Первый пункт
why: Зачем он нужен
done_when: Когда готов

## stale-item
status: in_progress
title: Зависший
why: W
done_when: D
started_at: 2020-01-01T00:00:00.000Z
repos: ., web

## done-item

status: done
title: Сделанный
why: W
done_when: D

## failed-item

status: failed
title: Упавший
why: W
done_when: D
reason: причина

## grouped-one

status: todo
title: Первый в группе
why: W
done_when: D
group: shared
track: express

## grouped-two

status: todo
title: Второй в группе
why: W
done_when: D
group: shared

## parked

status: postponed
title: Отложенный
why: W
done_when: D
";

fn item(slug: &str, status: &str, extra: &str) -> String {
    format!("## {slug}\n\nstatus: {status}\ntitle: T {slug}\nwhy: W\ndone_when: D\n{extra}\n")
}

struct Pair {
    reference: Sandbox,
    ours: Sandbox,
}

impl Pair {
    fn new(setup: impl Fn(&Sandbox)) -> Option<Self> {
        if !reference_available() {
            eprintln!("эталон недоступен: нет dist/src/bin.js или node");
            return None;
        }
        let pair = Self { reference: Sandbox::new(), ours: Sandbox::new() };
        setup(&pair.reference);
        setup(&pair.ours);
        Some(pair)
    }

    fn queue(text: &str) -> Option<Self> {
        Self::new(|sandbox| sandbox.write("backlog.md", text))
    }

    fn run_in(&self, cwd: &str, args: &[&str], job_dir: Option<&str>) -> Outcome {
        let reference_job = job_dir.map(|dir| self.reference.path(dir).to_string_lossy().into_owned());
        let env: Vec<(&str, &str)> = reference_job.iter().map(|dir| ("BURNEX_JOB_DIR", dir.as_str())).collect();
        let expected = self.reference.reference(cwd, args, &env);
        let ours_job = job_dir.map(|dir| self.ours.path(dir).to_string_lossy().into_owned());
        let actual = self.ours.ours(cwd, args, ours_job.as_deref());
        assert_eq!(actual, expected, "доводы: {args:?}");
        actual
    }

    fn run(&self, args: &[&str]) -> Outcome {
        self.run_in("", args, None)
    }
}

/// Один вызов на свежей очереди.
fn once(text: &str, args: &[&str]) -> Option<Outcome> {
    Some(Pair::queue(text)?.run(args))
}

#[test]
fn arguments_are_parsed_like_node() {
    let Some(pair) = Pair::queue(QUEUE) else { return };
    for args in [
        &[][..],
        &["bogus"],
        &["list", "--bogus"],
        &["list", "-x=1"],
        &["--help"],
        &["list", "a", "b"],
        &["pick", "--slots"],
        &["pick", "--slots", "--only"],
        &["pick", "--slots", "abc"],
        &["pick", "--slots=1e999"],
        &["pick", "--slots", "0"],
        &["pick", "--slots=1.5"],
        &["pick", "--slots="],
        &["pick", "--stale-hours", "0"],
        &["pick", "--stale-hours=-1"],
        &["pick", "--owner", "someone"],
        &["pick", "--owner", "run:a b"],
        &["pick", "--owner", "run:"],
        &["pick", "--lanes", "a,b", "--slots", "2"],
        &["pick", "--lanes", "a,,b"],
        &["pick", "--lanes="],
        &["pick", "--lanes", "a,B"],
        &["pick", "--lanes", "a, a"],
        &["finish"],
        &["finish", "first-item"],
        &["finish", "first-item", "--status", "todo"],
        &["finish", "first-item", "--status", "failed"],
        &["finish", "first-item", "--status", "failed", "--reason", "  "],
        &["finish", "first-item", "--status", "done", "--owner", "x"],
        &["add"],
        &["add", "Bad_Slug"],
        &["add", "new-item", "--status", "done"],
        &["add", "new-item"],
        &["add", "new-item", "--title", "T"],
        &["add", "new-item", "--title", "T", "--why", "W"],
        &["add", "new-item", "--title=", "--why", "W", "--done-when", "D"],
        &["add", "new-item", "--title", "T", "--why", "W", "--done-when", "D", "--after="],
        &["add", "new-item", "--title", "T", "--why", "W", "--done-when", "D", "--group", " "],
        &["show"],
        &["settle"],
        &["settle", "--run-dir", "nowhere"],
        &["list", "--file", "missing.md"],
        &["list", "--file="],
    ] {
        let outcome = pair.run(args);
        assert_eq!(outcome.code, Some(2), "{args:?}");
    }
}

#[test]
fn list_and_show() {
    let Some(pair) = Pair::queue(QUEUE) else { return };
    assert_eq!(pair.run(&["list"]).code, Some(0));
    assert_eq!(pair.run(&["-file", "backlog.md", "list"]).code, Some(0));
    assert_eq!(pair.run(&["show", "stale-item"]).code, Some(0));
    assert_eq!(pair.run(&["show", "nope"]).code, Some(2));
    assert_eq!(pair.run(&["show", "grouped-one", "--run-dir", "run/deep"]).code, Some(0));
    assert!(pair.ours.read("run/deep/item-a.json").contains("\"track\": \"express\""));
    // Каталог дорожек на месте файла — отказ подготовки.
    assert_eq!(pair.run(&["show", "grouped-one", "--run-dir", "backlog.md"]).code, Some(2));
    assert_eq!(pair.run_in("run", &["list", "--file", "../backlog.md"], None).code, Some(0));
}

#[test]
fn parse_failures_name_item_and_line() {
    let good = item("ok-item", "todo", "");
    let cases: Vec<String> = vec![
        format!("{good}## ok-item\nstatus: todo\n"),
        format!("{good}просто строка\n"),
        "## Bad Heading\nstatus: todo\n".to_string(),
        "##   \nstatus: todo\n".to_string(),
        "## a\ntitle: T\nwhy: W\ndone_when: D\n".to_string(),
        "## a\nstatus: todo\nwhy: W\ndone_when: D\n".to_string(),
        "## a\nstatus: todo\ntitle: T\ndone_when: D\n".to_string(),
        "## a\nstatus: todo\ntitle: T\nwhy: W\n".to_string(),
        "## a\nstatus: To Do\ntitle: T\nwhy: W\ndone_when: D\n".to_string(),
        "## a\nstatus:\ntitle: T\nwhy: W\ndone_when: D\n".to_string(),
        item("a", "todo", "group: Not A Slug"),
        item("a", "todo", "track: Fast!"),
        item("a", "todo", "repos:"),
        item("a", "todo", "repos: web,,docs"),
        item("a", "todo", "repos: web, web"),
        item("a", "todo", "repos: /abs"),
        item("a", "todo", "repos: ../up"),
        item("a", "todo", "repos: we*b"),
        item("a", "todo", "needs: Bad Slug"),
        item("a", "todo", "needs: b, b"),
        item("a", "todo", "needs:"),
        item("a", "todo", "goal:"),
        item("a", "todo", "goal: /abs/goal.md"),
        item("a", "todo", "goal: a/../../b.md"),
        item("a", "todo", "details: one.md, tw?.md"),
        item("a", "todo", "details: one.md,"),
        item("a", "todo", "needs: missing-one"),
        item("a", "todo", "needs: a"),
        format!("{}{}{}", item("a", "todo", "needs: b"), item("b", "todo", "needs: c"), item("c", "todo", "needs: a")),
        // Поле `slug` под заголовком перекрывает слаг в проверяемой записи.
        item("a", "todo", "slug: Not Kebab"),
        // Перевод строки Windows: поле с хвостом `\r` не разбирается.
        "## a\r\nstatus: todo\r\n".to_string(),
        // Поле, названное дважды: действует последнее значение.
        item("a", "todo", "status: Bad Status"),
        item("a", "todo", "Title: заглавная буква в имени поля"),
    ];
    for text in cases {
        let Some(outcome) = once(&text, &["list"]) else { return };
        assert_eq!(outcome.code, Some(2), "{text}");
        let Some(outcome) = once(&text, &["pick"]) else { return };
        assert_eq!(outcome.code, Some(2), "{text}");
    }
}

#[test]
fn parse_edges_are_accepted_like_node() {
    for text in [
        "".to_string(),
        "только преамбула\nstatus: это не поле\n".to_string(),
        format!("    ```\n{}", item("after-indented-fence", "todo", "")),
        format!("```\n## fenced\n```\n~~~\n{}", item("inside-open-fence", "todo", "")),
        format!("##\tтаб-заголовок-нет\n{}", item("x", "todo", "unknown_field: сохраняется\nstatus: done")),
        format!("{}\u{a0}\n", item("nbsp", "todo", "why:\u{a0}неразрывный пробел \u{a0}")),
        item("quoted", "todo", "title: значение: с двоеточием\nrepos:  . ,web/app , docs"),
    ] {
        let Some(pair) = Pair::queue(&text) else { return };
        pair.run(&["list"]);
        pair.run(&["pick", "--slots", "5"]);
    }
}

#[test]
fn needs_read_the_archive() {
    let queue = format!("{}{}{}", item("a", "todo", "needs: archived-done, b"), item("b", "todo", ""), item("c", "todo", "needs: archived-failed"));
    let archive = format!("{}{}", item("archived-done", "done", ""), item("archived-failed", "failed", "reason: r"));
    let Some(pair) = Pair::new(|sandbox| {
        sandbox.write("backlog.md", &queue);
        sandbox.write("archived.md", &archive);
    }) else {
        return;
    };
    assert_eq!(pair.run(&["list"]).code, Some(0));
    assert_eq!(pair.run(&["pick", "--only", "a"]).code, Some(2));
    assert_eq!(pair.run(&["pick", "--only", "c"]).code, Some(2));
    // Ждущие пункты пропускаются: берётся только `b`.
    assert!(pair.run(&["pick", "--slots", "3"]).stdout.contains("\"slug\": \"b\""));
    pair.run(&["finish", "b", "--status", "done"]);
    assert!(pair.run(&["pick", "--slots", "3"]).stdout.contains("\"slug\": \"a\""));

    // Неразбираемый архив — отказ с путём архива, а не пустота.
    let Some(broken) = Pair::new(|sandbox| {
        sandbox.write("backlog.md", &queue);
        sandbox.write("archived.md", "## x\nмусор\n");
    }) else {
        return;
    };
    assert_eq!(broken.run(&["list"]).code, Some(2));
    assert_eq!(broken.run(&["pick"]).code, Some(2));
    assert_eq!(broken.run(&["add", "n", "--title", "T", "--why", "W", "--done-when", "D"]).code, Some(2));
    // Исход проставляется по слагу и архива не читает.
    assert_eq!(broken.run(&["finish", "b", "--status", "done"]).code, Some(0));
}

#[test]
fn pick_marks_items_in_file_order() {
    let Some(pair) = Pair::queue(QUEUE) else { return };
    // Зависший идёт первым, затем todo сверху вниз, по одному на группу.
    let first = pair.run(&["pick"]);
    assert!(first.stdout.contains("\"slug\": \"stale-item\""));
    let rest = pair.run(&["pick", "--slots", "10", "--owner", "run:2026-12-30T10-20-30Z-ab12cd"]);
    assert!(rest.stdout.contains("grouped-one") && !rest.stdout.contains("grouped-two"));
    // Свежие in_progress держат свои группы: свободных больше нет.
    assert_eq!(pair.run(&["pick", "--slots", "10"]).stdout.trim(), "[]");
    assert_eq!(pair.run(&["pick", "--only", "grouped-two"]).stdout.trim(), "[]");
    assert_eq!(pair.run(&["pick", "--only", "first-item"]).code, Some(2));
    assert_eq!(pair.run(&["pick", "--only", "done-item"]).code, Some(2));
    assert_eq!(pair.run(&["pick", "--only", "parked"]).code, Some(2));
    assert_eq!(pair.run(&["pick", "--only", "nope"]).code, Some(2));
    // Порог давности в долях часа: всё взятое мгновение назад уже зависло.
    let stale = pair.run(&["pick", "--slots", "10", "--stale-hours", "0.0000001"]);
    assert!(stale.stdout.contains("first-item"));
    assert!(!pair.ours.read("backlog.md").contains("claimed_by"));
}

#[test]
fn pick_keeps_file_mode_and_text_around_items() {
    let text = "вступление без пустой строки\n## a\nstatus: todo\ntitle: T\n\n\nwhy: W\ndone_when: D\ncustom: значение\n\n\n\n## b\n\nstatus: todo\ntitle: T\nwhy: W\ndone_when: D";
    for mode in [0o644, 0o600, 0o664] {
        let Some(pair) = Pair::new(|sandbox| {
            sandbox.write("backlog.md", text);
            fs::set_permissions(sandbox.path("backlog.md"), fs::Permissions::from_mode(mode)).unwrap();
        }) else {
            return;
        };
        pair.run(&["pick", "--slots", "2"]);
        pair.run(&["finish", "a", "--status", "failed", "--reason", "первая строка\n\tвторая   строка\r\nтретья"]);
        pair.run(&["finish", "a", "--status", "done"]);
        pair.run(&["finish", "b", "--status", "done"]);
        pair.run(&["finish", "nope", "--status", "done"]);
    }
}

#[test]
fn finish_cuts_long_reason() {
    let Some(pair) = Pair::queue(QUEUE) else { return };
    let long = "слово ".repeat(120);
    pair.run(&["finish", "first-item", "--status", "failed", "--reason", &long]);
    // Граница урезки приходится на середину суррогатной пары.
    let astral = format!("{}{}", "a".repeat(498), "😀😀😀");
    pair.run(&["finish", "grouped-one", "--status", "failed", "--reason", &astral]);
    let exact = "я".repeat(500);
    pair.run(&["finish", "grouped-two", "--status", "failed", "--reason", &exact]);
}

#[test]
fn pick_checks_materials() {
    let queue = format!(
        "{}{}{}{}",
        item("no-goal", "todo", "goal: docs/missing.md"),
        item("dir-as-detail", "todo", "details: docs, docs/there.md"),
        item("with-files", "todo", "goal: docs/there.md\ndetails: docs/there.md, docs/more.md"),
        item("plain", "todo", "")
    );
    let Some(pair) = Pair::new(|sandbox| {
        sandbox.write("queue/backlog.md", &queue);
        sandbox.write("queue/docs/there.md", "x");
        sandbox.write("queue/docs/more.md", "x");
    }) else {
        return;
    };
    assert_eq!(pair.run(&["list", "--file", "queue/backlog.md"]).code, Some(0));
    assert_eq!(pair.run(&["pick", "--file", "queue/backlog.md", "--only", "no-goal"]).code, Some(2));
    assert_eq!(pair.run(&["pick", "--file", "queue/backlog.md", "--only", "dir-as-detail"]).code, Some(2));
    let picked = pair.run(&["pick", "--file", "queue/backlog.md", "--slots", "4"]);
    assert!(picked.stderr.contains("no-goal") && picked.stdout.contains("with-files"));
}

#[test]
fn pick_lanes_writes_item_files() {
    let Some(pair) = Pair::queue(QUEUE) else { return };
    let filled = pair.run(&["pick", "--lanes", "a, b,c", "--run-dir", "run", "--owner", "run:r1"]);
    assert!(filled.files.contains_key("run/item-a.json") && filled.files.contains_key("run/item-c.json"));
    // Имена-числа: ключи объекта идут в порядке JavaScript.
    let numbered = pair.run(&["pick", "--lanes", "10,2,x,1", "--stale-hours", "0.0000001"]);
    assert!(numbered.stdout.find("\"1\"").unwrap() < numbered.stdout.find("\"2\"").unwrap());
    let empty = pair.run(&["pick", "--lanes", "a,b", "--run-dir", "run2", "--only", "done-item"]);
    assert_eq!(empty.code, Some(2));
    assert!(empty.files.contains_key("run2/"));
    let none = pair.run(&["pick", "--lanes", "solo", "--run-dir", "run3"]);
    assert!(none.stdout.contains("\"filled\": false"));
    assert_eq!(pair.run(&["pick", "--lanes", "a", "--run-dir", "backlog.md/deep"]).code, Some(2));
}

#[test]
fn pick_lanes_publishes_job_data() {
    let Some(pair) = Pair::new(|sandbox| {
        sandbox.write("backlog.md", QUEUE);
        sandbox.write("declared/resolved.json", &json!({ "id": "pick", "data": ["title", "slug-a", "title-a", "slug-b", "title-b", 5] }).to_string());
        sandbox.write("declared/data.json", &json!({ "zeta": "прежнее", "7": "номер", "title": "старое", "bad.key": "x", "number": 5 }).to_string());
        sandbox.write("partial/resolved.json", &json!({ "id": "pick", "data": ["title"] }).to_string());
        sandbox.write("silent/resolved.json", &json!({ "data": [] }).to_string());
        sandbox.write("broken/resolved.json", "не JSON");
    }) else {
        return;
    };
    let published = pair.run_in("", &["pick", "--lanes", "a,b"], Some("declared"));
    assert!(published.files["declared/data.json"].contains("Выбрано: Зависший; Первый пункт"));
    for job in ["partial", "silent", "broken", "absent"] {
        let refused = pair.run_in("", &["pick", "--lanes", "a", "--stale-hours", "0.0000001"], Some(job));
        assert_eq!(refused.code, Some(0));
        assert!(refused.stderr.contains("подпись выбора не опубликована"), "{job}");
    }
    // Вне формы `--lanes` подпись не публикуется.
    pair.run_in("", &["pick", "--stale-hours", "0.0000001"], Some("declared"));
}

#[test]
fn add_inserts_block() {
    let Some(pair) = Pair::new(|sandbox| {
        sandbox.write("backlog.md", QUEUE);
        sandbox.write("archived.md", &item("old-one", "done", ""));
        sandbox.write("docs/goal.md", "цель");
    }) else {
        return;
    };
    let base = ["--title", " Новый пункт ", "--why", "Потому что", "--done-when", "Когда так"];
    let with = |slug: &'static str, extra: &[&'static str]| -> Vec<&'static str> { ["add", slug].into_iter().chain(base).chain(extra.iter().copied()).collect() };
    assert_eq!(pair.run(&with("new-last", &[])).code, Some(0));
    assert_eq!(pair.run(&with("new-after", &["--after", "first-item", "--status", "postponed", "--group", "shared", "--track", "express", "--repos", "., web", "--needs", "old-one,first-item", "--goal", "docs/goal.md", "--details", "docs/goal.md"])).code, Some(0));
    for extra in [
        &["--after", "nope"][..],
        &["--needs", "nope"],
        &["--needs", "Bad Slug"],
        &["--group", "Bad Group"],
        &["--track", "Bad Track"],
        &["--repos", "/abs"],
        &["--goal", "docs/missing.md"],
        &["--details", "docs"],
        &["--title", "две\nстроки"],
    ] {
        assert_eq!(pair.run(&with("refused", extra)).code, Some(2), "{extra:?}");
    }
    assert_eq!(pair.run(&with("first-item", &[])).code, Some(2));
    assert_eq!(pair.run(&with("old-one", &[])).code, Some(2));
    assert_eq!(pair.run(&with("self-need", &["--needs", "self-need"])).code, Some(2));
    assert!(pair.ours.read("backlog.md").contains("## new-after\n\nstatus: postponed\ntitle: Новый пункт\ngroup: shared"));

    // Файл без завершающего перевода строки и пустой файл.
    for text in ["## a\nstatus: todo\ntitle: T\nwhy: W\ndone_when: D", "", "\n\n\n"] {
        let Some(pair) = Pair::queue(text) else { return };
        assert_eq!(pair.run(&with("added", &[])).code, Some(0));
        assert_eq!(pair.run(&with("added-too", &["--after", "added"])).code, Some(0));
    }
}

/// Манифест прогона, годный читателям обоих движков.
fn manifest(sandbox: &Sandbox, run_id: &str, resumed_from: Option<&str>) {
    let project = sandbox.dir.to_string_lossy().into_owned();
    let key = burnex_journal::project_key(&sandbox.dir);
    let mut document = json!({
        "run_id": run_id,
        "pipeline": "p",
        "pipeline_file": format!("{project}/p.yml"),
        "lock_hash": "0".repeat(64),
        "project_root": project,
        "workspace": { "mode": "cwd" },
        "inputs": {},
        "git": {},
        "backends": {},
        "started_at": "2026-12-30T10:20:30.000Z",
        "format": burnex_journal::JOURNAL_FORMAT,
    });
    if let Some(source) = resumed_from {
        document["resumed_from"] = json!(source);
    }
    sandbox.write(&format!("home/.burnex/runs/{key}/{run_id}/run.json"), &document.to_string());
}

/// Идущий прогон: состояние `running` и живой процесс (сам тест) в манифесте.
fn running(sandbox: &Sandbox, run_id: &str, resumed_from: Option<&str>) {
    manifest(sandbox, run_id, resumed_from);
    let dir = format!("home/.burnex/runs/{}/{run_id}", burnex_journal::project_key(&sandbox.dir));
    let now = burnex_journal::clock::iso(burnex_journal::clock::now_ms());
    let mut document: serde_json::Value = serde_json::from_str(&sandbox.read(&format!("{dir}/run.json"))).unwrap();
    document["pid"] = json!(std::process::id());
    document["started_at"] = json!(now);
    sandbox.write(&format!("{dir}/run.json"), &document.to_string());
    let status = json!({
        "run_id": run_id,
        "pipeline": "p",
        "lock_hash": "0".repeat(64),
        "status": "running",
        "workspace": { "mode": "cwd" },
        "inputs": {},
        "jobs": [],
        "budget": { "tokens_used": 0, "wallclock_ms": 0 },
        "updated_at": now,
    });
    sandbox.write(&format!("{dir}/status.json"), &status.to_string());
}

#[test]
fn live_owner_keeps_item_past_staleness() {
    let old = "started_at: 2020-01-01T00:00:00.000Z";
    let queue = format!(
        "{}{}{}{}",
        item("of-live-run", "in_progress", &format!("claimed_by: run:live-run\n{old}\ngroup: held")),
        item("same-group", "todo", "group: held"),
        item("of-continued-run", "in_progress", &format!("claimed_by: run:stopped-run\n{old}")),
        item("of-stopped-alone", "in_progress", &format!("claimed_by: run:stopped-alone\n{old}"))
    );
    let Some(pair) = Pair::new(|sandbox| {
        sandbox.write("backlog.md", &queue);
        running(sandbox, "live-run", None);
        // Остановленный прогон, чью работу продолжает живой.
        manifest(sandbox, "stopped-run", None);
        running(sandbox, "continuing-run", Some("stopped-run"));
        manifest(sandbox, "stopped-alone", None);
    }) else {
        return;
    };
    assert_eq!(pair.run(&["pick", "--only", "of-live-run"]).code, Some(2));
    let picked = pair.run(&["pick", "--slots", "5"]);
    assert!(picked.stdout.contains("of-stopped-alone") && !picked.stdout.contains("of-live-run") && !picked.stdout.contains("of-continued-run") && !picked.stdout.contains("same-group"), "{}", picked.stdout);
}

#[test]
fn owners_are_judged_by_runs() {
    let queue = format!(
        "{}{}{}{}{}",
        item("of-dead-run", "in_progress", "claimed_by: run:dead-run\nstarted_at: 2999-01-01T00:00:00.000Z"),
        item("of-unknown-run", "in_progress", "claimed_by: run:never-seen\nstarted_at: 2999-01-01T00:00:00.000Z"),
        item("of-foreign-form", "in_progress", "claimed_by: человек\nstarted_at: 2020-01-01"),
        item("of-source-run", "in_progress", "claimed_by: run:source-run\nstarted_at: 2999-01-01T00:00:00+03:00"),
        item("free-one", "todo", "")
    );
    let Some(pair) = Pair::new(|sandbox| {
        sandbox.write("backlog.md", &queue);
        // Каталог прогона без состояния: прогон не жив, и никто его не продолжает.
        manifest(sandbox, "dead-run", None);
        manifest(sandbox, "source-run", None);
        manifest(sandbox, "resumed-run", Some("source-run"));
        manifest(sandbox, "looped-run", Some("looped-run"));
    }) else {
        return;
    };
    // Чужой прогон исход не проставляет; продолжение источника — проставляет.
    let foreign = pair.run(&["finish", "of-source-run", "--status", "done", "--owner", "run:dead-run"]);
    assert!(foreign.stderr.contains("им владеет run:source-run"));
    assert!(pair.run(&["finish", "of-foreign-form", "--status", "done", "--owner", "run:looped-run"]).stderr.contains("не тронут"));
    pair.run(&["finish", "of-unknown-run", "--status", "done", "--owner", "run:no-such-run"]);
    let own = pair.run(&["finish", "of-source-run", "--status", "done", "--owner", "run:resumed-run"]);
    assert!(own.stderr.is_empty() && pair.ours.read("backlog.md").contains("## of-source-run\n\nstatus: done"));
    // Мёртвый владелец освобождает пункт при любом `started_at`; о неизвестном судит порог.
    let picked = pair.run(&["pick", "--slots", "5", "--owner", "run:resumed-run"]);
    assert!(picked.stdout.contains("of-dead-run") && picked.stdout.contains("of-foreign-form") && !picked.stdout.contains("of-unknown-run"));
    pair.run(&["finish", "of-dead-run", "--status", "failed", "--reason", "r", "--owner", "run:resumed-run"]);
}

/// Конфигурацию и плагины Node собирает до любой команды: её отказ он печатает
/// сам, поэтому такой вызов этот крейт не берёт.
#[test]
fn broken_config_and_plugins_are_left_to_node() {
    for config in ["no_such_key: 1\n", "plugins:\n  - ./plugin.js\n", "runs: [\n"] {
        let sandbox = Sandbox::new();
        sandbox.write("backlog.md", QUEUE);
        sandbox.write(".burnex/config.yml", config);
        assert_eq!(sandbox.ours("", &["list"], None).code, None, "{config}");
        assert_eq!(sandbox.ours("", &["bogus"], None).code, None, "{config}");
    }
    // Конфигурация каталога выше рабочего не читается — как у Node.
    let Some(pair) = Pair::new(|sandbox| {
        sandbox.write("sub/backlog.md", QUEUE);
        sandbox.write(".burnex/config.yml", "no_such_key: 1\n");
    }) else {
        return;
    };
    assert_eq!(pair.run_in("sub", &["list"], None).code, Some(0));
}

#[test]
fn unreadable_moment_is_left_to_node() {
    let sandbox = Sandbox::new();
    sandbox.write("backlog.md", &item("odd", "in_progress", "started_at: вчера вечером"));
    let before = sandbox.snapshot();
    assert_eq!(sandbox.ours("", &["pick"], None), Outcome { code: None, stdout: String::new(), stderr: String::new(), files: before });
    // Остальные действия момента не читают.
    assert_eq!(sandbox.ours("", &["list"], None).code, Some(0));
}

fn lane_file(sandbox: &Sandbox, lane: &str, slug: &str) {
    sandbox.write(&format!("run-20261230-ab12cd/item-{lane}.json"), &json!({ "slug": slug, "title": "T" }).to_string());
}

#[test]
fn settle_marks_taken_items_failed() {
    let queue = format!(
        "{}{}{}{}",
        item("taken", "in_progress", "claimed_by: run:run-20261230-ab12cd"),
        item("unowned", "in_progress", ""),
        item("finished", "done", ""),
        item("stolen", "in_progress", "claimed_by: run:another-run")
    );
    let Some(pair) = Pair::new(|sandbox| {
        sandbox.write("backlog.md", &queue);
        sandbox.write("run-20261230-ab12cd/notes.txt", "не файл дорожки");
        sandbox.write("empty-run/item-.json", "{}");
    }) else {
        return;
    };
    assert_eq!(pair.run(&["settle", "--run-dir", "empty-run"]).code, Some(0));
    for sandbox in [&pair.reference, &pair.ours] {
        lane_file(sandbox, "a", "finished");
    }
    assert!(pair.run(&["settle", "--run-dir", "run-20261230-ab12cd"]).stdout.contains("уже свели"));
    for sandbox in [&pair.reference, &pair.ours] {
        lane_file(sandbox, "a", "stolen");
    }
    assert!(pair.run(&["settle", "--run-dir", "run-20261230-ab12cd"]).stdout.contains("забранных другим прогоном пунктов 1"));
    for sandbox in [&pair.reference, &pair.ours] {
        lane_file(sandbox, "a", "taken");
    }
    // Вне git правка очереди не коммитится.
    let settled = pair.run(&["settle", "--run-dir", "run-20261230-ab12cd"]);
    assert!(settled.stdout.contains("помечен failed") && settled.stdout.contains("не закоммичена"));
    for (lane, content) in [("a", "{}"), ("a", "null"), ("a", "{\"slug\":\"\"}"), ("a", "{\"slug\":\"nope\"}"), ("a", "")] {
        for sandbox in [&pair.reference, &pair.ours] {
            sandbox.write(&format!("run-20261230-ab12cd/item-{lane}.json"), content);
        }
        assert_eq!(pair.run(&["settle", "--run-dir", "run-20261230-ab12cd"]).code, Some(2), "{content}");
    }
}

fn repository(sandbox: &Sandbox, dir: &str) {
    fs::create_dir_all(sandbox.path(dir)).unwrap();
    sandbox.git(dir, &["init", "--quiet", "--initial-branch=main"]);
    sandbox.git(dir, &["config", "user.name", "Тест"]);
    sandbox.git(dir, &["config", "user.email", "test@example.invalid"]);
    sandbox.git(dir, &["config", "commit.gpgsign", "false"]);
}

fn log(sandbox: &Sandbox, dir: &str) -> String {
    let output = std::process::Command::new("git").arg("-C").arg(sandbox.path(dir)).args(["log", "--format=%s", "--name-only"]).output().unwrap();
    String::from_utf8_lossy(&output.stdout).into_owned()
}

#[test]
fn settle_commits_queue_file_only() {
    let queue = format!("{}{}", item("taken", "in_progress", ""), item("other", "todo", ""));
    let Some(pair) = Pair::new(|sandbox| {
        repository(sandbox, "");
        sandbox.write("backlog.md", &queue);
        sandbox.write(".gitignore", "home/\nruns/\n");
        sandbox.write("tracked.txt", "было");
        sandbox.git("", &["add", "."]);
        sandbox.git("", &["commit", "--quiet", "-m", "начало"]);
        sandbox.write("tracked.txt", "чужая правка");
        sandbox.write("runs/2026-12-30T10-20-30Z-ab12cd/item-a.json", &json!({ "slug": "taken" }).to_string());
        // Вложенный репозиторий со своей очередью.
        repository(sandbox, "nested/part");
        sandbox.write("nested/part/queue/backlog.md", &queue);
        sandbox.git("nested/part", &["add", "."]);
        sandbox.git("nested/part", &["commit", "--quiet", "-m", "начало части"]);
        sandbox.write(".burnex/config.yml", "project:\n  nested_repos:\n    - nested\n    - nested/part\n");
    }) else {
        return;
    };
    let settled = pair.run(&["settle", "--run-dir", "runs/2026-12-30T10-20-30Z-ab12cd"]);
    assert!(settled.stdout.contains("правка очереди закоммичена в ."));
    assert_eq!(log(&pair.ours, ""), log(&pair.reference, ""));
    assert!(log(&pair.ours, "").starts_with("backlog: исходы дорожек прогона ab12cd\n\nbacklog.md\n"));
    // Lock очереди лежит в общем каталоге git и после команды снят.
    assert!(!settled.files.keys().any(|name| name.ends_with(".lock")));

    let nested = pair.run(&["settle", "--run-dir", "runs/2026-12-30T10-20-30Z-ab12cd", "--file", "nested/part/queue/backlog.md"]);
    assert!(nested.stdout.contains("правка очереди закоммичена в nested/part"));
    assert_eq!(log(&pair.ours, "nested/part"), log(&pair.reference, "nested/part"));
    assert!(log(&pair.ours, "nested/part").contains("queue/backlog.md"));
}

/// Lock-файл очереди с владельцем на этой машине.
fn hold(sandbox: &Sandbox, rest: &str, pid: u32) {
    let owner = json!({ "pid": pid, "host": burnex_backlog::lock::hostname(), "command": "backlog pick", "acquired_at": burnex_journal::clock::iso(burnex_journal::clock::now_ms()) });
    sandbox.write(rest, &format!("{owner}\n"));
}

/// Идентификатор процесса, которого уже нет.
fn dead_pid() -> u32 {
    let mut child = std::process::Command::new("true").spawn().unwrap();
    let pid = child.id();
    child.wait().unwrap();
    pid
}

#[test]
fn abandoned_lock_is_broken() {
    let dead = dead_pid();
    let Some(pair) = Pair::new(|sandbox| {
        sandbox.write("backlog.md", QUEUE);
        hold(sandbox, ".backlog.lock", dead);
    }) else {
        return;
    };
    let picked = pair.run(&["pick"]);
    assert_eq!(picked.code, Some(0));
    assert!(!picked.files.contains_key(".backlog.lock"));
}

#[test]
fn busy_lock_times_out() {
    if !reference_available() {
        return;
    }
    // Три занятых очереди ждут свой предел одновременно: живой владелец вне git,
    // живой владелец в общем каталоге git и нечитаемый lock-файл.
    let cases: Vec<(Pair, Vec<&str>)> = vec![
        (
            Pair::new(|sandbox| {
                sandbox.write("backlog.md", QUEUE);
                hold(sandbox, ".backlog.lock", std::process::id());
            })
            .unwrap(),
            vec!["pick"],
        ),
        (
            Pair::new(|sandbox| {
                repository(sandbox, "");
                sandbox.write("queue/backlog.md", QUEUE);
                hold(sandbox, ".git/burnex-backlog.lock", std::process::id());
            })
            .unwrap(),
            vec!["finish", "first-item", "--status", "done", "--file", "queue/backlog.md"],
        ),
        (
            Pair::new(|sandbox| {
                sandbox.write("backlog.md", QUEUE);
                sandbox.write(".backlog.lock", "");
            })
            .unwrap(),
            vec!["add", "new-item", "--title", "T", "--why", "W", "--done-when", "D"],
        ),
    ];
    std::thread::scope(|scope| {
        for (pair, args) in &cases {
            scope.spawn(move || {
                let (expected, actual) = std::thread::scope(|inner| {
                    let reference = inner.spawn(|| pair.reference.reference("", args, &[]));
                    let actual = pair.ours.ours("", args, None);
                    (reference.join().unwrap(), actual)
                });
                assert_eq!(actual, expected, "{args:?}");
                assert_eq!(actual.code, Some(2));
                assert!(actual.stderr.contains("очередь занята другим писателем") && actual.stderr.contains("за 10 с"), "{}", actual.stderr);
            });
        }
    });
}
