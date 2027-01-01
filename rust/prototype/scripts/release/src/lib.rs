//! Скрипт вне пакета github. Создаёт PR чужой библиотекой: сам в сеть не
//! ходит и подключения не просит.

wit_bindgen::generate!({ path: ["../../wit", "../../packages/github/wit", "wit"], world: "burnex:release-script/script@0.1.0", generate_all });

use burnex::github::client;
use serde_json::{Value, json};

struct Release;

fn text(value: &Value, key: &str) -> String {
    value[key].as_str().unwrap_or_default().to_string()
}

impl Guest for Release {
    fn run(command: String, input: String) -> Result<String, String> {
        match command.as_str() {
            "whoami" => Ok(format!("скрипт видит аккаунт {}", client::whoami()?)),
            "pulls" => Ok(client::my_pulls()?
                .iter()
                .map(|pr| format!("{}#{} {}", pr.repo, pr.number, pr.title))
                .collect::<Vec<_>>()
                .join("\n")),
            "push" => {
                let args: Value = serde_json::from_str(&input).map_err(|e| format!("вход не JSON: {e}"))?;
                let (repo, branch, base) = (text(&args, "repo"), text(&args, "branch"), text(&args, "base"));
                client::create_branch(&repo, &branch, &base)?;
                client::put_file(&repo, &branch, &text(&args, "path"), &text(&args, "content"), &text(&args, "title"))?;
                let pr = client::create_pr(&repo, &text(&args, "title"), &branch, &base)?;
                Ok(json!({ "number": pr.number, "url": pr.url }).to_string())
            }
            other => Err(format!("неизвестная команда {other}")),
        }
    }
}

export!(Release);
