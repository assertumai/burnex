//! Модель доски: объекты, их проверка и пачка операций над ними.
//!
//! Правка приходит от человека и от агента одним и тем же путём. Автор правки обязан
//! сказать, что он видел: ревизию объекта (`rev`) или прежние значения полей (`was`).
//! Объект успел измениться — вся пачка отказывает и называет, что с ним стало.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize, Serializer};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::geometry::Rect;

/// Пределы доски: файл читают целиком и человек в браузере, и агент.
pub const MAX_OBJECTS: usize = 5000;
const MAX_TEXT: usize = 200_000;
const MAX_COORDINATE: f64 = 1_000_000.0;
const MAX_SIDE: f64 = 50_000.0;
/// Подпись правок с экрана. Командой так назваться нельзя.
pub const HUMAN: &str = "human";

pub type Objects = BTreeMap<String, Object>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Sticky,
    Text,
    Doc,
    Shape,
    Frame,
    Image,
    Draw,
    Connector,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Shape {
    Rect,
    Rounded,
    Ellipse,
    Diamond,
    Hexagon,
    Cylinder,
    // Детали макетов экранов.
    Browser,
    Phone,
    Button,
    Input,
    Placeholder,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Color {
    Gray,
    Red,
    Orange,
    Yellow,
    Green,
    Teal,
    Blue,
    Violet,
    Pink,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Size {
    S,
    M,
    L,
    Xl,
}

impl Size {
    pub fn px(self) -> f64 {
        match self {
            Size::S => 13.0,
            Size::M => 16.0,
            Size::L => 24.0,
            Size::Xl => 40.0,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Line {
    #[default]
    Elbow,
    Straight,
    Curve,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Arrow {
    #[default]
    End,
    Start,
    Both,
    None,
}

/// Конец соединителя: объект или свободная точка.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged, expecting = "нужен id объекта или точка [x, y]")]
pub enum End {
    Object(String),
    Point(#[serde(serialize_with = "whole_pair")] [f64; 2]),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Object {
    #[serde(rename = "type")]
    pub kind: Kind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shape: Option<Shape>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<End>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<End>,
    #[serde(default, skip_serializing_if = "Option::is_none", serialize_with = "whole")]
    pub x: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none", serialize_with = "whole")]
    pub y: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none", serialize_with = "whole")]
    pub w: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none", serialize_with = "whole")]
    pub h: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub src: Option<String>,
    /// Точки рисунка от его левого верхнего угла: `x,y x,y …`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub points: Option<String>,
    /// Толщина линии рисунка.
    #[serde(default, skip_serializing_if = "Option::is_none", serialize_with = "whole")]
    pub stroke: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<Line>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arrow: Option<Arrow>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dash: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<Color>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<Size>,
    /// Порядок наложения: больше — выше. Рамки всегда под остальными.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub z: Option<i64>,
    /// Кто менял последним.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<String>,
}

/// Целое число пишется без дробной части: файл читает человек.
fn plain(value: f64) -> Value {
    if value.fract() == 0.0 { json!(value as i64) } else { json!(value) }
}

fn whole<S: Serializer>(value: &Option<f64>, serializer: S) -> Result<S::Ok, S::Error> {
    value.map(plain).serialize(serializer)
}

fn whole_pair<S: Serializer>(pair: &[f64; 2], serializer: S) -> Result<S::Ok, S::Error> {
    pair.map(plain).serialize(serializer)
}

/// Координаты хранятся с точностью до десятой.
pub(crate) fn tenth(value: f64) -> f64 {
    let rounded = (value * 10.0).round() / 10.0;
    // Минус ноль в файле выглядел бы как правка.
    if rounded == 0.0 { 0.0 } else { rounded }
}

pub fn parse_points(text: &str) -> Option<Vec<[f64; 2]>> {
    text.split_whitespace()
        .map(|pair| {
            let (x, y) = pair.split_once(',')?;
            let point = [x.parse::<f64>().ok()?, y.parse::<f64>().ok()?];
            point.iter().all(|value| value.is_finite() && value.abs() <= MAX_COORDINATE).then_some(point)
        })
        .collect()
}

pub fn is_id(id: &str) -> bool {
    (1..=64).contains(&id.len()) && id.starts_with(|first: char| first.is_ascii_alphanumeric()) && id.chars().all(|sign| sign.is_ascii_alphanumeric() || sign == '-' || sign == '_')
}

/// Имя файла изображения: отпечаток содержимого и расширение. Путём оно быть не может.
pub fn is_image_name(name: &str) -> bool {
    name.split_once('.').is_some_and(|(stem, extension)| stem.len() == 16 && stem.bytes().all(|byte| byte.is_ascii_hexdigit()) && ["png", "jpg", "gif", "webp"].contains(&extension))
}

impl Kind {
    fn fields(self) -> &'static [&'static str] {
        match self {
            Kind::Sticky | Kind::Text => &["x", "y", "w", "h", "text", "color", "size", "z"],
            Kind::Doc | Kind::Frame => &["x", "y", "w", "h", "text", "color", "z"],
            Kind::Shape => &["x", "y", "w", "h", "shape", "text", "color", "size", "z"],
            Kind::Image => &["x", "y", "w", "h", "src", "text", "z"],
            Kind::Draw => &["x", "y", "w", "h", "points", "stroke", "color", "z"],
            Kind::Connector => &["from", "to", "line", "arrow", "dash", "text", "color", "z"],
        }
    }

    pub fn name(self) -> String {
        serde_json::to_value(self).ok().and_then(|value| value.as_str().map(str::to_string)).unwrap_or_default()
    }
}

impl Object {
    /// Поля объекта. `by` сюда не входит: это подпись, а не содержимое.
    pub fn content(&self) -> Map<String, Value> {
        let mut fields = self.fields();
        fields.shift_remove("by");
        fields
    }

    pub fn fields(&self) -> Map<String, Value> {
        match serde_json::to_value(self) {
            Ok(Value::Object(fields)) => fields,
            _ => unreachable!("объект доски — запись"),
        }
    }

    /// Ревизия: отпечаток содержимого. В файле её нет, поэтому слияние веток она не ломает.
    pub fn rev(&self) -> String {
        fingerprint(Value::Object(self.content()).to_string().as_bytes(), 8)
    }

    /// Вид для агента и экрана: `id`, `rev` и поля.
    pub fn view(&self, id: &str) -> Value {
        let mut view = Map::new();
        view.insert("id".into(), json!(id));
        view.insert("rev".into(), json!(self.rev()));
        view.extend(self.fields());
        Value::Object(view)
    }

    pub fn rect(&self) -> Option<Rect> {
        Some(Rect { x: self.x?, y: self.y?, w: self.w?, h: self.h? })
    }

    pub fn text(&self) -> &str {
        self.text.as_deref().unwrap_or_default()
    }

    pub fn font(&self) -> f64 {
        self.size.unwrap_or(Size::M).px()
    }

    /// Проверить поля и привести их к виду, в котором они лежат в файле.
    pub fn normalize(&mut self) -> Result<(), String> {
        let allowed = self.kind.fields();
        if let Some(extra) = self.content().keys().find(|name| *name != "type" && !allowed.contains(&name.as_str())) {
            return Err(format!("у объекта типа {} нет поля {extra}. Есть: {}", self.kind.name(), allowed.join(", ")));
        }
        if let Some(text) = &mut self.text {
            if text.len() > MAX_TEXT {
                return Err(format!("text длиннее {MAX_TEXT} байт"));
            }
            if text.contains('\r') {
                *text = text.replace("\r\n", "\n").replace('\r', "\n");
            }
        }
        if self.kind == Kind::Connector {
            for (name, end) in [("from", &mut self.from), ("to", &mut self.to)] {
                match end {
                    Some(End::Point(point)) => {
                        for value in point.iter_mut() {
                            *value = coordinate(name, *value)?;
                        }
                    }
                    Some(End::Object(_)) => {}
                    None => return Err(format!("у соединителя нет поля {name}: id объекта или точка [x, y]")),
                }
            }
            return Ok(());
        }
        for (name, value) in [("x", &mut self.x), ("y", &mut self.y)] {
            *value = Some(coordinate(name, value.ok_or_else(|| format!("нет поля {name}"))?)?);
        }
        for (name, value) in [("w", &mut self.w), ("h", &mut self.h)] {
            let side = value.ok_or_else(|| format!("нет поля {name}"))?;
            if !(1.0..=MAX_SIDE).contains(&side) {
                return Err(format!("{name}: от 1 до {MAX_SIDE}"));
            }
            *value = Some(tenth(side));
        }
        match self.kind {
            Kind::Shape if self.shape.is_none() => return Err("у фигуры нет поля shape".into()),
            Kind::Image if !self.src.as_deref().is_some_and(is_image_name) => return Err("src изображения — имя файла, которое вернула команда burnex canvas image".into()),
            Kind::Draw => {
                let points = self.points.as_deref().unwrap_or_default();
                if points.len() > MAX_TEXT || parse_points(points).is_none_or(|points| points.is_empty()) {
                    return Err("points рисунка: «x,y x,y …» от его левого верхнего угла".into());
                }
                if self.stroke.is_some_and(|stroke| !(0.5..=100.0).contains(&stroke)) {
                    return Err("stroke: от 0.5 до 100".into());
                }
                self.stroke = self.stroke.map(tenth);
            }
            _ => {}
        }
        Ok(())
    }

    /// Объекты, к которым привязан соединитель.
    pub fn ends(&self) -> impl Iterator<Item = &str> {
        [&self.from, &self.to].into_iter().filter_map(|end| match end {
            Some(End::Object(id)) => Some(id.as_str()),
            _ => None,
        })
    }
}

fn coordinate(name: &str, value: f64) -> Result<f64, String> {
    if value.is_finite() && value.abs() <= MAX_COORDINATE { Ok(tenth(value)) } else { Err(format!("{name}: число до {MAX_COORDINATE} по модулю")) }
}

pub(crate) fn fingerprint(bytes: &[u8], length: usize) -> String {
    let hex: String = Sha256::digest(bytes).iter().map(|byte| format!("{byte:02x}")).collect();
    hex[..length].to_string()
}

/// Одна операция пачки.
#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "op", rename_all = "lowercase", deny_unknown_fields)]
pub enum Op {
    Add {
        object: Map<String, Value>,
    },
    Update {
        id: String,
        #[serde(default)]
        rev: Option<String>,
        /// Прежние значения меняемых полей; `null` — поля не было.
        #[serde(default)]
        was: Option<Map<String, Value>>,
        /// Новые значения; `null` убирает поле.
        set: Map<String, Value>,
    },
    Delete {
        id: String,
        #[serde(default)]
        rev: Option<String>,
        /// Объект целиком, каким его видел автор правки.
        #[serde(default)]
        was: Option<Map<String, Value>>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Conflict {
    /// Номер операции в пачке.
    pub op: usize,
    pub id: String,
    pub reason: String,
    /// Объект сейчас; `null` — его нет.
    pub current: Value,
}

#[derive(Debug)]
pub enum Refusal {
    NotFound(String),
    Invalid(String),
    Conflict(Vec<Conflict>),
    Internal(anyhow::Error),
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Refusal::NotFound(message) | Refusal::Invalid(message) => out.write_str(message),
            Refusal::Conflict(conflicts) => {
                out.write_str("доска изменилась, пачка не применена")?;
                conflicts.iter().try_for_each(|conflict| write!(out, "; {}: {}", conflict.id, conflict.reason))
            }
            Refusal::Internal(error) => write!(out, "{error:#}"),
        }
    }
}

impl std::error::Error for Refusal {}

impl From<anyhow::Error> for Refusal {
    fn from(error: anyhow::Error) -> Self {
        Refusal::Internal(error)
    }
}

/// Что сделала пачка.
#[derive(Debug, Default)]
pub struct Applied {
    pub objects: Objects,
    pub changed: BTreeSet<String>,
    /// Удалённые, в том числе соединители, оставшиеся без своего объекта.
    pub removed: Objects,
}

/// Равенство значений, в котором `10` и `10.0` — одно число.
fn same(left: &Value, right: &Value) -> bool {
    match (left, right) {
        (Value::Number(left), Value::Number(right)) => left.as_f64() == right.as_f64(),
        (Value::Array(left), Value::Array(right)) => left.len() == right.len() && left.iter().zip(right).all(|(left, right)| same(left, right)),
        _ => left == right,
    }
}

/// Почему правка автора, видевшего `rev` или `was`, к нынешнему объекту не подходит.
fn mismatch(current: &Object, rev: Option<&str>, was: Option<&Map<String, Value>>, whole: bool) -> Result<Option<String>, String> {
    if rev.is_none() && was.is_none() {
        return Err("нужен rev из burnex canvas read: без него правка могла бы затереть чужую".into());
    }
    if let Some(rev) = rev
        && *rev != current.rev()
    {
        return Ok(Some(format!("объект изменил {}", current.by.as_deref().unwrap_or("кто-то другой"))));
    }
    let Some(was) = was else { return Ok(None) };
    let content = current.content();
    let extra = whole.then(|| content.keys().filter(|name| !was.contains_key(*name))).into_iter().flatten();
    let differs: Vec<&str> = was.iter().filter(|(name, _)| !["by", "id", "rev"].contains(&name.as_str())).filter(|(name, seen)| !same(content.get(*name).unwrap_or(&Value::Null), seen)).map(|(name, _)| name).chain(extra).map(String::as_str).collect();
    Ok((!differs.is_empty()).then(|| format!("{} изменил {}", current.by.as_deref().unwrap_or("кто-то другой"), differs.join(", "))))
}

fn parse_object(fields: Map<String, Value>) -> Result<Object, String> {
    serde_json::from_value(Value::Object(fields)).map_err(|error| error.to_string())
}

/// Новый объект: недостающие размеры и порядок даёт доска. Ответ — нужно ли ему место.
fn complete(object: &mut Object, objects: &Objects) -> bool {
    if object.z.is_none() && object.kind != Kind::Frame {
        object.z = Some(objects.values().filter_map(|other| other.z).max().unwrap_or(0) + 1);
    }
    if object.kind == Kind::Connector {
        return false;
    }
    let (w, h) = crate::text::default_size(object);
    object.w.get_or_insert(w);
    object.h.get_or_insert(h);
    let free = object.x.is_none() && object.y.is_none();
    object.x.get_or_insert(0.0);
    object.y.get_or_insert(0.0);
    free
}

fn random_id(kind: Kind) -> Result<String, Refusal> {
    let mut bytes = [0u8; 4];
    getrandom::fill(&mut bytes).map_err(|error| Refusal::Internal(anyhow::anyhow!("нет источника случайных чисел: {error}")))?;
    Ok(format!("{}-{:08x}", kind.name(), u32::from_le_bytes(bytes)))
}

/// Применить пачку к доске. `force` снимает проверку того, что видел автор.
pub fn apply(before: &Objects, ops: Vec<Op>, by: &str, force: bool) -> Result<Applied, Refusal> {
    let mut done = Applied { objects: before.clone(), ..Applied::default() };
    let mut conflicts = Vec::new();
    let mut touched: BTreeSet<String> = BTreeSet::new();
    let mut homeless: Vec<String> = Vec::new();

    for (index, op) in ops.into_iter().enumerate() {
        let invalid = |id: &str, reason: String| Refusal::Invalid(format!("операция {index}{}: {reason}", if id.is_empty() { String::new() } else { format!(" ({id})") }));
        let missing = |id: &str| Conflict { op: index, id: id.to_string(), reason: "объекта нет: его удалили или не было".into(), current: Value::Null };
        match op {
            Op::Add { object: mut fields } => {
                let id = match fields.shift_remove("id") {
                    Some(Value::String(id)) if is_id(&id) => Some(id),
                    None => None,
                    Some(other) => return Err(invalid("", format!("id {other}: латинские буквы, цифры, «-» и «_», до 64 знаков"))),
                };
                // Вид объекта из `read` годится для добавления как есть.
                fields.shift_remove("rev");
                fields.shift_remove("by");
                let mut object = parse_object(fields).map_err(|reason| invalid(id.as_deref().unwrap_or_default(), reason))?;
                let id = match id {
                    Some(id) => id,
                    None => random_id(object.kind)?,
                };
                if let Some(current) = done.objects.get(&id) {
                    conflicts.push(Conflict { op: index, reason: "id уже занят".into(), current: current.view(&id), id });
                    continue;
                }
                let free = complete(&mut object, &done.objects);
                object.normalize().map_err(|reason| invalid(&id, reason))?;
                if free {
                    homeless.push(id.clone());
                }
                object.by = Some(by.to_string());
                done.removed.remove(&id);
                touched.insert(id.clone());
                done.objects.insert(id, object);
            }
            Op::Update { id, rev, was, set } => {
                let Some(current) = done.objects.get(&id) else {
                    conflicts.push(missing(&id));
                    continue;
                };
                if !force
                    && !touched.contains(&id)
                    && let Some(reason) = mismatch(current, rev.as_deref(), was.as_ref(), false).map_err(|reason| invalid(&id, reason))?
                {
                    conflicts.push(Conflict { op: index, reason, current: current.view(&id), id });
                    continue;
                }
                let mut fields = current.content();
                if set.contains_key("x") || set.contains_key("y") {
                    homeless.retain(|other| *other != id);
                }
                for (name, value) in set {
                    match value {
                        _ if ["id", "rev", "by", "type"].contains(&name.as_str()) => return Err(invalid(&id, format!("поле {name} менять нельзя"))),
                        Value::Null => drop(fields.shift_remove(&name)),
                        value => drop(fields.insert(name, value)),
                    }
                }
                let mut object = parse_object(fields).map_err(|reason| invalid(&id, reason))?;
                object.normalize().map_err(|reason| invalid(&id, reason))?;
                object.by = Some(by.to_string());
                touched.insert(id.clone());
                done.objects.insert(id, object);
            }
            Op::Delete { id, rev, was } => {
                let Some(current) = done.objects.get(&id) else {
                    // Объект убрали вместе с другим из этой же пачки: цель достигнута.
                    if !done.removed.contains_key(&id) {
                        conflicts.push(missing(&id));
                    }
                    continue;
                };
                if !force
                    && !touched.contains(&id)
                    && let Some(reason) = mismatch(current, rev.as_deref(), was.as_ref(), true).map_err(|reason| invalid(&id, reason))?
                {
                    conflicts.push(Conflict { op: index, reason, current: current.view(&id), id });
                    continue;
                }
                let attached: Vec<String> = done.objects.iter().filter(|(_, object)| object.ends().any(|end| end == id)).map(|(id, _)| id.clone()).collect();
                for id in attached.into_iter().chain([id]) {
                    if let Some(object) = done.objects.remove(&id) {
                        done.removed.insert(id, object);
                    }
                }
            }
        }
    }
    if !conflicts.is_empty() {
        return Err(Refusal::Conflict(conflicts));
    }
    // Объекты без места встают столбцом справа от всего, что уже есть и что ставит сама пачка.
    let housed = done.objects.iter().filter(|(id, _)| !homeless.contains(id)).filter_map(|(_, object)| object.rect());
    let [x, mut y] = crate::geometry::bounds(housed).map_or([0.0, 0.0], |all| [tenth(all.x + all.w + 60.0), all.y]);
    for id in &homeless {
        let Some(object) = done.objects.get_mut(id) else { continue };
        (object.x, object.y) = (Some(x), Some(tenth(y)));
        y += object.h.unwrap_or_default() + 30.0;
    }
    if done.objects.len() > MAX_OBJECTS {
        return Err(Refusal::Invalid(format!("на доске больше {MAX_OBJECTS} объектов")));
    }
    for id in &touched {
        let Some(object) = done.objects.get(id) else { continue };
        for end in object.ends() {
            match done.objects.get(end) {
                Some(target) if target.kind != Kind::Connector => {}
                Some(_) => return Err(Refusal::Invalid(format!("соединитель {id}: {end} — тоже соединитель, привязаться к нему нельзя"))),
                None => return Err(Refusal::Invalid(format!("соединитель {id}: нет объекта {end}"))),
            }
        }
        if let (Some(End::Object(from)), Some(End::Object(to))) = (&object.from, &object.to)
            && from == to
        {
            return Err(Refusal::Invalid(format!("соединитель {id} начинается и кончается в {from}")));
        }
    }
    done.changed = touched.into_iter().filter(|id| done.objects.contains_key(id) && done.objects.get(id) != before.get(id)).collect();
    done.removed.retain(|id, _| before.contains_key(id));
    Ok(done)
}
