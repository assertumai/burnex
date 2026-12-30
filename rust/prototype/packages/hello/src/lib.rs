wit_bindgen::generate!({ path: "wit", world: "burnex-package" });

use serde::{Deserialize, Serialize};

/// Стенд замеров переписывает эту строку перед каждой сборкой.
const MARK: &str = "0";

#[derive(Deserialize)]
struct Request {
    title: String,
    base: String,
}

#[derive(Serialize)]
struct Pr {
    number: u32,
    url: String,
    mark: &'static str,
}

struct Hello;

impl Guest for Hello {
    fn run(input: String) -> String {
        match serde_json::from_str::<Request>(&input) {
            Ok(req) => serde_json::to_string(&Pr {
                number: req.title.len() as u32,
                url: format!("https://example.test/{}/pull/1", req.base),
                mark: MARK,
            })
            .unwrap(),
            Err(_) => format!("hello {MARK}: {input}"),
        }
    }
}

export!(Hello);
