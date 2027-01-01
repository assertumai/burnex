//! Пакет для проверки замены версии: сборки отличаются только меткой и,
//! у сборки `broken`, типом функции библиотеки.

#[cfg(not(feature = "broken"))]
wit_bindgen::generate!({ path: ["../../sdk/wit", "wit"], world: "burnex:versioned/lib@0.1.0", generate_all });
#[cfg(feature = "broken")]
wit_bindgen::generate!({ path: ["../../sdk/wit", "wit-broken"], world: "burnex:versioned/lib@0.1.0", generate_all });

use burnex::kernel::http::{self, fetch};

const TAG: &str = if cfg!(feature = "broken") {
    "broken"
} else if cfg!(feature = "two") {
    "two"
} else {
    "one"
};

struct Versioned;

impl Guest for Versioned {
    fn step(name: String, _: String) -> Result<String, String> {
        Err(format!("неизвестный шаг {name}"))
    }

    fn endpoint(_: String, _: Request) -> Response {
        Response { status: 404, headers: vec![], body: vec![] }
    }

    fn command(command: String, input: String) -> Result<String, String> {
        match command.as_str() {
            "tag" => Ok(TAG.to_string()),
            // Долгий вызов: ответ приходит уже после замены версии.
            "slow" => {
                fetch("slow", &http::Request { method: "GET".to_string(), url: input, headers: vec![], body: None })?;
                Ok(TAG.to_string())
            }
            other => Err(format!("неизвестная команда {other}")),
        }
    }
}

impl exports::burnex::versioned::api::Guest for Versioned {
    #[cfg(not(feature = "broken"))]
    fn tag() -> String {
        TAG.to_string()
    }
    #[cfg(feature = "broken")]
    fn tag() -> u32 {
        2
    }
}

export!(Versioned);
