//! Команда `context`: состав и размер контекста шага, собранного без запуска пайплайна.

use std::fs;
use std::path::Path;

use anyhow::{Context, Result};
use burnex_base::Fault;
use burnex_base::units::{format_columns, format_tokens};
use burnex_document::model::{ContextEntry, Job, Pipeline, StepBody};
use burnex_document::paths::resolve;
use burnex_engine::context::{Assembled, Sources, assemble, has_range, item_ref_paths};
use serde_json::{Map, Value};

use crate::checks::{Place, default_target, expand, runs_root};

/// Чей контекст показать.
pub struct Wanted {
    pub target: Option<String>,
    pub job: Option<String>,
    pub step: Option<String>,
    pub inputs: Map<String, Value>,
}

fn level_label(origin: &str) -> String {
    match origin {
        "upstream" => "выходы предшественников".to_string(),
        "pipeline" => "пайплайн".to_string(),
        "job" => "работа".to_string(),
        "step" => "шаг".to_string(),
        profile => format!("профиль {}", profile.strip_prefix("profile:").unwrap_or(profile)),
    }
}

/// Выходы других работ из последнего прогона: работа, путь артефакта и его текст. Сам пайплайн не исполняется.
fn upstream_outputs(runs_root: &Path, cwd: &Path, pipeline: &Pipeline, target: &Job) -> Result<Vec<(String, String, String)>> {
    let Ok(paths) = burnex_journal::resolve_run(runs_root, &burnex_journal::find_project_root(cwd), Some("latest")) else { return Ok(Vec::new()) };
    let mut outputs = Vec::new();
    for job in pipeline.jobs.iter().filter(|job| job.id != target.id) {
        let path = paths.dir.join("artifacts").join(format!("{}.json", job.id));
        if !path.exists() {
            continue;
        }
        let value: Value = serde_json::from_str(&fs::read_to_string(&path)?).with_context(|| format!("не разобран {}", path.display()))?;
        outputs.push((job.id.clone(), path.to_string_lossy().into_owned(), serde_json::to_string_pretty(&value)?));
    }
    Ok(outputs)
}

pub fn run(place: &Place, burnex_home: &Path, wanted: Wanted) -> Result<i32> {
    let (Some(job_id), Some(step_id)) = (&wanted.job, &wanted.step) else {
        return Err(Fault::new("Команда context требует --job и --step").hint("burnex context --job <job> --step <step>").into());
    };
    let cwd = place.cwd;
    let path = resolve(&cwd.to_string_lossy(), &wanted.target.unwrap_or_else(|| default_target(cwd)));
    let expanded = expand(place, &path, &wanted.inputs, None)?;
    let pipeline = &expanded.pipeline;
    let missing = |message: String| Fault::new(message).file(Some(&path));
    let job = pipeline.jobs.iter().find(|job| &job.id == job_id).ok_or_else(|| missing(format!("Работа {job_id} не найдена")))?;
    let step = job.steps.iter().find(|step| &step.common.id == step_id).ok_or_else(|| missing(format!("Шаг {step_id} не найден в работе {job_id}")))?;
    let StepBody::Agent { profile, profile_context, .. } = &step.body else {
        return Err(Fault::new(format!("Шаг {step_id} командный, контекст не собирается")).hint("context доступен только для агентских шагов").into());
    };
    let common = &step.common;
    let profile = profile.as_ref().zip(profile_context.as_ref());
    let inherited: [(&str, &[ContextEntry]); 2] = if common.context_inherit { [("pipeline", &pipeline.context), ("job", &job.context)] } else { [("pipeline", &[]), ("job", &[])] };
    let mut levels: Vec<(String, &[ContextEntry])> = profile.iter().map(|(name, entries)| (format!("profile:{name}"), &entries[..])).collect();
    levels.extend(inherited.into_iter().chain([("step", &common.context[..])]).map(|(level, entries)| (level.to_string(), entries)));
    if let Some(pattern) = levels.iter().flat_map(|(_, entries)| *entries).find_map(|entry| match entry {
        ContextEntry::Path { path, .. } if has_range(path) => Some(path),
        _ => None,
    }) {
        return Err(Fault::new(format!("Диапазон в шаблоне контекста не раскрывается: {pattern}")).hint("Перечислите значения: {1,2,3} вместо {1..3}").into());
    }

    let outputs = upstream_outputs(&runs_root(place.resolved, burnex_home)?, cwd, pipeline, job)?;
    let known = !outputs.is_empty();
    let upstream = outputs
        .into_iter()
        .filter(|(owner, ..)| match job.context_upstream.as_ref() {
            Value::Array(names) => names.iter().any(|name| name.as_str() == Some(owner)),
            mode => mode == "all",
        })
        .map(|(_, path, text)| (path, text))
        .collect();
    let config = &place.resolved.config;
    let limits = &config.context;
    let knowledge = burnex_knowledge::create_knowledge_source(&pipeline.knowledge, &cwd.to_string_lossy(), config.project.spec.dir.as_deref(), None)?;
    let sources = Sources {
        workspace: cwd,
        levels,
        upstream,
        exclude: &common.context_exclude,
        deny: &limits.deny,
        inline_threshold: limits.inline_threshold.0,
        max_tokens: common.context_max_tokens.unwrap_or(limits.max_tokens).0,
        // Выдержки о прошлой итерации в предпросмотре нет — её собирает прогон.
        note_max_tokens: None,
        knowledge: knowledge.as_deref(),
    };
    let Assembled { entries, total_tokens, .. } = assemble(&sources, &mut |_| Ok(()))?;

    let tokens = |wanted: &dyn Fn(&str) -> bool| format!("{} ток.", format_tokens(entries.iter().filter(|entry| entry["origin"].as_str().is_some_and(wanted)).filter_map(|entry| entry["tokens"].as_f64()).sum()));
    let level = |name: &'static str| tokens(&move |origin| origin == name);
    let mut rows: Vec<Vec<String>> = profile.iter().map(|(name, _)| vec![format!("профиль {name}"), tokens(&|origin| origin.starts_with("profile:"))]).collect();
    rows.extend([
        vec![level_label("upstream"), if known { level("upstream") } else { "неизвестно".to_string() }],
        vec![level_label("pipeline"), level("pipeline")],
        vec![format!("работа {job_id}"), level("job")],
        vec![format!("шаг {step_id}"), level("step")],
        vec!["итого".to_string(), format!("{} ток.", format_tokens(total_tokens))],
    ]);
    format_columns(&rows).iter().for_each(|line| println!("{line}"));

    // В общем отчёте материалы пункта неотличимы от файлов, объявленных путём.
    let mut items = Vec::new();
    for entry in inherited.iter().flat_map(|(_, entries)| *entries).chain(&common.context) {
        if let ContextEntry::ItemRefs { path, .. } = entry {
            items.extend(item_ref_paths(path, cwd)?);
        }
    }
    if !items.is_empty() {
        println!("\nматериалы пункта (item_refs):");
        items.iter().for_each(|path| println!("  {}", path.strip_prefix(cwd).unwrap_or(path).display()));
    }

    // Запись, объявленная на нескольких уровнях, отнесена к одному: без перечня остальные уровни выглядели бы пустыми.
    let merged: Vec<Vec<String>> = entries
        .iter()
        .filter_map(|entry| {
            let levels: Vec<String> = entry["declared_in"].as_array()?.iter().filter_map(Value::as_str).map(level_label).collect();
            Some(vec![format!("  {}", entry["path"].as_str().or_else(|| entry["id"].as_str()).unwrap_or_default()), levels.join(", ")])
        })
        .collect();
    if !merged.is_empty() {
        println!("\nсклеенные записи (объявлены на нескольких уровнях):");
        format_columns(&merged).iter().for_each(|line| println!("{line}"));
    }
    Ok(0)
}
