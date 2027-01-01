//! Команды над каталогами прогонов: `decide`, `diff`, `apply`, `gc`, `assert-clean`,
//! `data`, `render`. Поведение то же, что у команд движка на Node
//! (`src/parts/pipeline/commands/`): тот же вывод, тот же код, те же файлы.
//!
//! Вызов проекта с чужими плагинами отдаётся движку — и всегда до первой строки
//! вывода и до первой правки диска.

#[macro_use]
extern crate burnex_base;

mod apply;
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
use burnex_base::cli::{CONFIG_ERROR, parse};
use burnex_document::config::merge::Source;
use burnex_document::config::resolve::{ProjectFile, ResolveOptions, Resolved, has_foreign_plugins, resolve_config};
use burnex_journal::{RunPaths, find_project_root, resolve_run};

/// Почему команда остановилась.
#[derive(Debug)]
pub(crate) enum Halt {
    Refuse(Fault),
    /// Вызов ведёт движок на Node: у проекта чужие плагины.
    Delegate,
    Broken(anyhow::Error),
}

impl From<Fault> for Halt {
    fn from(fault: Fault) -> Self {
        Halt::Refuse(fault)
    }
}

impl From<anyhow::Error> for Halt {
    fn from(error: anyhow::Error) -> Self {
        error.downcast::<Fault>().map_or_else(Halt::Broken, Halt::Refuse)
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

    /// Действующая конфигурация каталога `cwd`.
    pub fn config_at(&self, cwd: &Path) -> Outcome<Resolved> {
        let options = ResolveOptions { cwd: cwd.to_path_buf(), home: self.user_home(), global_path: Some(self.burnex_home.join("config.yml")), project: ProjectFile::Cabinet, flags: Vec::new() };
        Ok(resolve_config(&options)?)
    }

    /// Конфигурация и корни. Проект с чужими плагинами ведёт движок.
    pub fn place(&self) -> Outcome<Place> {
        let resolved = self.config_at(self.cwd)?;
        if has_foreign_plugins(&resolved, self.cwd) {
            return Err(Halt::Delegate);
        }
        // Пока `runs.root` не задан, прогоны лежат в доме Burnex — он может быть не в доме пользователя.
        let runs_root = if resolved.merged.provenance.get("runs.root") == Some(&Source::Builtin) { self.burnex_home.join("runs") } else { resolved.runs_root()? };
        Ok(Place { resolved, runs_root, project_root: find_project_root(self.cwd) })
    }
}

impl Place {
    /// Прогон по идентификатору, его хвосту или слову `latest`.
    pub fn run(&self, wanted: Option<&str>) -> Outcome<RunPaths> {
        resolve_run(&self.runs_root, &self.project_root, wanted).map_err(|error| {
            let text = error.to_string();
            match text.split_once("\n  ") {
                Some((message, hint)) => Fault::new(message).hint(hint).into(),
                None => Fault::new(text).into(),
            }
        })
    }

    /// Объявленные вложенные репозитории проекта.
    pub fn nested_repos(&self) -> &[String] {
        self.resolved.config.project.nested_repos.as_deref().unwrap_or_default()
    }
}

fn run_with(command: &str, args: &[String], call: &Call, output: &mut Output) -> Outcome<i32> {
    // Эти две от конфигурации не зависят; остальным отказ конфигурации важнее отказа разбора.
    match command {
        "data" => return data::run(&parse(command, args)?, call, output),
        "render" => return render::run(&parse(command, args)?, call, output),
        _ => {}
    }
    let place = call.place()?;
    let args = parse(command, args)?;
    match command {
        "decide" => decide::run(&args, call, &place, output),
        "diff" => diff::run(&args, call, &place, output),
        "apply" => apply::run(&args, call, &place, output),
        "gc" => gc::run(&args, &place, output),
        "assert-clean" => assert_clean::run(&args, call),
        other => Err(anyhow::anyhow!("команда {other} не из этого крейта").into()),
    }
}

/// Исполнить команду и собрать её вывод. `Ok(None)` — команду ведёт движок.
fn execute(command: &str, args: &[String], call: &Call) -> (Output, anyhow::Result<Option<i32>>) {
    let mut output = Output::default();
    let result = match run_with(command, args, call, &mut output) {
        Ok(code) => Ok(Some(code)),
        Err(Halt::Delegate) => Ok(None),
        Err(Halt::Refuse(fault)) => {
            fault.lines().into_iter().for_each(|line| output.err(line));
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
