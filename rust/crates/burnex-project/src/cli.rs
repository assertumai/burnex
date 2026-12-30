//! Разбор аргументов команды и печать отказа — как у движка (`src/kernel/cli`).

use std::collections::HashMap;

use burnex_base::Fault;

/// Вид флага команды.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Flag {
    Boolean,
    Text,
    /// Пары `ключ=значение`, флаг повторяется.
    Pairs,
}

#[derive(Debug, Default)]
pub(crate) struct Parsed {
    pub positional: Vec<String>,
    pub switches: Vec<String>,
    pub texts: HashMap<String, String>,
    pub pairs: Vec<(String, String)>,
}

/// Разобрать аргументы. `None` — вызов с ошибкой в аргументах: её текст и справку печатает движок.
pub(crate) fn parse(args: &[String], flags: &[(&str, Flag)], positional: usize) -> Option<Parsed> {
    let mut parsed = Parsed::default();
    let mut rest = args.iter().peekable();
    while let Some(token) = rest.next() {
        if !token.starts_with('-') {
            parsed.positional.push(token.clone());
            continue;
        }
        let (name, inline) = match token.split_once('=') {
            Some((name, value)) => (name, Some(value.to_string())),
            None => (token.as_str(), None),
        };
        let name = name.strip_prefix("--").or_else(|| name.strip_prefix('-')).unwrap_or(name);
        let (_, kind) = flags.iter().find(|(known, _)| *known == name)?;
        if *kind == Flag::Boolean {
            match inline.as_deref() {
                None | Some("true") => parsed.switches.push(name.to_string()),
                Some("false") => parsed.switches.retain(|known| known != name),
                Some(_) => return None,
            }
            continue;
        }
        let value = match inline {
            Some(value) => value,
            None => rest.next_if(|next| !next.starts_with('-'))?.clone(),
        };
        if *kind == Flag::Pairs {
            let (key, value) = value.split_once('=')?;
            parsed.pairs.retain(|(known, _)| known != key);
            parsed.pairs.push((key.to_string(), value.to_string()));
        } else {
            parsed.texts.insert(name.to_string(), value);
        }
    }
    (parsed.positional.len() <= positional).then_some(parsed)
}

/// Напечатать отказ в stderr и вернуть код ошибки конфигурации.
pub(crate) fn report(fault: &Fault) -> i32 {
    eprintln!("ошибка: {}", fault.message);
    let location = match (&fault.file, &fault.at) {
        (Some(file), Some(at)) => Some(format!("{file}: {at}")),
        (file, at) => file.clone().or_else(|| at.clone()),
    };
    if let Some(location) = location {
        eprintln!("  где: {location}");
    }
    if let Some(hint) = &fault.hint {
        eprintln!("  {hint}");
    }
    2
}
