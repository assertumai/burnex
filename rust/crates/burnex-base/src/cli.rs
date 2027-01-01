//! Разбор доводов команд и печать отказа: правила и слова те же, что у `src/kernel/cli/args.ts`
//! и `output.ts`. Перечень команд с флагами и описаниями выгружен из поставки
//! (`schemas/commands.json`, `npm run vectors:rust`).

use std::sync::LazyLock;

use serde::Deserialize;
use serde_json::Map;

use crate::Fault;
use crate::units::js_to_number;

/// Код возврата отказа конфигурации и вызова.
pub const CONFIG_ERROR: i32 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
enum Kind {
    String,
    Number,
    Boolean,
    KeyValue,
}

#[derive(Debug, Deserialize)]
struct FlagSpec {
    kind: Kind,
    description: String,
}

#[derive(Debug, Deserialize)]
struct Spec {
    description: String,
    positional: Vec<String>,
    flags: Map<String, serde_json::Value>,
}

static COMMANDS: LazyLock<Map<String, serde_json::Value>> = LazyLock::new(|| serde_json::from_str(include_str!("../schemas/commands.json")).expect("перечень команд"));

fn flag_of(spec: &Spec, name: &str) -> Option<FlagSpec> {
    FlagSpec::deserialize(spec.flags.get(name)?).ok()
}

/// Справка одной команды — подсказка отказа разбора.
fn usage(command: &str, spec: &Spec) -> String {
    let args: String = spec.positional.iter().map(|item| format!(" <{item}>")).collect();
    let mut lines = vec![format!("  burnex {command}{args} — {}", spec.description)];
    lines.extend(spec.flags.keys().filter_map(|flag| Some(format!("      --{flag} — {}", flag_of(spec, flag)?.description))));
    lines.join("\n")
}

/// Значение флага.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Text(String),
    Number(f64),
    Switch(bool),
    /// Пары `ключ=значение`; флаг повторяется.
    Pairs(Vec<(String, String)>),
}

/// Разобранный вызов.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Args {
    pub positional: Vec<String>,
    flags: Vec<(String, Value)>,
}

impl Args {
    pub fn positional(&self, index: usize) -> Option<&str> {
        self.positional.get(index).map(String::as_str)
    }

    pub fn flag(&self, name: &str) -> Option<&Value> {
        self.flags.iter().find(|(flag, _)| flag == name).map(|(_, value)| value)
    }

    pub fn text(&self, name: &str) -> Option<&str> {
        match self.flag(name) {
            Some(Value::Text(text)) => Some(text),
            _ => None,
        }
    }

    pub fn number(&self, name: &str) -> Option<f64> {
        match self.flag(name) {
            Some(Value::Number(number)) => Some(*number),
            _ => None,
        }
    }

    /// Поднят ли логический флаг.
    pub fn on(&self, name: &str) -> bool {
        self.flag(name) == Some(&Value::Switch(true))
    }

    pub fn pairs(&self, name: &str) -> &[(String, String)] {
        match self.flag(name) {
            Some(Value::Pairs(pairs)) => pairs,
            _ => &[],
        }
    }

    fn set(&mut self, name: &str, value: Value) {
        match self.flags.iter_mut().find(|(flag, _)| flag == name) {
            Some((_, known)) => *known = value,
            None => self.flags.push((name.to_string(), value)),
        }
    }
}

/// Разобрать доводы команды поставки; `args` — слова после её имени.
pub fn parse(command: &str, args: &[String]) -> Result<Args, Fault> {
    let spec = COMMANDS.get(command).and_then(|spec| Spec::deserialize(spec).ok()).ok_or_else(|| Fault::new(format!("Неизвестная команда: {command}")))?;
    let mut parsed = Args::default();
    let mut rest = args.iter().peekable();
    while let Some(token) = rest.next() {
        if !token.starts_with('-') {
            parsed.positional.push(token.clone());
            continue;
        }
        let (raw, inline) = match token.split_once('=') {
            Some((name, value)) => (name, Some(value)),
            None => (token.as_str(), None),
        };
        // Одна или две черты в начале имени не различаются.
        let name = raw.strip_prefix("--").or_else(|| raw.strip_prefix('-')).unwrap_or(raw);
        let Some(FlagSpec { kind, .. }) = flag_of(&spec, name) else {
            return Err(Fault::new(format!("Неизвестный флаг --{name} у команды {command}")).hint(usage(command, &spec)));
        };
        if kind == Kind::Boolean {
            if let Some(value) = inline.filter(|value| !matches!(*value, "true" | "false")) {
                return Err(Fault::new(format!("Флаг --{name} логический и не принимает значение {value}")));
            }
            parsed.set(name, Value::Switch(inline != Some("false")));
            continue;
        }
        let value = match inline {
            Some(value) => value.to_string(),
            None => rest.next_if(|next| !next.starts_with('-')).cloned().ok_or_else(|| Fault::new(format!("Флаг --{name} требует значения")))?,
        };
        match kind {
            Kind::Number => {
                let number = js_to_number(&value);
                if !number.is_finite() {
                    return Err(Fault::new(format!("Флаг --{name} требует числа, получено {value}")));
                }
                parsed.set(name, Value::Number(number));
            }
            Kind::KeyValue => {
                let (key, text) = value.split_once('=').ok_or_else(|| Fault::new(format!("Флаг --{name} требует пары вида ключ=значение, получено {value}")))?;
                let mut pairs = parsed.pairs(name).to_vec();
                match pairs.iter_mut().find(|(known, _)| known == key) {
                    Some((_, known)) => *known = text.to_string(),
                    None => pairs.push((key.to_string(), text.to_string())),
                }
                parsed.set(name, Value::Pairs(pairs));
            }
            _ => parsed.set(name, Value::Text(value)),
        }
    }
    if parsed.positional.len() > spec.positional.len() {
        return Err(Fault::new(format!("Команда {command} принимает не больше {} позиционных аргументов, получено {}", spec.positional.len(), parsed.positional.len())).hint(usage(command, &spec)));
    }
    Ok(parsed)
}

impl Fault {
    /// Отказ строками, как его видит человек: сообщение, место, подсказка.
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

/// Напечатать отказ в поток ошибок и вернуть его код.
pub fn report(fault: &Fault) -> i32 {
    fault.lines().iter().for_each(|line| eprintln!("{line}"));
    CONFIG_ERROR
}
