//! Общее двух команд: разбор аргументов (`src/kernel/cli/args.ts`), печать
//! отказа (`src/kernel/cli/output.ts`), окружение вызова.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use burnex_base::Fault;
use burnex_document::config::resolve::{ResolveOptions, Resolved, has_foreign_plugins, resolve_config};

/// Код возврата отказа конфигурации и вызова.
pub(crate) const CONFIG_ERROR: i32 = 2;
/// Код возврата проваленной работы: команда стоит гейтом.
pub(crate) const JOB_FAILED: i32 = 1;

/// Вывод команды: строки стандартного вывода и строки ошибок.
#[derive(Debug, Default)]
pub(crate) struct Io {
    pub out: String,
    pub err: String,
}

impl Io {
    pub fn out(&mut self, line: &str) {
        self.out.push_str(line);
        self.out.push('\n');
    }

    pub fn err(&mut self, line: &str) {
        self.err.push_str(line);
        self.err.push('\n');
    }
}

/// Откуда вызвана команда и что ей дано.
pub(crate) struct Place<'a> {
    pub cwd: &'a Path,
    pub burnex_home: &'a Path,
    pub user_home: PathBuf,
    pub env: HashMap<String, String>,
    /// Стандартный ввод целиком; `None` — ввод с терминала.
    pub stdin: &'a dyn Fn() -> Option<String>,
}

impl Place<'_> {
    /// Переменная движка по суффиксу: `BURNEX_X`, затем прежнее `STEPCAST_X`; пустое значение считается отсутствующим.
    pub fn engine_env(&self, suffix: &str) -> Option<&str> {
        ["BURNEX_", "STEPCAST_"].iter().find_map(|prefix| self.env.get(&format!("{prefix}{suffix}")).map(String::as_str).filter(|value| !value.is_empty()))
    }

    /// Конфигурация каталога запуска — то, что прежний движок разрешает до
    /// разбора аргументов. `None` — в проекте участвуют плагины, которых Rust
    /// не исполняет: они вправе менять и конфигурацию, и сами команды.
    pub fn startup(&self) -> Result<Option<Resolved>, Fault> {
        let resolved = self.config(self.cwd)?;
        Ok((!has_foreign_plugins(&resolved, self.cwd)).then_some(resolved))
    }

    pub fn config(&self, cwd: &Path) -> Result<Resolved, Fault> {
        resolve_config(&ResolveOptions { cwd: cwd.to_path_buf(), home: self.user_home.clone(), global_path: Some(self.burnex_home.join("config.yml")), ..ResolveOptions::default() })
    }
}

/// Строки отказа, который читает человек: что, где и что делать.
pub(crate) fn fault_lines(fault: &Fault) -> Vec<String> {
    let mut lines = vec![format!("ошибка: {}", fault.message)];
    let location: Vec<&str> = [fault.file.as_deref(), fault.at.as_deref()].into_iter().flatten().collect();
    if !location.is_empty() {
        lines.push(format!("  где: {}", location.join(": ")));
    }
    if let Some(hint) = &fault.hint {
        lines.push(format!("  {hint}"));
    }
    lines
}

/// Напечатать отказ в поток ошибок и вернуть код возврата. Отказ, которого
/// движок не предвидел, — дефект: печатается как внутренняя ошибка.
pub(crate) fn report(error: &anyhow::Error, io: &mut Io) -> i32 {
    match error.downcast_ref::<Fault>() {
        Some(fault) => fault_lines(fault).iter().for_each(|line| io.err(line)),
        None => io.err(&format!("внутренняя ошибка: {error}")),
    }
    CONFIG_ERROR
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum FlagKind {
    Text,
    Switch,
}

pub(crate) struct CommandSpec {
    pub name: &'static str,
    pub description: &'static str,
    pub positional: &'static [&'static str],
    pub flags: &'static [(&'static str, FlagKind, &'static str)],
}

#[derive(Debug, Default)]
pub(crate) struct ParsedArgs {
    pub positional: Vec<String>,
    pub text: HashMap<&'static str, String>,
    pub switches: HashMap<&'static str, bool>,
}

impl ParsedArgs {
    pub fn text(&self, name: &str) -> Option<&str> {
        self.text.get(name).map(String::as_str)
    }

    pub fn switch(&self, name: &str) -> bool {
        self.switches.get(name).copied().unwrap_or(false)
    }
}

fn usage(spec: &CommandSpec) -> String {
    let args: Vec<String> = spec.positional.iter().map(|item| format!("<{item}>")).collect();
    let mut lines = vec![format!("  burnex {}{} — {}", spec.name, if args.is_empty() { String::new() } else { format!(" {}", args.join(" ")) }, spec.description)];
    lines.extend(spec.flags.iter().map(|(flag, _, description)| format!("      --{flag} — {description}")));
    lines.join("\n")
}

/// Разобрать аргументы после имени команды.
pub(crate) fn parse_args(spec: &CommandSpec, rest: &[String]) -> Result<ParsedArgs, Fault> {
    let mut parsed = ParsedArgs::default();
    let mut index = 0;
    while index < rest.len() {
        let token = &rest[index];
        index += 1;
        if !token.starts_with('-') {
            parsed.positional.push(token.clone());
            continue;
        }
        let (raw_name, inline) = match token.split_once('=') {
            Some((name, value)) => (name, Some(value)),
            None => (token.as_str(), None),
        };
        let name = raw_name.strip_prefix("--").or_else(|| raw_name.strip_prefix('-')).unwrap_or(raw_name);
        let Some((flag, kind, _)) = spec.flags.iter().find(|(flag, _, _)| *flag == name) else {
            return Err(Fault::new(format!("Неизвестный флаг --{name} у команды {}", spec.name)).hint(usage(spec)));
        };
        if *kind == FlagKind::Switch {
            if let Some(value) = inline.filter(|value| !matches!(*value, "true" | "false")) {
                return Err(Fault::new(format!("Флаг --{name} логический и не принимает значение {value}")));
            }
            parsed.switches.insert(flag, inline != Some("false"));
            continue;
        }
        let value = match inline {
            Some(value) => value.to_string(),
            None => match rest.get(index).filter(|next| !next.starts_with('-')) {
                Some(next) => {
                    index += 1;
                    next.clone()
                }
                None => return Err(Fault::new(format!("Флаг --{name} требует значения"))),
            },
        };
        parsed.text.insert(flag, value);
    }
    if parsed.positional.len() > spec.positional.len() {
        return Err(Fault::new(format!("Команда {} принимает не больше {} позиционных аргументов, получено {}", spec.name, spec.positional.len(), parsed.positional.len())).hint(usage(spec)));
    }
    Ok(parsed)
}
