//! Журнал прогона, чей исполнитель вышел, не записав исхода: демон доводит его
//! до терминального состояния. Правила те же, что в
//! `src/parts/pipeline/run/journal/recover.ts` (`finalizeInterruptedRun`).

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

use anyhow::{Context, Result};
use burnex_journal::clock::{iso, now_ms};
use burnex_journal::{JOURNAL_FORMAT, StatusValue, atomic_write, short_run_id};
use burnex_views::reader::{Paths, list_runs, plain, read_manifest_soft, read_status_soft, read_usage_soft};
use serde_json::{Map, Value, json};

const INTERRUPTED_DETAIL: &str = "runner завершился без терминальной записи журнала";
/// Код отказа конфигурации: им кончается прогон, чей исполнитель кода не оставил.
const CONFIG_ERROR: i64 = 2;

/// Чем кончился процесс исполнителя.
#[derive(Debug, Clone, PartialEq)]
pub struct RunnerExit {
    pub pid: u32,
    pub exit_code: Option<i32>,
    /// Имя сигнала, которым процесс убит (`SIGKILL`).
    pub signal: Option<String>,
}

/// Имя сигнала по номеру — тем же словом, что у Node.
pub fn signal_name(number: i32) -> String {
    let known = [(1, "SIGHUP"), (2, "SIGINT"), (3, "SIGQUIT"), (4, "SIGILL"), (5, "SIGTRAP"), (6, "SIGABRT"), (8, "SIGFPE"), (9, "SIGKILL"), (11, "SIGSEGV"), (13, "SIGPIPE"), (14, "SIGALRM"), (15, "SIGTERM")];
    known.iter().find(|(known, _)| *known == number).map_or_else(|| format!("SIG{number}"), |(_, name)| (*name).to_string())
}

/// Что восстановлению нужно от событий журнала. Журнал читается построчно: он бывает в сотни
/// мегабайт, а демон живёт долго.
#[derive(Default)]
struct Seen {
    /// Номер следующего события.
    next: i64,
    /// Файл кончается недописанной строкой.
    torn: bool,
    /// Момент события `run.interrupted` этого процесса.
    interrupted: Option<String>,
    finished: bool,
}

impl Seen {
    fn read(file: &Path, pid: u32) -> Self {
        let mut seen = Self::default();
        let Ok(file) = fs::File::open(file) else { return seen };
        let (mut reader, mut line) = (BufReader::new(file), Vec::new());
        while reader.read_until(b'\n', &mut line).is_ok_and(|read| read > 0) {
            seen.torn = !line.ends_with(b"\n");
            // Строка, которая не разбирается, пропускается.
            let event: Value = serde_json::from_slice(&line).unwrap_or_default();
            line.clear();
            seen.next = seen.next.max(event["seq"].as_i64().map_or(0, |seq| seq + 1));
            if seen.interrupted.is_none() && event["kind"] == "run.interrupted" && event["pid"].as_u64() == Some(u64::from(pid)) {
                seen.interrupted = Some(event["ts"].as_str().unwrap_or_default().to_string());
            }
            seen.finished |= event["kind"] == "run.finished" && event["status"] == "failed";
        }
        seen
    }

    /// Дописать событие восстановления следующим номером; оборванная последняя строка закрывается.
    fn append(&mut self, file: &Path, event: Value) -> Result<()> {
        let mut line = fields(json!({ "ts": iso(now_ms()), "seq": self.next }));
        line.append(&mut fields(event));
        let boundary = if self.torn { "\n" } else { "" };
        let mut handle = fs::OpenOptions::new().append(true).create(true).mode(0o600).open(file).with_context(|| format!("не открыт {}", file.display()))?;
        handle.write_all(format!("{boundary}{}\n", Value::Object(line)).as_bytes()).with_context(|| format!("не дописан {}", file.display()))?;
        (self.next, self.torn) = (self.next + 1, false);
        Ok(())
    }
}

fn document(value: &Value) -> Result<String> {
    Ok(format!("{}\n", serde_json::to_string_pretty(value)?))
}

fn fields(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(fields) => fields,
        _ => Map::new(),
    }
}

/// Довести до конца журнал прогона, который вёл процесс `exit.pid`. `true` — журнал дописан;
/// `false` — такого прогона нет либо он уже закончен.
pub fn finalize_interrupted_run(runs_root: &Path, project_key: &str, exit: &RunnerExit) -> Result<bool> {
    for run_id in list_runs(runs_root, project_key) {
        let paths = Paths::new(runs_root, project_key, &run_id);
        let Some(manifest) = read_manifest_soft(&paths).data else { continue };
        if manifest.pid.as_ref().and_then(serde_json::Number::as_u64) != Some(u64::from(exit.pid)) {
            continue;
        }
        let Some(status) = read_status_soft(&paths).data else { return Ok(false) };
        let events_file = paths.dir.join("events.ndjson");
        // Начатое восстановление оставляет статус `failed`; прогон с другим исходом закончил сам исполнитель.
        if !matches!(status.status, StatusValue::Running | StatusValue::Failed) {
            return Ok(false);
        }
        let mut seen = Seen::read(&events_file, exit.pid);
        if status.status == StatusValue::Failed && seen.interrupted.is_none() {
            return Ok(false);
        }

        let now = iso(now_ms());
        let exit_code = exit.exit_code.map(i64::from).filter(|code| *code != 0).unwrap_or(CONFIG_ERROR);
        let how = match (&exit.signal, exit.exit_code) {
            (Some(signal), _) => format!("сигнал {signal}"),
            (None, Some(code)) => format!("код {code}"),
            (None, None) => "код неизвестен".to_string(),
        };
        let reason = format!("{INTERRUPTED_DETAIL} (pid {}, {how})", exit.pid);
        let blocked = status.jobs.iter().find(|job| job.status == StatusValue::Running).map(|job| job.id.clone());

        // Поля ложатся так же, как у Node: прежнее остаётся на своём месте, новое встаёт в конец.
        let mut terminal_status = fields(plain(&status));
        terminal_status.shift_remove("wake_at");
        terminal_status.shift_remove("awaiting");
        terminal_status.insert("status".to_string(), json!("failed"));
        for job in terminal_status.get_mut("jobs").and_then(Value::as_array_mut).into_iter().flatten().filter_map(Value::as_object_mut).filter(|job| job["status"] == "running") {
            job.insert("status".to_string(), json!("failed"));
            job.insert("reason".to_string(), json!(reason));
            job.insert("finished_at".to_string(), json!(now));
        }
        if let Some(blocked) = &blocked {
            terminal_status.insert("resume".to_string(), json!({ "command": format!("burnex resume {} --from {blocked}", short_run_id(&run_id)), "blocked_by": blocked }));
        }
        terminal_status.insert("updated_at".to_string(), json!(now));

        let finished_at = manifest.finished_at.clone().or_else(|| seen.interrupted.clone()).unwrap_or_else(|| now.clone());
        let mut terminal_manifest = fields(plain(&manifest));
        terminal_manifest.insert("finished_at".to_string(), json!(finished_at));
        terminal_manifest.insert("status".to_string(), json!("failed"));
        terminal_manifest.insert("exit_code".to_string(), json!(exit_code));
        terminal_manifest.insert("format".to_string(), json!(JOURNAL_FORMAT));

        let usage = read_usage_soft(&paths).data;
        let partial = usage.as_ref().is_some_and(|usage| usage.partial == Some(true));
        let complete = seen.interrupted.is_some()
            && seen.finished
            && status.status == StatusValue::Failed
            && blocked.is_none()
            && manifest.status == Some(StatusValue::Failed)
            && manifest.finished_at.is_some()
            && manifest.exit_code.is_some()
            && !partial;
        if complete {
            return Ok(false);
        }

        if seen.interrupted.is_none() {
            seen.append(&events_file, json!({ "kind": "run.interrupted", "pid": exit.pid, "exit_code": exit.exit_code, "signal": exit.signal, "detail": INTERRUPTED_DETAIL }))?;
        }
        atomic_write(&paths.status(), &document(&Value::Object(terminal_status))?)?;
        atomic_write(&paths.manifest(), &document(&Value::Object(terminal_manifest))?)?;
        if let Some(usage) = usage.filter(|_| partial) {
            let mut terminal = fields(plain(&usage));
            terminal.shift_remove("partial");
            atomic_write(&paths.usage(), &document(&Value::Object(terminal))?)?;
        }
        if !seen.finished {
            seen.append(&events_file, json!({ "kind": "run.finished", "status": "failed", "exit_code": exit_code }))?;
        }
        return Ok(true);
    }
    Ok(false)
}
