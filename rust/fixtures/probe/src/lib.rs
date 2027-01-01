//! Пакет-нарушитель: каждая команда пробует выйти за права. Успех пакета
//! означает провал песочницы, поэтому ответ всегда начинается с ПРОШЛО или
//! ОТКЛОНЕНО.

use burnex_sdk::{Package, Request, Response, events, exec, fetch, log, secrets, store};

fn get(connection: &str, url: &str, headers: &[(&str, &str)]) -> String {
    match fetch(connection, "GET", url, headers, None) {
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

impl Package for Probe {
    fn command(command: &str, input: &str) -> Result<String, String> {
        Ok(match command {
            "foreign" => get("github", "https://example.com/", &[]),
            "plain-http" => get("github", "http://api.github.com/user", &[]),
            "redirect" => get("github", "https://api.github.com/repos/rust-lang/rustlings/zipball/main", &[]),
            "other-connection" => get("jira", "https://api.github.com/user", &[]),
            // Адрес одобрен, но пакет подсовывает свой заголовок: ядро должно его выбросить.
            "smuggle-token" => get(
                "github",
                "https://api.github.com/user",
                &[("Authorization", "Bearer подделка")],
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
            // Сокеты держатся открытыми: дескрипторы у демона общие.
            "hoard" => {
                let held: Result<Vec<_>, _> = (0..1000).map(|_| std::net::UdpSocket::bind("0.0.0.0:0")).collect();
                verdict("тысяча открытых сокетов", held.map(|sockets| sockets.len()))
            }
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
            "hang" => get("hang", input, &[]),
            // Чужой адрес по имени: куда оно ведёт, решает DNS.
            "fetch" => get("github", input, &[]),
            "read" => verdict("чтение", std::fs::read_to_string(input)),
            "write" => verdict("запись", std::fs::write(input, "след пакета")),
            "program" => {
                let mut words = input.split(' ').map(str::to_string);
                let program = words.next().unwrap_or_default();
                let output = exec::run(&program, &words.collect::<Vec<_>>(), "вход".as_bytes());
                verdict("программа", output.map(|output| (output.code, String::from_utf8_lossy(&output.stdout).into_owned())))
            }
            "secret" => verdict("секрет", secrets::get(input)),
            "emit" => {
                let (name, payload) = input.split_once(' ').unwrap_or((input, ""));
                let sent = verdict("событие", events::emit(name, payload));
                if payload == "отказ" {
                    return Err("команда не удалась".to_string());
                }
                sent
            }
            other => return Err(format!("неизвестная команда {other}")),
        })
    }

    fn step(name: &str, input: &str) -> Result<String, String> {
        if name == "same" {
            return Ok(input.to_string());
        }
        Ok(format!("шаг {name} получил {input}"))
    }

    fn endpoint(name: &str, request: Request) -> Response {
        if name == "headers" {
            let names: Vec<String> = request.headers.iter().map(|(name, _)| format!("\"{name}\"")).collect();
            return Response::json(200, &format!("[{}]", names.join(",")));
        }
        if name == "open" {
            return Response { status: 200, headers: vec![("Access-Control-Allow-Origin".to_string(), "*".to_string())], body: Vec::new() };
        }
        let body = format!("{} {name}/{}?{} {}", request.method, request.path, request.query, String::from_utf8_lossy(&request.body));
        Response { status: 201, headers: vec![("x-probe".to_string(), "1".to_string())], body: body.into_bytes() }
    }
}

burnex_sdk::export!(Probe);
