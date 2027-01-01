//! Команда `merge-lanes` отдельным исполняемым файлом — для парных тестов с
//! эталоном на Node. Дом Burnex — `BURNEX_HOME` либо `$HOME/.burnex`.

use std::path::PathBuf;
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let home = std::env::var_os("BURNEX_HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".burnex"));
    let cwd = std::env::current_dir().unwrap_or_default();
    match burnex_lanes::run(&args, &cwd, &home) {
        Ok(Some(code)) => ExitCode::from(code as u8),
        Ok(None) => {
            eprintln!("вызов ведёт Node");
            ExitCode::from(99)
        }
        Err(error) => {
            eprintln!("burnex: {error:#}");
            ExitCode::from(1)
        }
    }
}
