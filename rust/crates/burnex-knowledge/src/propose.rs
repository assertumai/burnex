//! `burnex propose <цель> --from <файл>` — единственный писатель очереди
//! предложений (`src/parts/pipeline/commands/propose.ts`). Пайплайн зовёт её
//! командным шагом, агент — из своего `Bash`, если шаг это право ему дал.

use std::path::{Path, PathBuf};

use anyhow::Result;
use burnex_base::Fault;
use burnex_base::cli::parse;
use burnex_document::config::resolve::has_foreign_plugins;
use burnex_journal::{RunPaths, find_project_root, read_manifest};

use crate::cli::{Io, Place};
use crate::proposals::{ProposalOrigin, ProposeInput, propose_entry, write_proposal_target_direct};
use crate::text::{js_trim, read_text};

/// Содержимое предложения: файл, названный `--from`, либо стандартный ввод.
fn resolve_content(place: &Place, from: Option<&str>) -> Result<String, Fault> {
    if let Some(from) = from {
        let path = burnex_document::paths::resolve(&place.cwd.to_string_lossy(), from);
        return read_text(Path::new(&path)).map_err(|error| Fault::new(format!("Файл содержимого не читается: {path}: {}", burnex_base::io_message(&error, "open", &path))).file(Some(&path)));
    }
    match (place.stdin)().filter(|text| !text.is_empty()) {
        Some(text) => Ok(text),
        None => Err(Fault::new("Содержимого нет: назовите файл --from <файл> либо подайте его на стандартный ввод").hint("burnex propose <цель> --from <файл> — или конвейером на стандартный ввод")),
    }
}

/// Проект, чья очередь принимает предложение: внутри шага — по каталогу прогона
/// и манифесту, который несёт настоящий корень проекта независимо от режима
/// рабочей директории шага; вне прогона — каталог запуска.
fn resolve_project_root(place: &Place) -> Result<PathBuf, Fault> {
    let Some(run_dir) = place.engine_env("RUN_DIR").filter(|dir| !js_trim(dir).is_empty()) else {
        return Ok(find_project_root(place.cwd));
    };
    let paths = RunPaths { dir: PathBuf::from(burnex_document::paths::normalize(run_dir).trim_end_matches('/')) };
    Ok(PathBuf::from(read_manifest(&paths)?.project_root))
}

/// `Ok(None)` — в проекте чужой плагин на JS: вызов целиком ведёт Node.
pub(crate) fn run(rest: &[String], place: &Place, io: &mut Io) -> Result<Option<i32>> {
    if place.startup()?.is_none() {
        return Ok(None);
    }
    let args = parse("propose", rest)?;
    let outcome = (|| -> Result<Option<String>> {
        let Some(target) = args.positional.first() else {
            return Err(Fault::new("Не названа цель: burnex propose <цель> --from <файл>").into());
        };
        let content = resolve_content(place, args.text("from"))?;
        let origin = ProposalOrigin { run: place.engine_env("RUN_ID").map(str::to_string), job: place.engine_env("JOB").map(str::to_string), step: place.engine_env("STEP").map(str::to_string) };
        let project_root = resolve_project_root(place)?;
        let resolved = place.config(&project_root)?;
        if has_foreign_plugins(&resolved, &project_root) {
            return Ok(None);
        }
        if resolved.config.project.proposals == "direct" {
            let path = write_proposal_target_direct(&project_root, target, &content)?;
            return Ok(Some(format!("записан {}", path.display())));
        }
        let record = propose_entry(&project_root, &ProposeInput { target: target.clone(), content, reason: args.text("reason").map(str::to_string), origin, now_ms: None })?;
        Ok(Some(format!("предложение поставлено в очередь: {} ({})", record["id"].as_str().unwrap_or_default(), record["target"].as_str().unwrap_or_default())))
    })();
    match outcome {
        Ok(Some(line)) => {
            io.out(&line);
            Ok(Some(0))
        }
        Ok(None) => Ok(None),
        // Отказ команды печатается в стандартный вывод, как диагностика lint.
        Err(error) => match error.downcast_ref::<Fault>() {
            Some(fault) => {
                fault.lines().iter().for_each(|line| io.out(line));
                Ok(Some(crate::cli::CONFIG_ERROR))
            }
            None => Err(error),
        },
    }
}
