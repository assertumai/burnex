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
        .env_remove("BURNEX_NODE_BIN")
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

#[test]
fn builtin_package_can_be_disabled_and_returned_by_the_kernel() {
    let home = tempfile::tempdir().unwrap();
    let missing = burnex(home.path(), &["status"]);
    assert_eq!(missing.code, 1);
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

#[test]
fn new_package_is_built_enabled_and_run() {
    let home = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let created = burnex(home.path(), &["package", "new", "my-tool", "--dir", work.path().to_str().unwrap()]);
    assert_eq!(created.code, 0, "{}", created.err);
    assert!(work.path().join("my-tool/AGENTS.md").is_file());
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
    assert_eq!(burnex(home.path(), &["package", "build", "my-tool"]).code, 0);
    // Пакет разработчика убран из реестра: дальше он ставится как чужой, из папки.
    assert_eq!(burnex(home.path(), &["package", "remove", "my-tool"]).code, 0);
    assert!(source.join("package.yml").is_file(), "папку разработчика удаление не трогает");

    let installed = burnex(home.path(), &["install", source.to_str().unwrap(), "--yes"]);
    assert!(installed.out.contains("Пакет «my-tool» 0.1.0 установлен") && installed.out.contains("включён: работает"), "{}{}", installed.out, installed.err);
    assert_eq!(burnex(home.path(), &["package", "my-tool", "hello", r#"{"name":"мир"}"#]).out.trim(), "привет, мир");
    assert!(home.path().join("packages/my-tool/package.yml").is_file());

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
