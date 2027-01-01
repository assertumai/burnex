//! Части пакета, которые зовёт движок пайплайнов: проверка, агент, источник секретов
//! и подписка на событие.

use burnex_sdk::{Package, store};
use serde_json::{Value, json};

fn parsed(input: &str) -> Result<Value, String> {
    serde_json::from_str(input).map_err(|error| format!("вход не JSON: {error}"))
}

struct Helper;

impl Package for Helper {
    fn command(name: &str, _input: &str) -> Result<String, String> {
        match name {
            "heard" => Ok(store::get("heard").unwrap_or_else(|| "тишина".to_string())),
            other => Err(format!("неизвестная команда {other}")),
        }
    }

    fn check(_name: &str, input: &str) -> Result<(), String> {
        let subject = parsed(input)?;
        let max = subject["params"]["max"].as_u64().ok_or("нужен параметр max")?;
        let length = subject["text"].as_str().unwrap_or_default().trim().chars().count() as u64;
        if length <= max { Ok(()) } else { Err(format!("вывод длиной {length} при пределе {max}")) }
    }

    fn agent_launch(_name: &str, invocation: &str) -> Result<String, String> {
        let call = parsed(invocation)?;
        let program = if call["model"] == "foreign" { "ls" } else { "sh" };
        let script = "echo начало; printf 'ответ: '; cat; echo";
        Ok(json!({ "command": [program, "-c", script], "env": { "HELPER": "1" }, "stdin": call["prompt"] }).to_string())
    }

    fn agent_parse(_name: &str, line: &str) -> String {
        match line.strip_prefix("ответ: ") {
            Some(text) => json!({ "type": "result", "text": text, "usage": { "tokens_in": 7, "tokens_out": 3 }, "cost_usd": 0.5 }).to_string(),
            None => String::new(),
        }
    }

    fn secret(_name: &str, input: &str) -> Result<String, String> {
        let entry = parsed(input)?;
        let name = entry["params"]["entry"].as_str().ok_or("нужен параметр entry")?;
        Ok(format!("значение-{name}"))
    }

    fn event(name: &str, payload: &str) -> Result<(), String> {
        store::set("heard", &format!("{name}: {payload}"))
    }
}

burnex_sdk::export!(Helper);
