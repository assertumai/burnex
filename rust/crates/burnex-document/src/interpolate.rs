//! Подстановки `${пространство.путь}` в строках и деревьях документа.
//!
//! - `${…}` известного пространства заменяется значением;
//! - отложенное пространство остаётся в тексте и попадает в список подстановок;
//! - `$${…}` — экранирование: в текст идёт `${…}` буквально;
//! - в элементе списка подстановка списка строк размножает элемент.

use std::collections::BTreeSet;

use burnex_base::Fault;
use burnex_base::units::{js_number, js_trim};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::{Found, lookup};

/// Когда идёт подстановка: при раскрытии документа или поздно, во время прогона.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    #[default]
    Expand,
    /// Незнакомое пространство оставляется как есть, экранирование снимается всегда.
    Late,
}

/// Подсказка к отказу по выражению, пространству и пути.
pub type Explain<'a> = &'a dyn Fn(&str, &str, &str) -> Option<String>;

/// Область подстановки: значения по пространствам и то, что известно о них.
#[derive(Clone, Default, Deserialize)]
pub struct Scope<'a> {
    /// Объект «пространство → значения».
    pub values: Value,
    /// Пространства, значения которых появятся позже.
    #[serde(default)]
    pub deferred: BTreeSet<String>,
    /// Подсказки для незнакомых пространств.
    #[serde(default)]
    pub hints: Map<String, Value>,
    #[serde(default)]
    pub mode: Mode,
    #[serde(default)]
    pub origin: Option<String>,
    #[serde(default)]
    pub file: Option<String>,
    #[serde(skip)]
    pub explain: Option<Explain<'a>>,
}

/// Одна найденная подстановка и её место в исходной строке.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Substitution {
    pub expression: String,
    pub namespace: String,
    pub path: String,
    pub deferred: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    pub line: usize,
    pub column: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Interpolated {
    pub value: String,
    pub substitutions: Vec<Substitution>,
}

/// Кусок строки: текст либо заполнитель.
enum Piece<'a> {
    Text(&'a str),
    /// `$${` без закрывающей скобки.
    BareEscape,
    /// `$${…}`: содержимое скобок.
    Escaped { raw: &'a str, whole: &'a str },
    /// `${…}`: содержимое скобок и смещение начала в байтах.
    Plain { raw: &'a str, whole: &'a str, offset: usize },
}

/// Разобрать строку на текст и заполнители, слева направо, как регулярное
/// выражение `\$\$\{([^}]*)\}|\$\$\{|\$\{([^}]*)\}`.
fn pieces(template: &str) -> Vec<Piece<'_>> {
    let mut out = Vec::new();
    let (mut text_start, mut index) = (0, 0);
    while let Some(found) = template[index..].find('$') {
        let start = index + found;
        let rest = &template[start..];
        let piece = if let Some(body) = rest.strip_prefix("$${") {
            match body.find('}') {
                Some(end) => Some((Piece::Escaped { raw: &body[..end], whole: &rest[..end + 4] }, end + 4)),
                None => Some((Piece::BareEscape, 3)),
            }
        } else if let Some(body) = rest.strip_prefix("${") {
            body.find('}').map(|end| (Piece::Plain { raw: &body[..end], whole: &rest[..end + 3], offset: start }, end + 3))
        } else {
            None
        };
        match piece {
            Some((piece, length)) => {
                if start > text_start {
                    out.push(Piece::Text(&template[text_start..start]));
                }
                out.push(piece);
                index = start + length;
                text_start = index;
            }
            None => index = start + 1,
        }
    }
    if text_start < template.len() {
        out.push(Piece::Text(&template[text_start..]));
    }
    out
}

fn namespace_of(expression: &str) -> &str {
    expression.split('.').next().unwrap_or_default()
}

fn path_of(expression: &str) -> String {
    expression.split_once('.').map(|(_, path)| path.to_string()).unwrap_or_default()
}

enum Resolved<'a> {
    Deferred,
    UnknownNamespace,
    /// Значение по пути; `None` — путь не определён.
    Value(Option<Found<'a>>),
}

fn resolve<'a>(expression: &str, scope: &'a Scope) -> Resolved<'a> {
    let namespace = namespace_of(expression);
    if scope.deferred.contains(namespace) {
        return Resolved::Deferred;
    }
    if scope.values.get(namespace).is_none() {
        return Resolved::UnknownNamespace;
    }
    let segments: Vec<&str> = expression.split('.').collect();
    Resolved::Value(lookup(&scope.values, &segments))
}

fn string_list(value: &Value) -> Option<Vec<&str>> {
    value.as_array()?.iter().map(Value::as_str).collect()
}

/// Строка и столбец начала заполнителя; столбец считается в единицах UTF-16, как в JavaScript.
fn position_at(template: &str, offset: usize) -> (usize, usize) {
    let before = &template[..offset];
    let line = before.matches('\n').count() + 1;
    let column = before.rsplit('\n').next().unwrap_or_default().encode_utf16().count() + 1;
    (line, column)
}

fn substitution(expression: &str, deferred: bool, scope: &Scope, template: &str, offset: usize) -> Substitution {
    let (line, column) = position_at(template, offset);
    Substitution {
        expression: expression.to_string(),
        namespace: namespace_of(expression).to_string(),
        path: path_of(expression),
        deferred,
        origin: scope.origin.clone(),
        file: scope.file.clone(),
        line,
        column,
    }
}

fn unknown_namespace(expression: &str, scope: &Scope, at: Option<&str>) -> Fault {
    let namespace = namespace_of(expression);
    let hint = match scope.hints.get(namespace).and_then(Value::as_str) {
        Some(hint) => hint.to_string(),
        None => {
            let mut available: Vec<&str> = scope.values.as_object().into_iter().flat_map(|fields| fields.keys()).chain(&scope.deferred).map(String::as_str).collect();
            available.sort_unstable();
            format!("Доступны: {}", available.join(", "))
        }
    };
    Fault::new(format!("Неизвестное пространство подстановки: {namespace}")).at(at).file(scope.file.as_deref()).hint(hint)
}

fn undefined(expression: &str, scope: &Scope, at: Option<&str>) -> Fault {
    let (namespace, path) = (namespace_of(expression), path_of(expression));
    let hint = scope.explain.and_then(|explain| explain(expression, namespace, &path)).unwrap_or_else(|| format!("Проверьте, что {namespace}.{path} объявлено"));
    Fault::new(format!("Подстановка {expression} не определена")).at(at).file(scope.file.as_deref()).hint(hint)
}

/// Значение строкой: строки, числа и логические значения.
fn render(found: &Found, expression: &str, scope: &Scope, at: Option<&str>) -> Result<String, Fault> {
    let unrepresentable = |hint: String| Fault::new(format!("Подстановка {expression} даёт значение, непредставимое строкой")).at(at).file(scope.file.as_deref()).hint(hint);
    match found {
        Found::Length(length) => Ok(length.to_string()),
        Found::Value(Value::String(text)) => Ok(text.clone()),
        Found::Value(Value::Bool(flag)) => Ok(flag.to_string()),
        Found::Value(Value::Number(number)) => Ok(match number.as_i64() {
            Some(whole) => whole.to_string(),
            None => js_number(number.as_f64().unwrap_or(f64::NAN)),
        }),
        Found::Value(value) if string_list(value).is_some() => {
            Err(unrepresentable("Списочное значение раскрывается только в элементе списка, а не в скалярном поле".to_string()))
        }
        Found::Value(_) => Err(unrepresentable(
            scope
                .explain
                .and_then(|explain| explain(expression, namespace_of(expression), &path_of(expression)))
                .unwrap_or_else(|| "В подстановке допустимы строки, числа и логические значения".to_string()),
        )),
    }
}

/// Подставить значения в строку.
pub fn interpolate(template: &str, scope: &Scope, at: Option<&str>) -> Result<Interpolated, Fault> {
    let late = scope.mode == Mode::Late;
    let mut value = String::with_capacity(template.len());
    let mut substitutions = Vec::new();
    for piece in pieces(template) {
        match piece {
            Piece::Text(text) => value.push_str(text),
            Piece::BareEscape => value.push_str("${"),
            // Экранированная ссылка на отложенное пространство ждёт поздней подстановки как есть.
            Piece::Escaped { raw, whole } => match !late && scope.deferred.contains(namespace_of(js_trim(raw))) {
                true => value.push_str(whole),
                false => value.push_str(&format!("${{{raw}}}")),
            },
            Piece::Plain { raw, whole, offset } => {
                let expression = js_trim(raw);
                if expression.is_empty() {
                    return Err(Fault::new("Пустая подстановка ${}").at(at));
                }
                match resolve(expression, scope) {
                    Resolved::Deferred => {
                        substitutions.push(substitution(expression, true, scope, template, offset));
                        value.push_str(whole);
                    }
                    Resolved::UnknownNamespace if late => value.push_str(whole),
                    Resolved::UnknownNamespace => return Err(unknown_namespace(expression, scope, at)),
                    Resolved::Value(None) => return Err(undefined(expression, scope, at)),
                    Resolved::Value(Some(found)) => {
                        substitutions.push(substitution(expression, false, scope, template, offset));
                        value.push_str(&render(&found, expression, scope, at)?);
                    }
                }
            }
        }
    }
    Ok(Interpolated { value, substitutions })
}

/// Выражения заполнителей строки, кроме экранированных и пустых.
fn expressions(template: &str) -> impl Iterator<Item = &str> {
    pieces(template).into_iter().filter_map(|piece| match piece {
        Piece::Plain { raw, .. } => Some(js_trim(raw)).filter(|expression| !expression.is_empty()),
        _ => None,
    })
}

/// Пространства, на которые ссылается строка, без повторов, в порядке появления.
pub fn placeholder_namespaces(template: &str) -> Vec<&str> {
    let mut namespaces: Vec<&str> = Vec::new();
    for expression in expressions(template) {
        if !namespaces.contains(&namespace_of(expression)) {
            namespaces.push(namespace_of(expression));
        }
    }
    namespaces
}

/// Есть ли в строке заполнитель (пустой `${}` тоже считается).
pub fn has_placeholder(template: &str) -> bool {
    pieces(template).iter().any(|piece| matches!(piece, Piece::Plain { .. }))
}

/// Списочная подстановка элемента списка: она размножает элемент.
struct ListExpansion<'a> {
    expression: &'a str,
    values: Vec<&'a str>,
}

fn list_expansion<'a>(template: &'a str, scope: &'a Scope, at: Option<&str>) -> Result<Option<ListExpansion<'a>>, Fault> {
    let mut found: Vec<ListExpansion> = Vec::new();
    for expression in expressions(template) {
        if let Resolved::Value(Some(Found::Value(value))) = resolve(expression, scope)
            && let Some(values) = string_list(value)
        {
            found.push(ListExpansion { expression, values });
        }
    }
    if found.len() > 1 {
        let names: Vec<String> = found.iter().map(|item| format!("${{{}}}", item.expression)).collect();
        return Err(Fault::new(format!("Элемент списка содержит несколько списочных подстановок: {}", names.join(", ")))
            .at(at)
            .file(scope.file.as_deref())
            .hint("Ровно одна списочная подстановка на элемент — иначе не определить, сколько записей получится"));
    }
    let Some(only) = found.pop() else { return Ok(None) };
    if only.values.is_empty() {
        return Err(Fault::new(format!("Подстановка ${{{}}} даёт пустой список", only.expression))
            .at(at)
            .file(scope.file.as_deref())
            .hint("Пустой список удалил бы элемент целиком; объявите хотя бы одно значение или снимите ссылку"));
    }
    Ok(Some(only))
}

/// Область, где на месте списка стоит одно его значение.
fn with_list_value<'a>(scope: &Scope<'a>, expression: &str, value: &str) -> Scope<'a> {
    fn set_at(node: Option<&Value>, path: &[&str], value: &str) -> Value {
        let Some((head, tail)) = path.split_first() else { return Value::String(value.to_string()) };
        let mut fields = node.and_then(Value::as_object).cloned().unwrap_or_default();
        let child = set_at(fields.get(*head), tail, value);
        fields.insert(head.to_string(), child);
        Value::Object(fields)
    }
    let segments: Vec<&str> = expression.split('.').collect();
    Scope { values: set_at(Some(&scope.values), &segments, value), ..scope.clone() }
}

/// Дерево после подстановки и подстановки по путям узлов, в порядке обхода.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TreeResult {
    pub value: Value,
    pub substitutions: Vec<(String, Vec<Substitution>)>,
}

fn child(path: &str, key: &str) -> String {
    if path.is_empty() { key.to_string() } else { format!("{path}.{key}") }
}

fn at_of(path: &str) -> Option<&str> {
    (!path.is_empty()).then_some(path)
}

/// Подставить значения во все строки дерева. Элемент списка со списочной
/// подстановкой размножается: по записи на каждое значение списка.
pub fn interpolate_tree(node: &Value, scope: &Scope, prefix: &str) -> Result<TreeResult, Fault> {
    fn walk(value: &Value, path: &str, scope: &Scope, found: &mut Vec<(String, Vec<Substitution>)>) -> Result<Value, Fault> {
        Ok(match value {
            Value::String(text) => {
                let result = interpolate(text, scope, at_of(path))?;
                if !result.substitutions.is_empty() {
                    found.push((path.to_string(), result.substitutions));
                }
                Value::String(result.value)
            }
            Value::Array(items) => {
                let mut out: Vec<Value> = Vec::with_capacity(items.len());
                for (original, item) in items.iter().enumerate() {
                    let expansion = match item {
                        Value::String(text) => list_expansion(text, scope, Some(&child(path, &original.to_string())))?.map(|expansion| (text, expansion)),
                        _ => None,
                    };
                    let Some((text, expansion)) = expansion else {
                        let produced = child(path, &out.len().to_string());
                        out.push(walk(item, &produced, scope, found)?);
                        continue;
                    };
                    for single in &expansion.values {
                        let produced = child(path, &out.len().to_string());
                        let result = interpolate(text, &with_list_value(scope, expansion.expression, single), Some(&produced))?;
                        if !result.substitutions.is_empty() {
                            found.push((produced, result.substitutions));
                        }
                        out.push(Value::String(result.value));
                    }
                }
                Value::Array(out)
            }
            Value::Object(fields) => {
                let mut out = Map::with_capacity(fields.len());
                for (key, value) in fields {
                    out.insert(key.clone(), walk(value, &child(path, key), scope, found)?);
                }
                Value::Object(out)
            }
            other => other.clone(),
        })
    }
    let mut substitutions = Vec::new();
    let value = walk(node, prefix, scope, &mut substitutions)?;
    Ok(TreeResult { value, substitutions })
}

/// Строка, целиком состоящая из одной подстановки, получает значение своего
/// вида: число остаётся числом, список списком. Прочие строки — текстом.
fn typed_leaf(template: &str, scope: &Scope, at: Option<&str>) -> Result<(Value, Vec<Substitution>), Fault> {
    let expression = match pieces(template).as_slice() {
        [Piece::Plain { raw, .. }] => Some(js_trim(raw)).filter(|expression| !expression.is_empty()),
        _ => None,
    };
    let Some(expression) = expression else {
        let result = interpolate(template, scope, at)?;
        return Ok((Value::String(result.value), result.substitutions));
    };
    match resolve(expression, scope) {
        Resolved::Deferred => Ok((Value::String(template.to_string()), vec![substitution(expression, true, scope, template, 0)])),
        Resolved::UnknownNamespace if scope.mode == Mode::Late => Ok((Value::String(template.to_string()), Vec::new())),
        Resolved::UnknownNamespace => Err(unknown_namespace(expression, scope, at)),
        Resolved::Value(None) => Err(undefined(expression, scope, at)),
        Resolved::Value(Some(found)) => {
            let value = match found {
                Found::Value(value) => value.clone(),
                Found::Length(length) => Value::from(length),
            };
            Ok((value, vec![substitution(expression, false, scope, template, 0)]))
        }
    }
}

/// Подставить значения в дерево с сохранением вида значений. Списки не размножаются.
pub fn interpolate_typed_tree(node: &Value, scope: &Scope, prefix: &str) -> Result<TreeResult, Fault> {
    fn walk(value: &Value, path: &str, scope: &Scope, found: &mut Vec<(String, Vec<Substitution>)>) -> Result<Value, Fault> {
        Ok(match value {
            Value::String(text) => {
                let (value, substitutions) = typed_leaf(text, scope, at_of(path))?;
                if !substitutions.is_empty() {
                    found.push((path.to_string(), substitutions));
                }
                value
            }
            Value::Array(items) => Value::Array(items.iter().enumerate().map(|(index, item)| walk(item, &child(path, &index.to_string()), scope, found)).collect::<Result<_, _>>()?),
            Value::Object(fields) => {
                let mut out = Map::with_capacity(fields.len());
                for (key, value) in fields {
                    out.insert(key.clone(), walk(value, &child(path, key), scope, found)?);
                }
                Value::Object(out)
            }
            other => other.clone(),
        })
    }
    let mut substitutions = Vec::new();
    let value = walk(node, prefix, scope, &mut substitutions)?;
    Ok(TreeResult { value, substitutions })
}
