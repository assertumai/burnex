//! Команда `init`: шаблон пайплайна с примером работы либо практика памяти
//! (`--knowledge fs`). Правила те же, что в `src/parts/pipeline/commands/init.ts`.

use std::fs;
use std::path::Path;

use anyhow::Result;
use burnex_base::Fault;
use burnex_base::units::js_trim;
use burnex_document::config::resolve::cabinet_dir;

use crate::cli::{Flag, parse, report};

const PIPELINE: &str = include_str!("templates/pipeline.yml");
const EXAMPLE_JOB: &str = include_str!("templates/example-job.yml");
const KNOWLEDGE_CONFIG: &str = include_str!("templates/knowledge-config.yml");
const KNOWLEDGE_RULES: &str = include_str!("templates/knowledge-rules.md");
const KNOWLEDGE_SAMPLE: &str = include_str!("templates/knowledge-sample.md");
const PROPOSALS_LINE: &str = ".burnex/proposals/";
const FORCE: &str = "Передайте --force, чтобы перезаписать";

fn shown(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// Очередь предложений не должна грязнить дерево: её каталог вносится в `.gitignore`.
fn ignore_proposals(cwd: &Path) -> Result<()> {
    let path = cwd.join(".gitignore");
    let existing = fs::read(&path).ok().map(|bytes| String::from_utf8_lossy(&bytes).into_owned());
    if existing.as_ref().is_some_and(|text| text.split('\n').any(|line| js_trim(line) == PROPOSALS_LINE)) {
        return Ok(());
    }
    let mut text = existing.clone().unwrap_or_default();
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    fs::write(&path, format!("{text}{PROPOSALS_LINE}\n"))?;
    println!("{} {}", if existing.is_none() { "создан" } else { "дополнен" }, path.display());
    Ok(())
}

fn init_knowledge(cwd: &Path, force: bool) -> Result<i32> {
    let config = cabinet_dir(cwd).join("config.yml");
    let (dir, rules) = (cwd.join("knowledge"), cwd.join(".burnex/prompts/knowledge-rules.md"));
    let occupied: Vec<String> = [&dir, &rules].into_iter().filter(|path| path.exists()).map(|path| shown(path)).collect();
    if !occupied.is_empty() && !force {
        return Ok(report(&Fault::new(format!("Практика памяти уже развёрнута: {}", occupied.join(", "))).file(Some(&occupied[0])).hint(FORCE)));
    }
    if config.exists() {
        let text = String::from_utf8_lossy(&fs::read(&config)?).into_owned();
        // `/^\s*knowledge:/m`: ключ в начале строки после любых пробелов, в том числе пустых строк.
        let terminator = |unit: char| matches!(unit, '\n' | '\r' | '\u{2028}' | '\u{2029}');
        let declared = std::iter::once(0).chain(text.char_indices().filter(|(_, unit)| terminator(*unit)).map(|(index, unit)| index + unit.len_utf8())).any(|start| text[start..].trim_start_matches(|unit: char| unit.is_whitespace() || unit == '\u{feff}').starts_with("knowledge:"));
        if declared && !force {
            return Ok(report(&Fault::new(format!("Секция project.knowledge уже объявлена: {}", config.display())).file(Some(&shown(&config))).hint("Передайте --force, чтобы перезаписать каталог знания; конфигурацию правьте руками")));
        }
        println!("конфигурация {} уже есть — допишите в неё:", config.display());
        for line in KNOWLEDGE_CONFIG.split('\n').skip(2) {
            println!("  {line}");
        }
    } else {
        fs::create_dir_all(config.parent().unwrap_or(cwd))?;
        fs::write(&config, KNOWLEDGE_CONFIG)?;
        println!("создан {}", config.display());
    }
    fs::create_dir_all(&dir)?;
    fs::create_dir_all(rules.parent().unwrap_or(cwd))?;
    fs::write(&rules, KNOWLEDGE_RULES)?;
    let sample = dir.join("knowledge-index-is-derived.md");
    fs::write(&sample, KNOWLEDGE_SAMPLE)?;
    println!("создан {}", rules.display());
    println!("создан {}", sample.display());
    Ok(0)
}

/// Исполнить `init`. `None` — аргументы с ошибкой: её печатает движок.
pub fn run(args: &[String], cwd: &Path) -> Result<Option<i32>> {
    let Some(parsed) = parse(args, &[("force", Flag::Boolean), ("knowledge", Flag::Text)], 0) else { return Ok(None) };
    let force = parsed.switches.iter().any(|name| name == "force");
    if let Some(knowledge) = parsed.texts.get("knowledge") {
        if knowledge != "fs" {
            return Ok(Some(report(&Fault::new(format!("Неизвестный источник знания: {knowledge}")).hint("Разворачивается только встроенный источник: --knowledge fs. Свой объявляется вручную — provider: cmd"))));
        }
        return init_knowledge(cwd, force).map(Some);
    }
    let pipeline = cwd.join("burnex.yml");
    if pipeline.exists() && !force {
        return Ok(Some(report(&Fault::new(format!("{} уже существует", pipeline.display())).file(Some(&shown(&pipeline))).hint(FORCE))));
    }
    let example = cabinet_dir(cwd).join("jobs/example.yml");
    fs::create_dir_all(example.parent().unwrap_or(cwd))?;
    fs::write(&pipeline, PIPELINE)?;
    fs::write(&example, EXAMPLE_JOB)?;
    println!("создан {}", pipeline.display());
    println!("создан {}", example.display());
    ignore_proposals(cwd)?;
    Ok(Some(0))
}
