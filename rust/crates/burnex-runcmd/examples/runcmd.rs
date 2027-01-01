//! Ручная проба: `runcmd <команда> [доводы…]` в текущем каталоге; дом Burnex — `$HOME/.burnex`.

use std::path::PathBuf;

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some((command, rest)) = args.split_first() else { anyhow::bail!("нужна команда") };
    let home = PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".burnex");
    match burnex_runcmd::run(command, rest, &std::env::current_dir()?, &home)? {
        Some(code) => std::process::exit(code),
        None => {
            eprintln!("[ведёт движок]");
            std::process::exit(99)
        }
    }
}
