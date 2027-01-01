//! Команды чтения прогонов: `status`, `logs`, `usage`. Движку на Node остаются проект с чужими
//! плагинами на JS и `status --explain` прогона, который Node и начал.

use std::fs;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::Result;
use burnex_base::Fault;
use burnex_base::cli::parse;
use burnex_document::config::merge::Source;
use burnex_document::config::resolve::{ResolveOptions, Resolved, has_foreign_plugins, resolve_config};
use burnex_journal::{Run, RunPaths, find_project_root, find_step_dir, read_status, report, resolve_run};

/// Корень прогонов: `runs.root` действующей конфигурации. Пока ключ не задан,
/// прогоны лежат в доме Burnex — он может быть не в доме пользователя.
fn runs_root(home: &Path, config: &Resolved) -> Result<PathBuf> {
    if config.merged.provenance.get("runs.root") == Some(&Source::Builtin) {
        return Ok(home.join("runs"));
    }
    Ok(config.runs_root()?)
}

/// Исполнить команду. `None` — вызов ведёт движок.
pub fn run(home: &Path, node_bin: Option<&Path>, command: &str, args: &[String]) -> Result<Option<i32>> {
    let cwd = std::env::current_dir()?;
    let config = resolve_config(&ResolveOptions {
        cwd: cwd.clone(),
        home: std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default(),
        global_path: Some(home.join("config.yml")),
        ..ResolveOptions::default()
    })?;
    if has_foreign_plugins(&config, &cwd) {
        return Ok(None);
    }
    let args = parse(command, args)?;
    let wanted = if command == "status" { args.text("run") } else { args.positional(0) };
    let paths = resolve_run(&runs_root(home, &config)?, &find_project_root(&cwd), wanted)?;
    let mut out = std::io::stdout().lock();
    if command == "logs" {
        return logs(&paths, args.positional(1), args.on("follow"), &mut out).map(Some);
    }
    read_status(&paths)?;
    let run = Run::read(paths)?;
    if command == "usage" {
        for line in report::usage_lines(&run)? {
            writeln!(out, "{line}")?;
        }
        return Ok(Some(0));
    }
    // Отказ объяснения звучит после состояния; прогон, начатый Node, объясняет он же — целиком.
    let explained = args.on("explain").then(|| crate::checks::explain(&config, &cwd, node_bin, &run.paths));
    if matches!(explained, Some(Ok(None))) {
        return Ok(None);
    }
    let (lines, code) = report::status_lines(&run)?;
    for line in lines {
        writeln!(out, "{line}")?;
    }
    if let Some(explained) = explained {
        writeln!(out, "\nпри возобновлении:")?;
        for line in explained?.unwrap_or_default() {
            writeln!(out, "  {line}")?;
        }
    }
    Ok(Some(code))
}

fn logs(paths: &RunPaths, step: Option<&str>, follow: bool, out: &mut impl Write) -> Result<i32> {
    let files = match step {
        None => vec![paths.events()],
        Some(target) => step_logs(paths, target)?,
    };
    if follow {
        return follow_file(&files[0], out);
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

fn step_logs(paths: &RunPaths, target: &str) -> std::result::Result<Vec<PathBuf>, Fault> {
    let Some((job, step)) = target.split_once('/') else {
        return Err(Fault::new(format!("Шаг адресуется как <работа>/<шаг>, получено {target}")).hint("Например: implement/write-code"));
    };
    let Some(dir) = find_step_dir(paths, job, step) else {
        return Err(Fault::new(format!("Шаг {target} в прогоне не найден")).file(Some(&paths.dir.to_string_lossy())));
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
