//! Проверка значения произвольной JSON Schema — схемой параметров шага `uses`, полей вида шага,
//! структурированного выхода. Замечания звучат как у ajv (`Ajv2020`, `allErrors`, без строгого режима),
//! которым их проверяет движок на Node: порядок ключевых слов и тексты те же.
//!
//! Саму схему судит её метасхема — этой же проверкой, а чего метасхема не видит (ссылка в никуда,
//! негодный шаблон), называет [`defect`]. Слова `format` ajv здесь не проверяет — форматы ему не заданы.

use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

use regress::Regex;
use serde_json::{Map, Value};

/// Замечание проверки: путь к значению (`/a/0`, корень — пустая строка) и текст.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Remark {
    pub path: String,
    pub message: String,
}

type Rules = Map<String, Value>;

const DIALECT: &str = "https://json-schema.org/draft/2020-12/schema";
/// Слова ajv по видам значений, в порядке исполнения; первая строка — слова любого значения.
const GENERAL: [&str; 17] = ["$dynamicAnchor", "$dynamicRef", "$recursiveAnchor", "$recursiveRef", "id", "$ref", "type", "nullable", "const", "enum", "not", "anyOf", "oneOf", "allOf", "if", "then", "else"];
const NUMBER: [&str; 6] = ["maximum", "minimum", "exclusiveMaximum", "exclusiveMinimum", "multipleOf", "format"];
const STRING: [&str; 4] = ["maxLength", "minLength", "pattern", "format"];
const ARRAY: [&str; 9] = ["maxItems", "minItems", "prefixItems", "items", "contains", "uniqueItems", "maxContains", "minContains", "unevaluatedItems"];
const OBJECT: [&str; 11] =
    ["maxProperties", "minProperties", "required", "propertyNames", "additionalProperties", "dependencies", "properties", "patternProperties", "dependentRequired", "dependentSchemas", "unevaluatedProperties"];
/// Вложенных проверок одного и того же значения: больше — схема ссылается на себя по кругу.
const DEPTH: u32 = 100;

fn group(kind: &str) -> &'static [&'static str] {
    match kind {
        "number" => &NUMBER,
        "string" => &STRING,
        "array" => &ARRAY,
        "object" => &OBJECT,
        _ => &[],
    }
}

fn is_type(name: &str, value: &Value) -> bool {
    match name {
        "null" => value.is_null(),
        "boolean" => value.is_boolean(),
        "string" => value.is_string(),
        "array" => value.is_array(),
        "object" => value.is_object(),
        "number" => value.is_number(),
        "integer" => value.as_f64().is_some_and(|number| number.fract() == 0.0),
        _ => false,
    }
}

fn same(left: &Value, right: &Value) -> bool {
    match (left, right) {
        (Value::Number(left), Value::Number(right)) => left.as_f64() == right.as_f64(),
        (Value::Array(left), Value::Array(right)) => left.len() == right.len() && left.iter().zip(right).all(|(left, right)| same(left, right)),
        (Value::Object(left), Value::Object(right)) => left.len() == right.len() && left.iter().all(|(key, value)| right.get(key).is_some_and(|other| same(value, other))),
        _ => left == right,
    }
}

fn shown(limit: &Value) -> String {
    limit.as_f64().map_or_else(|| limit.to_string(), burnex_base::units::js_number)
}

fn escape(key: &str) -> String {
    key.replace('~', "~0").replace('/', "~1")
}

/// Есть ли в схеме хоть одно исполняемое слово: схема без них принимает всё.
fn has_rules(schema: &Value) -> bool {
    match schema {
        Value::Bool(accepts) => !accepts,
        Value::Object(rules) => rules.keys().any(|word| word == "$comment" || [&GENERAL[..], &NUMBER, &STRING, &ARRAY, &OBJECT].iter().any(|words| words.contains(&word.as_str()))),
        _ => false,
    }
}

/// Виды, которые допускает схема: `type` и `null` от `nullable`.
fn types_of(rules: &Rules) -> Result<Vec<&str>, String> {
    let mut types: Vec<&str> = match rules.get("type") {
        Some(Value::String(name)) => vec![name.as_str()],
        Some(Value::Array(names)) => names.iter().filter_map(Value::as_str).collect(),
        _ => Vec::new(),
    };
    match rules.get("nullable") {
        None => {}
        Some(Value::Bool(false)) if types.contains(&"null") => return Err("type: null contradicts nullable: false".to_string()),
        Some(_) if types.is_empty() => return Err("\"nullable\" cannot be used without \"type\"".to_string()),
        Some(Value::Bool(true)) if !types.contains(&"null") => types.push("null"),
        Some(_) => {}
    }
    Ok(types)
}

/// Шаблон строки: ajv собирает его с флагом `u`.
fn compile(pattern: &str) -> Option<Regex> {
    Regex::with_flags(pattern, "u").ok()
}

fn matches(pattern: &str, text: &str) -> bool {
    compile(pattern).is_some_and(|regex| regex.find(text).is_some())
}

/// Негодный шаблон словами V8 — в объёме частых случаев.
pub fn pattern_defect(pattern: &str, flags: &str) -> Option<String> {
    let reason = match Regex::with_flags(pattern, flags).err()?.text.as_str() {
        "Unbalanced parenthesis" if pattern.matches('(').count() > pattern.matches(')').count() => "Unterminated group",
        "Unbalanced parenthesis" => "Unmatched ')'",
        "Unbalanced bracket" => "Unterminated character class",
        "Invalid atom character" if pattern.starts_with([']', '}']) => "Lone quantifier brackets",
        "Invalid atom character" | "Quantifier not allowed here" => "Nothing to repeat",
        "Invalid braced quantifier" => "Incomplete quantifier",
        "Invalid character range" => "Range out of order in character class",
        "Incomplete escape" | "Unterminated escape" => "\\ at end of pattern",
        "Invalid unicode escape" => "Invalid Unicode escape",
        "Invalid character escape" => "Invalid escape",
        "Invalid token at named capture group identifier" => "Invalid capture group name",
        "Invalid group modifier" => "Invalid group",
        "Invalid named backreference syntax" => "Invalid named reference",
        "Invalid character at property escape start" => "Invalid property name",
        other => return Some(format!("Invalid regular expression: /{pattern}/{flags}: {other}")),
    };
    Some(format!("Invalid regular expression: /{pattern}/{flags}: {reason}"))
}

/// Адрес без пустого якоря в конце.
fn normalized(id: &str) -> &str {
    id.strip_suffix("#/").or_else(|| id.strip_suffix('#')).unwrap_or(id)
}

/// Адрес ссылки относительно базы (RFC 3986).
fn resolve_url(base: &str, reference: &str) -> String {
    let reference = normalized(reference);
    let (stem, _) = base.split_once('#').unwrap_or((base, ""));
    if reference.is_empty() || reference.starts_with('#') {
        return format!("{stem}{reference}");
    }
    let scheme = |url: &str| url.split_once(':').filter(|(name, _)| name.starts_with(|sign: char| sign.is_ascii_alphabetic()) && name.chars().all(|sign| sign.is_ascii_alphanumeric() || "+-.".contains(sign))).map(|(name, _)| name.len() + 1);
    if scheme(reference).is_some() {
        return reference.to_string();
    }
    let start = scheme(stem).unwrap_or(0);
    if reference.starts_with("//") {
        return format!("{}{reference}", &stem[..start]);
    }
    let root = stem[start..].strip_prefix("//").map_or(start, |rest| start + 2 + rest.find(['/', '?']).unwrap_or(rest.len()));
    let (head, path) = stem.split_at(root);
    let path = path.split('?').next().unwrap_or_default();
    if reference.starts_with('?') {
        return format!("{head}{path}{reference}");
    }
    let (wanted, tail) = reference.split_at(reference.find(['?', '#']).unwrap_or(reference.len()));
    let joined = match wanted.starts_with('/') {
        true => wanted.to_string(),
        false => match path.rfind('/') {
            Some(at) => format!("{}{wanted}", &path[..=at]),
            None if root > start => format!("/{wanted}"),
            None => wanted.to_string(),
        },
    };
    let mut kept: Vec<&str> = Vec::new();
    let parts: Vec<&str> = joined.split('/').collect();
    for (index, part) in parts.iter().enumerate() {
        let last = index + 1 == parts.len();
        match *part {
            "." if last => kept.push(""),
            "." => {}
            ".." => {
                if kept.len() > usize::from(joined.starts_with('/')) {
                    kept.pop();
                }
                if last {
                    kept.push("");
                }
            }
            part => kept.push(part),
        }
    }
    format!("{head}{}{tail}", kept.join("/"))
}

/// Документ схемы: корень, его адрес и вложенные схемы со своими `$id` и якорями.
struct Document<'s> {
    root: &'s Value,
    base: String,
    named: HashMap<String, (&'s Value, String)>,
}

/// Схема на своём месте: документ и адрес, от которого отсчитываются её ссылки.
#[derive(Clone)]
struct Spot<'s> {
    schema: &'s Value,
    document: &'s Document<'s>,
    base: String,
}

/// Метасхемы 2020-12, которые ajv знает всегда.
fn metaschemas() -> &'static [Document<'static>] {
    static ALL: OnceLock<Vec<Document<'static>>> = OnceLock::new();
    ALL.get_or_init(|| {
        let parsed: Vec<Value> = serde_json::from_str(include_str!("json-schema-2020-12.json")).expect("метасхемы разбираются");
        let kept: &'static [Value] = Vec::leak(parsed);
        kept.iter().map(|root| Document::new(root).expect("якоря метасхем годны")).collect()
    })
}

fn metaschema(id: &str) -> Option<&'static Document<'static>> {
    let id = if id == "http://json-schema.org/schema" { DIALECT } else { id };
    metaschemas().iter().find(|document| document.base == id)
}

impl<'s> Document<'s> {
    fn new(root: &'s Value) -> Result<Self, String> {
        let base = normalized(root.get("$id").and_then(Value::as_str).unwrap_or_default()).to_string();
        let mut document = Self { root, base: base.clone(), named: HashMap::new() };
        document.index(root, &base, true)?;
        Ok(document)
    }

    /// Найти вложенные схемы с `$id`, `$anchor` и `$dynamicAnchor`; у корня ajv якорей не собирает.
    fn index(&mut self, schema: &'s Value, base: &str, root: bool) -> Result<(), String> {
        let Value::Object(rules) = schema else { return Ok(()) };
        let mut base = base.to_string();
        if !root {
            if let Some(id) = rules.get("$id").and_then(Value::as_str) {
                base = resolve_url(&base, id);
                self.name(base.clone(), schema, &base)?;
            }
            for anchor in ["$anchor", "$dynamicAnchor"].iter().filter_map(|word| rules.get(*word)?.as_str()) {
                if !anchor.starts_with(|sign: char| sign.is_ascii_alphabetic() || sign == '_') || !anchor.chars().all(|sign| sign.is_ascii_alphanumeric() || "-._".contains(sign)) {
                    return Err(format!("invalid anchor \"{anchor}\""));
                }
                self.name(resolve_url(&base, &format!("#{anchor}")), schema, &base)?;
            }
        }
        for (word, inner) in rules {
            match inner {
                Value::Array(list) if ["items", "allOf", "anyOf", "oneOf"].contains(&word.as_str()) => list.iter().try_for_each(|inner| self.index(inner, &base, false))?,
                Value::Object(fields) if ["$defs", "definitions", "properties", "patternProperties", "dependencies"].contains(&word.as_str()) => fields.values().try_for_each(|inner| self.index(inner, &base, false))?,
                Value::Object(_) if !["default", "enum", "const"].contains(&word.as_str()) => self.index(inner, &base, false)?,
                _ => {}
            }
        }
        Ok(())
    }

    fn name(&mut self, address: String, schema: &'s Value, base: &str) -> Result<(), String> {
        let taken = metaschema(&address).is_some_and(|known| !same(known.root, schema));
        if taken || self.named.contains_key(&address) {
            return Err(format!("reference \"{address}\" resolves to more than one schema"));
        }
        self.named.insert(address, (schema, base.to_string()));
        Ok(())
    }
}

impl<'s> Spot<'s> {
    fn root(document: &'s Document<'s>) -> Self {
        Self { schema: document.root, document, base: document.base.clone() }
    }

    fn rules(&self) -> Option<&'s Rules> {
        self.schema.as_object()
    }

    /// Вложенная схема.
    fn inner(&self, schema: &'s Value) -> Self {
        let base = schema.get("$id").and_then(Value::as_str).map_or_else(|| self.base.clone(), |id| resolve_url(&self.base, id));
        Self { schema, document: self.document, base }
    }

    /// Схема, на которую указывает ссылка.
    fn target(&self, reference: &str) -> Option<Self> {
        let address = resolve_url(&self.base, reference);
        if let Some((schema, base)) = self.document.named.get(&address) {
            return Some(Self { schema, document: self.document, base: base.clone() });
        }
        let (stem, fragment) = address.split_once('#').unwrap_or((&address, ""));
        let start = if stem == self.document.base {
            Self::root(self.document)
        } else if let Some((schema, base)) = self.document.named.get(stem) {
            Self { schema, document: self.document, base: base.clone() }
        } else {
            Self::root(metaschema(stem)?)
        };
        if fragment.is_empty() {
            return Some(start);
        }
        let mut found = start;
        for part in fragment.strip_prefix('/')?.split('/') {
            let key = decoded(part).replace("~1", "/").replace("~0", "~");
            let schema = match found.schema {
                Value::Object(fields) => fields.get(&key)?,
                Value::Array(items) => items.get(key.parse::<usize>().ok()?)?,
                _ => return None,
            };
            // Имя поля в перечне схем — не схема: `$id` под ним адреса не меняет.
            let keyed = ["properties", "patternProperties", "enum", "dependencies", "definitions"].contains(&part);
            found = if keyed { Self { schema, ..found } } else { found.inner(schema) };
        }
        Some(found)
    }
}

/// Раскрыть `%XX`.
fn decoded(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        let code = (bytes[at] == b'%').then(|| text.get(at + 1..at + 3).and_then(|code| u8::from_str_radix(code, 16).ok())).flatten();
        out.push(code.unwrap_or(bytes[at]));
        at += if code.is_some() { 3 } else { 1 };
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Есть ли в схеме ссылки: схему без них ajv подставляет на место ссылки, и просмотренное ею засчитано всегда.
fn has_ref(schema: &Value) -> bool {
    match schema {
        Value::Object(rules) => rules.iter().any(|(word, inner)| ["$ref", "$recursiveRef", "$recursiveAnchor", "$dynamicRef", "$dynamicAnchor"].contains(&word.as_str()) || has_ref(inner)),
        Value::Array(items) => items.iter().any(has_ref),
        _ => false,
    }
}

/// Что схемы уже просмотрели в значении — для `unevaluatedProperties` и `unevaluatedItems`.
#[derive(Default)]
struct Seen {
    every_field: bool,
    fields: HashSet<String>,
    every_item: bool,
    items: usize,
}

impl Seen {
    fn merge(&mut self, other: Self) {
        self.every_field |= other.every_field;
        self.fields.extend(other.fields);
        self.every_item |= other.every_item;
        self.items = self.items.max(other.items);
    }
}

/// Одна проверка значения: якоря `$dynamicAnchor`, встреченные по пути, — первый занимает имя.
#[derive(Default)]
struct Run<'s> {
    dynamic: HashMap<&'s str, Spot<'s>>,
    /// Сколько проверок вложено на одном и том же значении.
    depth: u32,
    /// Схема ссылается на себя по кругу: исход проверки уже решён, обход дальше не идёт.
    endless: bool,
}

/// Где идёт проверка: схема и та, чьё исполнение началось с корня либо со ссылки.
struct Frame<'f, 's> {
    spot: &'f Spot<'s>,
    entry: &'f Spot<'s>,
}

/// Числовая граница: ключевое слово, слово сравнения в сообщении, проверка.
type Bound = (&'static str, &'static str, fn(f64, f64) -> bool);

impl<'s> Run<'s> {
    /// Проверить значение вложенной схемой.
    fn inner(&mut self, frame: &Frame<'_, 's>, schema: &'s Value, value: &Value, path: &str, out: &mut Vec<Remark>) -> (bool, Seen) {
        let spot = frame.spot.inner(schema);
        self.check(&Frame { spot: &spot, entry: frame.entry }, value, path, out)
    }

    /// Проверить часть значения: круг ссылок на ней считается заново.
    fn part(&mut self, frame: &Frame<'_, 's>, schema: &'s Value, value: &Value, path: &str, out: &mut Vec<Remark>) -> bool {
        let depth = std::mem::take(&mut self.depth);
        let (passed, _) = self.inner(frame, schema, value, path, out);
        self.depth = depth;
        passed
    }

    /// Проверить значение схемой по ссылке.
    fn call(&mut self, spot: &Spot<'s>, value: &Value, path: &str, out: &mut Vec<Remark>) -> (bool, Seen) {
        self.check(&Frame { spot, entry: spot }, value, path, out)
    }

    fn check(&mut self, frame: &Frame<'_, 's>, value: &Value, path: &str, out: &mut Vec<Remark>) -> (bool, Seen) {
        let mut seen = Seen::default();
        let Some(rules) = frame.spot.rules() else {
            let refuses = frame.spot.schema == &Value::Bool(false);
            if refuses {
                out.push(Remark { path: path.to_string(), message: "boolean schema is false".to_string() });
            }
            return (!refuses, seen);
        };
        self.endless |= self.depth == DEPTH;
        if self.endless {
            return (false, seen);
        }
        self.depth += 1;
        let before = out.len();
        let types = types_of(rules).unwrap_or_default();
        let wrong_type = !types.is_empty() && !types.iter().any(|name| is_type(name, value));
        let type_remark = || {
            let named = if rules.get("type").is_some_and(Value::is_array) { types.join(",") } else { types[0].to_string() };
            Remark { path: path.to_string(), message: format!("must be {named}") }
        };
        // Единственный вид с правилами своей группы называется после общих слов, остальные — сразу.
        let deferred = types.len() == 1 && group(types[0]).iter().any(|word| rules.contains_key(*word));
        if wrong_type && !deferred {
            out.push(type_remark());
        }
        self.general(frame, rules, value, path, out, &mut seen);
        for kind in ["number", "string", "array", "object"] {
            if is_type(kind, value) && group(kind).iter().any(|word| rules.contains_key(*word)) {
                match value {
                    Value::Number(number) => number_rules(rules, number.as_f64().unwrap_or(f64::NAN), path, out),
                    Value::String(text) => string_rules(rules, text, path, out),
                    Value::Array(items) => self.array_rules(frame, rules, items, path, out, &mut seen),
                    Value::Object(fields) => self.object_rules(frame, rules, fields, value, path, out, &mut seen),
                    _ => {}
                }
            } else if wrong_type && deferred && types[0] == kind {
                out.push(type_remark());
            }
        }
        self.depth -= 1;
        (out.len() == before, seen)
    }

    /// Слова, не привязанные к виду значения.
    fn general(&mut self, frame: &Frame<'_, 's>, rules: &'s Rules, value: &Value, path: &str, out: &mut Vec<Remark>, seen: &mut Seen) {
        let remark = |message: &str| Remark { path: path.to_string(), message: message.to_string() };
        if let Some(anchor) = rules.get("$dynamicAnchor").and_then(Value::as_str) {
            self.dynamic.entry(anchor).or_insert_with(|| frame.spot.clone());
        }
        for word in ["$dynamicRef", "$recursiveRef"] {
            if let Some(anchor) = rules.get(word).and_then(Value::as_str).and_then(|reference| reference.strip_prefix('#')) {
                let target = self.dynamic.get(anchor).unwrap_or(frame.entry).clone();
                let (passed, inner) = self.call(&target, value, path, out);
                if passed {
                    seen.merge(inner);
                }
            }
        }
        if let Some(target) = rules.get("$ref").and_then(Value::as_str).and_then(|reference| frame.spot.target(reference)) {
            let (passed, inner) = self.call(&target, value, path, out);
            if passed || !has_ref(target.schema) {
                seen.merge(inner);
            }
        }
        if rules.get("const").is_some_and(|expected| !same(expected, value)) {
            out.push(remark("must be equal to constant"));
        }
        if rules.get("enum").and_then(Value::as_array).is_some_and(|options| !options.iter().any(|option| same(option, value))) {
            out.push(remark("must be equal to one of the allowed values"));
        }
        if rules.get("not").is_some_and(|inner| self.inner(frame, inner, value, path, &mut Vec::new()).0) {
            out.push(remark("must NOT be valid"));
        }
        for (word, message) in [("anyOf", "must match a schema in anyOf"), ("oneOf", "must match exactly one schema in oneOf")] {
            let Some(options) = rules.get(word).and_then(Value::as_array) else { continue };
            let (mut missed, mut fitting) = (Vec::new(), 0);
            for option in options {
                let (passed, inner) = self.inner(frame, option, value, path, &mut missed);
                if passed {
                    fitting += 1;
                    seen.merge(inner);
                }
                // Второй подошедший решает исход: остальные не проверяются.
                if word == "oneOf" && fitting == 2 {
                    break;
                }
            }
            if fitting == 0 || word == "oneOf" && fitting > 1 {
                out.append(&mut missed);
                out.push(remark(message));
            }
        }
        for option in rules.get("allOf").and_then(Value::as_array).into_iter().flatten() {
            let (_, inner) = self.inner(frame, option, value, path, out);
            seen.merge(inner);
        }
        if let Some(condition) = rules.get("if").filter(|_| has_branches(rules)) {
            let (holds, inner) = self.inner(frame, condition, value, path, &mut Vec::new());
            seen.merge(inner);
            let branch = if holds { "then" } else { "else" };
            if let Some(chosen) = rules.get(branch) {
                let (passed, inner) = self.inner(frame, chosen, value, path, out);
                if passed {
                    seen.merge(inner);
                } else {
                    out.push(remark(&format!("must match \"{branch}\" schema")));
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn array_rules(&mut self, frame: &Frame<'_, 's>, rules: &'s Rules, items: &[Value], path: &str, out: &mut Vec<Remark>, seen: &mut Seen) {
        size_rules(rules, ("maxItems", "minItems"), items.len(), "items", path, out);
        let remark = |message: String| Remark { path: path.to_string(), message };
        let at = |index: usize| format!("{path}/{index}");
        let prefix: &'s [Value] = rules.get("prefixItems").and_then(Value::as_array).map_or(&[], Vec::as_slice);
        for (index, (inner, item)) in prefix.iter().zip(items).enumerate() {
            self.part(frame, inner, item, &at(index), out);
        }
        seen.items = seen.items.max(prefix.len());
        if let Some(inner) = rules.get("items") {
            seen.every_item = true;
            if inner == &Value::Bool(false) && !prefix.is_empty() {
                if items.len() > prefix.len() {
                    out.push(remark(format!("must NOT have more than {} items", prefix.len())));
                }
            } else {
                for (index, item) in items.iter().enumerate().skip(prefix.len()) {
                    self.part(frame, inner, item, &at(index), out);
                }
            }
        }
        if let Some(inner) = rules.get("contains") {
            let bound = |word: &str| rules.get(word).and_then(Value::as_f64);
            let (min, max) = (bound("minContains").unwrap_or(1.0), bound("maxContains"));
            if max.is_some() || min != 0.0 {
                let possible = max.is_none_or(|max| min <= max);
                seen.every_item |= possible && has_rules(inner);
                // Замечания к неподошедшим видны, только если не хватило подошедших либо их слишком много;
                // счёт кончается, как только исход ясен.
                let (mut missed, mut count) = (Vec::new(), 0.0);
                for (index, item) in items.iter().enumerate().take_while(|_| possible) {
                    count += f64::from(u8::from(self.part(frame, inner, item, &at(index), &mut missed)));
                    if max.map_or(count >= min, |max| count > max) {
                        break;
                    }
                }
                if !possible || count < min || max.is_some_and(|max| count > max) {
                    out.append(&mut missed);
                    let most = max.map_or_else(String::new, |max| format!(" and no more than {}", burnex_base::units::js_number(max)));
                    out.push(remark(format!("must contain at least {}{most} valid item(s)", burnex_base::units::js_number(min))));
                }
            }
        }
        if rules.get("uniqueItems") == Some(&Value::Bool(true))
            && let Some((first, second)) = twins(rules, items)
        {
            out.push(remark(format!("must NOT have duplicate items (items ## {first} and {second} are identical)")));
        }
        if let Some(inner) = rules.get("unevaluatedItems").filter(|_| !seen.every_item) {
            if inner == &Value::Bool(false) {
                if items.len() > seen.items {
                    out.push(remark(format!("must NOT have more than {} items", seen.items)));
                }
            } else {
                for (index, item) in items.iter().enumerate().skip(seen.items) {
                    self.part(frame, inner, item, &at(index), out);
                }
            }
            seen.every_item = true;
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn object_rules(&mut self, frame: &Frame<'_, 's>, rules: &'s Rules, fields: &Rules, value: &Value, path: &str, out: &mut Vec<Remark>, seen: &mut Seen) {
        size_rules(rules, ("maxProperties", "minProperties"), fields.len(), "properties", path, out);
        let remark = |message: String| Remark { path: path.to_string(), message };
        let at = |name: &str| format!("{path}/{}", escape(name));
        let object = |word: &str| rules.get(word).and_then(Value::as_object);
        for name in rules.get("required").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).filter(|name| !fields.contains_key(*name)) {
            out.push(remark(format!("must have required property '{name}'")));
        }
        if let Some(inner) = rules.get("propertyNames") {
            for name in fields.keys() {
                if !self.part(frame, inner, &Value::String(name.clone()), path, out) {
                    out.push(remark("property name must be valid".to_string()));
                }
            }
        }
        let (declared, patterns) = (object("properties"), object("patternProperties"));
        if let Some(inner) = rules.get("additionalProperties") {
            for (name, field) in fields {
                if declared.is_some_and(|known| known.contains_key(name)) || patterns.is_some_and(|known| known.keys().any(|pattern| matches(pattern, name))) {
                    continue;
                }
                if inner == &Value::Bool(false) {
                    out.push(remark("must NOT have additional properties".to_string()));
                } else {
                    self.part(frame, inner, field, &at(name), out);
                }
            }
            seen.every_field = true;
        }
        let dependencies = object("dependencies");
        required_together(dependencies, fields, path, out);
        self.dependent(frame, dependencies, fields, value, path, out, seen);
        for (name, inner) in declared.into_iter().flatten() {
            seen.fields.insert(name.clone());
            if let Some(field) = fields.get(name) {
                self.part(frame, inner, field, &at(name), out);
            }
        }
        for (pattern, inner) in patterns.into_iter().flatten() {
            for (name, field) in fields.iter().filter(|(name, _)| matches(pattern, name)) {
                self.part(frame, inner, field, &at(name), out);
                seen.fields.insert(name.clone());
            }
        }
        required_together(object("dependentRequired"), fields, path, out);
        self.dependent(frame, object("dependentSchemas"), fields, value, path, out, seen);
        if let Some(inner) = rules.get("unevaluatedProperties").filter(|_| !seen.every_field) {
            for (name, field) in fields.iter().filter(|(name, _)| !seen.fields.contains(*name)) {
                if inner == &Value::Bool(false) {
                    out.push(remark("must NOT have unevaluated properties".to_string()));
                } else {
                    self.part(frame, inner, field, &at(name), out);
                }
            }
            seen.every_field = true;
        }
    }

    /// Схемы, которым объект обязан следовать, когда в нём есть названное поле.
    #[allow(clippy::too_many_arguments)]
    fn dependent(&mut self, frame: &Frame<'_, 's>, rule: Option<&'s Rules>, fields: &Rules, value: &Value, path: &str, out: &mut Vec<Remark>, seen: &mut Seen) {
        for (_, inner) in rule.into_iter().flatten().filter(|(name, inner)| !inner.is_array() && fields.contains_key(*name)) {
            let (passed, inner) = self.inner(frame, inner, value, path, out);
            if passed {
                seen.merge(inner);
            }
        }
    }
}

/// Есть ли у `if` ветви, ради которых его проверяют.
fn has_branches(rules: &Rules) -> bool {
    ["then", "else"].iter().any(|branch| rules.get(*branch).is_some_and(has_rules))
}

fn size_rules(rules: &Rules, (most, least): (&str, &str), size: usize, what: &str, path: &str, out: &mut Vec<Remark>) {
    for (word, comparison) in [(most, "more"), (least, "fewer")] {
        let broken = |limit: f64| if word == most { size as f64 > limit } else { (size as f64) < limit };
        if let Some(limit) = rules.get(word).filter(|limit| limit.as_f64().is_some_and(broken)) {
            out.push(Remark { path: path.to_string(), message: format!("must NOT have {comparison} than {} {what}", shown(limit)) });
        }
    }
}

fn number_rules(rules: &Rules, number: f64, path: &str, out: &mut Vec<Remark>) {
    let mut note = |message: String| out.push(Remark { path: path.to_string(), message });
    let limit = |word: &str| rules.get(word).and_then(|limit| Some((limit, limit.as_f64()?)));
    let bounds: [Bound; 4] = [("maximum", "<=", |x, y| x <= y), ("minimum", ">=", |x, y| x >= y), ("exclusiveMaximum", "<", |x, y| x < y), ("exclusiveMinimum", ">", |x, y| x > y)];
    for (word, sign, holds) in bounds {
        if let Some((bound, _)) = limit(word).filter(|(_, bound)| !holds(number, *bound)) {
            note(format!("must be {sign} {}", shown(bound)));
        }
    }
    // Частное сверяется с `parseInt`, а тот читает запись с показателем степени (от 1e21) как одну цифру.
    if let Some((step, _)) = limit("multipleOf").filter(|(_, step)| (number / step).fract() != 0.0 || (number / step).abs() >= 1e21) {
        note(format!("must be multiple of {}", shown(step)));
    }
}

fn string_rules(rules: &Rules, text: &str, path: &str, out: &mut Vec<Remark>) {
    size_rules(rules, ("maxLength", "minLength"), text.chars().count(), "characters", path, out);
    if let Some(pattern) = rules.get("pattern").and_then(Value::as_str).filter(|pattern| !matches(pattern, text)) {
        out.push(Remark { path: path.to_string(), message: format!("must match pattern \"{pattern}\"") });
    }
}

/// Поля, обязательные при названном.
fn required_together(rule: Option<&Rules>, fields: &Rules, path: &str, out: &mut Vec<Remark>) {
    for (name, needed) in rule.into_iter().flatten().filter(|(name, _)| fields.contains_key(*name)) {
        let needed: Vec<&str> = needed.as_array().into_iter().flatten().filter_map(Value::as_str).collect();
        for _ in needed.iter().filter(|name| !fields.contains_key(**name)) {
            let what = if needed.len() == 1 { "property" } else { "properties" };
            out.push(Remark { path: path.to_string(), message: format!("must have {what} {} when property {name} is present", needed.join(", ")) });
        }
    }
}

/// Одинаковые элементы в том порядке, в каком их называет ajv: у элементов простых объявленных видов
/// поиск идёт с конца по таблице, у прочих — попарно.
fn twins(rules: &Rules, items: &[Value]) -> Option<(usize, usize)> {
    let types = rules.get("items").and_then(Value::as_object).and_then(|inner| types_of(inner).ok()).unwrap_or_default();
    if types.is_empty() || types.iter().any(|name| ["object", "array"].contains(name)) {
        return (1..items.len()).rev().find_map(|later| (0..later).rev().find(|earlier| same(&items[*earlier], &items[later])).map(|earlier| (earlier, later)));
    }
    (0..items.len()).rev().filter(|index| types.iter().any(|name| is_type(name, &items[*index]))).find_map(|index| {
        let later = (index + 1..items.len()).filter(|later| types.iter().any(|name| is_type(name, &items[*later]))).find(|later| same(&items[index], &items[*later]))?;
        Some((later, index))
    })
}

/// Обход схемы в порядке, в каком её собирает ajv: первый изъян, не видный метасхеме.
struct Compiler<'s> {
    /// Схемы, собранные по ссылке: круг ссылок обходится однажды.
    visited: HashSet<(*const Value, String)>,
    document: &'s Document<'s>,
}

impl<'s> Compiler<'s> {
    fn walk(&mut self, spot: &Spot<'s>) -> Result<(), String> {
        let Some(rules) = spot.rules().filter(|_| has_rules(spot.schema)) else { return Ok(()) };
        types_of(rules)?;
        let wrong = |word: &str, kind: &str| Err(format!("{word} value must be [\"{kind}\"]"));
        for word in GENERAL {
            let Some(rule) = rules.get(word) else { continue };
            match word {
                "$recursiveAnchor" if !rule.is_boolean() => return wrong(word, "boolean"),
                "$dynamicRef" | "$recursiveRef" if !rule.as_str().is_some_and(|reference| reference.starts_with('#')) => return Err(format!("\"{word}\" only supports hash fragment reference")),
                "id" => return Err("NOT SUPPORTED: keyword \"id\", use \"$id\" for schema ID".to_string()),
                "$ref" => {
                    let reference = rule.as_str().unwrap_or_default();
                    let base = if spot.base.is_empty() { "#" } else { &spot.base };
                    let target = spot.target(reference).ok_or_else(|| format!("can't resolve reference {reference} from id {base}"))?;
                    // Метасхемы собраны заранее и годны.
                    if std::ptr::eq(target.document, self.document) && self.visited.insert((std::ptr::from_ref(target.schema), target.base.clone())) {
                        self.walk(&target)?;
                    }
                }
                "nullable" if !rule.is_boolean() => return wrong(word, "boolean"),
                "enum" if rule.as_array().is_some_and(Vec::is_empty) => return Err("enum must have non-empty array".to_string()),
                "not" => self.walk(&spot.inner(rule))?,
                "anyOf" | "oneOf" | "allOf" => rule.as_array().into_iter().flatten().try_for_each(|inner| self.walk(&spot.inner(inner)))?,
                "if" if has_branches(rules) => ["if", "then", "else"].iter().filter_map(|word| rules.get(*word)).try_for_each(|inner| self.walk(&spot.inner(inner)))?,
                _ => {}
            }
        }
        let pattern = |pattern: &str| pattern_defect(pattern, "u").map_or(Ok(()), Err);
        if let Some(text) = rules.get("pattern").and_then(Value::as_str) {
            pattern(text)?;
        }
        let bound = |word: &str| rules.get(word).and_then(Value::as_f64);
        let counted = bound("maxContains").map_or(bound("minContains") != Some(0.0), |max| bound("minContains").unwrap_or(1.0) <= max);
        for word in ARRAY.iter().chain(&OBJECT) {
            let Some(rule) = rules.get(*word) else { continue };
            match *word {
                "contains" if !counted => {}
                "unevaluatedItems" if rules.contains_key("items") || counted && rules.get("contains").is_some_and(has_rules) => {}
                "unevaluatedProperties" if rules.contains_key("additionalProperties") => {}
                "items" | "contains" | "unevaluatedItems" | "propertyNames" | "unevaluatedProperties" => self.walk(&spot.inner(rule))?,
                "additionalProperties" => {
                    if has_rules(rule) {
                        rules.get("patternProperties").and_then(Value::as_object).into_iter().flatten().try_for_each(|(name, _)| pattern(name))?;
                    }
                    self.walk(&spot.inner(rule))?;
                }
                "prefixItems" => rule.as_array().into_iter().flatten().try_for_each(|inner| self.walk(&spot.inner(inner)))?,
                "properties" | "dependencies" | "dependentSchemas" => rule.as_object().into_iter().flatten().try_for_each(|(_, inner)| self.walk(&spot.inner(inner)))?,
                // Шаблоны, за которыми ничего не стоит, не собираются, когда поля и так все просмотрены.
                "patternProperties" if rules.contains_key("additionalProperties") && !rule.as_object().is_some_and(|known| known.values().any(has_rules)) => {}
                "patternProperties" => {
                    for (name, inner) in rule.as_object().into_iter().flatten() {
                        pattern(name)?;
                        self.walk(&spot.inner(inner))?;
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }
}

/// Замечания документа к значению.
fn run(document: &Document, value: &Value) -> Vec<Remark> {
    let mut out = Vec::new();
    let mut run = Run::default();
    run.call(&Spot::root(document), value, "", &mut out);
    if run.endless {
        return vec![Remark { path: String::new(), message: "Maximum call stack size exceeded".to_string() }];
    }
    out
}

/// Собрать документ схемы: негодная схема — отказ словами ajv.
fn compiled(schema: &Value) -> Result<Document<'_>, String> {
    if !schema.is_object() && !schema.is_boolean() {
        return Err("schema must be object or boolean".to_string());
    }
    let document = Document::new(schema)?;
    if !document.base.is_empty() && metaschema(&document.base).is_some() {
        return Err(format!("schema with key or id \"{}\" already exists", document.base));
    }
    let dialect = match schema.get("$schema") {
        None => DIALECT,
        Some(Value::String(name)) if name.is_empty() => DIALECT,
        Some(Value::String(name)) => name,
        Some(_) => return Err("$schema must be a string".to_string()),
    };
    let meta = metaschema(normalized(dialect)).ok_or_else(|| format!("no schema with key or ref \"{dialect}\""))?;
    let remarks = run(meta, schema);
    if !remarks.is_empty() {
        return Err(format!("schema is invalid: {}", remarks.iter().map(|remark| format!("data{} {}", remark.path, remark.message)).collect::<Vec<_>>().join(", ")));
    }
    Compiler { visited: HashSet::new(), document: &document }.walk(&Spot::root(&document))?;
    Ok(document)
}

/// Почему схема негодна — словами ajv; `None` — схема годна.
pub fn defect(schema: &Value) -> Option<String> {
    compiled(schema).err()
}

/// Все замечания схемы к значению; пусто — значение проходит. Негодная схема не пропускает ничего.
pub fn validate(schema: &Value, value: &Value) -> Vec<Remark> {
    match compiled(schema) {
        Ok(document) => run(&document, value),
        Err(defect) => vec![Remark { path: String::new(), message: format!("Схема некорректна: {defect}") }],
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn messages(schema: Value, value: Value) -> Vec<String> {
        validate(&schema, &value).into_iter().map(|remark| format!("{} {}", remark.path, remark.message)).collect()
    }

    #[test]
    fn a_pattern_of_any_shape_is_executed() {
        let verdict = json!({ "type": "object", "properties": { "verdict": { "type": "string", "pattern": "^approved$" } } });
        assert_eq!(messages(verdict.clone(), json!({ "verdict": "rejected" })), ["/verdict must match pattern \"^approved$\""]);
        assert!(messages(verdict, json!({ "verdict": "approved" })).is_empty());
        assert!(messages(json!({ "pattern": "^\\p{Lu}(?=.*\\d)" }), json!("Щит 7")).is_empty());
        assert_eq!(messages(json!({ "pattern": "^\\p{Lu}(?=.*\\d)" }), json!("щит 7")).len(), 1);
    }

    #[test]
    fn a_condition_chooses_the_branch() {
        let schema = json!({ "if": { "properties": { "weight": { "const": "blocking" } }, "required": ["weight"] }, "then": { "properties": { "breaks": { "type": "string" } } }, "else": { "required": ["note"] } });
        assert_eq!(messages(schema.clone(), json!({ "weight": "blocking", "breaks": null })), ["/breaks must be string", " must match \"then\" schema"]);
        assert_eq!(messages(schema.clone(), json!({ "weight": "low" })), [" must have required property 'note'", " must match \"else\" schema"]);
        assert!(messages(schema, json!({ "weight": "low", "note": 1 })).is_empty());
    }

    /// Ссылки: вложенная схема, якорь, свой `$id`, ссылка на себя.
    #[test]
    fn a_reference_leads_to_its_schema() {
        let tree = json!({ "$ref": "#/$defs/node", "$defs": { "node": { "type": "object", "properties": { "name": { "$ref": "#name" }, "children": { "type": "array", "items": { "$ref": "#/$defs/node" } } } }, "name": { "$anchor": "name", "type": "string" } } });
        assert!(messages(tree.clone(), json!({ "name": "a", "children": [{ "name": "b" }] })).is_empty());
        assert_eq!(messages(tree, json!({ "children": [{ "children": [{ "name": 1 }] }] })), ["/children/0/children/0/name must be string"]);
        let named = json!({ "$id": "http://a.b/root.json", "items": { "$ref": "part.json#/$defs/n" }, "$defs": { "part": { "$id": "part.json", "$defs": { "n": { "type": "number" } } } } });
        assert_eq!(messages(named, json!([1, "2"])), ["/1 must be number"]);
        assert_eq!(messages(json!({ "anyOf": [{ "$ref": "#" }, { "$ref": "#" }] }), json!(1)), [" Maximum call stack size exceeded"]);
    }

    /// `unevaluated…` видит поля и элементы, просмотренные соседними словами и ссылками.
    #[test]
    fn what_is_seen_elsewhere_is_evaluated() {
        let schema = json!({ "allOf": [{ "properties": { "a": true } }], "anyOf": [{ "required": ["b"], "properties": { "b": true } }, true], "unevaluatedProperties": false });
        assert!(messages(schema.clone(), json!({ "a": 1, "b": 2 })).is_empty());
        assert_eq!(messages(schema, json!({ "a": 1, "c": 3 })), [" must NOT have unevaluated properties"]);
        assert_eq!(messages(json!({ "prefixItems": [true], "unevaluatedItems": false }), json!([1, 2])), [" must NOT have more than 1 items"]);
    }

    /// Негодная схема называется словами ajv и не пропускает ничего.
    #[test]
    fn a_broken_schema_is_named_in_the_words_of_ajv() {
        for (schema, expected) in [
            (json!({ "type": "strng" }), "schema is invalid: data/type must be equal to one of the allowed values, data/type must be array, data/type must match a schema in anyOf"),
            (json!({ "minLength": "3" }), "schema is invalid: data/minLength must be integer"),
            (json!({ "properties": { "a": { "pattern": "(" } } }), "Invalid regular expression: /(/u: Unterminated group"),
            (json!({ "$ref": "#/$defs/no" }), "can't resolve reference #/$defs/no from id #"),
            (json!({ "$schema": "http://json-schema.org/draft-07/schema#" }), "no schema with key or ref \"http://json-schema.org/draft-07/schema#\""),
            (json!({ "nullable": true }), "\"nullable\" cannot be used without \"type\""),
            (json!([]), "schema must be object or boolean"),
        ] {
            assert_eq!(defect(&schema).as_deref(), Some(expected), "{schema}");
            assert_eq!(validate(&schema, &json!({})).len(), 1, "{schema}");
        }
        // Поле с именем слова — не слово, пояснения и незнакомые слова ajv пропускает.
        assert_eq!(defect(&json!({ "$id": "x", "title": "t", "format": "uri", "x-own": 1, "$defs": {}, "properties": { "$ref": { "type": "string" }, "if": {} } })), None);
    }

    /// Схемы поставки, которыми проверяются ответы агентов, исполнитель проверяет сам.
    #[test]
    fn shipped_answer_schemas_are_within_reach() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../schema");
        let mut seen = 0;
        for entry in std::fs::read_dir(dir).unwrap().flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if ["discuss-", "review-", "judge-", "design-"].iter().any(|prefix| name.starts_with(prefix)) && !name.contains("strategy") {
                let schema = serde_json::from_str(&std::fs::read_to_string(entry.path()).unwrap()).unwrap();
                assert_eq!(defect(&schema), None, "{name}");
                seen += 1;
            }
        }
        assert!(seen >= 9, "{seen}");
    }
}
