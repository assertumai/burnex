//! Каталог цен моделей: цена вызова бэкенда, который сам её не сообщает.
//! Перенос `run/budget/priceCatalog.ts`.

use std::collections::HashMap;
use std::path::Path;

use anyhow::{Context, Result};
use serde_json::Value;

pub(crate) struct Prices {
    /// Дата, на которую цены верны.
    pub as_of: String,
    entries: HashMap<(String, String), Value>,
}

impl Prices {
    /// Каталог из поставки движка.
    pub fn load(engine_root: &str) -> Result<Self> {
        let path = Path::new(engine_root).join("src/builtin/prices/model-prices.json");
        let unreadable = || format!("каталог цен {} не читается", path.display());
        let raw: Value = serde_json::from_slice(&std::fs::read(&path).with_context(unreadable)?).with_context(unreadable)?;
        let as_of = raw["as_of"].as_str().with_context(|| format!("каталог цен {}: поле as_of — неверная форма", path.display()))?.to_string();
        let mut entries = HashMap::new();
        for entry in raw["models"].as_array().with_context(|| format!("каталог цен {}: поле models — неверная форма", path.display()))? {
            let (Some(backend), Some(model)) = (entry["backend"].as_str(), entry["model"].as_str()) else { continue };
            let aliases = entry["aliases"].as_array().into_iter().flatten().filter_map(Value::as_str);
            for name in std::iter::once(model).chain(aliases) {
                entries.insert((backend.to_string(), name.to_string()), entry.clone());
            }
        }
        Ok(Self { as_of, entries })
    }

    pub fn find(&self, backend: &str, model: &str) -> Option<&Value> {
        self.entries.get(&(backend.to_string(), model.to_string()))
    }
}

/// Цена вызова по записи каталога, в долларах. `None` — посчитать нельзя: вход считан
/// за весь диалог, тарифа нет в каталоге либо нет цены записи в кеш.
pub(crate) fn estimate(entry: &Value, tokens: [Option<f64>; 4], pricing: Option<&Value>) -> Option<f64> {
    let field = |key: &str| pricing.and_then(|pricing| pricing.get(key));
    if field("input_scope").and_then(Value::as_str) == Some("thread_or_turn") {
        return None;
    }
    let rates = match field("service_tier").or_else(|| field("requested_service_tier")).and_then(Value::as_str) {
        None | Some("standard") => entry,
        Some(tier) => entry.get("service_tiers")?.get(tier)?,
    };
    let [input, output, read, written] = tokens.map(|count| count.unwrap_or(0.0));
    let context = field("context_tokens").and_then(Value::as_f64).unwrap_or(input + read + written);
    let selected = rates.get("long_context").filter(|long| long["threshold"].as_f64().is_some_and(|threshold| context > threshold)).unwrap_or(rates);
    let write = selected.get(if field("cache_ttl").and_then(Value::as_str) == Some("12h") { "cache_write_12h" } else { "cache_write" }).and_then(Value::as_f64);
    if write.is_none() && written > 0.0 {
        return None;
    }
    let rate = |key: &str| selected[key].as_f64().unwrap_or(0.0);
    let micro = input * rate("input") + output * rate("output") + read * rate("cache_read") + written * write.unwrap_or(0.0);
    // Округление вверх до микродоллара, без хвоста двоичной арифметики.
    Some((((micro * 1e6 + 0.5).floor()) / 1e6).ceil() / 1_000_000.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn estimate_rounds_up_to_a_micro_dollar_and_refuses_thread_wide_input() {
        let entry = json!({ "input": 1.25, "output": 10, "cache_read": 0.125, "cache_write": 1.25, "service_tiers": { "flex": { "input": 1, "output": 1, "cache_read": 1, "cache_write": 1 } } });
        let tokens = [Some(1200.0), Some(40.0), Some(300.0), None];
        assert_eq!(estimate(&entry, tokens, Some(&json!({ "input_scope": "turn", "requested_service_tier": "standard" }))), Some(0.001938));
        assert_eq!(estimate(&entry, tokens, Some(&json!({ "input_scope": "thread_or_turn" }))), None);
        assert_eq!(estimate(&entry, tokens, Some(&json!({ "requested_service_tier": "flex" }))), Some(0.00154));
        assert_eq!(estimate(&entry, tokens, Some(&json!({ "requested_service_tier": "fast" }))), None);
    }
}
