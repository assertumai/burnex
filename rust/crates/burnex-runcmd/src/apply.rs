//! `burnex apply <run>` — наложить результат изолированного прогона на текущее
//! дерево диффом между якорями. Перенос `commands/apply.ts` и `applyRun` из
//! `run/apply.ts`; само наложение общее со сведением дорожек (`burnex-lanes`).

use burnex_base::Fault;
use burnex_base::cli::Args;
use burnex_journal::{JobRecord, StatusValue, read_manifest, read_status};
use burnex_lanes::apply::{ApplyOutcome, Contribution, anchor_range, apply_contributions, apply_lane, composition};

use crate::{Call, Outcome, Output, Place};

fn isolated(job: &JobRecord) -> bool {
    job.workspace.as_ref().is_some_and(|workspace| workspace.mode != "cwd")
}

pub(crate) fn run(args: &Args, call: &Call, place: &Place, output: &mut Output) -> Outcome<i32> {
    const NOTHING: &str = "изолированные работы дерево не изменили: накладывать нечего";
    let paths = place.run(args.positional(0))?;
    let (job, lane) = (args.text("job"), args.text("lane"));
    if job.is_some() && lane.is_some() {
        return Err(Fault::new("--job и --lane взаимоисключимы").hint("Укажите либо конкретную работу, либо целую дорожку").into());
    }
    if let Some(lane) = lane {
        output.out(match apply_lane(&paths, call.cwd, lane, place.nested_repos(), args.on("force"))? {
            ApplyOutcome::Applied { jobs } => format!("наложено: {}", jobs.join(", ")),
            ApplyOutcome::NothingToApply => NOTHING.to_string(),
        });
        return Ok(0);
    }

    let manifest = read_manifest(&paths)?;
    let status = read_status(&paths)?;
    let isolated_jobs: Vec<&JobRecord> = status.jobs.iter().filter(|job| isolated(job)).collect();
    let jobs: Vec<&JobRecord> = match job {
        // Идущая работа исхода ещё не записала: в наложение всего прогона она не входит.
        None => isolated_jobs.into_iter().filter(|job| !matches!(job.status, StatusValue::Running | StatusValue::Pending)).collect(),
        Some(only) => match isolated_jobs.iter().find(|job| job.id == only) {
            Some(found) => vec![found],
            None => {
                let known: Vec<&str> = isolated_jobs.iter().map(|job| job.id.as_str()).collect();
                let hint = if known.is_empty() { "Все работы прогона исполнялись в каталоге запуска".to_string() } else { format!("Есть: {}", known.join(", ")) };
                return Err(Fault::new(format!("В прогоне нет изолированной работы {only}")).hint(hint).into());
            }
        },
    };
    if jobs.is_empty() {
        output.out("прогон исполнялся в каталоге запуска: результат уже на месте, ничего не изменено");
        return Ok(0);
    }
    let Some(nested) = composition(&manifest, place.nested_repos()) else {
        let place = jobs.iter().map(|job| format!("  {}: {}", job.id, job.workspace.as_ref().map(|workspace| workspace.path.as_str()).unwrap_or_default())).collect::<Vec<_>>().join("\n");
        return Err(Fault::new("Прогон снят вне git: накладывать нечего").hint(format!("Объектов деревьев нет, поэтому дифф не вычислить. Результат лежит здесь:\n{place}")).into());
    };

    let contributions: Vec<Contribution> = jobs.iter().map(|job| Contribution { label: job.id.clone(), subject: format!("работы {}", job.id), range: anchor_range(&[job]) }).collect();
    let applied = apply_contributions(call.cwd, nested, &contributions)?;
    let names: Vec<&str> = jobs.iter().zip(applied).filter(|(_, done)| *done).map(|(job, _)| job.id.as_str()).collect();
    output.out(if names.is_empty() { NOTHING.to_string() } else { format!("наложено: {}", names.join(", ")) });
    Ok(0)
}
