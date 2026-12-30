//! Каталог, записанный Rust, обязан пройти строгий читатель TypeScript и
//! читаться обратно своим читателем. Проверка читателем TypeScript требует
//! собранного `dist/` и `node`; без них эта часть пропускается с сообщением.

use std::path::{Path, PathBuf};
use std::process::Command;

use burnex_journal::{Event, Run, RunManifest, RunStatus, RunWriter, UsageReport, report};
use serde_json::json;

fn sample(writer: &mut RunWriter, project: &Path) -> (RunManifest, RunStatus, UsageReport) {
    let run_id = writer.paths.dir.file_name().unwrap().to_string_lossy().to_string();
    let manifest: RunManifest = serde_json::from_value(json!({
        "run_id": run_id, "pipeline": "demo", "pipeline_file": ".burnex/pipelines/demo.yml", "lock_hash": "sha256:0",
        "project_root": project.to_string_lossy(), "workspace": { "mode": "cwd" }, "inputs": { "count": 2, "dry": true, "name": "a" },
        "git": {}, "backends": { "fake": { "command": "fake", "version": "1" } }, "started_at": "2026-12-30T10:00:00.000Z",
        "pid": std::process::id(), "owner": { "instance": "test-instance", "expires_at": "2026-12-30T10:05:00.000Z" },
    }))
    .unwrap();
    let status: RunStatus = serde_json::from_value(json!({
        "run_id": run_id, "pipeline": "demo", "lock_hash": "sha256:0", "status": "failed", "workspace": { "mode": "cwd" },
        "inputs": { "count": 2, "dry": true, "name": "a" },
        "jobs": [{
            "id": "build", "status": "failed", "started_at": "2026-12-30T10:00:00.000Z", "finished_at": "2026-12-30T10:00:05.000Z",
            "steps": [{
                "id": "write", "index": 1, "kind": "agent", "key": "k1", "status": "failed",
                "attempts": [{
                    "attempt": 1, "status": "failed", "reason": "выход с кодом 1", "started_at": "2026-12-30T10:00:00.000Z",
                    "finished_at": "2026-12-30T10:00:05.000Z", "exit_code": null,
                    "usage": { "backend": "fake", "model": "m", "tokens_in": 1250, "tokens_out": null, "cache_read": 0, "cache_write": 0, "wallclock_ms": 5000, "cost_usd": 0.0125, "cost_source": "catalog" },
                }],
            }],
        }],
        "budget": { "tokens_used": 1250, "cost_used_usd": 0.0125, "cost_source": "catalog", "cost_catalog_as_of": "2026-12-01", "wallclock_ms": 5000 },
        "resume": { "command": "burnex resume latest" }, "updated_at": "2026-12-30T10:00:05.000Z",
    }))
    .unwrap();
    let usage: UsageReport = serde_json::from_value(json!({
        "run_id": run_id,
        "total": { "tokens_in": 1250, "tokens_out": 0, "cache_read": 0, "cache_write": 0, "billable_tokens": 1250, "wallclock_ms": 5000, "cost_usd": 0.0125, "cost_source": "catalog" },
        "cost_catalog_as_of": "2026-12-01", "unreported": ["fake: tokens_out"],
        "jobs": { "build": { "billable_tokens": 1250, "wallclock_ms": 5000, "cost_usd": 0.0125, "cost_source": "catalog", "steps": { "write": {
            "billable_tokens": 1250, "wallclock_ms": 5000, "cost_usd": 0.0125, "cost_source": "catalog",
            "attempts": [{ "attempt": 1, "backend": "fake", "model": "m", "billable_tokens": 1250, "wallclock_ms": 5000, "cost_usd": 0.0125, "cost_source": "catalog" }],
        } } } },
    }))
    .unwrap();
    for body in [
        json!({ "kind": "run.started", "pipeline": "demo", "run_id": run_id }),
        json!({ "kind": "job.started", "job": "build" }),
        json!({ "kind": "step.started", "job": "build", "step": "write", "attempt": 1 }),
        json!({ "kind": "step.finished", "job": "build", "step": "write", "attempt": 1, "status": "failed", "reason": "выход с кодом 1" }),
        json!({ "kind": "run.interrupted", "pid": 7, "exit_code": null, "signal": "SIGTERM", "detail": "прервано" }),
        json!({ "kind": "run.finished", "status": "failed", "exit_code": 1 }),
    ] {
        let (ts, seq) = writer.stamp();
        let mut body = body;
        body["ts"] = json!(ts);
        body["seq"] = json!(seq);
        writer.event(&serde_json::from_value::<Event>(body).unwrap()).unwrap();
    }
    writer.write_manifest(&manifest).unwrap();
    writer.write_status(&status).unwrap();
    writer.write_usage(&usage).unwrap();
    (manifest, status, usage)
}

#[test]
fn written_run_is_read_back_and_shown() {
    let work = tempfile::tempdir().unwrap();
    let project = work.path().join("project");
    std::fs::create_dir_all(project.join(".git")).unwrap();
    let mut writer = RunWriter::create(&work.path().join("runs"), &project).unwrap();
    let (_, status, usage) = sample(&mut writer, &project);

    let found = burnex_journal::resolve_run(&work.path().join("runs"), &project, None).unwrap();
    assert_eq!(found.dir, writer.paths.dir);
    let run = Run::read(found).unwrap();
    let manifest = run.manifest.clone().unwrap();
    assert_eq!(manifest.format, Some(burnex_journal::JOURNAL_FORMAT));
    assert_eq!(manifest.executor, Some(burnex_journal::RunManifestExecutor::Rust));
    assert_eq!(run.status.as_ref(), Some(&status));
    assert_eq!(run.usage.as_ref().ok(), Some(&usage));
    let events = run.events().unwrap();
    assert_eq!(events.len(), 6);
    assert!(matches!(&events[5], Event::RunFinished(finished) if finished.seq == 5));

    let (lines, code) = report::status_lines(&run).unwrap();
    assert_eq!(code, 1);
    assert!(lines[0].ends_with("demo  отказ"), "{lines:?}");
    assert!(lines.contains(&"  build  отказ  шаг write, попытка 1: выход с кодом 1".to_string()), "{lines:?}");
    assert!(lines.contains(&"расход: 1.3k из — токенов, ≈$0.0125 из —, 5s".to_string()), "{lines:?}");
    let usage_lines = report::usage_lines(&run).unwrap();
    assert!(usage_lines.iter().any(|line| line.contains("#1") && line.contains("fake") && line.contains("≈$0.0125")), "{usage_lines:?}");
    assert_eq!(usage_lines.last().unwrap(), "учёт неполон: не сообщено — fake: tokens_out");
}

#[test]
fn unknown_field_and_newer_format_are_refused() {
    let work = tempfile::tempdir().unwrap();
    let project = work.path().join("project");
    std::fs::create_dir_all(project.join(".git")).unwrap();
    let mut writer = RunWriter::create(&work.path().join("runs"), &project).unwrap();
    sample(&mut writer, &project);

    let file = writer.paths.status();
    let mut status: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    status["invented"] = json!(1);
    std::fs::write(&file, status.to_string()).unwrap();
    let error = format!("{:#}", Run::read(writer.paths.clone()).unwrap_err());
    assert!(error.contains("invented"), "{error}");
    assert!(!error.contains("новее читателя"), "{error}");

    let file = writer.paths.manifest();
    let mut manifest: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    manifest["format"] = json!(burnex_journal::JOURNAL_FORMAT + 1);
    std::fs::write(&file, manifest.to_string()).unwrap();
    let error = format!("{:#}", Run::read(writer.paths.clone()).unwrap_err());
    assert!(error.contains("новее читателя"), "{error}");
}

#[test]
fn written_run_passes_the_strict_typescript_reader() {
    let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let reader = repo.join("dist/src/parts/pipeline/run/journal/reader.js");
    if !reader.exists() || Command::new("node").arg("--version").output().is_err() {
        eprintln!("нет собранного dist/ или node: сверка с читателем TypeScript пропущена");
        return;
    }
    let work = tempfile::tempdir().unwrap();
    let project = work.path().join("project");
    std::fs::create_dir_all(project.join(".git")).unwrap();
    let runs = work.path().join("runs");
    let mut writer = RunWriter::create(&runs, &project).unwrap();
    sample(&mut writer, &project);

    let script = r#"
      const [reader, runs, project] = process.argv.slice(1);
      const r = await import(reader);
      const paths = r.resolveRun(runs, project);
      const manifest = r.readManifest(paths);
      const status = r.readStatus(paths);
      const events = r.readEventsSoft(paths);
      const usage = r.readUsageSoft(paths);
      const soft = r.readManifestSoft(paths);
      if (events.problem !== undefined) throw new Error('события: ' + JSON.stringify(events.problem));
      if (usage.problem !== undefined || usage.summary === undefined) throw new Error('расход: ' + JSON.stringify(usage));
      if (soft.problem !== undefined) throw new Error('манифест: ' + JSON.stringify(soft.problem));
      console.log(JSON.stringify({ executor: manifest.executor, format: manifest.format, owner: manifest.owner.instance, status: status.status, events: events.events.length, total: usage.summary.total.billable_tokens }));
    "#;
    let output = Command::new("node").args(["--input-type=module", "-e", script]).arg(&reader).arg(&runs).arg(&project).output().unwrap();
    assert!(output.status.success(), "читатель TypeScript отверг каталог:\n{}", String::from_utf8_lossy(&output.stderr));
    let seen: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(seen, json!({ "executor": "rust", "format": burnex_journal::JOURNAL_FORMAT, "owner": "test-instance", "status": "failed", "events": 6, "total": 1250 }));
}
