//! `burnex merge-lanes [<run-id>] --lanes a,b --check "<команда>" [--file
//! backlog.md] [--onto <ветка>] [--keep-claim]` — разбор ключей и печать
//! (`commands/merge-lanes.ts`); обход дорожек — в `merge.rs`.

use std::path::{Path, PathBuf};

use anyhow::{Error, Result};
use burnex_base::Fault;
use burnex_document::config::merge::Source;
use burnex_document::config::resolve::{ResolveOptions, resolve_config};
use burnex_journal::{RunManifest, RunPaths, find_project_root, project_key, read_document, resolve_run};

use crate::apply::read_manifest;
use crate::backlog::{FinishOwner, parse_run_owner, run_owner};
use crate::merge::{LaneMergeResult, Lanes, MergeLanesOptions, merge_lanes};
use crate::publication::WaitOptions;
use crate::util::{as_fault, fault, resolve, trim};

/// Разобранные доводы команды.
#[derive(Default)]
struct Call {
    run: Option<String>,
    lanes: Option<String>,
    check: Option<String>,
    file: Option<String>,
    onto: Option<String>,
    keep_claim: bool,
}

/// Доводы по правилам общего разборщика команд. `Ok(None)` — вызов, на который
/// Node отвечает справкой команды (незнакомый флаг, лишний позиционный довод).
fn parse(args: &[String]) -> Result<Option<Call>> {
    let mut call = Call::default();
    let mut positional: Vec<&String> = Vec::new();
    let mut index = 0;
    while index < args.len() {
        let token = &args[index];
        index += 1;
        if !token.starts_with('-') {
            positional.push(token);
            continue;
        }
        let (name, inline) = match token.split_once('=') {
            Some((name, value)) => (name, Some(value.to_string())),
            None => (token.as_str(), None),
        };
        let name = name.strip_prefix("--").or_else(|| name.strip_prefix('-')).unwrap_or(name);
        if name == "keep-claim" {
            match inline.as_deref() {
                None | Some("true") => call.keep_claim = true,
                Some("false") => call.keep_claim = false,
                Some(value) => return Err(fault(format!("Флаг --keep-claim логический и не принимает значение {value}")).into()),
            }
            continue;
        }
        let slot = match name {
            "lanes" => &mut call.lanes,
            "check" => &mut call.check,
            "file" => &mut call.file,
            "onto" => &mut call.onto,
            _ => return Ok(None),
        };
        let value = match inline {
            Some(value) => value,
            None => match args.get(index).filter(|next| !next.starts_with('-')) {
                Some(next) => {
                    index += 1;
                    next.clone()
                }
                None => return Err(fault(format!("Флаг --{name} требует значения")).into()),
            },
        };
        *slot = Some(value);
    }
    if positional.len() > 1 {
        return Ok(None);
    }
    call.run = positional.first().map(|run| run.to_string());
    Ok(Some(call))
}

/// `all` — отдельный вид, а не строка в перечне: ядро обязано отличить «свести
/// всё известное прогону» от «свести дорожку с именем all».
fn parse_lane_list(raw: &str) -> Result<Lanes> {
    if raw == "all" {
        return Ok(Lanes::All);
    }
    let lanes: Vec<String> = raw.split(',').map(|entry| trim(entry).to_string()).collect();
    if lanes.iter().any(String::is_empty) {
        return Err(fault("ключ --lanes требует непустого перечня имён через запятую").into());
    }
    if lanes.iter().enumerate().any(|(index, lane)| lanes[..index].contains(lane)) {
        return Err(fault("имена дорожек должны быть попарно различны").into());
    }
    if lanes.iter().any(|lane| lane == "all") {
        return Err(fault("значение all — не имя дорожки в перечне: используйте --lanes all одним ключом, без перечня").into());
    }
    Ok(Lanes::Listed(lanes))
}

fn describe(result: &LaneMergeResult) -> String {
    let reason = result.reason.as_deref().unwrap_or_default();
    match result.kind {
        "merged" => format!("сведена, пункт «{}» помечен done (репозитории: {})", result.slug.as_deref().unwrap_or_default(), result.repos.as_deref().unwrap_or_default().join(", ")),
        "already_merged" => format!("уже сведена ранее — {reason}"),
        "empty" => "пропущена — слот не заполнен, все работы дорожки skipped".to_string(),
        "no_item" => "пропущена — пункт очереди ей не доставался, отмечать в очереди нечего".to_string(),
        "check_failed" => format!("не сведена, откачена — {reason}"),
        "not_reached" => format!("не сведена, не пробована — {reason}"),
        _ => format!("не сведена — {reason}"),
    }
}

/// Прогон `ancestor` — сам `run_id` либо его предок по цепочке `resumed_from`.
/// Нечитаемый манифест обрывает цепочку: недоказанное родство не признаётся.
fn is_run_or_ancestor(runs_root: &Path, key: &str, ancestor: &str, run_id: &str) -> bool {
    let mut seen: Vec<String> = Vec::new();
    let mut current = Some(run_id.to_string());
    while let Some(id) = current.filter(|id| !seen.contains(id)) {
        if id == ancestor {
            return true;
        }
        let paths = RunPaths::new(runs_root, key, &id);
        let Ok(manifest) = read_document::<RunManifest>(&paths, &paths.manifest()) else { return false };
        seen.push(id);
        current = manifest.resumed_from;
    }
    false
}

/// Отказ с подсказкой из ошибки вида «сообщение\n  подсказка».
fn refusal(error: Error) -> Error {
    if as_fault(&error).is_some() {
        return error;
    }
    let shown = error.to_string();
    match shown.split_once("\n  ") {
        Some((message, hint)) => fault(message).hint(hint).into(),
        None => fault(shown).into(),
    }
}

/// Печать отказа, как у `reportError`: сообщение, место, подсказка.
fn report(error: &Error) -> i32 {
    match as_fault(error) {
        Some(Fault { message, at, hint, file }) => {
            eprintln!("ошибка: {message}");
            match (file, at) {
                (Some(file), Some(at)) => eprintln!("  где: {file}: {at}"),
                (Some(place), None) | (None, Some(place)) => eprintln!("  где: {place}"),
                (None, None) => {}
            }
            if let Some(hint) = hint {
                eprintln!("  {hint}");
            }
        }
        None => eprintln!("внутренняя ошибка: {error:#}"),
    }
    2
}

fn execute(call: Call, cwd: &Path, burnex_home: &Path) -> Result<Option<i32>> {
    let Some(lanes) = &call.lanes else { return Err(fault("ключ --lanes обязателен").into()) };
    let lanes = parse_lane_list(lanes)?;
    let Some(check) = call.check.as_deref().filter(|check| !trim(check).is_empty()) else {
        return Err(fault("ключ --check обязателен: свести непроверенное молча команда не может").into());
    };
    // «Последний прогон» здесь не подставляется: команда коммитит и стирает
    // дерево, и ошибиться прогоном по умолчанию она не должна иметь возможности.
    let from_env = |name: &str| std::env::var(name).ok().filter(|value| !value.is_empty());
    let Some(run_id) = call.run.clone().or_else(|| from_env("BURNEX_RUN_ID")).or_else(|| from_env("STEPCAST_RUN_ID")) else {
        return Err(fault("не назван прогон: укажите его позиционным аргументом либо переменной BURNEX_RUN_ID").into());
    };

    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
    let config = resolve_config(&ResolveOptions { cwd: cwd.to_path_buf(), home, global_path: Some(burnex_home.join("config.yml")), ..ResolveOptions::default() })?;
    // Составной прогон этот перенос не ведёт: его исполняет движок на Node.
    if config.config.project.nested_repos.as_ref().is_some_and(|nested| !nested.is_empty()) {
        return Ok(None);
    }
    // Пока ключ `runs.root` не задан, прогоны лежат в доме Burnex.
    let runs_root = if config.merged.provenance.get("runs.root") == Some(&Source::Builtin) { burnex_home.join("runs") } else { config.runs_root()? };
    let project_root = find_project_root(cwd);
    let paths = resolve_run(&runs_root, &project_root, Some(&run_id)).map_err(refusal)?;
    // Команда нередко исполняется из worktree работы. Публикуется всегда
    // checkout, из которого стартовал прогон, записанный в манифесте.
    let manifest = read_manifest(&paths)?;
    if manifest.anchor_kind == Some(burnex_journal::RunManifestAnchorKind::Composite) {
        return Ok(None);
    }
    let source_root = PathBuf::from(&manifest.project_root);
    let file = resolve(&source_root, call.file.as_deref().unwrap_or("backlog.md"));

    let own_id = paths.dir.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
    let own = run_owner(&own_id);
    let key = project_key(&project_root);
    let write = |line: &str| println!("{line}");
    let finish_owner = FinishOwner {
        is_own: Box::new(|claimed_by| claimed_by == own || parse_run_owner(claimed_by).is_some_and(|id| is_run_or_ancestor(&runs_root, &key, id, &own_id))),
        on_foreign: Some(Box::new(|claimed_by, slug| write(&format!("пункт «{slug}» не помечен: им владеет {claimed_by}, а не {own}")))),
    };

    let results = merge_lanes(&MergeLanesOptions {
        paths: &paths,
        cwd: &source_root,
        lanes,
        check,
        file: &file,
        nested_repos: &[],
        finish_owner: Some(finish_owner),
        onto: call.onto.as_deref(),
        keep_claim: call.keep_claim,
        write: &write,
        lock_interval_ms: None,
        wait: WaitOptions::default(),
    })?;

    let merged = results.iter().filter(|result| result.kind == "merged").count();
    let already = results.iter().filter(|result| result.kind == "already_merged").count();
    for result in &results {
        write(&format!("дорожка {}: {}", result.lane, describe(result)));
    }
    // Уже сведённая дорожка не лежит ни среди сведённых этим обходом, ни среди
    // несведённых: клаузула появляется, только когда такие есть.
    let already_clause = if already == 0 { String::new() } else { format!(", уже было сведено {already}") };
    write(&format!("итог: сведено {merged}{already_clause}, не сведено {}", results.len() - merged - already));
    // Была остановка либо был откат: сведение — единственное место, где виден
    // отказ дорожки с зелёными работами, поэтому код требует внимания.
    let stopped_or_rolled_back = results.iter().any(|result| matches!(result.kind, "conflict" | "publication_conflict" | "check_failed"));
    Ok(Some(i32::from(stopped_or_rolled_back)))
}

/// Исполнить `merge-lanes`: `args` — доводы после имени команды. `None` —
/// вызов целиком ведёт Node (справка по незнакомому флагу, составной прогон).
pub fn run(args: &[String], cwd: &Path, burnex_home: &Path) -> Result<Option<i32>> {
    let outcome = parse(args).and_then(|call| match call {
        Some(call) => execute(call, cwd, burnex_home),
        None => Ok(None),
    });
    Ok(outcome.unwrap_or_else(|error| Some(report(&error))))
}
