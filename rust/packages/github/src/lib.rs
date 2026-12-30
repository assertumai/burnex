wit_bindgen::generate!({ path: ["../../wit", "wit"], world: "burnex:github/github@0.1.0", generate_all });

use base64::Engine as _;
use burnex::kernel::http::{Request, fetch};
use exports::burnex::github::client::{Guest as Client, Pr};
use serde_json::{Value, json};

const API: &str = "https://api.github.com";

/// Запрос к GitHub через ядро. Токена здесь нет: пакет называет подключение,
/// заголовок авторизации подставляет ядро.
fn api(method: &str, path: &str, body: Option<Value>) -> Result<Value, String> {
    let response = fetch(
        "github",
        &Request {
            method: method.to_string(),
            url: format!("{API}{path}"),
            headers: vec![("accept".to_string(), "application/vnd.github+json".to_string())],
            body: body.map(|b| b.to_string()),
        },
    )?;
    let parsed: Value = serde_json::from_str(&response.body).unwrap_or(Value::Null);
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
        let found = api("GET", "/search/issues?q=is:pr+is:open+author:@me&per_page=50", None)?;
        let items = found["items"].as_array().cloned().unwrap_or_default();
        Ok(items
            .iter()
            .map(|item| Pr {
                number: item["number"].as_u64().unwrap_or(0) as u32,
                url: text(item, "html_url"),
                title: text(item, "title"),
                repo: text(item, "repository_url").replace(&format!("{API}/repos/"), ""),
            })
            .collect())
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
        })
    }
}

fn pr_json(pr: &Pr) -> Value {
    json!({ "number": pr.number, "url": pr.url, "title": pr.title, "repo": pr.repo })
}

impl Guest for Github {
    fn run(command: String, input: String) -> Result<String, String> {
        match command.as_str() {
            "whoami" => Github::whoami(),
            "pulls" => Ok(Value::Array(Github::my_pulls()?.iter().map(pr_json).collect()).to_string()),
            "push" => {
                let args: Value = serde_json::from_str(&input).map_err(|e| format!("вход не JSON: {e}"))?;
                let (repo, branch, base) = (text(&args, "repo"), text(&args, "branch"), text(&args, "base"));
                Github::create_branch(repo.clone(), branch.clone(), base.clone())?;
                Github::put_file(repo.clone(), branch.clone(), text(&args, "path"), text(&args, "content"), text(&args, "title"))?;
                let pr = Github::create_pr(repo, text(&args, "title"), branch, base)?;
                Ok(pr_json(&pr).to_string())
            }
            other => Err(format!("неизвестная команда {other}")),
        }
    }
}

export!(Github);
