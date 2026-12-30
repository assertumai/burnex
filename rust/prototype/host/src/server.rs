//! Сервер демона, этап 3: endpoints и виджеты пакетов по HTTP. Пакеты
//! загружаются при первом обращении и остаются в памяти процесса.

use std::sync::Arc;
use std::time::Instant;

use anyhow::{Result, anyhow};
use tiny_http::{Header, Method, Response, Server};

use crate::kernel::Kernel;

const WORKERS: usize = 4;

fn reply(status: u16, content_type: &str, body: String) -> Response<std::io::Cursor<Vec<u8>>> {
    let header = Header::from_bytes("content-type", content_type).expect("заголовок");
    Response::from_string(body).with_status_code(status).with_header(header)
}

fn json_error(status: u16, error: &str) -> Response<std::io::Cursor<Vec<u8>>> {
    let escaped = error.replace('\\', "\\\\").replace('"', "\\\"").replace('\n', " ");
    reply(status, "application/json; charset=utf-8", format!("{{\"error\":\"{escaped}\"}}"))
}

fn text_result(result: Result<String>) -> Response<std::io::Cursor<Vec<u8>>> {
    match result {
        Ok(body) => reply(200, "text/plain; charset=utf-8", body),
        Err(error) => json_error(502, &format!("{error:#}")),
    }
}

fn route(kernel: &Arc<Kernel>, method: &Method, url: &str, body: &str) -> Response<std::io::Cursor<Vec<u8>>> {
    let (path, query) = url.split_once('?').unwrap_or((url, ""));
    let parts: Vec<&str> = path.trim_matches('/').split('/').collect();
    match (method, parts.as_slice()) {
        (Method::Get, ["api", "packages", package, endpoint]) => match kernel.api(package, endpoint, query) {
            Ok(body) => reply(200, "application/json; charset=utf-8", body),
            Err(error) => json_error(502, &format!("{error:#}")),
        },
        (Method::Get, ["widgets", package, widget]) => match kernel.widget(package, widget) {
            Ok(body) => reply(200, "text/html; charset=utf-8", body),
            Err(error) => json_error(404, &format!("{error:#}")),
        },
        // Служебные адреса ядра: то же, что команды в терминале, для живого демона.
        (Method::Post, ["kernel", "run", package, command]) => text_result(kernel.run(package, command, body)),
        (Method::Post, ["kernel", "step", package, step]) => text_result(kernel.step(package, step, body)),
        (Method::Post, ["kernel", "reload", package]) => text_result(kernel.reload(package)),
        _ => json_error(404, "нет такого адреса"),
    }
}

pub fn serve(kernel: Arc<Kernel>, port: u16) -> Result<()> {
    // Только локальный адрес: снаружи машины демон не виден.
    let server = Arc::new(Server::http(("127.0.0.1", port)).map_err(|error| anyhow!("порт {port} занят: {error}"))?);
    eprintln!("демон слушает http://127.0.0.1:{port}");
    let workers: Vec<_> = (0..WORKERS)
        .map(|_| {
            let (server, kernel) = (server.clone(), kernel.clone());
            std::thread::spawn(move || {
                for mut request in server.incoming_requests() {
                    let started = Instant::now();
                    let mut body = String::new();
                    let _ = request.as_reader().read_to_string(&mut body);
                    let response = route(&kernel, request.method(), request.url(), &body);
                    let status = response.status_code().0;
                    eprintln!("{} {} → {status} за {:.0} мс", request.method(), request.url(), started.elapsed().as_secs_f64() * 1000.0);
                    let _ = request.respond(response);
                }
            })
        })
        .collect();
    for worker in workers {
        let _ = worker.join();
    }
    Ok(())
}
