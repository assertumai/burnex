//! Команды чтения прогонов: `status`, `logs`, `usage`. Их исполняет Rust, каталог
//! прогона при этом пишет нынешний движок на Node. Вызов, которого эта часть не
//! умеет (`status --explain`, `--help`, незнакомый флаг), уходит движку.

use std::fs;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Result, bail};
use burnex_document::config::merge::Source;
use burnex_document::config::resolve::{ResolveOptions, resolve_config};
use burnex_journal::{Run, RunPaths, find_project_root, find_step_dir, report, resolve_run};

/// Разобранный вызов команды чтения.
pub enum Call {
    Status { run: Option<String> },
    Usage { run: Option<String> },
    Logs { run: Option<String>, step: Option<String>, follow: bool },
}

/// Вызов, если Rust умеет исполнить его целиком; иначе `None`, и команду ведёт движок.
pub fn parse(command: &str, args: &[String]) -> Option<Call> {
    let mut positional = Vec::new();
    let mut run_flag = None;
    let mut follow = false;
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        match (command, arg.as_str()) {
            ("status", "--run") => run_flag = Some(rest.next()?.clone()),
            ("status", flag) if flag.starts_with("--run=") => run_flag = Some(flag["--run=".len()..].to_string()),
            ("logs", "--follow") => follow = true,
            (_, flag) if flag.starts_with('-') => return None,
            _ => positional.push(arg.clone()),
        }
    }
    let mut positional = positional.into_iter();
    let call = match command {
        "status" => Call::Status { run: run_flag },
        "usage" => Call::Usage { run: positional.next() },
        "logs" => Call::Logs { run: positional.next(), step: positional.next(), follow },
        _ => return None,
    };
    positional.next().is_none().then_some(call)
}

/// Корень прогонов: `runs.root` действующей конфигурации. Пока ключ не задан,
/// прогоны лежат в доме Burnex — он может быть не в доме пользователя.
fn runs_root(home: &Path, cwd: &Path) -> Result<PathBuf> {
    let options = ResolveOptions {
        cwd: cwd.to_path_buf(),
        home: std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default(),
        global_path: Some(home.join("config.yml")),
        ..ResolveOptions::default()
    };
    let config = resolve_config(&options)?;
    if config.merged.provenance.get("runs.root") == Some(&Source::Builtin) {
        return Ok(home.join("runs"));
    }
    Ok(config.runs_root()?)
}

pub fn run(home: &Path, call: Call) -> Result<i32> {
    let cwd = std::env::current_dir()?;
    let runs_root = runs_root(home, &cwd)?;
    let project = find_project_root(&cwd);
    let locate = |run: &Option<String>| resolve_run(&runs_root, &project, run.as_deref());
    let mut out = std::io::stdout().lock();
    match call {
        Call::Status { run } => {
            let (lines, code) = report::status_lines(&Run::read(locate(&run)?)?)?;
            for line in lines {
                writeln!(out, "{line}")?;
            }
            Ok(code)
        }
        Call::Usage { run } => {
            for line in report::usage_lines(&Run::read(locate(&run)?)?)? {
                writeln!(out, "{line}")?;
            }
            Ok(0)
        }
        Call::Logs { run, step, follow } => {
            let paths = locate(&run)?;
            let files = match &step {
                None => vec![paths.events()],
                Some(target) => step_logs(&paths, target)?,
            };
            if follow {
                return follow_file(&files[0], &mut out);
            }
            for file in &files {
                let Ok(content) = fs::read(file) else { continue };
                if content.is_empty() {
                    continue;
                }
                if files.len() > 1 {
                    writeln!(out, "--- {} ---", file.display())?;
                }
                let text = String::from_utf8_lossy(&content);
                writeln!(out, "{}", text.strip_suffix('\n').unwrap_or(&text))?;
            }
            Ok(0)
        }
    }
}

fn step_logs(paths: &RunPaths, target: &str) -> Result<Vec<PathBuf>> {
    let Some((job, step)) = target.split_once('/') else {
        bail!("Шаг адресуется как <работа>/<шаг>, получено {target}\n  Например: implement/write-code");
    };
    let Some(dir) = find_step_dir(paths, job, step) else {
        bail!("Шаг {target} в прогоне не найден ({})", paths.dir.display());
    };
    Ok(vec![dir.join("stdout.log"), dir.join("stderr.log")])
}

/// Показывать файл по мере записи, пока команду не прервут.
fn follow_file(file: &Path, out: &mut impl Write) -> Result<i32> {
    let mut offset = 0u64;
    let mut carry = Vec::new();
    loop {
        if let Ok(mut handle) = fs::File::open(file) {
            let size = handle.metadata()?.len();
            if size > offset {
                handle.seek(SeekFrom::Start(offset))?;
                handle.take(size - offset).read_to_end(&mut carry)?;
                offset = size;
                // Наружу идут только законченные строки.
                if let Some(end) = carry.iter().rposition(|byte| *byte == b'\n') {
                    out.write_all(&carry[..=end])?;
                    out.flush()?;
                    carry.drain(..=end);
                }
            } else if size < offset {
                // Файл усечён или пересоздан: читать с начала.
                offset = 0;
                carry.clear();
            }
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(words: &[&str]) -> Vec<String> {
        words.iter().map(|word| word.to_string()).collect()
    }

    #[test]
    fn rust_takes_only_calls_it_can_finish() {
        assert!(matches!(parse("status", &args(&[])), Some(Call::Status { run: None })));
        assert!(matches!(parse("status", &args(&["--run", "ab12cd"])), Some(Call::Status { run: Some(run) }) if run == "ab12cd"));
        assert!(matches!(parse("status", &args(&["--run=latest"])), Some(Call::Status { run: Some(run) }) if run == "latest"));
        assert!(matches!(parse("usage", &args(&["ab12cd"])), Some(Call::Usage { run: Some(_) })));
        assert!(matches!(parse("logs", &args(&["latest", "build/compile", "--follow"])), Some(Call::Logs { step: Some(_), follow: true, .. })));
        // Объяснение возобновления, справка и незнакомые флаги остаются движку.
        assert!(parse("status", &args(&["--explain"])).is_none());
        assert!(parse("usage", &args(&["--help"])).is_none());
        assert!(parse("status", &args(&["--run"])).is_none());
        assert!(parse("usage", &args(&["a", "b"])).is_none());
        assert!(parse("run", &args(&["pipeline.yml"])).is_none());
    }
}
