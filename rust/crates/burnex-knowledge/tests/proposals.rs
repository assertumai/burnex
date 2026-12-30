//! Команда `propose`, очередь предложений и модель её экрана — пара с прежним
//! движком: тот же вывод, те же файлы очереди, тот же JSON маршрута.

mod common;

use std::path::Path;

use burnex_knowledge::proposals::{ProposalOrigin, ProposeInput, accept_proposal, build_proposal_id, parse_proposal_target, propose_entry, read_proposals_dir, reject_proposal};
use burnex_knowledge::ui::{build_proposals, proposals_dir_fingerprint, proposals_get, proposals_post, proposals_stream_payload};
use common::{Call, Lab, normalized, reference_available};
use serde_json::{Value, json};

const NOW: i64 = 1_798_653_593_080;

fn refusal(error: &anyhow::Error) -> Value {
    let fault = error.downcast_ref::<burnex_base::Fault>().unwrap_or_else(|| panic!("ожидался отказ движка, пришло: {error}"));
    json!({"error": {"message": fault.message, "file": fault.file, "at": fault.at, "hint": fault.hint}})
}

/// Отказ эталона без полей, которых нет: `undefined` в JSON не попадает.
fn filled(mut value: Value) -> Value {
    if let Some(error) = value.get_mut("error").and_then(Value::as_object_mut) {
        for key in ["file", "at", "hint"] {
            error.entry(key).or_insert(Value::Null);
        }
    }
    value
}

#[test]
fn propose_command() {
    if !reference_available() {
        return;
    }
    let lab = Lab::new();
    lab.file("proj/.burnex/widgets/clock.tsx", "old\n");
    lab.file("proj/sub/keep.txt", "x");
    lab.file("content.txt", "new content\n");
    lab.file("direct/.burnex/config.yml", "project:\n  proposals: direct\n");
    let from = "{side}/content.txt";
    for args in [
        vec![],
        vec!["a", "b"],
        vec![".burnex/widgets/x.tsx", "--from"],
        vec![".burnex/widgets/x.tsx", "--bogus", "1"],
        vec![".burnex/widgets/clock.tsx"],
        vec![".burnex/widgets/clock.tsx", "--from", "{side}/nonexistent"],
        vec![".burnex/widgets/clock.tsx", "--from", "{side}/proj"],
        vec![".burnex/widgets/clock.tsx", "--from", from, "--reason", "потому что"],
        vec![".burnex/dashboards/new.yml", "--from", from],
        vec![".burnex/plugins/p/a/b.ts", "--from=../content.txt"],
        vec![".burnex/plugins/p", "--from", from],
        vec![".burnex/widgets/a/b.tsx", "--from", from],
        vec![".burnex/widgets/../x.tsx", "--from", from],
        vec![".burnex/widgets//x.tsx", "--from", from],
        vec!["src/x.ts", "--from", from],
        vec![".stepcast/widgets/x.tsx", "--from", from],
        vec![".burnex/widgets/.tsx", "--from", from],
        vec![".burnex/dashboards/a.yaml", "--from", from],
    ] {
        lab.pair("propose", &args);
    }
    lab.same_trees("proj");
    // Выход за кабинет по символической ссылке.
    lab.each(|side| std::os::unix::fs::symlink(side.join("home"), side.join("proj/.burnex/plugins")).unwrap());
    lab.pair("propose", &[".burnex/plugins/p/a.ts", "--from", from]);
    lab.each(|side| std::fs::remove_file(side.join("proj/.burnex/plugins")).unwrap());
    // Из подкаталога без признаков проекта очередь ложится в него же.
    lab.pair_with("propose", &[".burnex/widgets/fromsub.tsx", "--from", "../../content.txt"], &Call { cwd: Some("proj/sub"), ..Call::default() });
    // Содержимое со стандартного ввода и происхождение из окружения шага.
    let step = Call { stdin: Some("piped"), env: vec![("BURNEX_RUN_ID", "rid"), ("STEPCAST_JOB", "jb"), ("BURNEX_STEP", "st"), ("BURNEX_JOB", "")], ..Call::default() };
    lab.pair_with("propose", &[".burnex/widgets/stdin.tsx", "--reason=из шага"], &step);
    lab.same_trees("proj");
    // Прямая запись.
    let direct = Call { cwd: Some("direct"), ..Call::default() };
    lab.pair_with("propose", &[".burnex/widgets/w.tsx", "--from", from], &direct);
    lab.pair_with("propose", &[".burnex/widgets/w.tsx", "--from", from], &direct);
    lab.pair_with("propose", &["src/w.tsx", "--from", from], &direct);
    lab.same_trees("direct");
    // Предел содержимого.
    lab.file("big.txt", &"a".repeat(262_145));
    lab.pair("propose", &[".burnex/widgets/big.tsx", "--from", "{side}/big.txt"]);
    // Кривая конфигурация проекта — отказ команды в стандартный вывод.
    lab.file("broken/.burnex/config.yml", "project:\n  proposals: maybe\n");
    let broken = Call { cwd: Some("broken"), ..Call::default() };
    lab.pair_with("propose", &[".burnex/widgets/w.tsx", "--from", from], &broken);
    lab.pair_with("propose", &["a", "b"], &broken);
    lab.pair_with("propose", &[], &broken);
    lab.pair_with("knowledge", &["bogus"], &broken);
    lab.pair_with("knowledge", &["index", "--bogus"], &broken);
    lab.same_trees("proj");
}

/// Внутри шага проект берётся из манифеста прогона, а не из рабочей директории шага.
#[test]
fn propose_inside_run() {
    if !reference_available() {
        return;
    }
    let lab = Lab::new();
    lab.file("content.txt", "из прогона\n");
    lab.file("worktree/file.txt", "x");
    let call = Call { cwd: Some("worktree"), env: vec![("BURNEX_RUN_DIR", "{side}/runs/key/run-1"), ("BURNEX_RUN_ID", "run-1")], ..Call::default() };
    let args = [".burnex/widgets/rd.tsx", "--from", "{side}/content.txt"];
    lab.pair_with("propose", &args, &call);
    let manifest = json!({
        "run_id": "run-1", "pipeline": "demo", "pipeline_file": ".burnex/pipelines/demo.yml", "lock_hash": "sha256:0", "project_root": "{side}/proj", "workspace": {"mode": "worktree"},
        "inputs": {}, "git": {}, "backends": {}, "started_at": "2026-12-30T10:00:00.000Z", "pid": 1, "owner": {"instance": "i", "expires_at": "2026-12-30T10:05:00.000Z"}
    });
    lab.file("runs/key/run-1/run.json", &manifest.to_string());
    let seen = lab.pair_with("propose", &args, &call);
    assert_eq!(seen.code, Some(0), "{}{}", seen.stdout, seen.stderr);
    lab.same_trees("proj");
    lab.same_trees("worktree");
    // Манифест, который этот читатель не разбирает, отдаётся прежнему движку: ничего не написано.
    lab.file("runs/key/run-1/run.json", r#"{"format":1}"#);
    let rust = lab.rust("propose", &args, &call);
    assert_eq!((rust.code, rust.stdout.as_str(), rust.stderr.as_str()), (None, "", ""));
}

#[test]
fn target_and_id() {
    assert_eq!(build_proposal_id(NOW, ".burnex/plugins/p/a.b/c.d.ts").unwrap(), "2026-12-30T17-59-53Z-plugins-p-a.b-c.d");
    assert_eq!(build_proposal_id(NOW, ".burnex/plugins/p/.env").unwrap(), "2026-12-30T17-59-53Z-plugins-p-.env");
    assert_eq!(parse_proposal_target(".stepcast/dashboards/main.yml").unwrap().id, "main");
    assert!(parse_proposal_target(".burnex/widgets/a\\b.tsx").is_err());
}

fn input(target: &str, content: &str) -> ProposeInput {
    ProposeInput { target: target.into(), content: content.into(), reason: Some("причина".into()), origin: ProposalOrigin { run: Some("r".into()), job: None, step: Some("s".into()) }, now_ms: Some(NOW) }
}

fn node_input(target: &str, content: &str) -> Value {
    json!({"target": target, "content": content, "reason": "причина", "origin": {"run": "r", "step": "s"}})
}

/// Постановка, принятие и отклонение функциями хранилища; запись одного движка решает другой.
#[test]
fn store_matches_reference() {
    if !reference_available() {
        return;
    }
    let lab = Lab::new();
    lab.file("proj/.burnex/widgets/clock.tsx", "old\n");
    let (node, rust) = (lab.side("node"), lab.side("rust"));
    let project = rust.join("proj");
    let propose = |target: &str, content: &str| {
        let expected = lab.driver("propose", &json!({"project": "{side}/proj", "now": NOW, "input": node_input(target, content)}));
        let actual = match propose_entry(&project, &input(target, content)) {
            Ok(record) => json!({ "record": record }),
            Err(error) => refusal(&error),
        };
        assert_eq!(normalized(&actual, &rust), normalized(&filled(expected), &node), "{target}");
        actual
    };
    let decide = |id: &str, decision: &str| {
        let expected = lab.driver("decide", &json!({"project": "{side}/proj", "id": id, "decision": decision, "now": NOW + 1000}));
        let actual = match if decision == "accept" { accept_proposal(&project, id, Some(NOW + 1000)) } else { reject_proposal(&project, id, Some(NOW + 1000)) } {
            Ok(record) => json!({ "record": record }),
            Err(error) => refusal(&error),
        };
        assert_eq!(normalized(&actual, &rust), normalized(&filled(expected), &node), "{decision} {id}");
    };
    // Три предложения одной цели в одну секунду разводит суффикс.
    for content in ["первое", "второе", "третье"] {
        propose(".burnex/widgets/clock.tsx", content);
    }
    propose(".burnex/widgets/new.tsx", "новый виджет");
    propose(".burnex/plugins/deep/a/b/c.ts", "плагин");
    propose("src/x.ts", "мимо");
    lab.same_trees("proj");
    let base = "2026-12-30T17-59-53Z-widgets-clock";
    decide(&format!("{base}-2"), "reject");
    decide(&format!("{base}-2"), "accept");
    decide("нет-такой", "reject");
    // Отклонённое не предлагается заново — то же содержимое той же цели.
    propose(".burnex/widgets/clock.tsx", "второе");
    decide(base, "accept");
    // Цель изменилась — остальные предложения той же цели уже не принять.
    decide(&format!("{base}-3"), "accept");
    decide("2026-12-30T17-59-53Z-widgets-new", "accept");
    decide("2026-12-30T17-59-53Z-plugins-deep-a-b-c", "accept");
    lab.same_trees("proj");

    // Отпечаток цели: оба движка смотрят на один файл и обязаны записать одно число;
    // запись, поставленную одним, принимает другой.
    lab.file("proj/.burnex/dashboards/main.yml", "widgets: []\n");
    let by_rust = propose_entry(&project, &ProposeInput { now_ms: Some(NOW + 5000), ..input(".burnex/dashboards/main.yml", "от rust") }).unwrap();
    let by_node = lab.driver("propose", &json!({"project": project, "now": NOW + 6000, "input": node_input(".burnex/dashboards/main.yml", "от node")}));
    assert_eq!(by_rust["baseFingerprint"], by_node["record"]["baseFingerprint"]);
    assert!(by_rust["baseFingerprint"]["mtimeMs"].as_f64().is_some_and(|ms| ms > 1e12));
    let accepted = lab.driver("decide", &json!({"project": project, "id": by_rust["id"], "decision": "accept", "now": NOW + 7000}));
    assert_eq!(accepted["record"]["state"], "accepted", "{accepted}");
    std::fs::write(project.join(".burnex/dashboards/second.yml"), "x").unwrap();
    let by_node = lab.driver("propose", &json!({"project": project, "now": NOW + 8000, "input": node_input(".burnex/dashboards/second.yml", "от node")}));
    let accepted = accept_proposal(&project, by_node["record"]["id"].as_str().unwrap(), Some(NOW + 9000)).unwrap();
    assert_eq!(accepted["state"], "accepted");
    assert_eq!(std::fs::read_to_string(project.join(".burnex/dashboards/second.yml")).unwrap(), "от node");
}

fn route(lab: &Lab, method: &str, body: Option<&str>) -> (Value, Value) {
    let (node, rust) = (lab.side("node"), lab.side("rust"));
    let expected = lab.driver("route", &json!({"method": method, "runsRoot": "{side}/runs", "home": "{side}/home", "body": body}));
    let actual = match method {
        "GET" => json!({"status": 200, "body": proposals_get(&rust.join("runs"), &rust.join("home"), &rust.join("home/.burnex")).unwrap()}),
        _ => {
            let (status, body) = proposals_post(&rust.join("runs"), &body.unwrap_or_default().replace("{side}", &rust.to_string_lossy()));
            json!({"status": status, "body": body})
        }
    };
    (normalized(&actual, &rust), normalized(&expected, &node))
}

fn seed_queue(lab: &Lab) {
    lab.file("proj/.burnex/widgets/clock.tsx", "old\n");
    lab.file("direct/.burnex/config.yml", "project:\n  proposals: direct\n");
    lab.file("broken/.burnex/config.yml", "project:\n  proposals: [1]\n");
    lab.file("empty/readme.txt", "x");
    lab.each(|side| {
        for (project, target, content) in [("proj", ".burnex/widgets/clock.tsx", "новое\n"), ("proj", ".burnex/widgets/new.tsx", "виджет\n"), ("direct", ".burnex/dashboards/d.yml", "x: 1\n"), ("broken", ".burnex/plugins/p/a.ts", "код\n")] {
            propose_entry(&side.join(project), &input(target, content)).unwrap();
        }
    });
    // Негодные записи: форма вне схемы; каталог и посторонний файл записью не считаются.
    lab.file("proj/.burnex/proposals/0-extra.json", r#"{"id":"a","target":"t","action":"create","content":"","origin":{},"baseFingerprint":null,"state":"pending","createdAt":"x","extra":1}"#);
    lab.file("proj/.burnex/proposals/1-action.json", r#"{"id":"a","target":"t","action":"delete","content":"","origin":{},"baseFingerprint":null,"state":"pending","createdAt":"x"}"#);
    lab.file("proj/.burnex/proposals/2-list.json", "[]");
    lab.file("proj/.burnex/proposals/3-origin.json", r#"{"id":"","target":"t","action":"create","content":"","origin":{"run":1},"baseFingerprint":{"mtimeMs":1},"state":"pending","createdAt":"x"}"#);
    lab.file("proj/.burnex/proposals/9-decided.json", r#"{"createdAt":"x","decidedAt":"y","state":"rejected","baseFingerprint":{"size":3,"mtimeMs":12.5},"origin":{"step":"s","run":"r"},"reason":"r","content":"c","action":"update","target":".burnex/widgets/gone.tsx","id":"9-decided"}"#);
    lab.file("proj/.burnex/proposals/notes.txt", "не запись");
    lab.file("proj/.burnex/proposals/dir.json/inner.json", "{}");
}

/// Модель экрана: обзор очереди, событие потока, отпечаток каталога и маршрут `/api/proposals`.
#[test]
fn screen_model_matches_reference() {
    if !reference_available() {
        return;
    }
    let lab = Lab::new();
    seed_queue(&lab);
    // Реестр добавленных проектов: показываются только они, пропавший проект пропускается.
    lab.file("runs/added-projects.json", r#"{"kproj":{"path":"{side}/proj","added_at":"x"},"kdirect":{"path":"{side}/direct"},"kbroken":{"path":"{side}/broken"},"kempty":{"path":"{side}/empty"},"kgone":{"path":"{side}/gone"},"kbad":{"added_at":"x"},"knull":null}"#);
    let (node, rust) = (lab.side("node"), lab.side("rust"));
    let projects = ["proj", "direct", "empty", "gone"];
    let expected = lab.driver("overview", &json!({"runsRoot": "{side}/runs", "projects": projects.map(|name| format!("{{side}}/{name}"))}));
    let overview = build_proposals(&rust.join("runs")).unwrap();
    assert_eq!(normalized(&overview, &rust), normalized(&expected["overview"], &node));
    assert_eq!(normalized(&proposals_stream_payload(&overview), &rust), normalized(&expected["stream"], &node));
    // Отпечаток каталога: имена, времена и размеры — на одном и том же каталоге числа обязаны совпасть.
    let same_dir = lab.driver("overview", &json!({"runsRoot": rust.join("runs"), "projects": projects.map(|name| rust.join(name))}));
    let fingerprints: Vec<String> = projects.iter().map(|name| proposals_dir_fingerprint(&rust.join(name))).collect();
    assert_eq!(json!(fingerprints), same_dir["fingerprints"]);
    assert_eq!(fingerprints[2..], ["-", "-"]);

    let (actual, expected) = route(&lab, "GET", None);
    assert_eq!(actual, expected);
    assert_eq!(actual["body"]["projects"].as_array().map(Vec::len), Some(4));

    let id = |project: &str| read_proposals_dir(&rust.join(project)).unwrap().records.iter().find(|record| record["state"] == "pending").map(|record| record["id"].as_str().unwrap().to_string()).unwrap();
    let clock = "2026-12-30T17-59-53Z-widgets-clock";
    for body in [
        "".to_string(),
        "{не JSON".to_string(),
        "[]".to_string(),
        json!({"project": "kproj", "id": clock}).to_string(),
        json!({"project": "kproj", "id": clock, "decision": "maybe"}).to_string(),
        json!({"project": "kproj", "id": clock, "decision": "accept", "extra": 1}).to_string(),
        json!({"project": "", "id": clock, "decision": "accept"}).to_string(),
        json!({"project": "нет", "id": clock, "decision": "accept"}).to_string(),
        json!({"project": "kbad", "id": clock, "decision": "accept"}).to_string(),
        json!({"project": "kproj", "id": "нет", "decision": "reject"}).to_string(),
        json!({"project": "kproj", "id": "9-decided", "decision": "accept"}).to_string(),
        json!({"project": "kproj", "id": clock, "decision": "accept"}).to_string(),
        json!({"project": "kproj", "id": clock, "decision": "reject"}).to_string(),
        json!({"project": "kproj", "id": "2026-12-30T17-59-53Z-widgets-new", "decision": "reject"}).to_string(),
        json!({"project": "kbroken", "id": id("broken"), "decision": "accept"}).to_string(),
    ] {
        let (actual, expected) = route(&lab, "POST", Some(&body));
        assert_eq!(actual, expected, "POST {body}");
    }
    let (actual, expected) = route(&lab, "GET", None);
    assert_eq!(actual, expected);
    for project in ["proj", "direct", "broken"] {
        lab.same_trees(project);
    }

    // Без реестра показываются все каталоги корня прогонов; путь берётся из указателя.
    lab.each(|side| std::fs::remove_file(side.join("runs/added-projects.json")).unwrap());
    lab.file("runs/projects.json", r#"{"k1":{"path":"{side}/proj"},"k2":{"path":"{side}/direct"},"k3":{}}"#);
    lab.each(|side| {
        for key in ["k1", "k2", "k3", "k4"] {
            std::fs::create_dir_all(side.join("runs").join(key)).unwrap();
        }
    });
    let (actual, expected) = route(&lab, "GET", None);
    assert_eq!(actual, expected);
    assert_eq!(actual["body"]["projects"].as_array().map(Vec::len), Some(2));
    let (actual, expected) = route(&lab, "POST", Some(&json!({"project": "k3", "id": "x", "decision": "accept"}).to_string()));
    assert_eq!(actual, expected);
}

/// Файл записи, который не разбирается как JSON, остаётся негодной записью по
/// имени; текст причины после приставки — слова разборщика, у Node они свои.
#[test]
fn unparsable_record_is_listed() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join(".burnex/proposals");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("broken.json"), "{bad").unwrap();
    let read = read_proposals_dir(tmp.path()).unwrap();
    assert!(read.records.is_empty());
    assert_eq!(read.invalid[0]["file"], "broken.json");
    assert!(read.invalid[0]["reason"].as_str().unwrap().starts_with("не разбирается как JSON: "));
    assert!(!Path::new(&dir.join("broken.json.tmp")).exists());
}
