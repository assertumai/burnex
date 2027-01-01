//! Команды `burnex`: печать, код возврата и файлы те же, что у живого движка на Node.
//! У вызова Rust в `PATH` нет `node`: команда, ушедшая движку, провалила бы сравнение.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..").canonicalize().unwrap()
}

/// Временный дом и проект в нём.
struct Bed {
    _root: tempfile::TempDir,
    root: PathBuf,
}

/// Код возврата, stdout, stderr.
type Printed = (Option<i32>, String, String);

impl Bed {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let bed = Self { root: root.path().canonicalize().unwrap(), _root: root };
        fs::create_dir_all(bed.project().join(".burnex")).unwrap();
        fs::create_dir_all(bed.home().join(".burnex")).unwrap();
        bed
    }

    fn home(&self) -> PathBuf {
        self.root.join("home")
    }

    fn project(&self) -> PathBuf {
        self.root.join("project")
    }

    fn write(&self, name: &str, text: &str) {
        let path = self.root.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn call(mut command: Command) -> Printed {
        let output = command.output().unwrap();
        (output.status.code(), String::from_utf8_lossy(&output.stdout).into_owned(), String::from_utf8_lossy(&output.stderr).into_owned())
    }

    fn node(&self, words: &[&str]) -> Printed {
        let bin = repo().join("dist/src/bin.js");
        assert!(bin.exists(), "нет {}: соберите движок командой `npm run build`", bin.display());
        let mut command = Command::new("node");
        command.arg(bin).args(words).current_dir(self.project()).env_clear().env("PATH", std::env::var_os("PATH").unwrap_or_default()).env("HOME", self.home());
        Self::call(command)
    }

    fn rust(&self, words: &[&str]) -> Printed {
        let mut command = Command::new(env!("CARGO_BIN_EXE_burnex"));
        command.args(words).current_dir(self.project()).env_clear().env("PATH", "/usr/bin:/bin").env("HOME", self.home()).env("BURNEX_NODE_BIN", repo().join("dist/src/bin.js"));
        Self::call(command)
    }

    /// Вызвать обе стороны и сверить: вернуть печать.
    fn same(&self, words: &[&str]) -> Printed {
        let (node, rust) = (self.node(words), self.rust(words));
        assert_eq!(node, rust, "{words:?}: слева Node, справа Rust");
        rust
    }

    /// Отказ обеих сторон с кодом 2 и этими словами.
    fn refused(&self, words: &[&str], said: &str) {
        let (code, stdout, stderr) = self.same(words);
        assert_eq!(code, Some(2), "{words:?}");
        assert!(format!("{stdout}{stderr}").contains(said), "{words:?}: {stdout}{stderr}");
    }

    /// Каталоги прогонов, от первого к последнему.
    fn runs(&self) -> Vec<PathBuf> {
        let list = |dir: &Path| fs::read_dir(dir).into_iter().flatten().flatten().map(|entry| entry.path()).filter(|path| path.is_dir() && !path.is_symlink()).collect::<Vec<_>>();
        let mut runs: Vec<PathBuf> = list(&self.home().join(".burnex/runs")).iter().flat_map(|key| list(key)).collect();
        runs.sort();
        runs
    }
}

const STEP: &str = "version: 1\nkind: pipeline\nname: one\nbudget: { wallclock: 1h }\njobs:\n  only:\n    steps:\n      - id: step\n        run: 'true'\n";

/// Пайплайн, чей шаг берётся из слоя проекта: снаружи проекта он найдётся только от каталога вызова.
const LAYERED: &str = "version: 1\nkind: pipeline\nname: layered\nbudget: { wallclock: 1h }\njobs:\n  only:\n    steps:\n      - id: step\n        uses: own\n";

fn package(bed: &Bed, layer: &str, name: &str) {
    bed.write(&format!("{layer}/packages/{name}/package.yml"), &format!("version: 1\nkind: package\nname: {name}\ndescription: Пакет теста\npackage_version: 1.0.0\n"));
}

#[test]
fn a_call_is_refused_in_the_words_of_the_engine() {
    let bed = Bed::new();
    bed.write("project/burnex.yml", STEP);
    for command in ["lint", "run", "resume", "config", "schema", "status", "usage", "logs"] {
        bed.refused(&[command, "--help"], "Неизвестный флаг --help");
        bed.refused(&[command, "-h"], "Неизвестный флаг --h");
        bed.refused(&[command, "a", "b", "c"], "позиционных аргументов");
    }
    bed.refused(&["lint", "--input"], "требует значения");
    bed.refused(&["run", "--env", "без-знака"], "требует пары вида ключ=значение");
    bed.refused(&["run", "--quiet=да"], "логический");
    bed.refused(&["status"], "Прогонов ещё не было");
    bed.refused(&["usage", "нет"], "Прогон нет не найден");
    bed.refused(&["resume", "нет"], "Прогон нет не найден");
    bed.refused(&["run", "нет.yml"], "Файл не найден");
    bed.refused(&["lint", "нет.yml"], "Файл не найден");
    bed.refused(&["config", "--pipeline", "нет.yml"], "Файл не найден");
    bed.refused(&["config", "--model"], "требует значения");
    bed.refused(&["run", "--agent", "никто"], "Неизвестный агент никто");
    bed.refused(&["run", "--env", "ЧУЖАЯ=1"], "не объявлена в верхнеуровневом env");
    assert!(bed.runs().is_empty());

    // Конфигурация, которая не разбирается, отказывает раньше разбора доводов.
    for (broken, said) in [("version: 1\nлишнее: 1\n", "config.yml"), ("version: 2\n", "config.yml"), ("version: 1\nlimits: { cost: дорого }\n", "limits.cost")] {
        bed.write("project/.burnex/config.yml", broken);
        for words in [&["lint", "--help"][..], &["run"], &["resume"], &["config"], &["schema"], &["status"], &["usage"], &["logs"]] {
            bed.refused(words, said);
        }
    }
}

#[test]
fn schedule_and_shadow_flags_are_checked_before_the_run() {
    let bed = Bed::new();
    bed.write("project/burnex.yml", &format!("{STEP}triggers:\n  schedule:\n    - cron: '0 3 * * *'\n    - cron: '0 3 30 2 *'\n    - cron: '0 3 * * *'\n      timezone: Нигде\n"));
    let moment = "--scheduled=2026-11-01T03:00:00Z";
    bed.refused(&["run", "--catchup"], "--catchup допустим только вместе");
    bed.refused(&["run", "--schedule-entry", "0"], "требует пары --scheduled");
    bed.refused(&["run", moment], "требует пары --schedule-entry");
    bed.refused(&["run", "--scheduled=2026-11-01T03:00:00", "--schedule-entry=0"], "ISO 8601 с поясом");
    for entry in ["3", "1x", "", "99999999999999999999999"] {
        bed.refused(&["run", moment, &format!("--schedule-entry={entry}")], "не существует: в triggers.schedule пайплайна записей 3");
    }
    bed.refused(&["run", moment, "--schedule-entry=1"], "невыполнимо");
    bed.refused(&["run", moment, "--schedule-entry=2"], "неизвестный часовой пояс");
    bed.refused(&["run", "--shadow", "--dry-run"], "не объявлено: only.step");
    assert!(bed.runs().is_empty());

    bed.write("project/burnex.yml", &format!("{STEP}        external: true\ntriggers:\n  schedule:\n    - cron: '0 3 * * *'\n"));
    assert_eq!(bed.same(&["run", "--shadow", "--dry-run", moment, "--schedule-entry=0", "--catchup"]).0, Some(0));
}

#[test]
fn a_pipeline_is_named_by_path_by_shipped_name_and_by_package_address() {
    let bed = Bed::new();
    bed.write("project/.burnex/steps/own/step.yml", "version: 1\nkind: step\nname: own\ndescription: Шаг проекта\nfile: go.sh\n");
    bed.write("project/.burnex/steps/own/go.sh", "true\n");
    for (layer, name) in [("project/.burnex", "tools"), ("home/.burnex", "shared"), ("project/.burnex", "empty")] {
        package(&bed, layer, name);
    }
    bed.write("project/.burnex/packages/tools/pipelines/build.yml", LAYERED);
    bed.write("project/.burnex/packages/tools/pipelines/Second_1.yaml", STEP);
    bed.write("home/.burnex/packages/shared/pipelines/release.yml", LAYERED);
    bed.write("project/.burnex/packages/broken/package.yml", "version: 1\nkind: package\nname: другое\n");
    bed.write("project/a:b.yml", STEP);

    for target in ["tools:build", "tools:Second_1", "shared:release", "./a:b.yml", "a:b.yml", "burnex:migrate-widgets", "stepcast:migrate-widgets"] {
        for words in [&["lint", target][..], &["run", target, "--dry-run"], &["config", "--pipeline", target]] {
            let (code, _, stderr) = bed.same(words);
            assert!(code == Some(0) || target.contains("migrate"), "{words:?}: {stderr}");
        }
    }
    for (target, said) in [
        ("burnex:нет", "не является слагом"),
        ("burnex:../x", "не является слагом"),
        ("burnex:absent", "не поставляется пакетом burnex"),
        ("none:build", "Пакет none не найден"),
        ("tools:absent", "Пайплайны пакета: Second_1, build"),
        ("empty:any", "нет каталога pipelines/"),
        ("broken:any", "Пакет broken сломан"),
    ] {
        for words in [&["lint", target][..], &["run", target], &["config", "--pipeline", target]] {
            bed.refused(words, said);
        }
    }
    bed.write("home/.burnex/kernel/packages.json", r#"{"version":1,"packages":{"shared":{"enabled":false}},"added":{}}"#);
    bed.refused(&["run", "shared:release"], "Пакет shared отключён");

    // Адрес ложится в манифест, а возобновление находит слои проекта по нему.
    let manifest = |run: &Path| -> Value { serde_json::from_str(&fs::read_to_string(run.join("run.json")).unwrap()).unwrap() };
    assert_eq!(bed.node(&["run", "tools:build"]).0, Some(0));
    assert_eq!(bed.rust(&["run", "tools:build"]).0, Some(0));
    assert_eq!(bed.rust(&["resume"]).0, Some(0));
    let runs = bed.runs();
    assert_eq!(runs.len(), 3);
    for key in ["pipeline_file", "pipeline_address", "project_root", "lock_hash"] {
        // Хеш замка у исполнителей свой.
        let (node, rust, resumed) = (&manifest(&runs[0])[key], &manifest(&runs[1])[key], &manifest(&runs[2])[key]);
        assert!(rust == resumed && (key == "lock_hash" || node == rust), "{key}: {node} {rust} {resumed}");
    }
    assert_eq!(manifest(&runs[1])["pipeline_address"], "tools:build");
}

#[test]
fn runs_are_read_and_explained() {
    let bed = Bed::new();
    bed.write("project/burnex.yml", STEP);
    assert_eq!(bed.rust(&["run"]).0, Some(0));
    for words in [&["status"][..], &["status", "--run", "latest"], &["usage"], &["logs"], &["logs", "latest", "only/step"]] {
        assert_eq!(bed.same(words).0, Some(0), "{words:?}");
    }
    bed.refused(&["logs", "latest", "only"], "Шаг адресуется как");
    bed.refused(&["logs", "latest", "only/нет"], "в прогоне не найден");

    // Объяснение — тот же план, что у `resume --dry-run`.
    let (code, explained, _) = bed.rust(&["status", "--explain"]);
    let (_, plan, _) = bed.rust(&["resume", "--dry-run"]);
    assert_eq!(code, Some(0));
    let told: String = explained.split_once("\nпри возобновлении:\n").unwrap().1.lines().map(|line| format!("{}\n", &line[2..])).collect();
    assert!(!told.is_empty() && plan.starts_with(&told), "{told}\n{plan}");

    // Документ исчез: состояние читается, объяснение отказывает.
    fs::remove_file(bed.project().join("burnex.yml")).unwrap();
    bed.refused(&["status", "--explain"], "Файл не найден");

    let run = bed.runs().pop().unwrap();
    for (file, commands) in [("run.json", &[&["resume"][..]][..]), ("status.json", &[&["status"], &["usage"], &["resume"]])] {
        let kept = fs::read(run.join(file)).unwrap();
        for text in ["{", "{\"format\": 99}"] {
            fs::write(run.join(file), text).unwrap();
            for words in commands {
                bed.refused(words, file);
            }
        }
        fs::write(run.join(file), kept).unwrap();
    }
}

#[test]
fn shipped_backends_are_named_in_the_report() {
    let bed = Bed::new();
    bed.write("project/burnex.yml", STEP);
    bed.write("home/.burnex/config.yml", "version: 1\nplugins: [burnex/backends/codex]\n");
    bed.write("project/.burnex/config.yml", "version: 1\nplugins: [stepcast/backends/copilot, burnex/backends/codex]\n");
    for words in [&["config"][..], &["config", "--model", "opus", "--agent=codex"], &["config", "--pipeline", "burnex.yml"], &["lint"], &["status"], &["schema"]] {
        bed.same(words);
    }
    bed.write("project/.burnex/config.yml", "version: 1\nplugins: []\n");
    bed.write("home/.burnex/config.yml", "version: 1\n");
    bed.same(&["config"]);
}

#[test]
fn context_of_a_step_is_shown_without_a_run() {
    let bed = Bed::new();
    bed.write("project/.burnex/config.yml", "version: 1\nproject:\n  knowledge: { provider: fs, dir: docs/knowledge }\nagents:\n  careful:\n    backend: claude\n    context: [{ text: Будь внимателен. }, README.md]\n");
    for (name, text) in [
        ("README.md", "Описание проекта."),
        ("docs/a1.md", "Первый документ."),
        ("docs/b2.md", "Второй документ подлиннее, чтобы размеры различались."),
        ("docs/Z.MD", "Прописное окончание."),
        ("docs/c/deep.md", "Глубоко."),
        ("docs/.hidden.md", "Скрыто."),
        ("secret/key.md", "Тайна."),
        ("item.json", r#"{"goal":"docs/a1.md","details":["docs/c/deep.md",""]}"#),
        ("bad.json", r#"{"goal":1}"#),
        ("gone.json", r#"{"goal":"нет.md"}"#),
        ("out.json", r#"{"goal":"../x.md"}"#),
        ("docs/knowledge/one.md", "---\nid: one\ntitle: Единица\nscope: [\"src/**\"]\nupdated: 2026-12-01\n---\nЗнание об устройстве.\n"),
    ] {
        bed.write(&format!("project/{name}"), text);
    }
    let pipeline = |body: &str| bed.write("project/burnex.yml", &format!("version: 1\nkind: pipeline\nname: shown\nbudget: {{ wallclock: 1h }}\ninputs:\n  who: {{ type: string, required: true }}\ncontext: [README.md, {{ text: Общее. }}]\njobs:\n  first:\n    output: {{ from: run }}\n    steps:\n      - {{ id: run, run: 'printf 1', output_schema: ./any.json }}\n  main:\n    needs: [first]\n{body}"));
    bed.write("project/any.json", "{}");
    pipeline(
        "    context: [docs/a1.md, 'docs/*.md']\n    steps:\n      - id: ask\n        agent: careful\n        prompt: Привет, ${inputs.who}\n        context:\n          - 'docs/{a,b}[0-9].md'\n          - 'docs/[!a]*'\n          - 'secret/**'\n          - { path: README.md, mode: inline }\n          - { item_refs: item.json }\n          - { knowledge: index }\n        context_exclude: ['docs/b*']\n      - id: alone\n        agent: claude\n        prompt: Один\n        context_inherit: false\n        context: [{ text: Своё. }]\n      - id: shell\n        run: 'true'\n      - { id: tight, agent: claude, prompt: Тесно, context_max_tokens: 5 }\n      - { id: need, agent: claude, prompt: Нужно, context: [{ path: 'нет/*.md', required: true }] }\n      - { id: absent, agent: claude, prompt: Нет, context: [нет.md] }\n      - { id: bad, agent: claude, prompt: Пункт, context: [{ item_refs: bad.json }] }\n      - { id: gone, agent: claude, prompt: Пункт, context: [{ item_refs: gone.json }] }\n      - { id: out, agent: claude, prompt: Пункт, context: [{ item_refs: out.json }] }\n      - { id: broken, agent: claude, prompt: Пункт, context: [{ item_refs: README.md }] }\n",
    );
    let context = |step: &str| bed.same(&["context", "--job", "main", "--step", step, "--input", "who=мир"]);
    for step in ["ask", "alone"] {
        let (code, stdout, stderr) = context(step);
        assert!(code == Some(0) && stdout.contains("неизвестно"), "{step}: {stderr}");
    }
    assert!(context("ask").1.contains("материалы пункта") && context("ask").1.contains("склеенные записи"));
    for (step, said) in [("shell", "командный, контекст не собирается"), ("никакой", "не найден в работе main"), ("tight", "Крупнейшие записи"), ("need", "Обязательная запись"), ("absent", "Не удалось прочитать файл"), ("bad", "goal должен быть строкой"), ("gone", "не найден: нет.md"), ("out", "выходит за корень"), ("broken", "не прочитана или не разобрана")] {
        bed.refused(&["context", "--job=main", "--step", step, "--input=who=мир"], said);
    }
    bed.refused(&["context", "--job", "main"], "требует --job и --step");
    bed.refused(&["context", "--job", "нет", "--step", "ask", "--input", "who=мир"], "Работа нет не найдена");
    bed.refused(&["context", "--job", "main", "--step", "ask"], "who");
    bed.refused(&["context", "нет.yml", "--job", "main", "--step", "ask"], "Файл не найден");
    bed.refused(&["context", "--help"], "Неизвестный флаг");

    // Выходы последнего прогона входят в счёт, сам прогон не повторяется.
    bed.write("project/short.yml", &fs::read_to_string(bed.project().join("burnex.yml")).unwrap().split("  main:").next().unwrap().replace("name: shown", "name: short"));
    assert_eq!(bed.rust(&["run", "short.yml", "--input", "who=мир"]).0, Some(0));
    let (code, stdout, _) = context("ask");
    assert!(code == Some(0) && !stdout.contains("неизвестно"), "{stdout}");
    assert_eq!(bed.runs().len(), 1);
}
