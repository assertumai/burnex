//! Прототип ядра Burnex на Rust. Запускать из папки `rust/`.

mod bench;
mod kernel;
mod server;

use std::path::Path;

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};

use kernel::{Kernel, Mock};

/// Запускает команду пакета на заготовленных ответах вместо сети и печатает
/// результат вместе с запросами, которые пакет сделал.
fn mock(root: &Path, package: &str, command: &str, input: &str, answers: &str) -> Result<()> {
    let answers: Vec<Value> = serde_json::from_str(&std::fs::read_to_string(answers)?).context("файл ответов не JSON")?;
    let responses = answers
        .iter()
        .map(|a| (a["status"].as_u64().unwrap_or(200) as u16, a["body"].to_string()))
        .collect();
    let kernel = Kernel::new(root, Some(Mock { responses, requests: Vec::new() }))?;
    let outcome = kernel.run(package, command, input);
    let requests: Vec<Value> = kernel
        .mock_requests()
        .into_iter()
        .map(|(method, url, body)| {
            let body = body.and_then(|text| serde_json::from_str::<Value>(&text).ok());
            json!({ "method": method, "url": url, "body": body })
        })
        .collect();
    let report = match outcome {
        Ok(output) => json!({ "ok": true, "output": output, "requests": requests }),
        Err(error) => json!({ "ok": false, "error": format!("{error:#}"), "requests": requests }),
    };
    println!("{report}");
    Ok(())
}

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let root = std::env::current_dir()?;
    match args.as_slice() {
        // Справка печатается из манифеста, код пакета не запускается.
        ["package", name, "--help"] => {
            let manifest = Kernel::new(&root, None)?.manifest(name)?;
            println!("{} {}", manifest.name, manifest.version);
            for (command, about) in &manifest.commands {
                println!("  {command:<18} {about}");
            }
            Ok(())
        }
        ["package", name, command, rest @ ..] => {
            let input = rest.first().copied().unwrap_or("");
            println!("{}", Kernel::new(&root, None)?.run(name, command, input)?);
            Ok(())
        }
        ["step", name, step, rest @ ..] => {
            let input = rest.first().copied().unwrap_or("");
            println!("{}", Kernel::new(&root, None)?.step(name, step, input)?);
            Ok(())
        }
        ["mock", name, command, input, answers] => mock(&root, name, command, input, answers),
        ["serve", rest @ ..] => {
            let port = rest.first().map(|p| p.parse()).transpose()?.unwrap_or(4810);
            server::serve(Kernel::new(&root, None)?, port)
        }
        ["edits", pkg, n, rest @ ..] => bench::edits(Path::new(pkg), n.parse()?, rest.contains(&"--release")),
        ["load", wasm, n] => bench::load(Path::new(wasm), n.parse()?),
        _ => bail!(
            "команды:\n  package <пакет> --help\n  package <пакет> <команда> [вход]\n  step <пакет> <шаг> [вход]\n  mock <пакет> <команда> <вход> <файл ответов>\n  serve [порт]\n  edits <папка пакета> <число правок> [--release]\n  load <файл.wasm> <число пакетов>"
        ),
    }
}
