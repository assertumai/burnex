//! Прототип ядра Burnex на Rust. Запускать из папки `rust/`.

mod bench;
mod kernel;
mod server;

use std::path::Path;

use anyhow::{Result, bail};

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let root = std::env::current_dir()?;
    match args.as_slice() {
        // Справка печатается из манифеста, код пакета не запускается.
        ["package", name, "--help"] => {
            let manifest = kernel::Kernel::new(&root)?.manifest(name)?;
            println!("{} {}", manifest.name, manifest.version);
            for (command, about) in &manifest.commands {
                println!("  {command:<18} {about}");
            }
            Ok(())
        }
        ["package", name, command, rest @ ..] => {
            let input = rest.first().copied().unwrap_or("");
            println!("{}", kernel::Kernel::new(&root)?.run(name, command, input)?);
            Ok(())
        }
        ["serve", rest @ ..] => {
            let port = rest.first().map(|p| p.parse()).transpose()?.unwrap_or(4810);
            server::serve(kernel::Kernel::new(&root)?, port)
        }
        ["edits", pkg, n, rest @ ..] => bench::edits(Path::new(pkg), n.parse()?, rest.contains(&"--release")),
        ["load", wasm, n] => bench::load(Path::new(wasm), n.parse()?),
        _ => bail!(
            "команды:\n  package <пакет> --help\n  package <пакет> <команда> [вход]\n  serve [порт]\n  edits <папка пакета> <число правок> [--release]\n  load <файл.wasm> <число пакетов>"
        ),
    }
}
