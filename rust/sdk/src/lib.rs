//! Сторона пакета Burnex. Пакет с кодом собирается в компонент WASM и работает
//! в песочнице: у него нет файлов, сети и окружения. Наружу он ходит только
//! через функции ядра из этого крейта.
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
        world: "parts",
        pub_export_macro: true,
        export_macro_name: "export_parts",
        default_bindings_module: "burnex_sdk::bindings",
    });
}

pub use bindings::burnex::kernel::{http, log, store};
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
        }

        $crate::bindings::export_parts!(BurnexParts with_types_in $crate::bindings);
    };
}
