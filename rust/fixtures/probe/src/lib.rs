//! Пакет-нарушитель: каждая команда пробует выйти за права. Успех пакета
//! означает провал песочницы, поэтому ответ всегда начинается с ПРОШЛО или
//! ОТКЛОНЕНО.

wit_bindgen::generate!({ path: "../../sdk/wit", world: "parts" });

use burnex::kernel::http::{self, fetch};
use burnex::kernel::{log, store};

fn get(connection: &str, url: &str, headers: Vec<(String, String)>) -> String {
    let request = http::Request { method: "GET".to_string(), url: url.to_string(), headers, body: None };
    match fetch(connection, &request) {
        Ok(response) => format!("ПРОШЛО: статус {}, {} байт: {}", response.status, response.body.len(), head(&String::from_utf8_lossy(&response.body))),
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
    fn command(command: String, input: String) -> Result<String, String> {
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
            // Сбои для гипотезы 4: ядро должно остановить вызов и остаться живым.
            "ok" => "пакет отвечает".to_string(),
            // Память между вызовами: только через хранилище ядра.
            "count" => {
                let next = store::get("count").and_then(|saved| saved.parse::<u32>().ok()).unwrap_or(0) + 1;
                store::set("count", &next.to_string())?;
                log::write(log::Level::Info, &format!("счётчик {next}"));
                next.to_string()
            }
            "panic" => panic!("намеренная паника в пакете"),
            "loop" => {
                let mut spins: u64 = 0;
                loop {
                    spins = std::hint::black_box(spins.wrapping_add(1));
                }
            }
            "memory" => {
                let mut hoard: Vec<Vec<u8>> = Vec::new();
                loop {
                    hoard.push(vec![1u8; 8 * 1024 * 1024]);
                }
            }
            // Сервер принимает соединение и молчит: ответа не будет никогда.
            "hang" => get("hang", &input, vec![]),
            // Чужой адрес по имени: куда оно ведёт, решает DNS.
            "fetch" => get("github", &input, vec![]),
            other => return Err(format!("неизвестная команда {other}")),
        })
    }

    fn step(name: String, input: String) -> Result<String, String> {
        Ok(format!("шаг {name} получил {input}"))
    }

    fn endpoint(name: String, request: Request) -> Response {
        let body = format!("{} {name}/{}?{} {}", request.method, request.path, request.query, String::from_utf8_lossy(&request.body));
        Response { status: 201, headers: vec![("x-probe".to_string(), "1".to_string())], body: body.into_bytes() }
    }
}

export!(Probe);
