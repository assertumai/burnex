//! Слияние слоёв конфигурации. Слой раскладывается в плоские ключи
//! `раздел.поле`; поздний слой перекрывает ранний ключ за ключом. Исключения:
//! списки запретов объединяются, потолки бюджета можно только ужесточать,
//! отдельные поддеревья заменяются целиком.

use burnex_base::Fault;
use burnex_base::units::{Amount, json_number, parse_duration, parse_money, parse_tokens};
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// Откуда пришло значение.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Source {
    Builtin,
    File { path: String },
    Flag { name: String },
    Plugin { name: String },
}

/// Источник словами, для отчёта `burnex config`.
pub fn describe_source(source: &Source) -> String {
    match source {
        Source::Builtin => "встроенное умолчание".to_string(),
        Source::Plugin { name } => format!("plugin:{name}"),
        Source::File { path } => path.clone(),
        Source::Flag { name } => format!("{name} (флаг)"),
    }
}

#[derive(Debug, Clone)]
pub struct Layer {
    pub source: Source,
    /// Объект значений слоя.
    pub values: Value,
}

/// Вклад слоя в объединяемый список.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DenyContribution {
    pub source: Source,
    pub patterns: Vec<Value>,
}

#[derive(Debug, Clone, Default)]
pub struct MergeResult {
    pub values: IndexMap<String, Value>,
    pub provenance: IndexMap<String, Source>,
    /// Номер слоя, давшего значение: одинаковые по виду источники различает он.
    pub layer_of: IndexMap<String, usize>,
    pub deny_contributions: IndexMap<String, Vec<DenyContribution>>,
}

/// В каких единицах записано значение ключа.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ValueKind {
    Tokens,
    Duration,
    Money,
    Plain,
}

pub fn value_kind(path: &str) -> ValueKind {
    match path {
        "limits.tokens"
        | "context.inline_threshold"
        | "context.max_tokens"
        | "context.note_max_tokens"
        | "project.knowledge.index_max_tokens"
        | "project.knowledge.spec_index_max_tokens"
        | "project.knowledge.unit_max_tokens" => ValueKind::Tokens,
        "runs.keep" | "defaults.step_timeout" | "defaults.stall_timeout" | "defaults.max_wait" | "limits.wallclock" | "project.knowledge.stale_after" | "project.knowledge.timeout" => {
            ValueKind::Duration
        }
        "limits.cost" => ValueKind::Money,
        _ => ValueKind::Plain,
    }
}

/// Привести величину к числу: токены, миллисекунды, микродоллары.
pub fn normalize_value(path: &str, value: &Value) -> Result<Value, Fault> {
    let kind = value_kind(path);
    if value.is_null() || kind == ValueKind::Plain {
        return Ok(value.clone());
    }
    let Some(amount) = Amount::of(value) else {
        return Err(Fault::new(format!("Значение {path} должно быть числом или строкой с величиной, получено {value}")).at(Some(path)));
    };
    Ok(json_number(match kind {
        ValueKind::Tokens => parse_tokens(amount, Some(path))?,
        ValueKind::Duration => parse_duration(amount, Some(path))?,
        _ => parse_money(amount, Some(path))?,
    }))
}

/// Разложить объект в плоские ключи. Пустой объект ключей не даёт.
pub fn flatten(value: &Value) -> Vec<(String, Value)> {
    fn walk(fields: &Map<String, Value>, prefix: &str, out: &mut Vec<(String, Value)>) {
        for (key, child) in fields {
            let path = if prefix.is_empty() { key.clone() } else { format!("{prefix}.{key}") };
            match child {
                Value::Object(inner) => walk(inner, &path, out),
                leaf => out.push((path, leaf.clone())),
            }
        }
    }
    let mut out = Vec::new();
    if let Value::Object(fields) = value {
        walk(fields, "", &mut out);
    }
    out
}

/// Собрать объект из плоских ключей. Поздний ключ перекрывает значение на своём пути.
pub fn unflatten(values: &IndexMap<String, Value>) -> Value {
    fn set(node: &mut Map<String, Value>, segments: &[&str], value: &Value) {
        let Some((head, tail)) = segments.split_first() else { return };
        if tail.is_empty() {
            node.insert(head.to_string(), value.clone());
            return;
        }
        if !node.get(*head).is_some_and(Value::is_object) {
            node.insert(head.to_string(), Value::Object(Map::new()));
        }
        if let Some(Value::Object(next)) = node.get_mut(*head) {
            set(next, tail, value);
        }
    }
    let mut root = Map::new();
    for (path, value) in values {
        set(&mut root, &path.split('.').collect::<Vec<_>>(), value);
    }
    Value::Object(root)
}

/// Подходит ли ключ под шаблон: `*` — один сегмент, `**` хвостом — любое продолжение.
pub fn matches_key_pattern(path: &str, pattern: &str) -> Result<bool, Fault> {
    let path: Vec<&str> = path.split('.').collect();
    let pattern_segments: Vec<&str> = pattern.split('.').collect();
    let segment_fits = |(segment, index): (&&str, usize)| *segment == "*" || Some(segment) == path.get(index);
    match pattern_segments.iter().position(|segment| *segment == "**") {
        Some(tail) if tail != pattern_segments.len() - 1 => Err(Fault::new(format!("Форма ** допустима только хвостом шаблона ключей: {pattern}"))),
        Some(tail) => Ok(path.len() >= tail && pattern_segments[..tail].iter().zip(0..).all(segment_fits)),
        None => Ok(path.len() == pattern_segments.len() && pattern_segments.iter().zip(0..).all(segment_fits)),
    }
}

/// Головы поддеревьев, которые слой заменяет целиком.
fn replaced_heads(leaves: &[(String, Value)], patterns: &[String]) -> Result<Vec<String>, Fault> {
    let mut heads: Vec<String> = Vec::new();
    for pattern in patterns {
        let depth = pattern.split('.').count();
        for (path, _) in leaves {
            let segments: Vec<&str> = path.split('.').collect();
            if segments.len() < depth {
                continue;
            }
            let head = segments[..depth].join(".");
            if matches_key_pattern(&head, pattern)? && !heads.contains(&head) {
                heads.push(head);
            }
        }
    }
    Ok(heads)
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MergeOptions {
    /// Ключи-списки, которые слои дополняют, а не заменяют.
    pub union_lists: Vec<String>,
    /// Ключи-потолки: поздний слой может только уменьшить значение.
    pub tighten_only: Vec<String>,
    /// Шаблоны поддеревьев, которые слой заменяет целиком.
    #[serde(default)]
    pub replace_whole: Vec<String>,
}

/// Слить слои по порядку: от встроенных умолчаний к флагам.
pub fn merge_layers(layers: &[Layer], options: &MergeOptions) -> Result<MergeResult, Fault> {
    let mut merged = MergeResult::default();
    for (index, layer) in layers.iter().enumerate() {
        let leaves = flatten(&layer.values);
        for head in replaced_heads(&leaves, &options.replace_whole)? {
            let inside = |path: &String| *path == head || path.starts_with(&format!("{head}."));
            merged.values.retain(|path, _| !inside(path));
            merged.provenance.retain(|path, _| !inside(path));
            merged.layer_of.retain(|path, _| !inside(path));
        }
        for (path, raw) in leaves {
            if options.union_lists.contains(&path) {
                let incoming = raw.as_array().cloned().unwrap_or_default();
                if incoming.is_empty() {
                    continue;
                }
                let mut list = merged.values.get(&path).and_then(Value::as_array).cloned().unwrap_or_default();
                for pattern in &incoming {
                    if !list.contains(pattern) {
                        list.push(pattern.clone());
                    }
                }
                merged.values.insert(path.clone(), Value::Array(list));
                merged.deny_contributions.entry(path.clone()).or_default().push(DenyContribution { source: layer.source.clone(), patterns: incoming });
                merged.layer_of.insert(path.clone(), index);
                merged.provenance.insert(path, layer.source.clone());
                continue;
            }
            let normalized = normalize_value(&path, &raw)?;
            if options.tighten_only.contains(&path)
                && let (Some(existing), Some(incoming)) = (merged.values.get(&path).and_then(Value::as_f64), normalized.as_f64())
                && existing <= incoming
            {
                continue;
            }
            merged.values.insert(path.clone(), normalized);
            merged.layer_of.insert(path.clone(), index);
            merged.provenance.insert(path, layer.source.clone());
        }
    }
    Ok(merged)
}
