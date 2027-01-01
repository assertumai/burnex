//! Сверка читателя на настоящих прогонах. Запуск:
//! `BURNEX_JOURNAL_CORPUS=~/.burnex/runs cargo test -p burnex-journal --test corpus -- --nocapture`.
//! Каждый документ журнала должен разобраться строгими типами и записаться обратно
//! тем же значением. Каталоги только читаются.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use burnex_journal::{ContextReport, Event, ExpectReport, JobRecord, RunManifest, RunStatus, StepRecord, UsageReport};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

fn walk(dir: &Path, files: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let Ok(kind) = entry.file_type() else { continue };
        // Рабочие деревья и снимок движка — не журнал; ссылки не обходятся.
        if kind.is_dir() && !matches!(entry.file_name().to_str(), Some("workspace" | "engine" | "anchors" | "scratch" | "node_modules")) {
            walk(&entry.path(), files);
        } else if kind.is_file() {
            files.push(entry.path());
        }
    }
}

/// Разобрать строгим типом и записать обратно: значение должно совпасть с исходным.
fn round_trip<T: DeserializeOwned + Serialize>(text: &str) -> Result<(), String> {
    let original: Value = serde_json::from_str(text).map_err(|error| format!("не JSON: {error}"))?;
    let typed: T = serde_json::from_value(original.clone()).map_err(|error| error.to_string())?;
    let written = serde_json::to_value(&typed).map_err(|error| error.to_string())?;
    if written == original { Ok(()) } else { Err(format!("значение изменилось при записи:\n  было  {original}\n  стало {written}")) }
}

#[test]
fn real_runs_are_read_and_written_back_unchanged() {
    let Some(root) = std::env::var_os("BURNEX_JOURNAL_CORPUS") else {
        eprintln!("BURNEX_JOURNAL_CORPUS не задан: сверка на настоящих прогонах пропущена");
        return;
    };
    let mut files = Vec::new();
    walk(Path::new(&root), &mut files);
    let mut counts: BTreeMap<&str, (usize, usize)> = BTreeMap::new();
    let mut failures = Vec::new();
    for file in &files {
        let name = file.file_name().and_then(|name| name.to_str()).unwrap_or_default();
        let in_decisions = file.parent().and_then(Path::file_name).is_some_and(|dir| dir == "decisions");
        let kind = match name {
            "run.json" => "run.json",
            "status.json" => "status.json",
            "usage.json" => "usage.json",
            "events.ndjson" => "events.ndjson",
            "context.json" => "context.json",
            "expect.json" => "expect.json",
            // Запись участника обсуждения — другой документ (`src/parts/ui/participantJournal.ts`), не шаг.
            "step.json" if file.components().any(|part| part.as_os_str() == "participants") => continue,
            "step.json" => "step.json",
            "job.json" => "job.json",
            _ if in_decisions => continue,
            _ => continue,
        };
        let Ok(text) = fs::read_to_string(file) else { continue };
        let checked: Vec<Result<(), String>> = match kind {
            "run.json" => vec![round_trip::<RunManifest>(&text)],
            "status.json" => vec![round_trip::<RunStatus>(&text)],
            "usage.json" => vec![round_trip::<UsageReport>(&text)],
            "context.json" => vec![round_trip::<ContextReport>(&text)],
            "step.json" => vec![round_trip::<StepRecord>(&text)],
            "job.json" => vec![round_trip::<JobRecord>(&text)],
            "expect.json" => vec![round_trip::<Vec<ExpectReport>>(&text).or_else(|_| round_trip::<ExpectReport>(&text))],
            _ => {
                let lines: Vec<&str> = text.lines().filter(|line| !line.trim().is_empty()).collect();
                let torn = !text.ends_with('\n');
                lines.iter().enumerate().filter(|(index, _)| !(torn && index + 1 == lines.len())).map(|(_, line)| round_trip::<Event>(line)).collect()
            }
        };
        let entry = counts.entry(kind).or_default();
        for outcome in checked {
            entry.0 += 1;
            if let Err(reason) = outcome {
                entry.1 += 1;
                if failures.len() < 12 {
                    failures.push(format!("{}: {}", file.display(), reason.chars().take(600).collect::<String>()));
                }
            }
        }
    }
    for (kind, (total, failed)) in &counts {
        eprintln!("{kind}: документов {total}, не сошлось {failed}");
    }
    assert!(failures.is_empty(), "не сошлось:\n{}", failures.join("\n"));
    assert!(counts.get("run.json").is_some_and(|(total, _)| *total > 0), "в {} нет ни одного прогона", Path::new(&root).display());
}
