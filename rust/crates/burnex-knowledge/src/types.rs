//! Контракт источника знания: четыре глагола, JSON на входе и выходе
//! (`src/parts/pipeline/domain/knowledge/types.ts`). Порядок ключей JSON — как
//! у прежнего движка: его читают человек и чужие сценарии.

use anyhow::Result;
use burnex_base::units::json_number;
use serde_json::{Map, Value, json};

use crate::zod::{Shape, defaulted, filled, list, optional, record, required, text};

/// Селектор записи контекста: оглавление, отбор по области, отбор по имени.
#[derive(Debug, Clone, PartialEq)]
pub enum Selector {
    Index,
    Scope { scope: Vec<String>, budget: Option<f64> },
    Id { id: Vec<String>, budget: Option<f64> },
}

/// Запись оглавления: заголовок и область, без тела.
#[derive(Debug, Clone, PartialEq)]
pub struct IndexEntry {
    pub id: String,
    pub title: String,
    pub scope: Vec<String>,
}

impl IndexEntry {
    pub fn to_json(&self) -> Value {
        json!({ "id": self.id, "title": self.title, "scope": self.scope })
    }
}

/// Отобранная запись: ровно одно из `path` и `text`.
#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub id: String,
    pub title: String,
    /// Путь относительно корня репозитория.
    pub path: Option<String>,
    pub text: Option<String>,
    pub tokens: f64,
}

impl Entry {
    pub fn to_json(&self) -> Value {
        let mut out = Map::new();
        out.insert("id".into(), json!(self.id));
        out.insert("title".into(), json!(self.title));
        if let Some(path) = &self.path {
            out.insert("path".into(), json!(path));
        }
        if let Some(text) = &self.text {
            out.insert("text".into(), json!(text));
        }
        out.insert("tokens".into(), json_number(self.tokens));
        Value::Object(out)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Red,
    Yellow,
}

/// Нарушение целостности памяти: `red` проваливает гейт, `yellow` попадает в отчёт.
#[derive(Debug, Clone, PartialEq)]
pub struct Problem {
    pub id: Option<String>,
    pub kind: String,
    pub level: Level,
    pub detail: String,
}

impl Problem {
    pub(crate) fn new(id: Option<&str>, kind: &str, level: Level, detail: String) -> Self {
        Self { id: id.map(str::to_string), kind: kind.to_string(), level, detail }
    }

    pub fn to_json(&self) -> Value {
        let mut out = Map::new();
        if let Some(id) = &self.id {
            out.insert("id".into(), json!(id));
        }
        out.insert("kind".into(), json!(self.kind));
        out.insert("level".into(), json!(if self.level == Level::Red { "red" } else { "yellow" }));
        out.insert("detail".into(), json!(self.detail));
        Value::Object(out)
    }
}

/// Есть ли среди нарушений хоть одно, проваливающее гейт.
pub fn has_red_problem(problems: &[Problem]) -> bool {
    problems.iter().any(|problem| problem.level == Level::Red)
}

#[derive(Debug, Clone, PartialEq)]
pub struct DatedAnchor {
    pub id: String,
    pub path: String,
    pub since: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ClearedAnchor {
    pub id: String,
    pub path: String,
}

/// Отчёт акта датирования: какие якоря получили момент обнаружения, а с каких он снят.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Recorded {
    pub dated: Vec<DatedAnchor>,
    pub cleared: Vec<ClearedAnchor>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CheckResponse {
    pub ok: bool,
    pub problems: Vec<Problem>,
    /// Только на запрос с `record`.
    pub recorded: Option<Recorded>,
}

impl CheckResponse {
    pub fn to_json(&self) -> Value {
        let mut out = Map::new();
        out.insert("ok".into(), json!(self.ok));
        out.insert("problems".into(), Value::Array(self.problems.iter().map(Problem::to_json).collect()));
        if let Some(recorded) = &self.recorded {
            let dated: Vec<Value> = recorded.dated.iter().map(|item| json!({ "id": item.id, "path": item.path, "since": item.since })).collect();
            let cleared: Vec<Value> = recorded.cleared.iter().map(|item| json!({ "id": item.id, "path": item.path })).collect();
            out.insert("recorded".into(), json!({ "dated": dated, "cleared": cleared }));
        }
        Value::Object(out)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct WriteRequest {
    pub id: String,
    pub title: String,
    pub scope: Vec<String>,
    pub anchors: Vec<String>,
    pub body: String,
    /// `active` или `superseded`.
    pub status: Option<String>,
    pub supersedes: Option<Vec<String>>,
}

impl WriteRequest {
    pub fn to_json(&self) -> Value {
        let mut out = Map::new();
        out.insert("id".into(), json!(self.id));
        out.insert("title".into(), json!(self.title));
        out.insert("scope".into(), json!(self.scope));
        out.insert("anchors".into(), json!(self.anchors));
        out.insert("body".into(), json!(self.body));
        if let Some(status) = &self.status {
            out.insert("status".into(), json!(status));
        }
        if let Some(supersedes) = &self.supersedes {
            out.insert("supersedes".into(), json!(supersedes));
        }
        Value::Object(out)
    }

    /// Запрос из значения, уже прошедшего схему.
    pub(crate) fn from_parsed(value: &Value) -> Self {
        Self {
            id: word(value, "id"),
            title: word(value, "title"),
            scope: words(&value["scope"]),
            anchors: words(&value["anchors"]),
            body: word(value, "body"),
            status: value.get("status").and_then(Value::as_str).map(str::to_string),
            supersedes: value.get("supersedes").map(words),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct WriteResponse {
    pub ok: bool,
    pub path: Option<String>,
    pub problems: Vec<Problem>,
}

impl WriteResponse {
    pub fn to_json(&self) -> Value {
        let mut out = Map::new();
        out.insert("ok".into(), json!(self.ok));
        if let Some(path) = &self.path {
            out.insert("path".into(), json!(path));
        }
        out.insert("problems".into(), Value::Array(self.problems.iter().map(Problem::to_json).collect()));
        Value::Object(out)
    }
}

/// Источник знания глазами движка. Синхронный намеренно: сборка контекста
/// обязана уложиться в бюджет до запуска шага.
pub trait KnowledgeSource {
    fn index(&self) -> Result<Vec<IndexEntry>>;
    fn select(&self, selector: &Selector) -> Result<Vec<Entry>>;
    /// `record` требует датировать обнаруженные расхождения.
    fn check(&self, record: bool) -> Result<CheckResponse>;
    fn write(&self, request: &WriteRequest) -> Result<WriteResponse>;
}

fn word(value: &Value, key: &str) -> String {
    value[key].as_str().unwrap_or_default().to_string()
}

fn words(value: &Value) -> Vec<String> {
    value.as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_string).collect()
}

pub(crate) fn index_entry_from(value: &Value) -> IndexEntry {
    IndexEntry { id: word(value, "id"), title: word(value, "title"), scope: words(&value["scope"]) }
}

pub(crate) fn entry_from(value: &Value) -> Entry {
    let optional = |key: &str| value.get(key).and_then(Value::as_str).map(str::to_string);
    Entry { id: word(value, "id"), title: word(value, "title"), path: optional("path"), text: optional("text"), tokens: value["tokens"].as_f64().unwrap_or(0.0) }
}

pub(crate) fn problem_from(value: &Value) -> Problem {
    Problem {
        id: value.get("id").and_then(Value::as_str).map(str::to_string),
        kind: word(value, "kind"),
        level: if value["level"] == "red" { Level::Red } else { Level::Yellow },
        detail: word(value, "detail"),
    }
}

pub(crate) fn check_response_from(value: &Value) -> CheckResponse {
    let items = |value: &Value| value.as_array().cloned().unwrap_or_default();
    CheckResponse {
        ok: value["ok"] == true,
        problems: items(&value["problems"]).iter().map(problem_from).collect(),
        recorded: value.get("recorded").map(|recorded| Recorded {
            dated: items(&recorded["dated"]).iter().map(|item| DatedAnchor { id: word(item, "id"), path: word(item, "path"), since: word(item, "since") }).collect(),
            cleared: items(&recorded["cleared"]).iter().map(|item| ClearedAnchor { id: word(item, "id"), path: word(item, "path") }).collect(),
        }),
    }
}

pub(crate) fn write_response_from(value: &Value) -> WriteResponse {
    WriteResponse {
        ok: value["ok"] == true,
        path: value.get("path").and_then(Value::as_str).map(str::to_string),
        problems: value["problems"].as_array().into_iter().flatten().map(problem_from).collect(),
    }
}

/// Идентификатор записываемой единицы: из него собирается имя файла, поэтому
/// разделителей и ведущей точки нет вовсе — `^[A-Za-z0-9][A-Za-z0-9._-]*$`.
pub fn is_valid_id(id: &str) -> bool {
    let mut bytes = id.bytes();
    bytes.next().is_some_and(|first| first.is_ascii_alphanumeric()) && bytes.all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
}

fn index_entry_shape() -> Shape {
    record(vec![required("id", filled()), required("title", filled()), defaulted("scope", list(text()))])
}

pub(crate) fn index_response_shape() -> Shape {
    record(vec![required("entries", list(index_entry_shape()))])
}

fn exactly_one_of_path_and_text(entry: &Map<String, Value>) -> bool {
    entry.contains_key("path") != entry.contains_key("text")
}

pub(crate) fn select_response_shape() -> Shape {
    let entry = Shape::Record {
        fields: vec![required("id", filled()), required("title", filled()), optional("path", text()), optional("text", text()), required("tokens", Shape::Number { min_zero: true })],
        rule: Some((exactly_one_of_path_and_text, "Запись знания обязана нести ровно одно из path и text")),
    };
    record(vec![required("entries", list(entry))])
}

fn problem_shape() -> Shape {
    record(vec![optional("id", text()), required("kind", filled()), required("level", Shape::OneOf(&["red", "yellow"])), required("detail", filled())])
}

pub(crate) fn check_response_shape() -> Shape {
    let dated = record(vec![required("id", filled()), required("path", filled()), required("since", filled())]);
    let cleared = record(vec![required("id", filled()), required("path", filled())]);
    let recorded = record(vec![defaulted("dated", list(dated)), defaulted("cleared", list(cleared))]);
    record(vec![required("ok", Shape::Bool), defaulted("problems", list(problem_shape())), optional("recorded", recorded)])
}

pub(crate) fn write_request_shape() -> Shape {
    let id = Shape::Text { min: true, pattern: Some((is_valid_id, "Идентификатор состоит из букв, цифр, точки, дефиса и подчёркивания и начинается с буквы или цифры")) };
    record(vec![
        required("id", id),
        required("title", filled()),
        defaulted("scope", list(text())),
        defaulted("anchors", list(text())),
        required("body", filled()),
        optional("status", Shape::OneOf(&["active", "superseded"])),
        optional("supersedes", list(text())),
    ])
}

pub(crate) fn write_response_shape() -> Shape {
    record(vec![required("ok", Shape::Bool), optional("path", text()), defaulted("problems", list(problem_shape()))])
}
