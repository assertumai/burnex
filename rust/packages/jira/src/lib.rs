//! Пакет jira: задачи и комментарии Jira Cloud. Написан только на `burnex-sdk`:
//! сеть через подключение `jira`, выбранный сайт хранится в хранилище ядра.

use burnex_sdk::{Package, Request, Response, fetch, store};
use serde_json::{Value, json};

const GATEWAY: &str = "https://api.atlassian.com";
const MY_OPEN: &str = "assignee = currentUser() AND statusCategory != Done ORDER BY updated DESC";

struct Jira;

fn api(method: &str, path: &str, body: Option<Value>) -> Result<Value, String> {
    let payload = body.map(|body| body.to_string().into_bytes());
    let headers: &[(&str, &str)] = if payload.is_some() { &[("accept", "application/json"), ("content-type", "application/json")] } else { &[("accept", "application/json")] };
    let response = fetch("jira", method, &format!("{GATEWAY}{path}"), headers, payload.as_deref())?;
    let parsed: Value = serde_json::from_slice(&response.body).unwrap_or(Value::Null);
    if !(200..300).contains(&response.status) {
        let reason = parsed["errorMessages"][0].as_str().or(parsed["message"].as_str()).unwrap_or("без пояснения");
        return Err(format!("Jira ответила {}: {reason}", response.status));
    }
    Ok(parsed)
}

fn text(value: &Value, key: &str) -> String {
    value[key].as_str().unwrap_or_default().to_string()
}

fn args(input: &str) -> Result<Value, String> {
    if input.trim().is_empty() {
        return Ok(json!({}));
    }
    serde_json::from_str(input).map_err(|error| format!("вход не JSON: {error}"))
}

fn required(args: &Value, key: &str) -> Result<String, String> {
    args[key].as_str().filter(|value| !value.is_empty()).map(str::to_string).ok_or(format!("во входе нет поля {key}"))
}

/// Кодирование значения для строки запроса.
fn encode(value: &str) -> String {
    value.bytes().map(|byte| if byte.is_ascii_alphanumeric() || b"-_.~".contains(&byte) { (byte as char).to_string() } else { format!("%{byte:02X}") }).collect()
}

fn sites() -> Result<Vec<Value>, String> {
    let found = api("GET", "/oauth/token/accessible-resources", None)?;
    Ok(found.as_array().into_iter().flatten().map(|site| json!({ "id": site["id"], "name": site["name"], "url": site["url"] })).collect())
}

/// Сайт, с которым работает пакет: выбранный раньше или единственный доступный.
fn site() -> Result<Value, String> {
    if let Some(saved) = store::get("site").and_then(|saved| serde_json::from_str::<Value>(&saved).ok()) {
        return Ok(saved);
    }
    let mut found = sites()?;
    match found.len() {
        0 => Err("подключению не доступен ни один сайт Jira".to_string()),
        1 => {
            let only = found.remove(0);
            store::set("site", &only.to_string())?;
            Ok(only)
        }
        _ => {
            let names: Vec<String> = found.iter().map(|site| text(site, "name")).collect();
            Err(format!("сайтов несколько: {}. Выберите: burnex package jira use '{{\"site\":\"<имя>\"}}'", names.join(", ")))
        }
    }
}

fn choose(input: &str) -> Result<String, String> {
    let wanted = required(&args(input)?, "site")?;
    let found = sites()?;
    let Some(chosen) = found.iter().find(|site| site["name"] == wanted.as_str() || site["id"] == wanted.as_str()) else {
        let names: Vec<String> = found.iter().map(|site| text(site, "name")).collect();
        return Err(format!("сайта «{wanted}» нет. Доступны: {}", names.join(", ")));
    };
    store::set("site", &chosen.to_string())?;
    Ok(format!("выбран сайт {}", text(chosen, "name")))
}

fn issues(input: &str) -> Result<Value, String> {
    let args = args(input)?;
    let jql = args["jql"].as_str().unwrap_or(MY_OPEN);
    let site = site()?;
    let found = api("GET", &format!("/ex/jira/{}/rest/api/3/search/jql?jql={}&fields=summary,status&maxResults=50", text(&site, "id"), encode(jql)), None)?;
    let list = found["issues"].as_array().into_iter().flatten().map(|issue| {
        let key = text(issue, "key");
        json!({
            "url": format!("{}/browse/{key}", text(&site, "url")),
            "key": key,
            "summary": issue["fields"]["summary"],
            "status": issue["fields"]["status"]["name"],
        })
    });
    Ok(Value::Array(list.collect()))
}

fn comment(input: &str) -> Result<String, String> {
    let args = args(input)?;
    let (key, body) = (required(&args, "key")?, required(&args, "text")?);
    // Текст комментария Jira принимает документом, а не строкой.
    let document = json!({ "body": { "type": "doc", "version": 1, "content": [{ "type": "paragraph", "content": [{ "type": "text", "text": body }] }] } });
    let made = api("POST", &format!("/ex/jira/{}/rest/api/3/issue/{}/comment", text(&site()?, "id"), encode(&key)), Some(document))?;
    Ok(json!({ "id": made["id"], "key": key }).to_string())
}

impl Package for Jira {
    fn command(name: &str, input: &str) -> Result<String, String> {
        match name {
            "whoami" => {
                let me = api("GET", "/me", None)?;
                Ok(text(&me, "name"))
            }
            "sites" => Ok(Value::Array(sites()?).to_string()),
            "use" => choose(input),
            "issues" => Ok(issues(input)?.to_string()),
            "comment" => comment(input),
            other => Err(format!("неизвестная команда {other}")),
        }
    }

    fn step(name: &str, input: &str) -> Result<String, String> {
        match name {
            "comment" => comment(input),
            other => Err(format!("неизвестный шаг {other}")),
        }
    }

    fn endpoint(name: &str, _request: Request) -> Response {
        match name {
            "issues" => match issues("") {
                Ok(list) => Response::json(200, &list.to_string()),
                Err(error) => Response::json(502, &json!({ "error": error }).to_string()),
            },
            other => Response::text(404, &format!("неизвестный endpoint {other}")),
        }
    }
}

burnex_sdk::export!(Jira);
