//! Проверка формы теми же словами, что zod в нынешнем движке, и выбор
//! замечания по правилу `describeSchemaFailure` (`src/kernel/schema-failure.ts`):
//! незнакомый ключ важнее прочих, дальше — самое глубокое; у объединения
//! берётся ветвь с меньшим числом замечаний.

use serde_json::{Map, Value};

/// Проверка строки сверх длины: `None` — годится, иначе текст отказа.
pub type Check = fn(&str) -> Option<String>;

pub enum Shape {
    Text { min: usize, max: Option<usize>, check: Option<Check> },
    Number { int: bool, min: Option<i64> },
    Flag,
    /// Одна из названных строк.
    Literal(&'static [&'static str]),
    Nullable(Box<Shape>),
    List { item: Box<Shape>, min: usize },
    /// Строгий объект: поля в порядке схемы, признак обязательности.
    Object(Vec<(&'static str, Shape, bool)>),
    Record { key: Check, value: Box<Shape> },
    Union(Vec<Shape>),
}

pub fn text() -> Shape {
    Shape::Text { min: 1, max: None, check: None }
}

pub fn number() -> Shape {
    Shape::Number { int: false, min: None }
}

pub fn int(min: i64) -> Shape {
    Shape::Number { int: true, min: Some(min) }
}

pub fn list(item: Shape) -> Shape {
    Shape::List { item: Box::new(item), min: 0 }
}

pub fn nullable(inner: Shape) -> Shape {
    Shape::Nullable(Box::new(inner))
}

enum Kind {
    Plain,
    UnknownKeys,
    Union(Vec<Vec<Issue>>),
    Key(Vec<Issue>),
}

struct Issue {
    path: Vec<String>,
    message: String,
    kind: Kind,
}

fn plain(message: String) -> Issue {
    Issue { path: Vec::new(), message, kind: Kind::Plain }
}

fn received(value: Option<&Value>) -> &'static str {
    match value {
        None => "undefined",
        Some(Value::Null) => "null",
        Some(Value::Bool(_)) => "boolean",
        Some(Value::Number(_)) => "number",
        Some(Value::String(_)) => "string",
        Some(Value::Array(_)) => "array",
        Some(Value::Object(_)) => "object",
    }
}

fn expected(name: &str, value: Option<&Value>) -> Vec<Issue> {
    vec![plain(format!("Invalid input: expected {name}, received {}", received(value)))]
}

fn under(name: &str, issues: Vec<Issue>) -> impl Iterator<Item = Issue> {
    let name = name.to_string();
    issues.into_iter().map(move |mut issue| {
        issue.path.insert(0, name.clone());
        issue
    })
}

fn collect(shape: &Shape, value: Option<&Value>) -> Vec<Issue> {
    match shape {
        Shape::Text { min, max, check } => {
            let Some(Value::String(text)) = value else { return expected("string", value) };
            let length = text.encode_utf16().count();
            let mut issues = Vec::new();
            if length < *min {
                issues.push(plain(format!("Too small: expected string to have >={min} characters")));
            }
            if let Some(max) = max.filter(|max| length > *max) {
                issues.push(plain(format!("Too big: expected string to have <={max} characters")));
            }
            if let Some(message) = check.and_then(|check| check(text)) {
                issues.push(plain(message));
            }
            issues
        }
        Shape::Number { int, min } => {
            let Some(number) = value.and_then(Value::as_f64) else { return expected("number", value) };
            if *int && number.fract() != 0.0 {
                return expected("int", value);
            }
            match min {
                Some(min) if number < *min as f64 => vec![plain(format!("Too small: expected number to be >={min}"))],
                _ => Vec::new(),
            }
        }
        Shape::Flag => match value {
            Some(Value::Bool(_)) => Vec::new(),
            _ => expected("boolean", value),
        },
        Shape::Literal(options) => {
            if value.and_then(Value::as_str).is_some_and(|text| options.contains(&text)) {
                return Vec::new();
            }
            let branches = options.iter().map(|option| vec![plain(format!("Invalid input: expected \"{option}\""))]).collect();
            vec![Issue { path: Vec::new(), message: "Invalid input".to_string(), kind: Kind::Union(branches) }]
        }
        Shape::Nullable(inner) => match value {
            Some(Value::Null) => Vec::new(),
            _ => collect(inner, value),
        },
        Shape::List { item, min } => {
            let Some(Value::Array(items)) = value else { return expected("array", value) };
            let mut issues = Vec::new();
            if items.len() < *min {
                issues.push(plain(format!("Too small: expected array to have >={min} items")));
            }
            for (index, element) in items.iter().enumerate() {
                issues.extend(under(&index.to_string(), collect(item, Some(element))));
            }
            issues
        }
        Shape::Object(fields) => {
            let Some(Value::Object(given)) = value else { return expected("object", value) };
            let mut issues = Vec::new();
            for (name, inner, required) in fields {
                match given.get(*name) {
                    None if !required => {}
                    field => issues.extend(under(name, collect(inner, field))),
                }
            }
            let unknown: Vec<&str> = given.keys().map(String::as_str).filter(|key| !fields.iter().any(|(name, _, _)| name == key)).collect();
            if !unknown.is_empty() {
                let noun = if unknown.len() == 1 { "неизвестный ключ" } else { "неизвестные ключи" };
                issues.push(Issue { path: Vec::new(), message: format!("{noun} {}", unknown.join(", ")), kind: Kind::UnknownKeys });
            }
            issues
        }
        Shape::Record { key, value: inner } => {
            let Some(Value::Object(given)) = value else { return expected("record", value) };
            let mut issues = Vec::new();
            for (name, field) in given {
                match key(name) {
                    Some(message) => issues.push(Issue { path: vec![name.clone()], message: "Invalid key in record".to_string(), kind: Kind::Key(vec![plain(message)]) }),
                    None => issues.extend(under(name, collect(inner, Some(field)))),
                }
            }
            issues
        }
        Shape::Union(options) => {
            let branches: Vec<Vec<Issue>> = options.iter().map(|option| collect(option, value)).collect();
            if branches.iter().any(Vec::is_empty) {
                return Vec::new();
            }
            vec![Issue { path: Vec::new(), message: "Invalid input".to_string(), kind: Kind::Union(branches) }]
        }
    }
}

pub fn is_valid(shape: &Shape, value: &Value) -> bool {
    collect(shape, Some(value)).is_empty()
}

/// Отказ формы: текст и место (путь через точку; `None` — корень).
pub struct Failure {
    pub message: String,
    pub at: Option<String>,
}

fn explain_issues(issues: &[Issue], prefix: &[String]) -> Failure {
    let at = |path: &[String]| (!path.is_empty()).then(|| path.join("."));
    let mut best: Option<&Issue> = None;
    for issue in issues {
        let rank = |issue: &Issue| (matches!(issue.kind, Kind::UnknownKeys), issue.path.len());
        if best.is_none_or(|current| rank(issue) > rank(current)) {
            best = Some(issue);
        }
    }
    let Some(issue) = best else { return Failure { message: "неизвестная ошибка".to_string(), at: at(prefix) } };
    let path = [prefix, &issue.path].concat();
    match &issue.kind {
        Kind::Union(branches) => {
            let depth = |branch: &[Issue]| branch.iter().map(|issue| issue.path.len()).max().unwrap_or(0);
            let mut chosen: Option<&Vec<Issue>> = None;
            for branch in branches.iter().filter(|branch| !branch.is_empty()) {
                if chosen.is_none_or(|current| branch.len() < current.len() || (branch.len() == current.len() && depth(branch) > depth(current))) {
                    chosen = Some(branch);
                }
            }
            if let Some(branch) = chosen {
                return explain_issues(branch, &path);
            }
        }
        Kind::Key(inner) if !inner.is_empty() => return explain_issues(inner, &path),
        _ => {}
    }
    Failure { message: issue.message.clone(), at: at(&path) }
}

/// Первый по важности отказ формы; `None` — значение годится.
pub fn explain(shape: &Shape, value: &Value) -> Option<Failure> {
    let issues = collect(shape, Some(value));
    (!issues.is_empty()).then(|| explain_issues(&issues, &[]))
}

/// Значение, каким его отдаёт разбор zod: поля объекта в порядке схемы.
/// Вызывается для значения, которое форму проходит.
pub fn parsed(shape: &Shape, value: &Value) -> Value {
    match (shape, value) {
        (Shape::Nullable(inner), value) if !value.is_null() => parsed(inner, value),
        (Shape::List { item, .. }, Value::Array(items)) => Value::Array(items.iter().map(|element| parsed(item, element)).collect()),
        (Shape::Object(fields), Value::Object(given)) => {
            let mut out = Map::new();
            for (name, inner, _) in fields {
                if let Some(field) = given.get(*name) {
                    out.insert((*name).to_string(), parsed(inner, field));
                }
            }
            Value::Object(out)
        }
        (Shape::Record { value: inner, .. }, Value::Object(given)) => Value::Object(given.iter().map(|(name, field)| (name.clone(), parsed(inner, field))).collect()),
        (Shape::Union(options), value) => options.iter().find(|option| is_valid(option, value)).map_or_else(|| value.clone(), |option| parsed(option, value)),
        _ => value.clone(),
    }
}
