//! Команды над каталогами прогонов: `decide`, `diff`, `apply`, `gc`, `assert-clean`,
//! `data`, `render`. Поведение то же, что у команд движка на Node
//! (`src/parts/pipeline/commands/`): тот же вывод, тот же код, те же файлы.
//!
//! Вызов, которого часть не умеет целиком (вложенные репозитории, хранилище
//! расхода, плагины, повреждённый журнал), отдаётся движку — и всегда до первой
//! строки вывода и до первой правки диска.

#[macro_use]
extern crate burnex_base;

mod apply;
mod args;
mod assert_clean;
mod data;
mod decide;
mod diff;
mod gc;
mod git;
mod render;
pub use render::render_design;

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use burnex_base::Fault;
use burnex_document::config::merge::Source;
use burnex_document::config::resolve::{ProjectFile, ResolveOptions, Resolved, has_plugins, resolve_config};
use burnex_journal::{RunManifest, RunPaths, RunStatus, find_project_root, read_document, resolve_run};

/// Код ошибки конфигурации и вызова — умолчание отказа движка.
const CONFIG_ERROR: i32 = 2;

/// Отказ, который читает человек: печатается так же, как отказ движка.
#[derive(Debug, Default)]
pub(crate) struct Refusal {
    pub message: String,
    pub hint: Option<String>,
    pub file: Option<String>,
    pub at: Option<String>,
}

impl Refusal {
    pub fn new(message: impl Into<String>) -> Self {
        Self { message: message.into(), ..Self::default() }
    }

    pub fn hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = Some(hint.into());
        self
    }

    pub fn file(mut self, file: impl Into<String>) -> Self {
        self.file = Some(file.into());
        self
    }

    /// Строки отказа: сообщение, место, подсказка.
    pub fn lines(&self) -> Vec<String> {
        let mut lines = vec![format!("ошибка: {}", self.message)];
        let place: Vec<&str> = [self.file.as_deref(), self.at.as_deref()].into_iter().flatten().collect();
        if !place.is_empty() {
            lines.push(format!("  где: {}", place.join(": ")));
        }
        if let Some(hint) = &self.hint {
            lines.push(format!("  {hint}"));
        }
        lines
    }
}

impl From<Fault> for Refusal {
    fn from(fault: Fault) -> Self {
        Self { message: fault.message, hint: fault.hint, file: fault.file, at: fault.at }
    }
}

/// Почему команда остановилась.
#[derive(Debug)]
pub(crate) enum Halt {
    Refuse(Refusal),
    /// Вызов ведёт движок на Node. Допустимо, только пока ничего не напечатано и не изменено.
    Delegate,
    Broken(anyhow::Error),
}

impl From<Refusal> for Halt {
    fn from(refusal: Refusal) -> Self {
        Halt::Refuse(refusal)
    }
}

impl From<anyhow::Error> for Halt {
    fn from(error: anyhow::Error) -> Self {
        Halt::Broken(error)
    }
}

impl From<std::io::Error> for Halt {
    fn from(error: std::io::Error) -> Self {
        Halt::Broken(error.into())
    }
}

pub(crate) type Outcome<T> = Result<T, Halt>;

/// Вывод команды по порядку: `true` — строка stderr.
#[derive(Debug, Default)]
pub(crate) struct Output {
    pub lines: Vec<(bool, String)>,
}

impl Output {
    pub fn out(&mut self, line: impl Into<String>) {
        self.lines.push((false, line.into()));
    }

    pub fn err(&mut self, line: impl Into<String>) {
        self.lines.push((true, line.into()));
    }
}

/// Откуда и в каком окружении вызвана команда.
pub(crate) struct Call<'a> {
    pub cwd: &'a Path,
    pub burnex_home: &'a Path,
    pub env: &'a HashMap<String, String>,
}

/// Проект вызова: конфигурация, корень прогонов, корень проекта.
pub(crate) struct Place {
    pub resolved: Resolved,
    pub runs_root: PathBuf,
    pub project_root: PathBuf,
}

impl Call<'_> {
    fn user_home(&self) -> PathBuf {
        self.env.get("HOME").map(PathBuf::from).unwrap_or_default()
    }

    /// Действующая конфигурация каталога `cwd`. Отказ конфигурации печатает движок.
    pub fn config_at(&self, cwd: &Path) -> Outcome<Resolved> {
        let options = ResolveOptions { cwd: cwd.to_path_buf(), home: self.user_home(), global_path: Some(self.burnex_home.join("config.yml")), project: ProjectFile::Cabinet, flags: Vec::new() };
        resolve_config(&options).map_err(|_| Halt::Delegate)
    }

    /// Конфигурация и корни. Проект с плагинами ведёт движок: их состав Rust не собирает.
    pub fn place(&self) -> Outcome<Place> {
        let resolved = self.config_at(self.cwd)?;
        if has_plugins(&resolved, self.cwd) {
            return Err(Halt::Delegate);
        }
        // Пока `runs.root` не задан, прогоны лежат в доме Burnex — он может быть не в доме пользователя.
        let runs_root = if resolved.merged.provenance.get("runs.root") == Some(&Source::Builtin) { self.burnex_home.join("runs") } else { resolved.runs_root().map_err(|_| Halt::Delegate)? };
        Ok(Place { resolved, runs_root, project_root: find_project_root(self.cwd) })
    }
}

impl Place {
    /// Прогон по идентификатору, его хвосту или слову `latest`.
    pub fn run(&self, wanted: Option<&str>) -> Outcome<RunPaths> {
        resolve_run(&self.runs_root, &self.project_root, wanted).map_err(|error| {
            let text = error.to_string();
            match text.split_once("\n  ") {
                Some((message, hint)) => Refusal::new(message).hint(hint).into(),
                None => Refusal::new(text).into(),
            }
        })
    }

    /// Объявленные вложенные репозитории проекта.
    pub fn nested_repos(&self) -> &[String] {
        self.resolved.config.project.nested_repos.as_deref().unwrap_or_default()
    }
}

/// Манифест прогона. Нечитаемый журнал разбирает движок: его диагноз подробнее.
pub(crate) fn manifest_of(paths: &RunPaths) -> Outcome<RunManifest> {
    read_document(paths, &paths.manifest()).map_err(|_| Halt::Delegate)
}

pub(crate) fn status_of(paths: &RunPaths) -> Outcome<RunStatus> {
    read_document(paths, &paths.status()).map_err(|_| Halt::Delegate)
}

fn run_with(command: &str, args: &[String], call: &Call, output: &mut Output) -> Outcome<i32> {
    if args.iter().any(|arg| arg == "--help" || arg == "-h") {
        return Err(Halt::Delegate);
    }
    let Some(spec) = args::spec(command) else { return Err(Halt::Delegate) };
    match command {
        "decide" => decide::run(&args::parse(spec, args)?, call, output),
        "diff" => diff::run(&args::parse(spec, args)?, call, output),
        "apply" => apply::run(&args::parse(spec, args)?, call, output),
        "gc" => gc::run(&args::parse(spec, args)?, call, output),
        "assert-clean" => assert_clean::run(&args::parse(spec, args)?, call),
        "data" => data::run(&args::parse(spec, args)?, call, output),
        "render" => render::run(&args::parse(spec, args)?, call, output),
        _ => Err(Halt::Delegate),
    }
}

/// Исполнить команду и собрать её вывод. `Ok(None)` — команду ведёт движок.
fn execute(command: &str, args: &[String], call: &Call) -> (Output, anyhow::Result<Option<i32>>) {
    let mut output = Output::default();
    let result = match run_with(command, args, call, &mut output) {
        Ok(code) => Ok(Some(code)),
        Err(Halt::Delegate) => Ok(None),
        Err(Halt::Refuse(refusal)) => {
            refusal.lines().into_iter().for_each(|line| output.err(line));
            Ok(Some(CONFIG_ERROR))
        }
        Err(Halt::Broken(error)) => Err(error),
    };
    (output, result)
}

/// Команда над каталогом прогона. `None` — вызов не исполнен, его ведёт движок на
/// Node; `Some(код)` — исполнен, вывод напечатан.
pub fn run(command: &str, args: &[String], cwd: &Path, burnex_home: &Path) -> anyhow::Result<Option<i32>> {
    let env: HashMap<String, String> = std::env::vars_os().filter_map(|(name, value)| Some((name.into_string().ok()?, value.into_string().ok()?))).collect();
    let (output, result) = execute(command, args, &Call { cwd, burnex_home, env: &env });
    if !matches!(result, Ok(None)) {
        for (to_stderr, line) in &output.lines {
            if *to_stderr { eprintln!("{line}") } else { println!("{line}") }
        }
    }
    result
}

#[cfg(test)]
mod tests;
