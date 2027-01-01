wit_bindgen::generate!({ path: ["../../sdk/wit", "wit"], world: "burnex:github/github@0.1.0", generate_all });

use base64::Engine as _;
use burnex::kernel::http::{self, fetch};
use exports::burnex::github::client::{Guest as Client, Pr};
use serde_json::{Value, json};

const API: &str = "https://api.github.com";
/// Версия пакета попадает в ответ шага: по ней видно, какая версия его выполнила.
const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Запрос к GitHub через ядро. Токена здесь нет: пакет называет подключение,
/// заголовок авторизации подставляет ядро.
fn api(method: &str, path: &str, body: Option<Value>) -> Result<Value, String> {
    let response = fetch(
        "github",
        &http::Request {
            method: method.to_string(),
            url: format!("{API}{path}"),
            headers: vec![("accept".to_string(), "application/vnd.github+json".to_string())],
            body: body.map(|b| b.to_string().into_bytes()),
        },
    )?;
    let parsed: Value = serde_json::from_slice(&response.body).unwrap_or(Value::Null);
    if response.status >= 400 {
        let message = parsed["message"].as_str().unwrap_or("без пояснения");
        return Err(format!("GitHub ответил {} на {method} {path}: {message}", response.status));
    }
    Ok(parsed)
}

fn text(value: &Value, key: &str) -> String {
    value[key].as_str().unwrap_or_default().to_string()
}

struct Github;

impl Client for Github {
    fn whoami() -> Result<String, String> {
        Ok(text(&api("GET", "/user", None)?, "login"))
    }

    fn my_pulls() -> Result<Vec<Pr>, String> {
        let mut pulls: Vec<Pr> = Vec::new();
        for (role, filter) in [("author", "author:@me"), ("review", "review-requested:@me")] {
            let found = api("GET", &format!("/search/issues?q=is:pr+is:open+{filter}&per_page=50"), None)?;
            for item in found["items"].as_array().cloned().unwrap_or_default() {
                let url = text(&item, "html_url");
                if pulls.iter().any(|known| known.url == url) {
                    continue;
                }
                pulls.push(Pr {
                    number: item["number"].as_u64().unwrap_or(0) as u32,
                    url,
                    title: text(&item, "title"),
                    repo: text(&item, "repository_url").replace(&format!("{API}/repos/"), ""),
                    role: role.to_string(),
                });
            }
        }
        Ok(pulls)
    }

    fn create_branch(repo: String, name: String, base: String) -> Result<String, String> {
        let head = api("GET", &format!("/repos/{repo}/git/ref/heads/{base}"), None)?;
        let sha = text(&head["object"], "sha");
        api(
            "POST",
            &format!("/repos/{repo}/git/refs"),
            Some(json!({ "ref": format!("refs/heads/{name}"), "sha": sha })),
        )?;
        Ok(sha)
    }

    fn put_file(repo: String, branch: String, path: String, content: String, message: String) -> Result<String, String> {
        let encoded = base64::engine::general_purpose::STANDARD.encode(content);
        let done = api(
            "PUT",
            &format!("/repos/{repo}/contents/{path}"),
            Some(json!({ "message": message, "content": encoded, "branch": branch })),
        )?;
        Ok(text(&done["commit"], "sha"))
    }

    fn create_pr(repo: String, title: String, head: String, base: String) -> Result<Pr, String> {
        let made = api(
            "POST",
            &format!("/repos/{repo}/pulls"),
            Some(json!({ "title": title, "head": head, "base": base })),
        )?;
        Ok(Pr {
            number: made["number"].as_u64().unwrap_or(0) as u32,
            url: text(&made, "html_url"),
            title: text(&made, "title"),
            repo,
            role: "author".to_string(),
        })
    }

    fn close_pr(repo: String, number: u32) -> Result<(), String> {
        api("PATCH", &format!("/repos/{repo}/pulls/{number}"), Some(json!({ "state": "closed" }))).map(|_| ())
    }

    fn delete_branch(repo: String, name: String) -> Result<(), String> {
        api("DELETE", &format!("/repos/{repo}/git/refs/heads/{name}"), None).map(|_| ())
    }
}

fn pr_json(pr: &Pr) -> Value {
    json!({ "number": pr.number, "url": pr.url, "title": pr.title, "repo": pr.repo, "role": pr.role })
}

fn args(input: &str) -> Result<Value, String> {
    serde_json::from_str(input).map_err(|error| format!("вход не JSON: {error}"))
}

/// Ветка, файл и PR одним вызовом: общий путь команды `push` и шага `create-pr`.
fn push(input: &str) -> Result<Pr, String> {
    let args = args(input)?;
    let (repo, branch, base) = (text(&args, "repo"), text(&args, "branch"), text(&args, "base"));
    Github::create_branch(repo.clone(), branch.clone(), base.clone())?;
    Github::put_file(repo.clone(), branch.clone(), text(&args, "path"), text(&args, "content"), text(&args, "title"))?;
    Github::create_pr(repo, text(&args, "title"), branch, base)
}

fn json_response(status: u16, body: Value) -> Response {
    Response { status, headers: vec![("content-type".to_string(), "application/json".to_string())], body: body.to_string().into_bytes() }
}

impl Guest for Github {
    fn command(name: String, input: String) -> Result<String, String> {
        match name.as_str() {
            "whoami" => Github::whoami(),
            "version" => Ok(VERSION.to_string()),
            "pulls" => Ok(Value::Array(Github::my_pulls()?.iter().map(pr_json).collect()).to_string()),
            "push" => Ok(pr_json(&push(&input)?).to_string()),
            "cleanup" => {
                let args = args(&input)?;
                let repo = text(&args, "repo");
                Github::close_pr(repo.clone(), args["number"].as_u64().unwrap_or(0) as u32)?;
                Github::delete_branch(repo, text(&args, "branch"))?;
                Ok("PR закрыт, ветка удалена".to_string())
            }
            other => Err(format!("неизвестная команда {other}")),
        }
    }

    fn step(name: String, input: String) -> Result<String, String> {
        match name.as_str() {
            "create-pr" => {
                let pr = push(&input)?;
                Ok(json!({ "number": pr.number, "url": pr.url, "made_by": VERSION }).to_string())
            }
            other => Err(format!("неизвестный шаг {other}")),
        }
    }

    fn endpoint(name: String, _request: Request) -> Response {
        match name.as_str() {
            "pulls" => match Github::my_pulls() {
                Ok(pulls) => json_response(200, Value::Array(pulls.iter().map(pr_json).collect())),
                Err(error) => json_response(502, json!({ "error": error })),
            },
            other => json_response(404, json!({ "error": format!("неизвестный endpoint {other}") })),
        }
    }
}

export!(Github);
