//! Команда `knowledge` и отбор знания — пара с прежним движком: тот же вывод,
//! тот же код возврата, те же файлы.

mod common;

use burnex_knowledge::{FsKnowledgeSource, FsSourceOptions, KnowledgeSource, Selector};
use common::{Call, Lab, reference_available};
use serde_json::{Value, json};

const FS_CONFIG: &str = "project:\n  knowledge:\n    provider: fs\n    dir: knowledge\n  spec:\n    dir: openspec/changes\n";

fn fs_lab() -> Lab {
    let lab = Lab::new();
    lab.file("proj/.burnex/config.yml", FS_CONFIG);
    lab.file("proj/src/a.rs", "fn main() {}\n");
    lab.file("proj/src/b.rs", "fn other() {}\n");
    lab.file("proj/openspec/changes/alpha/proposal.md", "# Заголовок\n\n<!-- пометка -->\nПервое содержательное предложение изменения alpha.\n");
    lab
}

fn write_units(lab: &Lab, units: &Value) -> common::Seen {
    lab.file("unit.json", &units.to_string());
    lab.pair("knowledge", &["write", "--file", "{side}/unit.json"])
}

#[test]
fn calls_and_refusals() {
    if !reference_available() {
        return;
    }
    let lab = Lab::new();
    for args in [vec!["index"], vec![], vec!["bogus"], vec!["check", "--bogus"], vec!["index", "extra"], vec!["select", "--scope"], vec!["index", "--json=maybe"], vec!["--help"]] {
        lab.pair("knowledge", &args);
    }
    let lab = fs_lab();
    for args in [
        vec!["index"],
        vec!["index", "--json"],
        vec!["select"],
        vec!["select", "--scope", "a", "--id", "b"],
        vec!["select", "--scope", ","],
        vec!["select", "--id", "nope"],
        vec!["select", "--scope=src/**"],
        vec!["select", "--scope", "src/**", "--json"],
        vec!["check"],
        vec!["check", "--json"],
        vec!["check", "--record"],
        vec!["check", "--record", "--json=true"],
        vec!["check", "--publish", "key"],
        vec!["write"],
        vec!["write", "--stdin", "--file", "x"],
        vec!["write", "--stdin"],
    ] {
        lab.pair("knowledge", &args);
    }
    lab.file("bad.json", "{bad");
    lab.pair("knowledge", &["write", "--file", "{side}/bad.json"]);
    lab.file("bad.json", r#"{"id":1,"title":"","extra":1}"#);
    lab.pair("knowledge", &["write", "--file", "{side}/bad.json"]);
    lab.file("bad.json", r#"[{"id":"ok","title":"t","body":"b"},{"id":"../x","title":"t","body":"b","scope":"s","anchors":[1],"status":"x","a":1,"b":2}]"#);
    lab.pair("knowledge", &["write", "--file", "{side}/bad.json", "--json"]);
    lab.same_trees("proj");
    // Кривая конфигурация — отказ до работы команды.
    lab.file("proj/.burnex/config.yml", "project:\n  knowledge:\n    provider: cmd\n");
    lab.pair("knowledge", &["index"]);
    lab.file("proj/.burnex/config.yml", "project:\n  knowledge:\n    provder: fs\n");
    lab.pair("knowledge", &["index"]);
}

#[test]
fn write_select_check_cycle() {
    if !reference_available() {
        return;
    }
    let lab = fs_lab();
    write_units(&lab, &json!({"id": "a-one", "title": "Заголовок: с двоеточием", "scope": ["src/**"], "anchors": ["src/a.rs"], "body": "Тело единицы.\n\nВторой абзац.\n\n"}));
    lab.pair("knowledge", &["index"]);
    lab.pair("knowledge", &["index", "--json"]);
    lab.pair("knowledge", &["select", "--id", "a-one, spec:alpha ,a-one"]);
    lab.pair("knowledge", &["select", "--id", "spec:alpha", "--json"]);
    lab.pair("knowledge", &["select", "--scope", "src/a.rs,docs/**", "--json"]);
    lab.pair("knowledge", &["select", "--scope", "docs/**"]);
    lab.pair("knowledge", &["check"]);
    // Отмена прежней единицы той же записью; список описаний — несколько транзакций.
    let seen = write_units(
        &lab,
        &json!([
            {"id": "b-two", "title": "Вторая", "scope": ["src/**", "*.md"], "anchors": ["src/a.rs", "src/b.rs"], "body": "B", "supersedes": ["a-one"]},
            {"id": "c.three", "title": "Третья", "body": "C", "status": "superseded"},
            {"id": "d", "title": "Без якоря на диске", "anchors": ["src/none.rs"], "body": "D"},
            {"id": "e", "title": "Каталог якорем", "anchors": ["src"], "body": "E"},
            {"id": "f", "title": "Сама себя", "body": "F", "supersedes": ["f", "zzz", "a-one"]}
        ]),
    );
    assert_eq!(seen.code, Some(1));
    lab.pair("knowledge", &["write", "--file", "{side}/unit.json", "--json"]);
    lab.same_trees("proj");
    lab.pair("knowledge", &["index"]);
    lab.pair("knowledge", &["select", "--id", "a-one"]);
    lab.pair("knowledge", &["select", "--scope", "src/**", "--json"]);
    // Расхождение содержимого: жёлтое, затем датирование, затем снятие даты.
    lab.file("proj/src/a.rs", "fn main() { changed }\n");
    lab.pair("knowledge", &["check", "--json"]);
    lab.pair("knowledge", &["check", "--record"]);
    lab.same_trees("proj");
    lab.pair("knowledge", &["check", "--record", "--json"]);
    lab.pair("knowledge", &["check"]);
    lab.file("proj/src/a.rs", "fn main() {}\n");
    lab.pair("knowledge", &["check", "--record"]);
    lab.pair("knowledge", &["check", "--record"]);
    lab.same_trees("proj");
    // Запись со стандартного ввода поверх существующей единицы.
    let unit = json!({"id": "b-two", "title": "Вторая, переписанная", "scope": [], "anchors": ["src/a.rs"], "body": "B2"}).to_string();
    lab.pair_with("knowledge", &["write", "--stdin"], &Call { stdin: Some(&unit), ..Call::default() });
    lab.same_trees("proj");
}

/// Шапку пишет `yaml`: кавычки, блоки и переносы по ширине обязаны совпасть посимвольно.
#[test]
fn head_is_printed_like_yaml() {
    if !reference_available() {
        return;
    }
    let lab = fs_lab();
    let long = "слово ".repeat(40);
    let titles = [
        "Very long title that goes on and on and on and on and on and on and on and on and on and on and on and on".to_string(),
        "Длинный заголовок: с двоеточием и продолжением, которое не помещается в одну строку и потому переносится".to_string(),
        "It's a \"quoted\" title that is long enough to be folded somewhere near the end of the line, yes indeed".to_string(),
        "say \"hi\" to a long single quoted line that must fold at the width limit of eighty chars # and more".to_string(),
        "многострочный\nзаголовок".to_string(),
        format!("первая строка\n{long}\nтретья"),
        "  с пробелов\nи дальше  ".to_string(),
        "хвост пробелом \nи ещё".to_string(),
        "управляющий \u{1} символ и длинное продолжение строки, которое обязано перенестись по ширине восемьдесят".to_string(),
        "🚀 ракета и очень длинный заголовок со знаками вне основной плоскости 🚀🚀🚀 чтобы перенос считал единицы".to_string(),
        "a".repeat(120),
        format!("{} tail", "b".repeat(90)),
        "конец\n\n".to_string(),
        "\nначало с перевода".to_string(),
        "табуляция\tвнутри и длинное продолжение, которое не помещается в строку шириной восемьдесят знаков".to_string(),
        "--- маркер".to_string(),
        "x\n--- маркер документа\n% директива".to_string(),
        "123".to_string(),
        "null".to_string(),
        "- дефис".to_string(),
        format!("\"{long}\""),
        format!("' {long}"),
        "строка с \\ обратной чертой и \"кавычками\" и 'апострофами' достаточно длинная для переноса по ширине".to_string(),
    ];
    let scope: Vec<&str> = vec![
        "src/**", "*.md", "- x", "a: b", "#c", "'q'", "\"dq\"", "yes", "123", "1.5", "null", "~", "", "  lead", "trail ", "a\nb", "@at", "%p", "key:", "x #y", "true", "0x1f", "1e3", ".5", "-", "?", "? x", "[a]", "{a}", "!t",
        "&a", "*a", "|", "> x", "2026-01-01", "=", "ünï", "a,b", "a\tb", "-1", "+1", ".inf", "0o7", "No", "~x", "x: y: z", "трудный: случай", "a'b", "a\"b", "`t", ",x", "]x", "}x", "1.", "-.5e3", ".NaN", "TRUE", "Null", "0x",
        "a b c d e f g h i j k l m n o p q r s t u v w x y z a b c d e f g h i j k l m n o p q r s t u v w x y z",
    ];
    let units: Vec<Value> = titles.iter().enumerate().map(|(index, title)| json!({"id": format!("u{index:02}"), "title": title, "scope": scope, "anchors": ["src/a.rs"], "body": format!("тело {index}"), "supersedes": []})).collect();
    let seen = write_units(&lab, &Value::Array(units));
    assert_eq!(seen.code, Some(0), "{}", seen.stdout);
    lab.same_trees("proj");
    lab.pair("knowledge", &["index"]);
    lab.pair("knowledge", &["check"]);
    // Якорь с путём, которому нужны кавычки, и числовой идентификатор.
    lab.file("proj/src/с пробелом: и двоеточием.rs", "x");
    write_units(&lab, &json!({"id": "123", "title": "t", "anchors": ["src/с пробелом: и двоеточием.rs", "src/a.rs"], "body": "b"}));
    lab.same_trees("proj");
    lab.pair("knowledge", &["check", "--json"]);
}

/// Нарушения проверки на дереве, набранном руками.
#[test]
fn check_reports_problems() {
    if !reference_available() {
        return;
    }
    let lab = fs_lab();
    lab.file("proj/.burnex/config.yml", "project:\n  knowledge:\n    provider: fs\n    dir: ./knowledge/\n    unit_max_tokens: 20\n    index_max_tokens: 30\n    spec_index_max_tokens: 5\n    stale_after: 1d\n  spec:\n    dir: openspec/changes\n");
    lab.file("proj/openspec/changes/beta/README.md", "\n\nОчень длинная первая строка каталога beta, которая заведомо длиннее восьмидесяти знаков, чтобы её обрезало по границе слова: вот так\n");
    lab.file("proj/openspec/changes/empty/notes.txt", "x");
    lab.file("proj/openspec/changes/.hidden/proposal.md", "скрыто");
    lab.file("proj/openspec/changes/gamma/design.md", "# только заголовок\n");
    lab.file("proj/openspec/changes/gamma/spec.md", "Строка спецификации gamma\n");
    let good = "536e506bb90914c2";
    lab.file("proj/knowledge/a.md", &format!("---\nid: a\ntitle: Общий заголовок\nscope:\n  - src/**\nanchors:\n  - path: src/a.rs\n    hash: '{good}'\n    stale_since: 2020-01-01T00:00:00Z\n  - path: src/b.rs\n    hash: '0000000000000000'\n  - path: src/none.rs\n  - src/a.rs\nstatus: active\n---\n\nтело\n"));
    lab.file("proj/knowledge/b.md", "---\nid: a\ntitle: Общий заголовок\nscope: [src/a.rs]\nanchors:\n  - path: src/b.rs\n    hash: '0000000000000000'\n    stale_since: 2020-01-01T00:00:00Z\n  - {path: src/a.rs, hash: '1111111111111111'}\n  - path: src/a.rs\n    rev: abc\n  - path: src/a.rs\n    hash: ABCDEF0123456789\n  - path: src\n    hash: '0000000000000000'\n---\nтело b\n");
    lab.file("proj/knowledge/sub/c.md", "---\nid: c\ntitle: Общий заголовок\nscope: []\nanchors:\n  - path: src/a.rs\n    hash: 1234567890123456\n    stale_since: вчера\n  - path: src/b.rs\n    hash: '0000000000000000'\n    stale_since: 2999-01-01T00:00:00Z\n  -\n    path: src/b.rs\n    hash: '0000000000000001'\n---\nтело c\n");
    lab.file("proj/knowledge/d.md", &format!("---\r\nid: d\r\ntitle: \"Большая\"\r\nanchors:\r\n    - path: 'src/a.rs'\r\n      hash: \"{good}\"\r\n      stale_since: 12\r\nstatus: active\r\n---\r\n{}\r\n", "слово ".repeat(30)));
    lab.file("proj/knowledge/old.md", "---\nid: old\ntitle: Общий заголовок\nscope: [src/**]\nanchors:\n  - path: src/none.rs\nstatus: superseded\n---\nотменено\n");
    lab.file("proj/knowledge/.hidden.md", "не единица");
    lab.file("proj/knowledge/notes.txt", "не единица");
    lab.pair("knowledge", &["check"]);
    lab.pair("knowledge", &["check", "--json"]);
    lab.pair("knowledge", &["index"]);
    lab.pair("knowledge", &["index", "--json"]);
    lab.pair("knowledge", &["select", "--id", "old,c,spec:gamma"]);
    lab.pair("knowledge", &["select", "--id", "spec:empty"]);
    lab.pair("knowledge", &["select", "--scope", "src/a.rs", "--json"]);
    let seen = lab.pair("knowledge", &["check", "--record"]);
    assert_eq!(seen.code, Some(1));
    lab.same_trees("proj");
    lab.pair("knowledge", &["check", "--record", "--json"]);
    lab.same_trees("proj");
}

/// Единица, которую нельзя прочитать, — отказ с названным файлом и полем.
#[test]
fn broken_units_are_refused() {
    if !reference_available() {
        return;
    }
    for unit in [
        "без шапки\n",
        "---\nid: [a\n---\nтело\n",
        "---\n\n---\nтело\n",
        "---\n- a\n- b\n---\nтело\n",
        "---\nпросто строка\n---\nтело\n",
        "---\ntitle: t\n---\nтело\n",
        "---\nid: 1234567\ntitle: t\n---\n",
        "---\nid:\ntitle: t\n---\n",
        "---\nid: '  '\ntitle: t\n---\n",
        "---\nid: a\ntitle: [x]\n---\n",
        "---\nid: a\ntitle: {x: 1}\n---\n",
        "---\nid: a\ntitle: true\n---\n",
        "---\nid: a\ntitle: t\nstatus: done\n---\n",
        "---\nid: a\ntitle: t\nstatus:\n---\n",
        "---\nid: a\ntitle: t\nscope: src\n---\n",
        "---\nid: a\ntitle: t\nscope: [src, 1]\n---\n",
        "---\nid: a\ntitle: t\nscope: [~]\n---\n",
        "---\nid: a\ntitle: t\nanchors: src\n---\n",
        "---\nid: a\ntitle: t\nanchors:\n  - 1\n---\n",
        "---\nid: a\ntitle: t\nanchors:\n  - {hash: x}\n---\n",
        "---\nid: a\ntitle: t\nanchors:\n  - path: src/a.rs\n    hash: true\n---\n",
        "---\nid: a\ntitle: t\nanchors:\n  - path: src/a.rs\n    hash:\n---\n",
        "---\nid: a\ntitle: t\nanchors:\n  - path: src/a.rs\n    hash: [x]\n---\n",
        "---\nid: a\ntitle: yes\nscope: []\n---",
    ] {
        let lab = fs_lab();
        lab.file("proj/knowledge/unit.md", unit);
        for args in [vec!["check"], vec!["index"], vec!["select", "--id", "a", "--json"]] {
            lab.pair("knowledge", &args);
        }
    }
}

#[test]
fn supersedes_rules() {
    if !reference_available() {
        return;
    }
    let lab = fs_lab();
    // Имя файла не совпадает с идентификатором; у второй единицы строки status нет вовсе.
    lab.file("proj/knowledge/b.md", "---\nid: a\ntitle: Первая\nscope: [src/**]\n---\nтело a\n");
    lab.file("proj/knowledge/x.md", "---\nid: x\ntitle: Икс\r\n---\nтело x\n");
    lab.file("proj/knowledge/gone.md", "---\nid: gone\ntitle: Уже отменена\nstatus: superseded\n---\nтело\n");
    let seen = write_units(&lab, &json!({"id": "b", "title": "Вторая", "body": "тело b", "supersedes": ["a"]}));
    assert_eq!(seen.code, Some(1));
    write_units(&lab, &json!({"id": "n", "title": "Новая", "body": "тело", "supersedes": ["x", "gone", "x", "a"]}));
    lab.same_trees("proj");
    // Запись, не прошедшая проверку, откатывается целиком — вместе с отменёнными.
    lab.file("proj/knowledge/y.md", "---\nid: y\ntitle: Игрек\nstatus: active\n---\nтело y\n");
    let seen = write_units(&lab, &json!({"id": "m", "title": "С якорем в пустоту", "body": "тело", "anchors": ["нет/такого"], "supersedes": ["y"]}));
    assert_eq!(seen.code, Some(1));
    lab.same_trees("proj");
}

/// Источник за внешней командой: запрос на вводе, ответ на выводе, отказы — словами движка.
#[test]
fn command_source() {
    if !reference_available() {
        return;
    }
    let lab = Lab::new();
    lab.file("proj/.burnex/config.yml", "project:\n  knowledge:\n    provider: cmd\n    command: sh ./source.sh\n    timeout: 2s\n");
    lab.file(
        "proj/source.sh",
        r#"request=$(cat)
printf '%s %s\n' "$1" "$request" >> calls.log
case "$1" in
  index) cat index.json ;;
  select) cat select.json ;;
  check) cat check.json ;;
  write) cat write.json ;;
esac
"#,
    );
    lab.file("proj/index.json", r#"{"entries":[{"title":"Первая","id":"a","scope":["src/**"]},{"id":"b","title":"Вторая"}]}"#);
    lab.file("proj/select.json", r#"{"entries":[{"id":"a","title":"Первая","text":"Тело первой  \n","tokens":3},{"id":"b","title":"Вторая","path":"doc.md","tokens":1.5}]}"#);
    lab.file("proj/doc.md", "Документ второй\n\n");
    lab.file("proj/check.json", r#"{"ok":false,"problems":[{"detail":"плохо","level":"red","kind":"k","id":"a"},{"kind":"index-overflow","level":"yellow","detail":"полно"}],"recorded":{"dated":[{"id":"a","path":"p","since":"s"}]}}"#);
    lab.file("proj/write.json", r#"{"ok":true,"path":"где-то/a"}"#);
    lab.file("unit.json", r#"[{"id":"a","title":"t","body":"b","supersedes":[]},{"id":"b","title":"t","body":"b","anchors":["x"],"status":"active"}]"#);
    for args in [
        vec!["index"],
        vec!["index", "--json"],
        vec!["select", "--id", "a,b"],
        vec!["select", "--scope", "src/**", "--json"],
        vec!["check"],
        vec!["check", "--json"],
        vec!["check", "--record"],
        vec!["check", "--record", "--json"],
        vec!["write", "--file", "{side}/unit.json"],
        vec!["write", "--file", "{side}/unit.json", "--json"],
    ] {
        lab.pair("knowledge", &args);
    }
    lab.same_trees("proj");
    // Отказы источника.
    lab.file("proj/write.json", r#"{"ok":false,"problems":[{"kind":"k","level":"red","detail":"нельзя"}]}"#);
    lab.pair("knowledge", &["write", "--file", "{side}/unit.json"]);
    lab.file("proj/index.json", "не JSON");
    lab.pair("knowledge", &["index"]);
    lab.file("proj/index.json", r#"{"entries":[{"id":"","title":1,"extra":true}],"more":1}"#);
    lab.pair("knowledge", &["index"]);
    lab.file("proj/select.json", r#"{"entries":[{"id":"a","title":"t","tokens":-1},{"id":"a","title":"t","tokens":1,"path":"p","text":"t"}]}"#);
    lab.pair("knowledge", &["select", "--id", "a"]);
    lab.file("proj/check.json", r#"{"ok":"да","problems":[{"kind":"k","level":"green","detail":""}]}"#);
    lab.pair("knowledge", &["check"]);
    lab.file("proj/source.sh", "echo 'сломан источник  ' >&2\nexit 3\n");
    lab.pair("knowledge", &["index"]);
    lab.file("proj/source.sh", "exit 1\n");
    lab.pair("knowledge", &["check"]);
    lab.file("proj/source.sh", "sleep 5\n");
    lab.file("proj/.burnex/config.yml", "project:\n  knowledge:\n    provider: cmd\n    command: sh ./source.sh\n    timeout: 300ms\n");
    lab.pair("knowledge", &["index"]);
}

/// `check --publish` пишет признак переполнения оглавления в данные работы.
#[test]
fn publish_writes_job_data() {
    if !reference_available() {
        return;
    }
    let lab = fs_lab();
    let call = |env: &[(&'static str, &'static str)]| Call { env: env.to_vec(), ..Call::default() };
    let job = call(&[("BURNEX_JOB_DIR", "{side}/job")]);
    lab.pair_with("knowledge", &["check", "--publish", "overflow"], &job);
    lab.file("job/resolved.json", r#"{"id":"memory","data":[]}"#);
    lab.pair_with("knowledge", &["check", "--publish", "overflow"], &job);
    lab.file("job/resolved.json", r#"{"id":"memory","data":["overflow","7","b"]}"#);
    lab.pair_with("knowledge", &["check", "--publish", "over.flow"], &job);
    lab.pair_with("knowledge", &["check", "--publish", "other"], &job);
    lab.pair_with("knowledge", &["check", "--publish", "overflow", "--json"], &job);
    lab.same_trees("job");
    lab.file("job/data.json", r#"{"b":"1","overflow":"true","плохой ключ":"x","n":5}"#);
    lab.pair_with("knowledge", &["check", "--publish", "7"], &job);
    lab.same_trees("job");
    // Прежнее имя переменной читается, пустое новое не считается заданным.
    lab.pair_with("knowledge", &["check", "--publish", "b"], &call(&[("BURNEX_JOB_DIR", ""), ("STEPCAST_JOB_DIR", "{side}/job")]));
    lab.pair_with("knowledge", &["check", "--publish", "b"], &call(&[("BURNEX_JOB_DIR", "  ")]));
    lab.same_trees("job");
    // Переполненное оглавление публикуется как true.
    lab.file("proj/.burnex/config.yml", "project:\n  knowledge:\n    provider: fs\n    dir: knowledge\n    index_max_tokens: 1\n");
    lab.file("proj/knowledge/a.md", "---\nid: a\ntitle: Заголовок\n---\nтело\n");
    lab.pair_with("knowledge", &["check", "--publish", "overflow"], &job);
    lab.same_trees("job");
}

fn options(side: &std::path::Path, spec_index_max_tokens: f64) -> FsSourceOptions {
    FsSourceOptions {
        root: side.join("proj").to_string_lossy().into_owned(),
        dir: "knowledge".into(),
        spec_dir: Some("openspec/changes".into()),
        index_max_tokens: 2000.0,
        spec_index_max_tokens,
        unit_max_tokens: 2000.0,
        stale_after_ms: 86_400_000.0,
        now: None,
    }
}

/// Отбор, которым исполнитель подставляет знание в контекст шага: оглавление с
/// укладкой каталогов в предел и отбор с бюджетом.
#[test]
fn select_for_step_context() {
    if !reference_available() {
        return;
    }
    let lab = fs_lab();
    for index in 0..12 {
        lab.file(&format!("proj/openspec/changes/change-{index:02}/proposal.md"), &format!("Изменение номер {index}: что-то делает с проектом\n"));
    }
    for (id, body) in [("a", "короткое"), ("b", "слово ".repeat(40).as_str()), ("c", "ещё одно тело")] {
        lab.file(&format!("proj/knowledge/{id}.md"), &format!("---\nid: {id}\ntitle: Единица {id}\nscope: [src/**]\n---\n{body}\n"));
    }
    let selectors: Vec<(Selector, Value)> = vec![
        (Selector::Index, json!({"kind": "index"})),
        (Selector::Scope { scope: vec!["src/x.rs".into()], budget: None }, json!({"kind": "scope", "scope": ["src/x.rs"]})),
        (Selector::Scope { scope: vec!["src/x.rs".into()], budget: Some(10.0) }, json!({"kind": "scope", "scope": ["src/x.rs"], "budget": 10})),
        (Selector::Scope { scope: vec!["src/x.rs".into()], budget: Some(0.0) }, json!({"kind": "scope", "scope": ["src/x.rs"], "budget": 0})),
        (Selector::Id { id: vec!["b".into(), "a".into(), "spec:change-03".into(), "c".into()], budget: Some(70.0) }, json!({"kind": "id", "id": ["b", "a", "spec:change-03", "c"], "budget": 70})),
        (Selector::Id { id: vec!["нет".into()], budget: None }, json!({"kind": "id", "id": ["нет"]})),
    ];
    for limit in [2000.0, 150.0, 60.0, 5.0] {
        for (selector, raw) in &selectors {
            let expected = lab.driver(
                "select",
                &json!({"options": {"root": "{side}/proj", "dir": "knowledge", "specDir": "openspec/changes", "indexMaxTokens": 2000, "specIndexMaxTokens": limit, "unitMaxTokens": 2000, "staleAfterMs": 86400000}, "selector": raw}),
            );
            let source = FsKnowledgeSource::new(options(&lab.side("rust"), limit));
            let actual = match source.select(selector) {
                Ok(entries) => json!({"entries": entries.iter().map(|entry| entry.to_json()).collect::<Vec<_>>()}),
                Err(error) => {
                    let fault = error.downcast_ref::<burnex_base::Fault>().expect("отказ движка");
                    json!({"error": {"message": fault.message, "hint": fault.hint}})
                }
            };
            assert_eq!(actual, expected, "предел {limit}, селектор {raw}");
        }
    }
}
