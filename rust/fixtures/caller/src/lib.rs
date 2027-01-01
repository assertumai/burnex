//! Пакет вне пакета github. Создаёт PR чужой библиотекой: сам в сеть не
//! ходит и подключения не просит.

#[cfg(not(feature = "broken"))]
wit_bindgen::generate!({ path: ["../../sdk/wit", "../../packages/github/wit", "../versioned/wit", "wit"], world: "burnex:caller/script@0.1.0", generate_all });
/// Сборка под библиотеку `versioned` с другим типом функции.
#[cfg(feature = "broken")]
wit_bindgen::generate!({ path: ["../../sdk/wit", "../../packages/github/wit", "../versioned/wit-broken", "wit"], world: "burnex:caller/script@0.1.0", generate_all });

use burnex::github::client;
use serde_json::{Value, json};

struct Caller;

fn text(value: &Value, key: &str) -> String {
    value[key].as_str().unwrap_or_default().to_string()
}

impl Guest for Caller {
    fn step(name: String, _: String) -> Result<String, String> {
        Err(format!("неизвестный шаг {name}"))
    }

    fn endpoint(_: String, _: Request) -> Response {
        Response { status: 404, headers: vec![], body: vec![] }
    }

    fn command(command: String, input: String) -> Result<String, String> {
        match command.as_str() {
            "tag" => Ok(format!("caller видит {}", burnex::versioned::api::tag())),
            // Библиотека зовётся после долгого запроса: за это время пакеты могли смениться.
            "late" => {
                burnex::kernel::http::fetch("slow", &burnex::kernel::http::Request { method: "GET".to_string(), url: input, headers: vec![], body: None })?;
                Ok(format!("caller видит {}", burnex::versioned::api::tag()))
            }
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

export!(Caller);
