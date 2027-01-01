//! Командная строка целиком: настоящий исполняемый файл и отдельный домашний каталог.

use std::path::{Path, PathBuf};
use std::process::Command;

struct Run {
    code: i32,
    out: String,
    err: String,
}

fn burnex(home: &Path, args: &[&str]) -> Run {
    let output = Command::new(env!("CARGO_BIN_EXE_burnex"))
        .args(args)
        .env("BURNEX_HOME", home)
        // Без неё программа нашла бы движок этого чекаута сама.
        .env("BURNEX_NODE_BIN", home.join("no-engine/bin.js"))
        .current_dir(home)
        .output()
        .unwrap();
    Run { code: output.status.code().unwrap(), out: String::from_utf8(output.stdout).unwrap(), err: String::from_utf8(output.stderr).unwrap() }
}

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..").canonicalize().unwrap()
}

#[test]
fn shipped_example_package_of_version_1_works() {
    let home = tempfile::tempdir().unwrap();
    let hello = repo().join("examples/packages/hello");
    let added = burnex(home.path(), &["package", "add", hello.to_str().unwrap()]);
    assert_eq!(added.code, 0, "{}", added.err);
    assert!(added.out.contains("Пакет «hello» добавлен: работает"));

    let list = burnex(home.path(), &["package", "list"]);
    assert!(list.out.lines().any(|line| line.starts_with("hello") && line.contains("добавленный") && line.ends_with("работает")));
    assert!(list.out.lines().any(|line| line.starts_with("pipelines") && line.contains("встроенный")));

    let help = burnex(home.path(), &["package", "hello", "--help"]);
    assert!(help.out.contains("hello 0.1.0") && help.out.contains("Команд нет."));
}

/// Поставка рядом с программой находится без переменной и без `node` в PATH.
#[test]
fn shipped_resources_are_found_next_to_the_program() {
    let home = tempfile::tempdir().unwrap();
    let release = home.path().join("release");
    for dir in ["bin", "src", "dist/src"] {
        std::fs::create_dir_all(release.join(dir)).unwrap();
    }
    for part in ["src/builtin", "schema"] {
        std::os::unix::fs::symlink(repo().join(part), release.join(part)).unwrap();
    }
    std::fs::copy(env!("CARGO_BIN_EXE_burnex"), release.join("bin/burnex")).unwrap();
    std::fs::write(release.join("package.json"), "{}").unwrap();
    std::fs::write(release.join("dist/src/bin.js"), "").unwrap();
    // Лаунчер — ссылка: корень ищется от настоящего места программы.
    std::os::unix::fs::symlink(release.join("bin/burnex"), home.path().join("launcher")).unwrap();
    std::fs::create_dir(home.path().join("project")).unwrap();
    std::fs::write(home.path().join("project/burnex.yml"), "version: 1\nkind: pipeline\nname: p\njobs:\n  a:\n    steps:\n      - id: s\n        run: [echo, ok]\n").unwrap();
    let output = Command::new(home.path().join("launcher")).args(["run", "--quiet"]).env_clear().env("HOME", home.path()).env("PATH", "/usr/bin:/bin").current_dir(home.path().join("project")).output().unwrap();
    assert!(output.status.success(), "{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
}

#[test]
fn builtin_package_can_be_disabled_and_returned_by_the_kernel() {
    let home = tempfile::tempdir().unwrap();
    let missing = burnex(home.path(), &["lint"]);
    assert_eq!(missing.code, 2);
    assert!(missing.err.contains("BURNEX_NODE_BIN"), "{}", missing.err);

    assert_eq!(burnex(home.path(), &["package", "disable", "pipelines"]).code, 0);
    let off = burnex(home.path(), &["run", "x.yml"]);
    assert!(off.err.contains("пакет «pipelines» отключён. Включить: burnex package enable pipelines"), "{}", off.err);
    assert_eq!(burnex(home.path(), &["package", "enable", "pipelines"]).code, 0);
    assert!(burnex(home.path(), &["run"]).err.contains("BURNEX_NODE_BIN"));
    assert!(burnex(home.path(), &["nonsense"]).err.contains("нет команды «nonsense»"));
}

#[test]
fn package_with_code_asks_for_consent_and_must_load() {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path().join("packages/gh");
    std::fs::create_dir_all(&dir).unwrap();
    let manifest = "version: 2\nkind: package\nname: gh\ndescription: GitHub\npackage_version: 0.1.0\nwasm: gh.wasm\npermissions: { connections: [github] }\ncommands: { whoami: Аккаунт }\n";
    std::fs::write(dir.join("package.yml"), manifest).unwrap();

    let asked = burnex(home.path(), &["package", "enable", "gh"]);
    assert_eq!(asked.code, 1);
    assert!(asked.out.contains("сеть через подключения: github") && asked.out.contains("--yes"));
    // Согласие дано, но компонента нет: пакет не включается.
    let unbuilt = burnex(home.path(), &["package", "enable", "gh", "--yes"]);
    assert!(unbuilt.err.contains("пакет «gh» не включён") && unbuilt.err.contains("не собран"), "{}", unbuilt.err);
    let json: serde_json::Value = serde_json::from_str(&burnex(home.path(), &["package", "list", "--json"]).out).unwrap();
    let gh = json["packages"].as_array().unwrap().iter().find(|package| package["name"] == "gh").unwrap();
    assert_eq!(gh["status"], "disabled");
}

#[test]
fn connection_is_created_by_command_without_editing_files() {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path().join("packages/gh");
    std::fs::create_dir_all(&dir).unwrap();
    let manifest = "version: 2\nkind: package\nname: gh\ndescription: GitHub\npackage_version: 0.1.0\npermissions: { connections: [github] }\n";
    std::fs::write(dir.join("package.yml"), manifest).unwrap();
    std::fs::write(dir.join("integration.yml"), "service: github\nhosts: [api.github.com]\n").unwrap();

    assert!(burnex(home.path(), &["connection", "list"]).out.contains("Подключений нет"));
    let unapproved = burnex(home.path(), &["connection", "add", "gh", "--env", "GH_TOKEN"]);
    assert!(unapproved.out.contains("  api.github.com") && unapproved.err.contains("адреса не одобрены"), "{}{}", unapproved.out, unapproved.err);
    let added = burnex(home.path(), &["connection", "add", "gh", "--env", "GH_TOKEN", "--yes"]);
    assert!(added.out.contains("Подключение «github» создано"), "{}{}", added.out, added.err);
    let list = burnex(home.path(), &["connection", "list"]);
    assert_eq!(list.out.trim(), "github: api.github.com; токен в переменной GH_TOKEN; пакеты: gh");

    assert_eq!(burnex(home.path(), &["connection", "revoke", "github", "gh"]).code, 0);
    assert!(burnex(home.path(), &["connection", "list"]).out.trim().ends_with("пакеты:"));
    assert!(burnex(home.path(), &["connection", "grant", "jira", "gh"]).err.contains("не просит подключение «jira»"));
    assert_eq!(burnex(home.path(), &["connection", "remove", "github"]).code, 0);
    assert!(burnex(home.path(), &["connection", "list"]).out.contains("Подключений нет"));
}

/// Новый пакет приходит без `Cargo.lock`; тест берёт закреплённые версии у фикстуры, чтобы не зависеть от свежих выпусков.
fn pin(package: &Path) {
    let lock = std::fs::read_to_string(repo().join("rust/fixtures/probe/Cargo.lock")).unwrap();
    std::fs::write(package.join("Cargo.lock"), lock.replace("name = \"probe\"", &format!("name = \"{}\"", package.file_name().unwrap().to_str().unwrap()))).unwrap();
}

#[test]
fn new_package_is_built_enabled_and_run() {
    let home = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let created = burnex(home.path(), &["package", "new", "my-tool", "--dir", work.path().to_str().unwrap()]);
    assert_eq!(created.code, 0, "{}", created.err);
    assert!(work.path().join("my-tool/AGENTS.md").is_file());
    pin(&work.path().join("my-tool"));
    let built = burnex(home.path(), &["package", "build", "my-tool"]);
    assert_eq!(built.code, 0, "{}{}", built.out, built.err);
    let enabled = burnex(home.path(), &["package", "enable", "my-tool", "--yes"]);
    assert!(enabled.out.contains("ничего: ни сети, ни файлов") && enabled.out.contains("включён: работает"), "{}{}", enabled.out, enabled.err);
    let hello = burnex(home.path(), &["package", "my-tool", "hello", r#"{"name":"мир"}"#]);
    assert_eq!(hello.out.trim(), "привет, мир", "{}", hello.err);
    assert!(burnex(home.path(), &["package", "my-tool", "hello", "{}"]).err.contains("во входе нет поля name"));

    let answers = work.path().join("answers.json");
    std::fs::write(&answers, "[]").unwrap();
    let mocked = burnex(home.path(), &["package", "mock", "my-tool", "hello", r#"{"name":"тест"}"#, answers.to_str().unwrap()]);
    let report: serde_json::Value = serde_json::from_str(mocked.out.trim()).unwrap();
    assert_eq!(report, serde_json::json!({ "ok": true, "output": "привет, тест", "requests": [] }));
}

#[test]
fn package_is_installed_updated_with_new_permission_and_removed() {
    let home = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let dir = work.path().to_str().unwrap();
    assert_eq!(burnex(home.path(), &["package", "new", "my-tool", "--dir", dir]).code, 0);
    let source = work.path().join("my-tool");
    pin(&source);
    assert_eq!(burnex(home.path(), &["package", "build", "my-tool"]).code, 0);
    // Пакет разработчика убран из реестра: дальше он ставится как чужой, из папки.
    assert_eq!(burnex(home.path(), &["package", "remove", "my-tool"]).code, 0);
    assert!(source.join("package.yml").is_file(), "папку разработчика удаление не трогает");

    let installed = burnex(home.path(), &["install", source.to_str().unwrap(), "--yes"]);
    assert!(installed.out.contains("Пакет «my-tool» 0.1.0 установлен") && installed.out.contains("включён: работает"), "{}{}", installed.out, installed.err);
    assert_eq!(burnex(home.path(), &["package", "my-tool", "hello", r#"{"name":"мир"}"#]).out.trim(), "привет, мир");
    assert!(home.path().join("packages/my-tool/package.yml").is_file());
    // Сборка исполняет `build.rs` вне песочницы: поставленный пакет не собирается ни по имени, ни по папке.
    for target in ["my-tool".to_string(), home.path().join("packages/my-tool").to_string_lossy().into_owned()] {
        let refused = burnex(home.path(), &["package", "build", &target]);
        assert!(refused.code != 0 && refused.err.contains("поставлен готовым из внешнего источника"), "{}{}", refused.out, refused.err);
    }

    // Новая версия просит новое право: без согласия пакет не работает.
    let manifest = std::fs::read_to_string(source.join("package.yml")).unwrap();
    let wider = manifest.replace("package_version: 0.1.0", "package_version: 0.2.0") + "permissions:\n  connections: [github]\n";
    std::fs::write(source.join("package.yml"), wider).unwrap();
    let updated = burnex(home.path(), &["install", source.to_str().unwrap()]);
    assert!(updated.out.contains("обновлён: 0.1.0 → 0.2.0") && updated.out.contains("сеть через подключения: github"), "{}{}", updated.out, updated.err);
    assert_ne!(updated.code, 0, "без согласия установка сообщает, что пакет не включён");
    assert!(burnex(home.path(), &["package", "my-tool", "hello", "{}"]).err.contains("ждёт согласия на права"));
    assert_eq!(burnex(home.path(), &["package", "enable", "my-tool", "--yes"]).code, 0);
    assert_eq!(burnex(home.path(), &["package", "my-tool", "hello", r#"{"name":"мир"}"#]).out.trim(), "привет, мир");

    let removed = burnex(home.path(), &["package", "remove", "my-tool"]);
    assert!(removed.out.contains("удалён"), "{}{}", removed.out, removed.err);
    assert!(!home.path().join("packages/my-tool").exists());
    assert!(burnex(home.path(), &["package", "my-tool", "hello", "{}"]).err.contains("нет пакета"));

    // Без маркетплейса ставить из внешних источников нечем.
    assert_eq!(burnex(home.path(), &["package", "disable", "marketplace"]).code, 0);
    assert!(burnex(home.path(), &["install", source.to_str().unwrap()]).err.contains("отключён"));
}

#[test]
fn runs_are_shown_without_the_node_engine() {
    use burnex_journal::{Event, RunManifest, RunStatus, RunWriter};
    use serde_json::json;

    let home = tempfile::tempdir().unwrap();
    let none = burnex(home.path(), &["status"]);
    assert_eq!(none.code, 2);
    assert!(none.err.contains("Прогонов ещё не было"), "{}", none.err);

    // Каталог прогона пишет писатель Rust; движок на Node в этом тесте не участвует.
    let mut writer = RunWriter::create(&home.path().join("runs"), home.path()).unwrap();
    let run_id = writer.paths.dir.file_name().unwrap().to_string_lossy().to_string();
    let manifest: RunManifest = serde_json::from_value(json!({
        "run_id": run_id, "pipeline": "demo", "pipeline_file": "demo.yml", "lock_hash": "0", "project_root": home.path().to_string_lossy(),
        "workspace": { "mode": "cwd" }, "inputs": {}, "git": {}, "backends": {}, "started_at": "2026-12-30T10:00:00.000Z",
    }))
    .unwrap();
    let status: RunStatus = serde_json::from_value(json!({
        "run_id": run_id, "pipeline": "demo", "lock_hash": "0", "status": "success", "workspace": { "mode": "cwd" }, "inputs": {},
        "jobs": [{ "id": "build", "status": "success", "steps": [{ "id": "write", "index": 1, "kind": "run", "key": "k", "status": "success", "attempts": [] }] }],
        "budget": { "tokens_used": 2500, "wallclock_ms": 60000 }, "updated_at": "2026-12-30T10:01:00.000Z",
    }))
    .unwrap();
    writer.write_manifest(&manifest).unwrap();
    writer.write_status(&status).unwrap();
    let (ts, seq) = writer.stamp();
    writer.event(&serde_json::from_value::<Event>(json!({ "ts": ts, "seq": seq, "kind": "job.started", "job": "build" })).unwrap()).unwrap();
    let step = writer.paths.dir.join("jobs/build/steps/01-write");
    std::fs::create_dir_all(&step).unwrap();
    std::fs::write(step.join("stdout.log"), "первая строка\nвторая строка\n").unwrap();
    std::fs::write(step.join("stderr.log"), "").unwrap();

    let short = run_id.rsplit('-').next().unwrap();
    let shown = burnex(home.path(), &["status"]);
    assert_eq!(shown.code, 0, "{}", shown.err);
    assert!(shown.out.starts_with(&format!("прогон {short}  demo  успех\n")), "{}", shown.out);
    assert!(shown.out.contains("  build  успех\n") && shown.out.contains("расход: 2.5k из — токенов, $0.0000 из —, 1m\n"), "{}", shown.out);
    assert_eq!(burnex(home.path(), &["status", "--run", short]).out, shown.out);

    let usage = burnex(home.path(), &["usage", "latest"]);
    assert!(usage.out.contains("расход: 2.5k токенов, 1m, —") && usage.out.contains("сводка расхода ещё не записана"), "{}", usage.out);

    let events = burnex(home.path(), &["logs"]);
    assert!(events.out.contains("\"kind\":\"job.started\""), "{}", events.out);
    // Логов у шага два, поэтому непустой идёт с заголовком, а пустой не показывается.
    let log = burnex(home.path(), &["logs", "latest", "build/write"]).out;
    assert!(log.starts_with("--- ") && log.ends_with("01-write/stdout.log ---\nпервая строка\nвторая строка\n"), "{log}");
    assert!(burnex(home.path(), &["logs", "latest", "build/absent"]).err.contains("Шаг build/absent в прогоне не найден"));

    // Прогон без отметки исполнителя вёл Node: его план возобновления объясняет он же.
    assert!(burnex(home.path(), &["status", "--explain"]).err.contains("BURNEX_NODE_BIN"));
}
