//! Удаление прогонов и записей расхода (`DELETE /api/run`, `/api/runs`,
//! `/api/usage-records`) и запись хранилища `usage.sqlite`: коды, тела и
//! состояние диска — те же, что у сервера Node.

use std::fs;
use std::path::{Path, PathBuf};

use burnex_views::{delete_run, delete_runs, delete_usage_records, ledger, store};
use rusqlite::Connection;
use serde_json::{Value, json};

const OLD: &str = "2026-03-05T06-00-00Z-aaa111";
const NEW: &str = "2026-03-06T06-00-00Z-bbb222";
const LIVE: &str = "2026-03-07T06-00-00Z-ccc333";

fn manifest(run_id: &str, project: &Path, pid: Option<u32>) -> Value {
    let mut manifest = json!({
        "run_id": run_id, "pipeline": "linear", "pipeline_file": "pipeline.yml", "lock_hash": "h", "project_root": project,
        "workspace": { "mode": "cwd" }, "inputs": {}, "git": {}, "backends": {}, "started_at": "2026-03-05T06:00:00.000Z",
    });
    match pid {
        // Идущий прогон начат только что: давний PID считался бы чужим.
        Some(pid) => {
            manifest["pid"] = json!(pid);
            manifest["started_at"] = json!(burnex_journal::clock::iso(burnex_journal::clock::now_ms()));
        }
        None => manifest["finished_at"] = json!("2026-03-05T06:00:05.000Z"),
    }
    manifest
}

fn status(run_id: &str, value: &str) -> Value {
    json!({
        "run_id": run_id, "pipeline": "linear", "lock_hash": "h", "status": value, "workspace": { "mode": "cwd" }, "inputs": {},
        "jobs": [{ "id": "build", "status": value, "steps": [] }], "budget": { "tokens_used": 0, "wallclock_ms": 5 }, "updated_at": "2026-03-05T06:00:05.000Z",
    })
}

fn usage(run_id: &str) -> Value {
    json!({ "run_id": run_id, "total": { "tokens_in": 1, "tokens_out": 2, "cache_read": 0, "cache_write": 0, "billable_tokens": 3, "wallclock_ms": 5 }, "unreported": [], "jobs": {} })
}

fn write_run(runs: &Path, run_id: &str, project: &Path, pid: Option<u32>) {
    let dir = runs.join("key1").join(run_id);
    fs::create_dir_all(dir.join("jobs/build")).unwrap();
    fs::write(dir.join("run.json"), manifest(run_id, project, pid).to_string()).unwrap();
    fs::write(dir.join("status.json"), status(run_id, if pid.is_some() { "running" } else { "success" }).to_string()).unwrap();
    fs::write(dir.join("usage.json"), usage(run_id).to_string()).unwrap();
    fs::write(dir.join("jobs/build/stdout.log"), "twelve bytes").unwrap();
}

/// Корень прогонов с двумя кончившимися прогонами и одним идущим (его ведёт этот процесс).
fn world(root: &Path) -> PathBuf {
    let (runs, project) = (root.join("runs"), root.join("project"));
    fs::create_dir_all(&project).unwrap();
    write_run(&runs, OLD, &project, None);
    write_run(&runs, NEW, &project, None);
    write_run(&runs, LIVE, &project, Some(std::process::id()));
    std::os::unix::fs::symlink(LIVE, runs.join("key1/latest")).unwrap();
    fs::write(runs.join("projects.json"), json!({ "key1": { "path": project }, "other": { "path": "/elsewhere" } }).to_string()).unwrap();
    runs
}

fn query(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
    pairs.iter().map(|(name, value)| (name.to_string(), value.to_string())).collect()
}

/// Строки базы: адрес, снята ли запись, источник.
fn rows(runs: &Path) -> Vec<(String, bool, String)> {
    let db = Connection::open(runs.join("usage.sqlite")).unwrap();
    let mut statement = db.prepare("SELECT address, record IS NULL, source FROM usage_records ORDER BY address").unwrap();
    statement.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?))).unwrap().map(Result::unwrap).collect()
}

#[test]
fn single_delete_checks_the_request_and_spares_a_live_run() {
    let work = tempfile::tempdir().unwrap();
    let runs = world(work.path());
    let refused = |pairs: &[(&str, &str)]| delete_run(&runs, &query(pairs)).unwrap_err();

    assert_eq!(refused(&[]), (400, "Run address must look like <project>/<run>".to_string()));
    assert_eq!(refused(&[("run", "key1/../x")]).0, 400);
    assert_eq!(refused(&[("run", &format!("key1/{OLD}")), ("stats", "maybe")]), (400, "stats must be keep or drop".to_string()));
    assert_eq!(refused(&[("run", "key1/missing")]), (404, "Run missing not found".to_string()));
    assert_eq!(refused(&[("run", &format!("key1/{LIVE}"))]), (409, "The run is in progress: stop it before deleting".to_string()));
    assert!(runs.join("key1").join(LIVE).exists());
}

#[test]
fn single_delete_keeps_or_drops_the_usage_record() {
    let work = tempfile::tempdir().unwrap();
    let runs = world(work.path());

    // «Сохранить» — умолчание: запись заводится до того, как уйдёт каталог.
    let kept = delete_run(&runs, &query(&[("run", &format!("key1/{OLD}"))])).unwrap();
    assert_eq!(kept, json!({ "removed": format!("key1/{OLD}"), "stats": "kept" }));
    assert!(!runs.join("key1").join(OLD).exists());
    assert_eq!(rows(&runs), [(format!("key1/{OLD}"), false, "native".to_string())]);
    let stored = store::read_usage_store(&runs).unwrap();
    assert_eq!(serde_json::to_value(&stored[&format!("key1/{OLD}")]).unwrap()["total"]["billable_tokens"], json!(3));

    // «Снять» у прогона без записи: снимать было нечего.
    let dropped = delete_run(&runs, &query(&[("run", &format!("key1/{NEW}")), ("stats", "drop")])).unwrap();
    assert_eq!(dropped, json!({ "removed": format!("key1/{NEW}"), "stats": "missing" }));
    // Ярлык остаётся на новейшем из оставшихся, проект с прогонами из указателя не уходит.
    assert_eq!(fs::read_link(runs.join("key1/latest")).unwrap(), PathBuf::from(LIVE));
    assert!(fs::read_to_string(runs.join("projects.json")).unwrap().contains("key1"));
}

#[test]
fn last_run_takes_the_project_entry_with_it() {
    let work = tempfile::tempdir().unwrap();
    let runs = work.path().join("runs");
    write_run(&runs, OLD, work.path(), None);
    std::os::unix::fs::symlink(OLD, runs.join("key1/latest")).unwrap();
    fs::write(runs.join("projects.json"), json!({ "key1": { "path": "/p" }, "other": { "path": "/elsewhere" } }).to_string()).unwrap();
    ledger::ensure_usage_record(&runs, "key1", OLD).unwrap();

    let reply = delete_run(&runs, &query(&[("run", &format!("key1/{OLD}")), ("stats", "drop")])).unwrap();
    assert_eq!(reply["stats"], "removed");
    assert!(!runs.join("key1").exists());
    assert_eq!(fs::read_to_string(runs.join("projects.json")).unwrap(), "{\n  \"other\": {\n    \"path\": \"/elsewhere\"\n  }\n}\n");
    // Снятая запись остаётся пустой отметкой: читатель её не видит.
    assert_eq!(rows(&runs), [(format!("key1/{OLD}"), true, "native".to_string())]);
    assert!(store::read_usage_store(&runs).unwrap().is_empty());
}

#[test]
fn group_delete_reports_an_outcome_per_address() {
    let work = tempfile::tempdir().unwrap();
    let runs = world(work.path());
    let refused = |body: &str| delete_runs(&runs, body).unwrap_err();
    assert_eq!(refused("{"), (400, "Request body is not valid JSON".to_string()));
    assert_eq!(refused(r#"{"runs":"x"}"#), (400, "Request body must carry an address list: { \"runs\": string[] }".to_string()));
    assert_eq!(refused(r#"{"runs":["a/b"],"stats":"maybe"}"#), (400, "The stats field must be keep or drop".to_string()));
    assert_eq!(refused(r#"{"runs":["nope"]}"#), (400, "Run address must look like <project>/<run>: nope".to_string()));
    let many: Vec<String> = (0..501).map(|index| format!("key1/run{index}")).collect();
    assert_eq!(refused(&json!({ "runs": many }).to_string()), (413, "The address list exceeds the limit of 500".to_string()));

    let body = json!({ "runs": [format!("key1/{OLD}"), format!("key1/{LIVE}"), "key1/missing", format!("key1/{NEW}")] });
    let size = 12 + [manifest(OLD, &work.path().join("project"), None), status(OLD, "success"), usage(OLD)].iter().map(|document| document.to_string().len()).sum::<usize>();
    assert_eq!(
        delete_runs(&runs, &body.to_string()).unwrap(),
        json!({
            "outcomes": [
                { "address": format!("key1/{OLD}"), "outcome": "removed", "sizeBytes": size, "stats": "kept" },
                { "address": format!("key1/{LIVE}"), "outcome": "skipped_alive" },
                { "address": "key1/missing", "outcome": "skipped_missing" },
                { "address": format!("key1/{NEW}"), "outcome": "removed", "sizeBytes": size, "stats": "kept" },
            ],
            "freedBytes": size * 2,
        })
    );
    assert!(runs.join("key1").join(LIVE).exists());
    assert_eq!(rows(&runs).len(), 2);
}

#[test]
fn usage_records_are_removed_by_address_and_stay_removed() {
    let work = tempfile::tempdir().unwrap();
    let runs = world(work.path());
    assert_eq!(delete_usage_records(&runs, r#"{"records":5}"#).unwrap_err(), (400, "Request body must carry an address list: { \"records\": string[] }".to_string()));
    assert_eq!(delete_usage_records(&runs, r#"{"records":["bad"]}"#).unwrap_err(), (400, "Record address must look like <project>/<run>: bad".to_string()));
    // Хранилища ещё нет: снимать нечего, файл не заводится.
    assert_eq!(delete_usage_records(&runs, &json!({ "records": [format!("key1/{OLD}")] }).to_string()).unwrap(), json!({ "outcomes": [{ "address": format!("key1/{OLD}"), "outcome": "skipped_missing" }], "removed": 0 }));
    assert!(!runs.join("usage.sqlite").exists());

    ledger::ensure_usage_record(&runs, "key1", OLD).unwrap();
    assert!(!ledger::ensure_usage_record(&runs, "key1", LIVE).unwrap(), "идущий прогон в хранилище не пишется");
    let body = json!({ "records": [format!("key1/{OLD}"), format!("key1/{OLD}"), "key1/missing"] });
    assert_eq!(
        delete_usage_records(&runs, &body.to_string()).unwrap(),
        json!({ "outcomes": [{ "address": format!("key1/{OLD}"), "outcome": "removed" }, { "address": format!("key1/{OLD}"), "outcome": "removed" }, { "address": "key1/missing", "outcome": "skipped_missing" }], "removed": 1 })
    );
    assert!(runs.join("key1").join(OLD).exists(), "файлы прогона снятие записи не трогает");
    assert_eq!(rows(&runs), [(format!("key1/{OLD}"), true, "native".to_string())]);
}

#[test]
fn legacy_file_is_imported_once_and_never_overrides_the_database() {
    let work = tempfile::tempdir().unwrap();
    let runs = world(work.path());
    let record = |run_id: &str, tokens: u64| json!({
        "format": 1, "project": { "key": "key1", "path": "/p" }, "pipeline": { "name": "linear", "file": "pipeline.yml" }, "run_id": run_id,
        "started_at": "2026-03-01T00:00:00.000Z", "status": "success",
        "total": { "tokens_in": 0, "tokens_out": 0, "cache_read": 0, "cache_write": 0, "billable_tokens": tokens, "wallclock_ms": 1 },
        "unreported": [], "cost_unreported_attempts": 0, "models": {}, "jobs": {},
    });
    fs::write(runs.join("usage.ndjson"), format!("{}\nне запись\n{}\n{{\"оборвано", record("legacy-one", 7), record(OLD, 9))).unwrap();

    // Запись прогона новее строки прежнего файла; снятая строка прежним файлом не возвращается.
    ledger::ensure_usage_record(&runs, "key1", OLD).unwrap();
    assert_eq!(ledger::remove_usage_records(&runs, &["key1/legacy-one".to_string()]).unwrap(), 1);
    ledger::ensure_usage_record(&runs, "key1", NEW).unwrap();
    assert_eq!(rows(&runs), [(format!("key1/{OLD}"), false, "native".to_string()), (format!("key1/{NEW}"), false, "native".to_string()), ("key1/legacy-one".to_string(), true, "native".to_string())]);

    let db = Connection::open(runs.join("usage.sqlite")).unwrap();
    assert_eq!(db.query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0)).unwrap(), 1);
    let (corrupted, torn): (i64, i64) = db.query_row("SELECT corrupted, torn FROM usage_legacy_import WHERE id = 1", [], |row| Ok((row.get(0)?, row.get(1)?))).unwrap();
    assert_eq!((corrupted, torn), (1, 1));
    let stored = store::read_usage_store(&runs).unwrap();
    assert_eq!(serde_json::to_value(&stored[&format!("key1/{OLD}")]).unwrap()["total"]["billable_tokens"], json!(3));
    assert!(!stored.contains_key("key1/legacy-one"));
}

/// Старт сервера (`tidy_runs_root`): прогон без записи расхода её получает, проект без каталога уходит из истории вместе с расходом.
#[test]
fn start_fills_the_store_and_forgets_projects_without_a_directory() {
    let root = tempfile::tempdir().unwrap();
    let runs = world(root.path());
    fs::create_dir_all(runs.join("other").join(OLD)).unwrap();
    let record = |key: &str, run: &str| store::read_usage_store(&runs).unwrap().contains_key(&format!("{key}/{run}"));
    assert_eq!(burnex_views::removal::tidy_runs_root(&runs).unwrap(), ["/elsewhere"]);
    assert!(record("key1", OLD) && record("key1", NEW) && !record("key1", LIVE));
    assert!(!runs.join("other").exists() && runs.join("key1").join(OLD).exists());
    let index: Value = serde_json::from_str(&fs::read_to_string(runs.join("projects.json")).unwrap()).unwrap();
    assert_eq!(index.as_object().unwrap().keys().collect::<Vec<_>>(), ["key1"]);

    // Каталог проекта исчез: уходят и прогоны, и записи расхода.
    fs::remove_dir(root.path().join("project")).unwrap();
    assert_eq!(burnex_views::removal::tidy_runs_root(&runs).unwrap().len(), 1);
    assert!(!runs.join("key1").exists() && !record("key1", OLD));
    assert!(burnex_views::removal::tidy_runs_root(&runs).unwrap().is_empty());
}
