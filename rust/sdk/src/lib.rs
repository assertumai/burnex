//! Сторона пакета Burnex. Пакет с кодом собирается в компонент WASM и работает
//! в песочнице: у него нет сети и окружения, а файлы есть только в папках из
//! `permissions.files`. Наружу он ходит через функции ядра из этого крейта.
//!
//! ```ignore
//! use burnex_sdk::Package;
//!
//! struct Hello;
//!
//! impl Package for Hello {
//!     fn command(name: &str, input: &str) -> Result<String, String> {
//!         match name {
//!             "hello" => Ok(format!("привет, {input}")),
//!             other => Err(format!("неизвестная команда {other}")),
//!         }
//!     }
//! }
//!
//! burnex_sdk::export!(Hello);
//! ```
//!
//! Каждая часть должна быть объявлена в `package.yml`: необъявленную ядро не вызовет.

/// Обвязка контракта ядра. Напрямую нужна только пакету со своим миром WIT.
#[doc(hidden)]
pub mod bindings {
    wit_bindgen::generate!({
        path: "wit",
        world: "full",
        pub_export_macro: true,
        export_macro_name: "export_parts",
        default_bindings_module: "burnex_sdk::bindings",
    });
}

pub use bindings::burnex::kernel::{events, exec, http, log, secrets, store};
pub use bindings::{Guest, Request, Response};

/// Части пакета. Реализуйте те, что объявлены в манифесте; остальные отвечают отказом.
pub trait Package {
    /// Команда: `burnex package <пакет> <команда> [вход]`.
    fn command(name: &str, _input: &str) -> Result<String, String> {
        Err(format!("неизвестная команда {name}"))
    }

    /// Шаг пайплайна.
    fn step(name: &str, _input: &str) -> Result<String, String> {
        Err(format!("неизвестный шаг {name}"))
    }

    /// Endpoint демона: `/api/packages/<пакет>/<имя>`.
    fn endpoint(name: &str, _request: Request) -> Response {
        Response::text(404, &format!("неизвестный endpoint {name}"))
    }

    /// Проверка для `expect`: `check: <пакет>/<имя>`. Вход — JSON с полями `params`,
    /// `exit_code`, `text`, `structured`. `Err` — причина, по которой проверка не пройдена.
    fn check(name: &str, _input: &str) -> Result<(), String> {
        Err(format!("неизвестная проверка {name}"))
    }

    /// Команда запуска агента: JSON `{"command": [...], "env": {...}, "stdin": "..."}`.
    fn agent_launch(name: &str, _invocation: &str) -> Result<String, String> {
        Err(format!("неизвестный агент {name}"))
    }

    /// Строка вывода агента — событием JSON. По умолчанию вывод агента — простой текст ответа.
    fn agent_parse(_name: &str, line: &str) -> String {
        let mut quoted = String::from("{\"type\":\"text\",\"text\":\"");
        for sign in line.chars() {
            match sign {
                '"' | '\\' => quoted.extend(['\\', sign]),
                sign if sign.is_control() => quoted.push_str(&format!("\\u{:04x}", sign as u32)),
                sign => quoted.push(sign),
            }
        }
        quoted + "\"}"
    }

    /// Источник секретов: `provider: <пакет>/<имя>`. Вход — JSON с полями `params`, `secret`, `env`.
    fn secret(name: &str, _input: &str) -> Result<String, String> {
        Err(format!("неизвестный источник секретов {name}"))
    }

    /// Событие другого пакета, на которое подписан этот: `<пакет>/<событие>`.
    fn event(name: &str, _payload: &str) -> Result<(), String> {
        Err(format!("неизвестное событие {name}"))
    }
}

impl Response {
    pub fn text(status: u16, body: &str) -> Self {
        Self { status, headers: vec![("content-type".to_string(), "text/plain; charset=utf-8".to_string())], body: body.as_bytes().to_vec() }
    }

    /// Ответ с готовой строкой JSON.
    pub fn json(status: u16, body: &str) -> Self {
        Self { status, headers: vec![("content-type".to_string(), "application/json".to_string())], body: body.as_bytes().to_vec() }
    }
}

/// Запрос в сеть через подключение пользователя. Токена пакет не видит:
/// авторизацию подставляет ядро. Адрес должен быть одобрен для подключения.
pub fn fetch(connection: &str, method: &str, url: &str, headers: &[(&str, &str)], body: Option<&[u8]>) -> Result<http::Response, String> {
    let headers = headers.iter().map(|(key, value)| (key.to_string(), value.to_string())).collect();
    http::fetch(connection, &http::Request { method: method.to_string(), url: url.to_string(), headers, body: body.map(<[u8]>::to_vec) })
}

/// Экспортирует пакет: связывает реализацию [`Package`] с контрактом ядра.
#[macro_export]
macro_rules! export {
    ($package:ty) => {
        struct BurnexParts;

        impl $crate::Guest for BurnexParts {
            fn command(name: String, input: String) -> Result<String, String> {
                <$package as $crate::Package>::command(&name, &input)
            }

            fn step(name: String, input: String) -> Result<String, String> {
                <$package as $crate::Package>::step(&name, &input)
            }

            fn endpoint(name: String, request: $crate::Request) -> $crate::Response {
                <$package as $crate::Package>::endpoint(&name, request)
            }

            fn check(name: String, input: String) -> Result<(), String> {
                <$package as $crate::Package>::check(&name, &input)
            }

            fn agent_launch(name: String, invocation: String) -> Result<String, String> {
                <$package as $crate::Package>::agent_launch(&name, &invocation)
            }

            fn agent_parse(name: String, line: String) -> String {
                <$package as $crate::Package>::agent_parse(&name, &line)
            }

            fn secret(name: String, input: String) -> Result<String, String> {
                <$package as $crate::Package>::secret(&name, &input)
            }

            fn event(name: String, payload: String) -> Result<(), String> {
                <$package as $crate::Package>::event(&name, &payload)
            }
        }

        $crate::bindings::export_parts!(BurnexParts with_types_in $crate::bindings);
    };
}
