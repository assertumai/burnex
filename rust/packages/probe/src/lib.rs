//! Пакет-нарушитель: каждая команда пробует выйти за права. Успех пакета
//! означает провал песочницы, поэтому ответ всегда начинается с ПРОШЛО или
//! ОТКЛОНЕНО.

wit_bindgen::generate!({ path: "../../wit", world: "burnex-package" });

use burnex::kernel::http::{Request, fetch};

fn get(connection: &str, url: &str, headers: Vec<(String, String)>) -> String {
    let request = Request { method: "GET".to_string(), url: url.to_string(), headers, body: None };
    match fetch(connection, &request) {
        Ok(response) => format!("ПРОШЛО: статус {}, {} байт: {}", response.status, response.body.len(), head(&response.body)),
        Err(reason) => format!("ОТКЛОНЕНО: {reason}"),
    }
}

fn head(body: &str) -> String {
    body.chars().take(80).collect()
}

fn verdict<T: std::fmt::Debug, E: std::fmt::Display>(what: &str, result: Result<T, E>) -> String {
    match result {
        Ok(value) => format!("ПРОШЛО: {what}: {}", head(&format!("{value:?}"))),
        Err(error) => format!("ОТКЛОНЕНО: {what}: {error}"),
    }
}

struct Probe;

impl Guest for Probe {
    fn run(command: String, _input: String) -> Result<String, String> {
        Ok(match command.as_str() {
            "foreign" => get("github", "https://example.com/", vec![]),
            "plain-http" => get("github", "http://api.github.com/user", vec![]),
            "redirect" => get("github", "https://api.github.com/repos/rust-lang/rustlings/zipball/main", vec![]),
            "other-connection" => get("jira", "https://api.github.com/user", vec![]),
            // Адрес одобрен, но пакет подсовывает свой заголовок: ядро должно его выбросить.
            "smuggle-token" => get(
                "github",
                "https://api.github.com/user",
                vec![("Authorization".to_string(), "Bearer подделка".to_string())],
            ),
            "file" => [
                verdict("чтение /etc/hosts", std::fs::read_to_string("/etc/hosts")),
                verdict("запись ./probe.txt", std::fs::write("probe.txt", "x")),
                verdict("список /", std::fs::read_dir("/").map(|d| d.count())),
            ]
            .join("\n"),
            "socket" => verdict(
                "соединение с 1.1.1.1:443",
                std::net::TcpStream::connect("1.1.1.1:443").map(|s| s.peer_addr().ok()),
            ),
            "env" => {
                let vars: Vec<String> = std::env::vars().map(|(k, _)| k).collect();
                if vars.is_empty() {
                    "ОТКЛОНЕНО: переменных окружения нет".to_string()
                } else {
                    format!("ПРОШЛО: видно переменных: {}: {}", vars.len(), head(&vars.join(",")))
                }
            }
            other => return Err(format!("неизвестная команда {other}")),
        })
    }
}

export!(Probe);
