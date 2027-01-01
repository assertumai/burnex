//! `burnex decide <run> <исход>` — записать решение по ожиданию прогона в
//! `decisions/<wait_id>.json`; ждущий процесс опрашивает этот каталог.
//! Перенос `commands/decide.ts`. Отказ печатается в stdout, как у движка.

use std::collections::HashSet;
use std::fs;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};

use burnex_base::units::js_number;
use burnex_document::expand::{ExpandOptions, expand_pipeline};
use burnex_journal::alive::is_run_alive;
use burnex_journal::decision::{Proposed, select_awaiting, validate};
use burnex_journal::{Run, atomic_write, read_manifest, read_status, short_run_id};
use serde_json::{Map, Value, json};

use burnex_base::Fault;
use burnex_base::cli::{Args, CONFIG_ERROR};
use crate::{Call, Halt, Outcome, Output, Place};

/// Корень поставки движка: от него раскрытие читает схемы и встроенные шаги.
pub(crate) fn engine_root(call: &Call) -> Option<PathBuf> {
    let bin = PathBuf::from(call.env.get("BURNEX_NODE_BIN")?);
    bin.canonicalize().ok()?.ancestors().find(|dir| dir.join("package.json").is_file()).map(Path::to_path_buf)
}

/// Значение входа строкой — как `String(value)`.
fn input_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Number(number) => js_number(number.as_f64().unwrap_or_default()),
        other => other.to_string(),
    }
}

fn decide(args: &Args, call: &Call, place: &Place, output: &mut Output) -> Outcome<i32> {
    let engine = engine_root(call).ok_or_else(|| anyhow::anyhow!("поставка Burnex не найдена: переменная BURNEX_NODE_BIN пуста"))?;
    let paths = place.run(args.positional(0))?;
    let status = read_status(&paths)?;
    let Some(outcome) = args.positional(1) else { return Err(Fault::new("Не назван исход: burnex decide <run> <исход>").into()) };

    let waiting: Vec<Value> = status.awaiting.iter().flatten().map(serde_json::to_value).collect::<Result<_, _>>().map_err(anyhow::Error::from)?;
    let refuse = |refusal: burnex_journal::decision::Refusal| Halt::Refuse(Fault { hint: refusal.hint, ..Fault::new(refusal.message) });
    let awaiting = select_awaiting(&waiting, args.text("step")).map_err(refuse)?;

    let manifest = read_manifest(&paths)?;
    let inputs: Map<String, Value> = manifest.inputs.iter().map(|(name, value)| (name.clone(), Value::String(input_text(value)))).collect();
    let expanded = expand_pipeline(&ExpandOptions {
        pipeline_path: &manifest.pipeline_file,
        config: &place.resolved.config,
        inputs: &inputs,
        engine_root: &engine.to_string_lossy(),
        home: &call.user_home().to_string_lossy(),
        project_root: manifest.pipeline_address.as_ref().map(|_| manifest.project_root.as_str()),
    })
    .map_err(Halt::from)?;
    let mut known = HashSet::new();
    for job in &expanded.pipeline.jobs {
        known.insert(job.id.clone());
        known.extend(job.steps.iter().map(|step| format!("{}/{}", job.id, step.common.id)));
    }

    let outcomes = awaiting["outcomes"].as_object().cloned().unwrap_or_default();
    let decision = validate(&outcomes, Proposed { outcome, reason: args.text("reason"), restart_from: args.text("from") }, Some(&known)).map_err(refuse)?;

    let mut record = json!({ "outcome": decision["outcome"] });
    for key in ["reason", "restart_from"] {
        if let Some(value) = decision.get(key) {
            record[key] = value.clone();
        }
    }
    let decisions = paths.dir.join("decisions");
    fs::DirBuilder::new().recursive(true).mode(0o700).create(&decisions)?;
    let file = decisions.join(format!("{}.json", awaiting["wait_id"].as_str().unwrap_or_default()));
    atomic_write(&file, &format!("{}\n", serde_json::to_string_pretty(&record).map_err(anyhow::Error::from)?))?;

    let address = format!("{}/{}", awaiting["job"].as_str().unwrap_or_default(), awaiting["step"].as_str().unwrap_or_default());
    output.out(format!("решение записано: {address} → {} ({})", decision["outcome"].as_str().unwrap_or_default(), decision["effect"].as_str().unwrap_or_default()));
    let run_id = paths.dir.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
    let short = short_run_id(&run_id).to_string();
    if !Run::read(paths).is_ok_and(|run| is_run_alive(&run)) {
        output.out(format!("прогон {short} не идёт — решение применится при возобновлении: burnex resume {short} --from {address}"));
    }
    Ok(0)
}

pub(crate) fn run(args: &Args, call: &Call, place: &Place, output: &mut Output) -> Outcome<i32> {
    match decide(args, call, place, output) {
        Err(Halt::Refuse(fault)) => {
            fault.lines().into_iter().for_each(|line| output.out(line));
            Ok(CONFIG_ERROR)
        }
        other => other,
    }
}
