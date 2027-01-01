//! Команды `burnex`: печать, код возврата и файлы те же, что у живого движка на Node.
//! У вызова Rust в `PATH` нет `node`: команда, ушедшая движку, провалила бы сравнение.

use std::fs;
use std::os::unix::fs::PermissionsExt;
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
        command.arg(bin).args(words).current_dir(self.project()).env_clear().env("PATH", format!("{}:{}", self.root.join("bin").display(), std::env::var("PATH").unwrap_or_default())).env("HOME", self.home());
        Self::call(command)
    }

    fn rust(&self, words: &[&str]) -> Printed {
        let mut command = Command::new(env!("CARGO_BIN_EXE_burnex"));
        command.args(words).current_dir(self.project()).env_clear().env("PATH", format!("{}:/usr/bin:/bin", self.root.join("bin").display())).env("HOME", self.home()).env("BURNEX_NODE_BIN", repo().join("dist/src/bin.js"));
        Self::call(command)
    }

    /// Вызвать обе стороны и сверить: вернуть печать.
    fn same(&self, words: &[&str]) -> Printed {
        let (node, rust) = (self.node(words), self.rust(words));
        assert_eq!(node, rust, "{words:?}: слева Node, справа Rust");
        rust
    }

    /// То же для вызова, меняющего файлы: перед каждой стороной всё готовится заново.
    fn same_from(&self, prepare: &dyn Fn(), words: &[&str]) -> Printed {
        let mut sides = [Self::node, Self::rust].map(|side| {
            prepare();
            let printed = side(self, words);
            (printed, fs::read_to_string(self.root.join("log")).unwrap_or_default())
        });
        assert_eq!(sides[0], sides[1], "{words:?}: слева Node, справа Rust");
        std::mem::take(&mut sides[1].0)
    }

    /// Подставная программа: стоит в `PATH` первой.
    fn program(&self, name: &str, body: &str) {
        self.write(name, &format!("#!/bin/sh\n{body}\n"));
        fs::set_permissions(self.root.join(name), fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn git(&self, dir: &str, words: &[&str]) {
        let output = Command::new("/usr/bin/git").args(["-c", "user.name=t", "-c", "user.email=t@t", "-c", "init.defaultBranch=main"]).args(words).current_dir(self.root.join(dir)).env_clear().env("HOME", self.home()).env("PATH", "/usr/bin:/bin").output().unwrap();
        assert!(output.status.success(), "{words:?}: {}", String::from_utf8_lossy(&output.stderr));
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
    let by_node = bed.runs();
    assert_eq!(bed.rust(&["run", "tools:build"]).0, Some(0));
    // Прогон называется явно: два начатых в одну секунду по имени не упорядочены.
    let run = bed.runs().into_iter().find(|run| !by_node.contains(run)).unwrap();
    let (code, stdout, stderr) = bed.rust(&["resume", &run.file_name().unwrap().to_string_lossy()]);
    assert_eq!(code, Some(0), "{stdout}{stderr}");
    let runs = bed.runs();
    assert_eq!(runs.len(), 3);
    let resumed = runs.iter().find(|known| **known != run && !by_node.contains(known)).unwrap();
    let (node, rust, resumed) = (manifest(&by_node[0]), manifest(&run), manifest(resumed));
    for key in ["pipeline_file", "pipeline_address", "project_root", "lock_hash"] {
        // Хеш замка у исполнителей свой.
        let (node, rust, resumed) = (&node[key], &rust[key], &resumed[key]);
        assert!(rust == resumed && (key == "lock_hash" || node == rust), "{key}: {node} {rust} {resumed}");
    }
    assert_eq!(rust["pipeline_address"], "tools:build");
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

#[test]
fn skill_is_installed_once_and_never_overwrites() {
    let bed = Bed::new();
    bed.write("project/.burnex/config.yml", "не: [разбирается");
    for (agent, dir) in [("codex", ".agents"), ("cursor", ".cursor"), ("claude", ".claude")] {
        let target = bed.project().join(dir);
        let installed = || {
            let output = Command::new("/usr/bin/find").args([".", "-type", "f", "-exec", "/usr/bin/cksum", "{}", "+"]).current_dir(&target).output().unwrap();
            let mut lines: Vec<String> = String::from_utf8_lossy(&output.stdout).lines().map(str::to_string).collect();
            lines.sort();
            lines
        };
        let node = (bed.node(&["skill", "install", "--agent", agent]), installed());
        fs::remove_dir_all(&target).unwrap();
        let rust = (bed.rust(&["skill", "install", "--agent", agent]), installed());
        assert_eq!(node, rust);
        assert!(rust.0.0 == Some(0) && rust.1.len() > 1);
        // Повтор ничего не меняет, недостающий файл возвращается.
        fs::remove_file(target.join("skills/burnex/SKILL.md")).unwrap();
        assert_eq!(bed.rust(&["skill", "install", "--agent", agent]), rust.0);
        assert_eq!(installed(), rust.1);
    }
    bed.write("project/.claude/skills/burnex/SKILL.md", "своё");
    bed.refused(&["skill", "install", "--agent", "claude"], "отличается от поставляемого");
    assert_eq!(fs::read_to_string(bed.project().join(".claude/skills/burnex/SKILL.md")).unwrap(), "своё");
    bed.refused(&["skill"], "Использование");
    bed.refused(&["skill", "install", "--agent", "vim"], "Использование");
    bed.refused(&["skill", "remove", "--agent", "claude"], "Использование");
    bed.refused(&["skill", "--help"], "Неизвестный флаг");
}

#[test]
fn stepcast_leftovers_are_found() {
    let bed = Bed::new();
    fs::remove_dir(bed.project().join(".burnex")).unwrap();
    assert_eq!(bed.same(&["migrate-stepcast"]).0, Some(0));
    for (name, text) in [
        ("stepcast.yml", "uses: stepcast:review\nrun: stepcast run a.yml && stepcast-run b && ./stepcast run\n"),
        (".stepcast/config.yml", "plugins: [stepcast/plugin, '@stepcast/ui', my/stepcast/step]\r\nenv: { STEPCAST_HOME: ~/.stepcast, X: $STEPCAST_ }\n"),
        ("a/Makefile", "up:\n\tstepcast up # ai.stepcast.daemon в node_modules/stepcast и .stepcast.\n"),
        ("a/.gitignore", ".stepcast/\n.stepcast\n"),
        ("a/Notes.TXT", "stepcast run\n"),
        ("a/код.md", "«stepcast run» и Bash(stepcast run:*) — stepcast.yml, stepcast.yml2, STEPCAST_A_1STEPCAST_B\n"),
        ("a/picture.png", "stepcast run\n"),
        (".github/ci.yml", "run: stepcast lint\n"),
        (".hidden/x.yml", "run: stepcast lint\n"),
        ("dist/x.js", "stepcast lint\n"),
        ("openspec/changes/archive/x.md", "stepcast lint\n"),
        ("archive/x.md", "stepcast lint\n"),
        ("nested/.git/HEAD", "ref\n"),
        ("nested/x.md", "stepcast lint\n"),
        ("README", "stepcast migrate-stepcast"),
    ] {
        bed.write(&format!("project/{name}"), text);
    }
    bed.write("project/big.md", &"stepcast run\n".repeat(100_000));
    bed.write("home/.burnex/install.json", r#"{"method":"npm","package":"stepcast"}"#);
    for words in [&["migrate-stepcast"][..], &["migrate-stepcast", "--json"], &["migrate-stepcast", "--files"], &["migrate-stepcast", "a"], &["migrate-stepcast", "нет"]] {
        bed.refused(words, "stepcast");
    }
    // Оба имени рядом и дом под прежним именем.
    bed.write("project/.burnex/config.yml", "version: 1\n");
    bed.write("project/burnex.yml", "");
    fs::rename(bed.home().join(".burnex"), bed.home().join(".stepcast")).unwrap();
    bed.refused(&["migrate-stepcast"], "рядом уже есть");
    bed.refused(&["migrate-stepcast"], "~/.stepcast: домашний каталог");
    assert!(bed.home().join(".stepcast").is_dir(), "проверка только читает");
    bed.refused(&["migrate-stepcast", "a", "b"], "позиционных");
}

/// Дом с подставными `npm`, `cargo` и `launchctl`: настоящие не зовутся ни одной стороной.
fn update_bed() -> Bed {
    let bed = Bed::new();
    let log = bed.root.join("log");
    for name in ["npm", "cargo"] {
        bed.program(&format!("bin/{name}"), &format!("echo \"{name} $* в $PWD\" >> '{0}'\n[ ! -e '{0}.fail' ] || exit 7", log.display()));
    }
    bed.program("bin/launchctl", &format!("echo \"launchctl $*\" >> '{0}'\ncase $1 in print) [ -e '{0}.agent' ] ;; kickstart) [ ! -e '{0}.refuse' ] || {{ echo нельзя >&2; exit 5; }} ;; esac", log.display()));
    bed
}

/// Репозиторий с тегами и релиз с подставным `install.sh`.
fn managed(bed: &Bed, tag: &str, tags: &[&str]) -> Value {
    fs::create_dir_all(bed.root.join("origin")).unwrap();
    bed.git("origin", &["init", "-q"]);
    bed.git("origin", &["commit", "-q", "--allow-empty", "-m", "x"]);
    tags.iter().for_each(|tag| bed.git("origin", &["tag", tag]));
    let releases = bed.root.join("place/releases");
    let log = bed.root.join("log");
    bed.program("place/releases/current/install.sh", &format!("echo \"install $* в $PWD: $BURNEX_HOME $STEPCAST_HOME $BURNEX_BIN_DIR $STEPCAST_BIN_DIR\" >> '{0}'\n[ ! -e '{0}.fail' ] || exit 7", log.display()));
    serde_json::json!({ "method": "managed", "repo": bed.root.join("origin"), "ref": tag, "version": "0.3.0", "releases_dir": releases, "bin_dir": "/куда" })
}

#[test]
fn update_follows_the_install_manifest() {
    let bed = update_bed();
    bed.write("project/.burnex/config.yml", "не: [разбирается");
    let log = bed.root.join("log");
    let clean = || drop(fs::remove_file(&log));
    let passport = |value: &Value| bed.write("home/.burnex/install.json", &value.to_string());
    let update = |words: &[&str], code: i32, said: &str| {
        let (got, stdout, stderr) = bed.same_from(&clean, &[&["update"], words].concat());
        assert_eq!(got, Some(code), "{words:?}: {stdout}{stderr}");
        assert!(format!("{stdout}{stderr}").contains(said), "{words:?}: {stdout}{stderr}");
        fs::read_to_string(&log).unwrap_or_default()
    };

    let known = managed(&bed, "v0.10.0", &["v0.9.0", "v0.10.0", "v0.11.0-rc.1", "x1"]);
    passport(&known);
    assert_eq!(update(&[], 0, "уже установлена версия 0.3.0"), "");
    assert!(update(&["--ref", "main"], 0, "движок обновлён").contains("--ref main"));
    let old = managed(&bed, "v0.9.0", &[]);
    passport(&old);
    let called = update(&[], 0, "движок обновлён");
    assert!(called.contains("--ref v0.10.0") && called.contains("/куда /куда") && called.contains("launchctl print"), "{called}");
    assert!(!update(&["--no-restart"], 0, "движок обновлён").contains("launchctl"));

    // Агент launchd: перезапуск, подсказка о пути, отказ.
    bed.write("log.agent", "");
    assert!(update(&[], 0, "агент смотрит в конкретный релиз").contains("kickstart -k"));
    bed.write("home/Library/LaunchAgents/ai.burnex.daemon.plist", "<string>/x/current/dist/src/bin.js</string>");
    update(&[], 0, "перезапущен через launchd");
    bed.write("log.refuse", "");
    update(&[], 1, "нельзя");
    // Упавшая установка демон не трогает.
    bed.write("log.fail", "");
    assert!(!update(&[], 1, "команда завершилась с кодом 7").contains("launchctl"));
    fs::remove_file(bed.root.join("log.fail")).unwrap();
    fs::remove_file(bed.root.join("log.agent")).unwrap();

    passport(&serde_json::json!({ "method": "npm", "package": "burnex" }));
    assert!(update(&[], 0, "движок обновлён").contains("npm install -g burnex@latest"));
    assert!(update(&["--ref=1.2.3"], 0, "движок обновлён").contains("burnex@1.2.3"));

    bed.git("origin", &["tag", "-d", "v0.9.0", "v0.10.0"]);
    passport(&old);
    update(&[], 1, "нет тегов");
    fs::remove_dir_all(bed.root.join("origin")).unwrap();
    update(&[], 1, "Не удалось получить список тегов");

    for (text, said) in [
        ("{", "не разбирается как JSON"),
        ("[]", "нет поля method"),
        (r#"{"method":"brew"}"#, "Неизвестный способ установки в паспорте: \"brew\""),
        (r#"{"method":"managed","repo":"r","ref":1}"#, "поле ref"),
        (r#"{"method":"managed","repo":"r","ref":"v","version":"1","releases_dir":"/r","bin_dir":null}"#, "поле bin_dir"),
        (r#"{"method":"checkout"}"#, "поле dir"),
        (r#"{"method":"npm","package":[]}"#, "поле package"),
    ] {
        bed.write("home/.burnex/install.json", text);
        update(&[], 2, said);
    }
    update(&["--help"], 2, "Неизвестный флаг");
    update(&["лишнее"], 2, "позиционных");
}

#[test]
fn update_of_a_clone_pulls_and_builds() {
    let bed = update_bed();
    fs::create_dir_all(bed.root.join("origin")).unwrap();
    bed.git("origin", &["init", "-q"]);
    bed.write("origin/file", "1");
    bed.git("origin", &["add", "."]);
    bed.git("origin", &["commit", "-q", "-m", "1"]);
    bed.git("origin", &["tag", "v1.0.0"]);
    let clone = || {
        fs::remove_dir_all(bed.root.join("clone")).ok();
        fs::remove_file(bed.root.join("log")).ok();
        bed.git("", &["clone", "-q", "origin", "clone"]);
    };
    clone();
    bed.write("origin/file", "2");
    bed.git("origin", &["commit", "-q", "-am", "2"]);
    let stale = || {
        clone();
        bed.git("clone", &["reset", "-q", "--hard", "v1.0.0"]);
    };
    let dir = bed.root.join("clone");
    bed.write("home/.burnex/install.json", &serde_json::json!({ "method": "checkout", "dir": dir }).to_string());
    let file = || fs::read_to_string(dir.join("file")).unwrap();

    let (code, stdout, stderr) = bed.same_from(&stale, &["update", "--no-restart"]);
    assert!(code == Some(0) && stdout.contains("npm run build") && !stdout.contains("cargo"), "{stdout}{stderr}");
    assert_eq!(file(), "2");
    assert_eq!(bed.same_from(&stale, &["update", "--ref", "v1.0.0"]).0, Some(0));
    assert_eq!(file(), "1");
    assert_eq!(bed.same_from(&stale, &["update", "--ref", "main"]).0, Some(0));
    assert_eq!(file(), "2");
    assert_eq!(bed.same_from(&stale, &["update", "--ref", "нет"]).0, Some(1));
    for (prepare, said) in [
        (&(|| { stale(); bed.write("clone/file", "3") }) as &dyn Fn(), "незакоммиченные правки"),
        (&|| { stale(); bed.git("clone", &["checkout", "-q", "v1.0.0"]) }, "отцеплен"),
        (&|| fs::remove_dir_all(bed.root.join("clone/.git")).unwrap_or_default(), "git status в"),
    ] {
        let (code, stdout, stderr) = bed.same_from(prepare, &["update"]);
        assert!(code == Some(1) && stderr.contains(said), "{stdout}{stderr}");
    }

    // Клон с программой на Rust собирает и её: прежний движок этого шага не знал.
    stale();
    bed.write("clone/rust/Cargo.toml", "");
    bed.git("clone", &["add", "."]);
    bed.git("clone", &["commit", "-q", "-m", "rust"]);
    let (code, stdout, _) = bed.rust(&["update", "--ref", "main", "--no-restart"]);
    assert!(code == Some(1), "ветки разошлись: {stdout}");
    bed.git("clone", &["tag", "here"]);
    let (code, stdout, stderr) = bed.rust(&["update", "--ref", "here", "--no-restart"]);
    assert!(code == Some(0), "{stdout}{stderr}");
    assert!(fs::read_to_string(bed.root.join("log")).unwrap().ends_with(&format!("cargo build --release -p burnex в {}\n", dir.join("rust").display())));
}

#[test]
fn update_restarts_the_detached_daemon() {
    let bed = update_bed();
    let passport = managed(&bed, "v0.1.0", &["v0.2.0"]);
    bed.write("home/.burnex/install.json", &passport.to_string());
    let log = bed.root.join("log");
    // Вход Node и вход программы на Rust в подставном релизе пишут одно и то же.
    bed.write("place/releases/current/dist/src/bin.js", &format!("require('fs').appendFileSync({:?}, `поднят ${{process.argv[2]}} в ${{process.cwd()}}\\n`); process.exit(require('fs').existsSync({:?}) ? 3 : 0)", log, bed.root.join("log.down")));
    bed.program("place/releases/current/bin/burnex", &format!("echo \"поднят $1 в $PWD$BURNEX_NODE_BIN\" >> '{0}'\n[ ! -e '{0}.down' ] || exit 3", log.display()));
    let pid_file = bed.home().join(".burnex/ui.pid");
    let daemon = |cwd: bool| {
        fs::remove_file(&log).ok();
        // Посредник завершается, и «демон» достаётся системе: убитый, он не остаётся зомби этого теста.
        let output = Command::new("/bin/sh").args(["-c", "sleep 60 >/dev/null 2>&1 & echo $!"]).output().unwrap();
        let pid: i32 = String::from_utf8_lossy(&output.stdout).trim().parse().unwrap();
        let mut record = serde_json::json!({ "pid": pid, "port": 1, "started_at": "2999-01-01T00:00:00.000Z" });
        if cwd {
            record["cwd"] = serde_json::json!(bed.project());
        }
        fs::write(&pid_file, record.to_string()).unwrap();
        pid
    };
    let alive = |pid: i32| Command::new("/bin/kill").args(["-0", &pid.to_string()]).output().unwrap().status.success();
    let last = std::cell::Cell::new(0);

    let (code, stdout, stderr) = bed.same_from(&|| last.set(daemon(true)), &["update"]);
    assert!(code == Some(0) && stdout.contains("демон витрины перезапущен в"), "{stdout}{stderr}");
    assert!(!alive(last.get()) && !pid_file.exists() && fs::read_to_string(&log).unwrap().contains("поднят up"));

    bed.write("log.down", "");
    let (code, _, stderr) = bed.same_from(&|| last.set(daemon(true)), &["update"]);
    assert!(code == Some(1) && stderr.contains("не поднялась заново"), "{stderr}");

    // Без каталога проекта демон остаётся как был.
    let started = std::cell::RefCell::new(Vec::new());
    let (code, stdout, _) = bed.same_from(&|| started.borrow_mut().push(daemon(false)), &["update"]);
    assert!(code == Some(0) && stdout.contains("поднят прежней версией") && pid_file.exists());
    for pid in started.into_inner() {
        assert!(alive(pid));
        Command::new("/bin/kill").arg(pid.to_string()).status().unwrap();
    }
    // Запись без живого процесса стирается, перезапускать нечего.
    fs::remove_file(&pid_file).unwrap();
    fs::write(&pid_file, r#"{"pid":0,"port":1,"cwd":"/"}"#).unwrap();
    assert_eq!(bed.rust(&["update"]).0, Some(0));
}

#[test]
fn update_without_a_manifest_tells_how_it_was_inferred() {
    let bed = update_bed();
    bed.write("supply/node_modules/burnex/package.json", r#"{"name":"burnex-test"}"#);
    bed.write("supply/node_modules/burnex/dist/src/bin.js", "");
    bed.write("loose/package.json", "{}");
    bed.write("loose/bin.js", "");
    let call = |bin: &str| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_burnex"));
        command.arg("update").current_dir(bed.project()).env_clear().env("PATH", format!("{}:/usr/bin:/bin", bed.root.join("bin").display())).env("HOME", bed.home()).env("BURNEX_NODE_BIN", bed.root.join(bin));
        Bed::call(command)
    };
    let (code, stdout, _) = call("supply/node_modules/burnex/dist/src/bin.js");
    assert!(code == Some(0) && stdout.contains("способ установки: npm (выведен из пути") && stdout.contains("burnex-test@latest"), "{stdout}");
    let (code, _, stderr) = call("loose/bin.js");
    assert!(code == Some(2) && stderr.contains("Не удалось определить, как поставлен"), "{stderr}");

    // Дом под прежним именем переносится до чтения паспорта.
    let legacy = || {
        fs::remove_file(bed.home().join(".stepcast")).ok();
        fs::remove_dir_all(bed.home().join(".burnex")).ok();
        bed.write("home/.stepcast/install.json", r#"{"method":"npm","package":"burnex"}"#);
        fs::remove_file(bed.root.join("log")).ok();
    };
    let (code, stdout, stderr) = bed.same_from(&legacy, &["update", "--no-restart"]);
    assert!(code == Some(0) && stderr.contains("переименован в") && stdout.contains(".burnex/install.json"), "{stdout}{stderr}");
    assert!(bed.home().join(".stepcast").is_symlink());
}

#[test]
fn widgets_are_listed_with_their_imports() {
    let bed = Bed::new();
    assert_eq!(bed.same(&["widgets"]).1, "виджетов нет\n");
    bed.same(&["widgets", "--json"]);
    bed.write("project/.burnex/widgets/fine.tsx", "import React, { useState as s, useMemo } from 'react';\nimport { Button } from \"@burnex/ui\";\nimport { x } from './near';\n// import { Нет } from 'react'\n/* import { Тоже } from 'left' */\nexport default 1;\n");
    bed.write("project/.burnex/widgets/old.tsx", "import type { Gone, useRef } from 'react';\nimport { Button } from '@stepcast/ui';\nimport * as left from 'left-pad';\nimport { type Foo, } from 'react';\n");
    bed.write("project/.burnex/widgets/plain.tsx", "export default 1;\n");
    bed.write("project/.burnex/widgets/notes.md", "");
    for (layer, name) in [("project/.burnex", "one"), ("project/.burnex", "two"), ("home/.burnex", "far")] {
        package(&bed, layer, name);
        bed.write(&format!("{layer}/packages/{name}/widgets/{name}-own.tsx"), "import { Card } from '@burnex/ui';\n");
        bed.write(&format!("{layer}/packages/{name}/widgets/shared.tsx"), "export default 1;\n");
    }
    bed.write("project/outside.tsx", "");
    std::os::unix::fs::symlink(bed.project().join("outside.tsx"), bed.project().join(".burnex/widgets/link.tsx")).unwrap();
    let (code, stdout, stderr) = bed.same(&["widgets"]);
    assert_eq!(code, Some(0), "{stderr}");
    for said in ["устарел: Gone (из react)", "left-pad", "fine (", "[package far (home)]", "shared [project packages] — ошибка"] {
        assert!(stdout.contains(said), "{said}: {stdout}");
    }
    bed.same(&["widgets", "--json"]);
    bed.refused(&["widgets", "--help"], "Неизвестный флаг");
    bed.refused(&["widgets", "лишнее"], "позиционных");
    bed.write("project/.burnex/config.yml", "version: 1\nчужой: 1\n");
    bed.refused(&["widgets", "--help"], "неизвестный ключ");
}

/// Сервер, отвечающий на каждый запрос одним и тем же; возвращает порт.
fn answering(status: &'static str, body: String) -> u16 {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let mut request = [0; 4096];
            let read = stream.read(&mut request).unwrap_or(0);
            assert!(request[..read].starts_with(b"GET /api/plugins "));
            write!(stream, "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len()).ok();
        }
    });
    port
}

#[test]
fn plugins_of_the_supply_and_of_the_daemon_are_listed() {
    let bed = Bed::new();
    assert_eq!(bed.same(&["plugins"]).0, Some(0));
    bed.same(&["plugins", "--json"]);
    bed.write("home/.burnex/config.yml", "version: 1\nplugins: [burnex/backends/codex]\n");
    bed.write("project/.burnex/config.yml", "version: 1\nplugins: [stepcast/backends/copilot, burnex/backends/codex, burnex/backends/cursor]\n");
    let (code, stdout, _) = bed.same(&["plugins", "--dump"]);
    assert!(code == Some(0) && stdout.contains("stepcast/backends/copilot") && stdout.contains("демон витрины не запущен"), "{stdout}");
    let (_, json, _) = bed.same(&["plugins", "--json"]);

    // Демон: его осмотр, отказ, непонятный ответ, молчание.
    let record = |port: u16| bed.write("home/.burnex/ui.pid", &serde_json::json!({ "pid": std::process::id(), "port": port, "started_at": "2999-01-01T00:00:00.000Z" }).to_string());
    let mut tree = serde_json::from_str::<Value>(&json).unwrap()["own"].take();
    tree["surface"] = "daemon".into();
    tree["rows"][0]["layer"] = serde_json::json!({ "kind": "directory", "dir": "/d", "layer": "home", "package": "p" });
    tree["rows"][1]["layer"] = serde_json::json!({ "kind": "directory", "dir": "/d", "layer": "project" });
    tree["rows"][1]["state"] = serde_json::json!({ "kind": "failed", "reason": "сломан" });
    tree["rows"][2]["state"] = serde_json::json!({ "kind": "disabled" });
    tree["rows"][3]["state"] = serde_json::json!({ "kind": "not-attempted" });
    tree["rows"][3]["requestedServices"] = serde_json::json!([{ "name": "нужен", "resolved": false }]);
    tree["builtin"]["declaredServices"] = serde_json::json!([{ "name": "slot:x", "slot": true }]);
    tree["attribution"] = serde_json::json!({ "available": false, "reason": "потому" });
    let old = { let mut old = tree.clone(); old["version"] = 1.into(); old };
    let silent = { let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap(); listener.local_addr().unwrap().port() };
    for (port, said) in [
        (answering("200 OK", tree.to_string()), "отказ: сломан"),
        (answering("404 Not Found", "{}".to_string()), "демон ответил кодом 404"),
        (answering("200 OK", old.to_string()), "не разобрался как осмотр"),
        (answering("200 OK", "[1]".to_string()), "не разобрался как осмотр"),
        (answering("200 OK", "{".to_string()), "демон не отвечает"),
        (silent, "демон не отвечает: fetch failed"),
    ] {
        record(port);
        let (code, stdout, _) = bed.same(&["plugins"]);
        assert!(code == Some(0) && stdout.contains(said), "{said}: {stdout}");
        bed.same(&["plugins", "--json"]);
    }
    bed.refused(&["plugins", "--help"], "Неизвестный флаг");
    bed.write("project/.burnex/config.yml", "version: 1\nчужой: 1\n");
    bed.refused(&["plugins"], "неизвестный ключ");

    // Каталог плагина осматривает движок; без него вызов отказывает, а не молчит о строке.
    bed.write("project/.burnex/config.yml", "version: 1\n");
    bed.write("project/.burnex/plugins/own/plugin.json", r#"{"browser":"main.js"}"#);
    let (code, _, stderr) = bed.rust(&["plugins"]);
    assert!(code == Some(1) && stderr.contains("не запущен node"), "{stderr}");
}

#[test]
fn a_command_of_a_foreign_plugin_goes_to_the_engine() {
    let bed = Bed::new();
    bed.program("bin/node", "shift; echo \"движок: $*\"; exit 4");
    bed.write("project/.burnex/config.yml", "version: 1\n");
    let (code, _, stderr) = bed.rust(&["greet", "мир"]);
    assert!(code == Some(1) && stderr.contains("нет команды «greet»"), "{stderr}");
    bed.write("project/.burnex/config.yml", "version: 1\nplugins: [./greet.mjs]\n");
    for words in [&["greet", "мир"][..], &["plugins", "--json"], &["lint"]] {
        assert_eq!(bed.rust(words), (Some(4), format!("движок: {}\n", words.join(" ")), String::new()));
    }
}

/// Возобновление и перезапуск пробного прогона остаются пробными. Node исполняет их по-настоящему,
/// поэтому парного сценария здесь нет.
#[test]
fn a_shadow_run_stays_shadow_when_continued() {
    let bed = Bed::new();
    bed.write(
        "project/burnex.yml",
        "version: 1\nkind: pipeline\nname: dry\nbudget: { wallclock: 2m }\njobs:\n  only:\n    session: per_step\n    steps:\n      - { id: first, run: 'true', external: false }\n      - { id: send, run: 'touch sent', external: true }\n      - id: approve\n        decision:\n          prompt: Дальше?\n          outcomes: { ok: continue, again: { effect: restart, label: Заново } }\n      - { id: again, run: 'touch sent', external: true }\n      - { id: last, run: 'test -f ready', external: false }\n",
    );
    let binary = || {
        let mut command = Command::new(env!("CARGO_BIN_EXE_burnex"));
        command.current_dir(bed.project()).env_clear().env("PATH", "/usr/bin:/bin").env("HOME", bed.home()).env("BURNEX_NODE_BIN", repo().join("dist/src/bin.js"));
        command
    };
    // Ждёт решения только живой прогон: остальные отказывают, и порядок их имён не важен.
    let decide = |led: &mut std::process::Child, words: &[&str]| {
        for _ in 0..600 {
            for run in bed.runs() {
                if binary().args(["decide", &run.file_name().unwrap().to_string_lossy()]).args(words).output().unwrap().status.success() {
                    return true;
                }
            }
            if led.try_wait().unwrap().is_some() {
                return false;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        panic!("решения так и не спросили: {:?}", bed.runs());
    };
    let mut led = binary().args(["run", "--shadow"]).stdout(std::process::Stdio::null()).spawn().unwrap();
    assert!(decide(&mut led, &["again", "--from", "only/first"]));
    let first = bed.runs();
    while bed.runs().len() == first.len() {
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert!(decide(&mut led, &["ok"]));
    assert_eq!(led.wait().unwrap().code(), Some(1));
    bed.write("project/ready", "");
    let second = bed.runs().into_iter().find(|run| !first.contains(run)).unwrap();
    let mut resumed = binary().args(["resume", &second.file_name().unwrap().to_string_lossy()]).stdout(std::process::Stdio::null()).spawn().unwrap();
    // Решение прошлого прогона могло перенестись: тогда спрашивать не о чем.
    decide(&mut resumed, &["ok"]);
    assert_eq!(resumed.wait().unwrap().code(), Some(0));
    assert_eq!(bed.runs().len(), 3);
    for run in bed.runs() {
        let manifest: Value = serde_json::from_str(&fs::read_to_string(run.join("run.json")).unwrap()).unwrap();
        assert_eq!(manifest["mode"], "shadow", "{}", run.display());
    }
    assert!(!bed.project().join("sent").exists(), "внешнее действие совершено");
}
