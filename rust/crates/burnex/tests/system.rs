//! Экран «System», модели агентов, секреты и выбор папки: ответы `burnex serve` те же, что у сервера
//! на Node. Машина не трогается: её программы подменены заглушками, дом временный.

mod twin;

use std::fs;
use std::process::Command;

use serde_json::{Value, json};
use twin::{Home, Server, agree, wait};

fn blank(view: &mut Value, keys: &[&str]) {
    for key in keys {
        if view.get(*key).is_some() {
            view[*key] = json!("…");
        }
    }
}

/// Ответ `/api/system` без того, что у двух демонов разное по смыслу.
fn plain_system(view: &mut Value) {
    blank(view, &["generatedAt"]);
    blank(&mut view["daemon"], &["pid", "startedAt", "port", "entry", "underLaunchd"]);
    blank(&mut view["autostart"], &["thisDaemon"]);
}

fn git(dir: &std::path::Path, args: &[&str]) {
    let done = Command::new("git").args(["-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "init.defaultBranch=main"]).args(args).current_dir(dir).output().unwrap();
    assert!(done.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&done.stderr));
}

const PLUGINS: &str = "version: 1\nplugins: [burnex/backends/codex, burnex/backends/cursor, burnex/backends/copilot]\n";

#[test]
fn system_health_is_the_same() {
    let home = Home::new();
    home.write(".burnex/config.yml", &format!("{PLUGINS}defaults: {{ agent: codex, model: unknown-model }}\nbackends:\n  claude: {{ command: ./missing }}\n  codex: {{ env: {{ PATH: {} }}, model_tiers: {{ deep: gpt-5-codex, fast: no-such }} }}\n  cursor: {{ enabled: false }}\n  local: {{ command: local-llm }}\n", home.path("other").display()));
    home.program("other/codex", "exit 0");
    for (run, attempt, class, at) in [("2026-03-05T06-00-00Z-aaaaaa", 1, "rate_limit", "2026-03-05T06:00:01.000Z"), ("2026-03-06T06-00-00Z-bbbbbb", 1, "rate_limit", "2026-03-06T06:00:01.000Z"), ("2026-03-06T07-00-00Z-cccccc", 2, "unauthenticated", "2026-03-06T07:00:01.000Z")] {
        let event = json!({ "ts": at, "seq": 3, "kind": "backend.refused", "job": "a", "step": "ask", "attempt": attempt, "class": class, "status_code": 429, "message": "занято" });
        home.write(&format!(".burnex/runs/key1/{run}/events.ndjson"), &format!("не json backend.refused\n{event}\n"));
        let spent = json!({ "tokens_in": 1, "tokens_out": 1, "cache_read": 0, "cache_write": 0, "billable_tokens": 2, "wallclock_ms": 5 });
        let attempts = json!([{ "attempt": 1, "backend": "codex", "billable_tokens": 2, "wallclock_ms": 5 }]);
        home.write(&format!(".burnex/runs/key1/{run}/usage.json"), &json!({ "run_id": run, "total": spent, "unreported": [], "jobs": { "a": { "billable_tokens": 2, "wallclock_ms": 5, "steps": { "ask": { "billable_tokens": 2, "wallclock_ms": 5, "attempts": attempts } } } } }).to_string());
    }
    let (ours, theirs) = (home.rust(), home.node());
    let compare = |what: &str| agree(what, &ours.get("/api/system"), &theirs.get("/api/system"), plain_system);
    let view = compare("здоровье");
    let backend = |view: &Value, name: &str| view["backends"].as_array().unwrap().iter().find(|backend| backend["id"] == name).unwrap().clone();
    assert_eq!(backend(&view, "codex")["refusals"][0]["at"], "2026-03-06T06:00:01.000Z", "{view}");
    assert_eq!(backend(&view, "codex")["commandState"]["path"], json!(home.path("other/codex")));
    assert_eq!(backend(&view, "claude")["commandState"]["status"], "missing");
    assert_eq!(backend(&view, "codex")["probe"]["status"], "not-probed");
    assert_eq!(view["unattributedRefusals"][0]["class"], "unauthenticated");
    assert!(view["unpriced"]["models"].as_array().unwrap().iter().any(|model| model["model"] == "no-such"), "{view}");

    // Агент автозапуска загружен и держит этот самый процесс.
    let own = ours.get("/api/system").json();
    assert_eq!(own["daemon"]["pid"], ours.pid());
    assert_eq!(own["daemon"]["port"], ours.port);
    home.stub("launchctl", &format!("echo '\tpid = {}'", ours.pid()));
    compare("с агентом");
    let own = ours.get("/api/system").json();
    assert_eq!((&own["daemon"]["underLaunchd"], &own["autostart"]["thisDaemon"]), (&json!(true), &json!(true)));

    // Ошибка в настройках: о демоне известно всё, о бэкендах — причина; прогоны не пустеют.
    home.write(".burnex/config.yml", "version: 1\nnonsense: 1\n");
    // Node до перезапуска держит прежний состав, Rust называет причину сразу.
    let broken = ours.get("/api/system").json();
    let reason = "Конфигурация не соответствует схеме: неизвестный ключ nonsense";
    assert_eq!((&broken["backendsError"], &broken["backends"], &broken["daemon"]["pid"]), (&json!(reason), &json!([]), &json!(ours.pid())));
    for target in ["/api/settings", "/api/models"] {
        let answer = ours.get(target);
        assert_eq!((answer.status, answer.json()), (500, json!({ "error": reason })), "{target}");
    }
    assert!(!ours.get("/api/overview").json()["projects"].as_array().unwrap().is_empty());
}

#[test]
fn models_are_probed_once_and_look_the_same() {
    let home = Home::new();
    home.write(".burnex/config.yml", PLUGINS);
    home.stub("claude", "echo claude >> \"$HOME/calls\"\nprintf '%s\\n' \"Usage: claude\" \"  --model <model>   Model for the session. Provide an alias (e.g. 'sonnet' or\" \"                    'opus') or a model's full name (e.g. 'claude-x-4.5').\" \"  --other 'not-this'\"");
    home.stub("codex", r#"test "$1 $2" = 'debug models' || exit 3
cat <<'JSON'
{"models":[{"slug":"b","visibility":"list","priority":2,"display_name":" B "},{"slug":"hidden","visibility":"hide"},{"slug":"a","visibility":"list","priority":1,"description":"Первая","default_reasoning_level":"high","supported_reasoning_levels":[{"effort":"high","description":"много"},{"effort":"high"},{"effort":"low"},5]},{"slug":"c","visibility":"list"},{"slug":"a","visibility":"list","priority":9}]}
JSON"#);
    home.stub("cursor-agent", "printf '%s\\n' 'Available models' 'auto - Auto (current)' 'gpt-5 - GPT-5 (Default)' 'auto - Again' 'bad name - x'");
    let (ours, theirs) = (home.rust(), home.node());
    let compare = |what: &str, target: &str| agree(what, &ours.get(target), &theirs.get(target), |_| {});
    let view = compare("модели", "/api/models");
    assert_eq!(view["backends"]["claude"]["models"], json!([{ "name": "sonnet" }, { "name": "opus" }, { "name": "claude-x-4.5" }]));
    assert_eq!(view["backends"]["codex"]["models"][0]["efforts"], json!([{ "name": "high", "description": "много" }, { "name": "low" }]));
    assert_eq!(view["backends"]["cursor-agent"]["models"], json!([{ "name": "auto", "label": "Auto" }, { "name": "gpt-5", "label": "GPT-5" }]));
    assert_eq!(view["backends"]["copilot"], json!({ "status": "unsupported" }));
    assert_eq!(home.read("calls").lines().count(), 2, "по пробе на сервер");

    // Исход держится и виден экрану здоровья; обновление спрашивает CLI заново.
    home.stub("claude", "echo claude >> \"$HOME/calls\"\necho 'не вошли' >&2\nexit 2");
    home.stub("codex", "echo мусор");
    fs::remove_file(home.path("stubs/cursor-agent")).unwrap();
    assert_eq!(compare("удержанное", "/api/models"), view);
    let fresh = compare("обновлённое", "/api/models?refresh=1");
    assert_eq!(fresh["backends"]["claude"], json!({ "status": "failed", "message": "не вошли" }));
    assert_eq!(fresh["backends"]["codex"], json!({ "status": "unparsed" }));
    assert_eq!(fresh["backends"]["cursor-agent"]["status"], "not_installed");
    assert_eq!(home.read("calls").lines().count(), 4);
    agree("здоровье после проб", &ours.get("/api/system"), &theirs.get("/api/system"), plain_system);
}

/// Проверка обновления на обоих серверах; исход сверяется без времени.
fn checked(ours: &Server, theirs: &Server) -> Value {
    agree("проверка обновления", &ours.get("/api/system/update?refresh=1"), &theirs.get("/api/system/update?refresh=1"), |view| blank(view, &["checkedAt"]))
}

#[test]
fn update_check_follows_the_installation() {
    let home = Home::new();
    let (ours, theirs) = (home.rust(), home.node());
    let origin = home.path("origin");
    fs::create_dir_all(&origin).unwrap();
    git(&origin, &["init", "-q"]);
    git(&origin, &["commit", "-q", "--allow-empty", "-m", "a"]);

    let managed = |reference: &str, repo: &str| json!({ "method": "managed", "repo": repo, "ref": reference, "version": "1.0.0", "releases_dir": home.path(".burnex/releases") }).to_string();
    let repo = origin.to_string_lossy().into_owned();
    home.write(".burnex/install.json", &managed("v1.0.0", &repo));
    assert_eq!(checked(&ours, &theirs)["check"]["status"], "no-tags");
    for tag in ["v0.9.0", "v0.10.0", "v0.11.0-rc.1"] {
        git(&origin, &["tag", tag]);
    }
    assert_eq!(checked(&ours, &theirs)["check"], json!({ "status": "available", "current": "v1.0.0", "latest": "v0.10.0" }));
    // Без `refresh` — удержанный исход.
    let held = agree("удержание", &ours.get("/api/system/update"), &theirs.get("/api/system/update"), |view| blank(view, &["checkedAt"]));
    assert_eq!(held["held"], true);
    home.write(".burnex/install.json", &managed("v0.10.0", &repo));
    assert_eq!(checked(&ours, &theirs)["check"], json!({ "status": "up-to-date", "version": "1.0.0" }));
    home.write(".burnex/install.json", &managed("main", &home.path("nowhere").to_string_lossy()));
    assert_eq!(checked(&ours, &theirs)["check"]["status"], "unknown");

    let clone = home.path("clone");
    git(&home.path(""), &["clone", "-q", &repo, "clone"]);
    home.write(".burnex/install.json", &json!({ "method": "checkout", "dir": clone }).to_string());
    assert_eq!(checked(&ours, &theirs)["check"]["status"], "up-to-date");
    git(&origin, &["commit", "-q", "--allow-empty", "-m", "b"]);
    assert_eq!(checked(&ours, &theirs)["check"]["commits"], 1);
    home.write("clone/dirty", "x");
    assert_eq!(checked(&ours, &theirs)["check"]["status"], "blocked");
    fs::remove_file(clone.join("dirty")).unwrap();
    git(&clone, &["checkout", "-q", "--detach"]);
    assert_eq!(checked(&ours, &theirs)["check"]["status"], "blocked");
    git(&clone, &["checkout", "-q", "-b", "alone"]);
    assert_eq!(checked(&ours, &theirs)["check"]["status"], "unknown");

    home.write(".burnex/install.json", &json!({ "method": "npm", "package": "burnex" }).to_string());
    assert_eq!(checked(&ours, &theirs)["check"]["status"], "unknown");
    home.stub("npm", "test \"$*\" = 'view burnex version' && echo 99.0.0");
    assert_eq!(checked(&ours, &theirs)["check"]["latest"], "99.0.0");
    home.stub("npm", "echo 0.0.0-rc.1");
    assert_eq!(checked(&ours, &theirs)["check"]["status"], "up-to-date");

    home.write(".burnex/install.json", "{}");
    assert!(checked(&ours, &theirs)["error"].as_str().unwrap().contains("method"));
}

#[test]
fn maintenance_runs_detached_and_one_at_a_time() {
    let home = Home::new();
    // Установка релизами: действие идёт через `current/bin/burnex`, здесь это заглушка.
    let releases = home.path(".burnex/releases");
    home.program(".burnex/releases/r1/bin/burnex", "echo \"делаю $*\"\nwhile test -e \"$HOME/hold\"; do sleep 0.05; done\nexit 3");
    home.write(".burnex/releases/r1/package.json", "{\"version\":\"1.0.0\"}");
    home.write(".burnex/releases/r1/dist/src/bin.js", "");
    std::os::unix::fs::symlink("r1", releases.join("current")).unwrap();
    home.write(".burnex/install.json", &json!({ "method": "managed", "repo": "r", "ref": "v1.0.0", "version": "1.0.0", "releases_dir": releases }).to_string());
    home.write("hold", "");
    let server = home.rust_from(&releases.join("r1/dist/src/bin.js"));
    let theirs = home.node();

    for (ours, method, target, body) in [(&server, "POST", "/api/system/autostart", "{\"enabled\":1}"), (&server, "POST", "/api/system/autostart", "x"), (&server, "GET", "/api/system/log?kind=other", ""), (&server, "GET", "/api/system/log", "")] {
        let answer = agree(target, &ours.own(method, target, body), &theirs.own(method, target, body), |_| {});
        assert!(answer["error"].is_string());
    }
    for target in ["/api/system/update", "/api/system/autostart", "/api/projects/pick"] {
        assert_eq!(server.send("POST", target, "Origin: https://example.com\r\n", "{\"enabled\":true}").status, 403, "{target}");
    }
    assert!(!home.path(".burnex/update.log").exists());

    let started = server.own("POST", "/api/system/update", "");
    assert_eq!((started.status, started.json()), (202, json!({ "log": home.path(".burnex/update.log") })));
    let log = |kind: &str| server.get(&format!("/api/system/log?kind={kind}")).json();
    wait("вывода обновления", || log("update")["lines"].as_array().unwrap().iter().any(|line| line == "делаю update").then_some(()));
    assert_eq!(log("update")["run"]["running"], true);
    let busy = server.own("POST", "/api/system/autostart", "{\"enabled\":true}");
    assert_eq!((busy.status, busy.json()), (409, json!({ "error": "Another maintenance action is still running: update" })));
    fs::remove_file(home.path("hold")).unwrap();
    wait("конца обновления", || (log("update")["run"]["running"] == false).then_some(()));
    assert_eq!(log("update")["run"]["exitCode"], 3);

    for (enabled, expected) in [(true, "делаю up --install"), (false, "делаю down --uninstall")] {
        assert_eq!(server.own("POST", "/api/system/autostart", &json!({ "enabled": enabled }).to_string()).status, 202);
        wait("конца действия", || (log("autostart")["run"]["running"] == false).then_some(()));
        assert!(log("autostart")["lines"].as_array().unwrap().iter().any(|line| line == expected), "{}", log("autostart"));
    }

    home.write(".burnex/install.json", "{}");
    let refused = agree("способ не определён", &server.own("POST", "/api/system/update", ""), &theirs.own("POST", "/api/system/update", ""), |_| {});
    assert!(refused["error"].is_string());
}

#[test]
fn secrets_are_checked_without_showing_values() {
    let home = Home::new();
    home.write(".burnex/config.yml", "version: 1\nbackends:\n  claude:\n    credentials:\n      KEY: { provider: env-file, file: ./keys.env, key: K }\n      CHAIN: { provider: keychain, service: svc, account: ok }\n");
    home.write(".burnex/keys.env", "K='hidden-value-1'\n");
    home.write("project/secrets.env", "GOOD=hidden-value-2\nSHORT=abc\nEMPTY=\nTOKEN=hidden-value-3\n");
    home.stub("security", "case \"$*\" in\n  'find-generic-password -a ok -s svc -w') echo hidden-value-4;;\n  *'-a lines '*) printf 'hidden-value-5\\nsecond';;\n  *'-a none '*) echo hidden-value-6 >&2; exit 44;;\n  *'-a slow '*) exec sleep 30;;\n  *) echo hidden-value-7 >&2; exit 51;;\nesac");
    let chain = |account: &str| format!("{{ provider: keychain, service: svc, account: {account} }}");
    let declared = [
        ("good", "{ provider: env-file, file: ./secrets.env, key: GOOD }".to_string()),
        ("by-env", "{ provider: env-file, env: TOKEN, file: ./secrets.env }".to_string()),
        ("short", "{ provider: env-file, file: ./secrets.env, key: SHORT }".to_string()),
        ("empty", "{ provider: env-file, file: ./secrets.env, key: EMPTY }".to_string()),
        ("no-key", "{ provider: env-file, file: ./secrets.env, key: NOPE }".to_string()),
        ("no-file", "{ provider: env-file, file: ../nope.env }".to_string()),
        ("bad", "{ provider: env-file, key: '', path: x }".to_string()),
        ("typed", "{ provider: env-file, file: 5 }".to_string()),
        ("vault", "{ provider: vault }".to_string()),
        ("chain", chain("ok")),
        ("chain-lines", chain("lines")),
        ("chain-none", chain("none")),
        ("chain-slow", chain("slow")),
        ("chain-other", chain("other")),
        ("chain-bad", "{ provider: keychain, service: svc }".to_string()),
    ];
    let secrets: String = declared.iter().map(|(name, entry)| format!("  {name}: {entry}\n")).collect();
    home.write("project/burnex.yml", &format!("version: 1\nkind: pipeline\nname: p\nsecrets:\n{secrets}jobs:\n  a:\n    steps:\n      - {{ id: go, run: [make], secrets: [good, short] }}\n"));
    home.write("broken/.burnex/config.yml", "nonsense: 1\n");
    home.write(".burnex/runs/added-projects.json", &json!({ "key1": { "path": home.path("project") }, "key2": { "path": home.path("broken") } }).to_string());

    let (ours, theirs) = (home.rust(), home.node());
    let (answer, expected) = (ours.get("/api/secrets"), theirs.get("/api/secrets"));
    assert!(!answer.body.contains("hidden-value"), "{}", answer.body);
    let view = agree("секреты", &answer, &expected, |view| blank(view, &["generatedAt"]));
    let status = |name: &str| view["projects"][0]["secrets"].as_array().unwrap().iter().find(|secret| secret["name"] == name).unwrap()["status"].clone();
    for (name, expected) in [("good", "resolved"), ("by-env", "resolved"), ("chain", "resolved"), ("short", "not-found"), ("chain-lines", "not-found"), ("chain-none", "not-found"), ("chain-slow", "provider-unavailable"), ("vault", "provider-unavailable")] {
        assert_eq!(status(name), expected, "{name}");
    }
    assert_eq!(view["projects"][0]["credentials"][0]["status"], "resolved");
    assert_eq!(view["projects"][1]["providers"], json!([]));
}

#[test]
fn folder_is_picked_on_the_machine_of_the_daemon() {
    let home = Home::new();
    home.write("other/.burnex/config.yml", "version: 1\n");
    let (ours, theirs) = (home.rust(), home.node());
    let compare = |what: &str| {
        let pick = |server: &Server| {
            home.write(".burnex/runs/added-projects.json", "{}");
            server.own("POST", "/api/projects/pick", "")
        };
        agree(what, &pick(&ours), &pick(&theirs), |view| {
            blank(view, &["generatedAt"]);
            if view["projects"][0].is_object() {
                blank(&mut view["projects"][0], &["addedAt"]);
            }
        })
    };
    assert_eq!(compare("отмена")["canceled"], true);
    home.stub("osascript", "echo");
    assert_eq!(compare("пустой выбор")["canceled"], true);
    home.stub("osascript", &format!("test \"$1\" = -e && echo '{}/'", home.path("other").display()));
    let view = compare("выбор");
    assert_eq!((&view["projects"][0]["path"], view.get("canceled")), (&json!(home.path("other")), None));
    home.stub("osascript", "echo /nowhere/at/all");
    assert!(compare("нет папки")["error"].is_string());
    fs::remove_file(home.path("stubs/osascript")).unwrap();
}
