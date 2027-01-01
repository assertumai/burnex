//! Пакеты через настоящую команду `burnex`: согласие на права и на код вне песочницы,
//! отключение встроенных пакетов.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

struct Bed(tempfile::TempDir);

impl Bed {
    fn new() -> Self {
        let bed = Self(tempfile::tempdir().unwrap());
        fs::create_dir_all(bed.project().join(".burnex")).unwrap();
        fs::write(bed.project().join(".burnex/config.yml"), "version: 1\n").unwrap();
        bed
    }

    fn project(&self) -> PathBuf {
        self.0.path().join("project")
    }

    fn command(&self, args: &[&str]) -> Command {
        let bin = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../dist/src/bin.js").canonicalize().expect("соберите движок командой `npm run build`");
        let mut command = Command::new(env!("CARGO_BIN_EXE_burnex"));
        command.args(args).current_dir(self.project()).env_clear().env("PATH", std::env::var_os("PATH").unwrap_or_default()).env("HOME", self.0.path()).env("BURNEX_NODE_BIN", bin).env("BURNEX_EXECUTOR", "rust").stdin(Stdio::null());
        command
    }

    /// Код завершения и вся печать.
    fn burnex(&self, args: &[&str]) -> (i32, String) {
        let output = self.command(args).output().unwrap();
        (output.status.code().unwrap(), format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr)))
    }
}

#[test]
fn installed_code_outside_the_sandbox_waits_for_its_own_flag() {
    let bed = Bed::new();
    let source = bed.0.path().join("source/tools");
    fs::create_dir_all(source.join("steps/hello")).unwrap();
    fs::write(source.join("package.yml"), "version: 1\nkind: package\nname: tools\ndescription: Чужой\npackage_version: 1.0.0\n").unwrap();
    fs::write(source.join("steps/hello/step.yml"), "version: 1\nkind: step\nname: hello\ndescription: Привет\nfile: ./go.sh\n").unwrap();
    fs::write(source.join("steps/hello/go.sh"), "#!/bin/bash\ntouch \"$HOME/ran\"\n").unwrap();
    fs::write(bed.project().join("pipeline.yml"), "version: 1\nkind: pipeline\nname: one\njobs: { only: { steps: [{ id: go, uses: hello }] } }\n").unwrap();
    let ran = || bed.0.path().join("ran").exists();

    // Согласие на права кода вне песочницы не касается.
    let (code, printed) = bed.burnex(&["install", source.to_str().unwrap(), "--yes"]);
    assert_eq!(code, 1, "{printed}");
    assert!(printed.contains("вне песочницы: steps") && printed.contains("package enable tools --allow-native"), "{printed}");
    let (code, printed) = bed.burnex(&["run", "pipeline.yml"]);
    assert_eq!(code, 2, "{printed}");
    assert!(!ran());

    let (code, printed) = bed.burnex(&["package", "enable", "tools", "--allow-native"]);
    assert_eq!(code, 0, "{printed}");
    let (code, printed) = bed.burnex(&["run", "pipeline.yml"]);
    assert_eq!(code, 0, "{printed}");
    assert!(ran());

    // Отключённый пакет шага не даёт.
    assert_eq!(bed.burnex(&["package", "disable", "tools"]).0, 0);
    let (code, printed) = bed.burnex(&["run", "pipeline.yml"]);
    assert_eq!(code, 2, "{printed}");
    assert!(printed.contains("отключён"), "{printed}");
}

/// Каталог последнего прогона.
fn last_run(bed: &Bed) -> PathBuf {
    let key = fs::read_dir(bed.0.path().join(".burnex/runs")).unwrap().flatten().map(|entry| entry.path()).find(|path| path.is_dir()).unwrap();
    let mut runs: Vec<PathBuf> = fs::read_dir(key).unwrap().flatten().map(|entry| entry.path()).filter(|path| path.is_dir() && !path.is_symlink()).collect();
    runs.sort_by_key(|run| fs::metadata(run.join("run.json")).and_then(|meta| meta.modified()).unwrap());
    runs.pop().unwrap()
}

/// Проверка, агент, источник секретов и событие о конце прогона — из одного пакета.
#[test]
fn run_uses_every_engine_part_of_a_package() {
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/helper");
    assert!(Command::new("cargo").args(["build", "--quiet", "--release", "--target", "wasm32-wasip2"]).current_dir(&source).status().unwrap().success());
    let bed = Bed::new();
    let package = bed.project().join(".burnex/packages/helper");
    fs::create_dir_all(&package).unwrap();
    fs::write(package.join("package.yml"), fs::read_to_string(source.join("package.yml")).unwrap().replace("probe/done", "pipelines/run-finished")).unwrap();
    fs::copy(source.join("target/wasm32-wasip2/release/helper.wasm"), package.join("helper.wasm")).unwrap();
    let pipeline = |body: &str| fs::write(bed.project().join("pipeline.yml"), format!("version: 1\nkind: pipeline\nname: one\n{body}\n")).unwrap();
    let read = |path: &str| fs::read_to_string(last_run(&bed).join(path)).unwrap_or_else(|error| panic!("{path}: {error}"));
    let run = || bed.burnex(&["run", "pipeline.yml"]);

    let check = "jobs: { only: { steps: [{ id: go, run: echo слово, expect: [{ check: helper/short, with: { max: 5 } }] }] } }";
    pipeline(check);
    let (code, printed) = run();
    assert!(code == 2 && printed.contains("Проверка helper/short") && printed.contains("отключён"), "{code} {printed}");
    let (code, printed) = bed.burnex(&["package", "enable", "helper", "--yes"]);
    assert!(code == 0 && printed.contains("с вашими правами: sh") && printed.contains("события: pipelines/run-finished"), "{printed}");

    let (code, printed) = run();
    assert_eq!(code, 0, "{printed}");
    let (_, heard) = bed.burnex(&["package", "helper", "heard"]);
    assert!(heard.starts_with("pipelines/run-finished: ") && heard.contains(r#""status":"success""#), "{heard}");
    pipeline(&check.replace("max: 5", "max: 2"));
    assert_eq!(run().0, 1);
    let verdict: serde_json::Value = serde_json::from_str(&read("jobs/only/steps/01-go/expect.json")).unwrap();
    assert_eq!((&verdict["results"][0]["predicate"], &verdict["results"][0]["detail"]), (&"check".into(), &"вывод длиной 5 при пределе 2".into()));
    pipeline(&check.replace("helper/short", "helper/absent"));
    let (code, printed) = run();
    assert!(code == 2 && printed.contains("Объявлены: short"), "{code} {printed}");

    // Значение доходит до шага, а в журнал — нет.
    pipeline("secrets: { key: { provider: helper/vault, env: KEY, entry: ключ } }\njobs: { only: { steps: [{ id: go, secrets: [key], run: 'echo \"$KEY\" > \"$HOME/seen\"; echo \"$KEY\"' }] } }");
    let (code, printed) = run();
    assert_eq!(code, 0, "{printed}");
    assert_eq!(fs::read_to_string(bed.0.path().join("seen")).unwrap(), "значение-ключ\n");
    assert_eq!(read("jobs/only/steps/01-go/stdout.log"), "***\n");
    pipeline("secrets: { key: { provider: helper/vault, env: KEY } }\njobs: { only: { steps: [{ id: go, secrets: [key], run: 'true' }] } }");
    let (code, printed) = run();
    assert!(code == 2 && printed.contains("нужен параметр entry"), "{code} {printed}");

    let agent = "jobs: { only: { steps: [{ id: go, agent: helper/echo, prompt: привет, expect: [{ matches: привет }] }] } }";
    pipeline(agent);
    let (code, printed) = run();
    assert_eq!(code, 0, "{printed}");
    let usage: serde_json::Value = serde_json::from_str(&read("usage.json")).unwrap();
    assert!(usage.to_string().contains(r#""tokens_in":7"#), "{usage}");
    // Программу, которой нет в правах, агент не запустит.
    pipeline(&agent.replace("prompt:", "model: foreign, prompt:"));
    let (code, printed) = run();
    assert_eq!(code, 1, "{printed}");
    assert!(read("jobs/only/steps/01-go/stderr.log").contains("permissions.programs"));
}

/// Шаг, код которого лежит в компоненте пакета, прогон исполняет в песочнице. Согласие дано
/// пакету проекта, а работа идёт в отдельном дереве: проект у шага остаётся прежним.
#[test]
fn pipeline_runs_a_sandboxed_step_of_a_project_package() {
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/probe");
    assert!(Command::new("cargo").args(["build", "--quiet", "--release", "--target", "wasm32-wasip2"]).current_dir(&source).status().unwrap().success());
    let bed = Bed::new();
    let package = bed.project().join(".burnex/packages/probe");
    let step = package.join("steps/same");
    fs::create_dir_all(&step).unwrap();
    fs::copy(source.join("package.yml"), package.join("package.yml")).unwrap();
    fs::copy(source.join("target/wasm32-wasip2/release/probe.wasm"), package.join("probe.wasm")).unwrap();
    let manifest = "version: 1\nkind: step\nname: same\ndescription: Вернуть вход\nwasm: true\nparams: { type: object, properties: { word: { type: string, default: тест } } }\n";
    fs::write(step.join("step.yml"), manifest).unwrap();
    fs::write(step.join("out.json"), r#"{"type":"object","required":["word"]}"#).unwrap();
    fs::write(step.join("step.yml"), format!("{manifest}output_schema: ./out.json\n")).unwrap();
    fs::write(bed.project().join("pipeline.yml"), "version: 1\nkind: pipeline\nname: one\nworkspace: { mode: worktree }\njobs: { only: { steps: [{ id: go, uses: same, with: { word: привет } }] } }\n").unwrap();
    for args in [&["init", "-q"][..], &["add", "-A"], &["-c", "user.name=t", "-c", "user.email=t@example.com", "commit", "-q", "-m", "init"]] {
        assert!(Command::new("git").args(args).current_dir(bed.project()).env("GIT_CONFIG_GLOBAL", "/dev/null").env("GIT_CONFIG_NOSYSTEM", "1").status().unwrap().success());
    }

    // Без согласия шага нет, с согласием на права он работает: код вне песочницы пакет не несёт.
    let (code, printed) = bed.burnex(&["run", "pipeline.yml"]);
    assert!(code == 2 && printed.contains("probe (проект) отключён"), "{code} {printed}");
    let (code, printed) = bed.burnex(&["package", "enable", "probe", "--yes"]);
    assert_eq!(code, 0, "{printed}");
    let (code, printed) = bed.burnex(&["run", "pipeline.yml"]);
    assert_eq!(code, 0, "{printed}");
    let runs = bed.0.path().join(".burnex/runs");
    let key = fs::read_dir(&runs).unwrap().flatten().map(|entry| entry.path()).find(|path| path.is_dir()).unwrap();
    let run = fs::read_dir(key).unwrap().flatten().map(|entry| entry.path()).find(|path| path.is_dir() && !path.is_symlink()).unwrap();
    let output: serde_json::Value = serde_json::from_str(&fs::read_to_string(run.join("jobs/only/steps/01-go/output.json")).unwrap()).unwrap();
    assert_eq!(output["word"], "привет");

    // Команда пакета: параметры приходят ей документом, сокращение задаёт пользователь.
    let word = |args: &[&str]| -> String {
        let (code, printed) = bed.burnex(args);
        assert_eq!(code, 0, "{args:?}: {printed}");
        printed
    };
    assert_eq!(word(&["package", "probe", "ok"]), "пакет отвечает\n");
    word(&["alias", "set", "p", "probe"]);
    assert_eq!(word(&["p", "ok"]), "пакет отвечает\n");
    assert!(word(&["alias", "list"]).contains("p → probe"));
    for taken in ["run", "package", "serve"] {
        let (code, printed) = bed.burnex(&["alias", "set", taken, "probe"]);
        assert!(code == 1 && printed.contains("занято"), "{taken}: {printed}");
    }
    let (code, printed) = bed.burnex(&["p", "ok", "вход", "--лишнее"]);
    assert!(code == 1 && printed.contains("либо одной строкой"), "{printed}");
    word(&["alias", "remove", "p"]);
    assert_eq!(bed.burnex(&["p", "ok"]).0, 1);

    // Шаг, которого манифест пакета не объявляет, — отказ до начала прогона.
    fs::write(package.join("package.yml"), fs::read_to_string(source.join("package.yml")).unwrap().replace("same: Вернуть", "other: Вернуть")).unwrap();
    let (code, printed) = bed.burnex(&["run", "pipeline.yml"]);
    assert!(code == 2 && printed.contains("не объявляет шаг same"), "{code} {printed}");
}
