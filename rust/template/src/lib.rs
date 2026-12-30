//! Пакет {{name}}. Как добавить команду, шаг или endpoint — в AGENTS.md.

use burnex_sdk::Package;
use serde_json::Value;

struct {{type}};

impl Package for {{type}} {
    fn command(name: &str, input: &str) -> Result<String, String> {
        match name {
            "hello" => {
                let args: Value = serde_json::from_str(input).map_err(|error| format!("вход не JSON: {error}"))?;
                let who = args["name"].as_str().ok_or("во входе нет поля name")?;
                Ok(format!("привет, {who}"))
            }
            other => Err(format!("неизвестная команда {other}")),
        }
    }
}

burnex_sdk::export!({{type}});
