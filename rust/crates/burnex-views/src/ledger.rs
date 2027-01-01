//! Запись хранилища расхода (`usage.sqlite`): схема, перенос прежнего
//! `usage.ndjson`, запись прогона и снятие записей. Перенос
//! `src/parts/pipeline/run/journal/usageDatabase.ts`: файл остаётся тем же, что
//! пишет и читает Node.

use std::fs;
use std::os::unix::fs::{FileExt, MetadataExt, OpenOptionsExt};
use std::path::Path;
use std::time::Duration;

use burnex_journal::UsageRecord;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde_json::Value;

use crate::reader::{Paths, is_run_alive, list_projects, list_runs, read_manifest_soft, read_status_soft, read_usage_soft};
use crate::store::{Records, read_usage_store, usage_record};

const SCHEMA_VERSION: i64 = 1;

/// Схема базы — тем же текстом, что создаёт Node.
const SCHEMA: &str = "
      CREATE TABLE IF NOT EXISTS usage_records (
        address TEXT PRIMARY KEY,
        record TEXT,
        source TEXT NOT NULL CHECK (source IN ('legacy', 'native'))
      );
      CREATE TABLE IF NOT EXISTS usage_legacy_import (
        id INTEGER PRIMARY KEY CHECK (id = 1),
        identity TEXT NOT NULL,
        offset INTEGER NOT NULL,
        size INTEGER NOT NULL,
        mtime TEXT NOT NULL,
        corrupted INTEGER NOT NULL,
        torn INTEGER NOT NULL
      );
      PRAGMA user_version = 1;
    ";

type Outcome<T> = Result<T, String>;

fn failure(error: impl std::fmt::Display) -> String {
    error.to_string()
}

fn address_of(record: &UsageRecord) -> String {
    format!("{}/{}", record.project.key, record.run_id)
}

/// Число записью JSON у Node: целое значение без дробной части.
fn js_numbers(value: &mut Value) {
    match value {
        Value::Number(number) if number.is_f64() => *value = burnex_base::units::json_number(number.as_f64().unwrap_or_default()),
        Value::Array(items) => items.iter_mut().for_each(js_numbers),
        Value::Object(fields) => fields.values_mut().for_each(js_numbers),
        _ => {}
    }
}

/// Запись строкой хранилища.
fn record_text(record: &UsageRecord) -> Outcome<String> {
    let mut value = serde_json::to_value(record).map_err(failure)?;
    js_numbers(&mut value);
    Ok(value.to_string())
}

fn user_version(db: &Connection) -> Outcome<i64> {
    db.query_row("PRAGMA user_version", [], |row| row.get(0)).map_err(failure)
}

fn initialize(db: &mut Connection) -> Outcome<()> {
    let unsupported = |version: i64| format!("Unsupported usage database schema version: {version}");
    match user_version(db)? {
        version if version > SCHEMA_VERSION => return Err(unsupported(version)),
        SCHEMA_VERSION => return Ok(()),
        _ => {}
    }
    // Схему мог создать соседний процесс, пока этот ждал записи.
    let transaction = db.transaction_with_behavior(TransactionBehavior::Immediate).map_err(failure)?;
    match user_version(&transaction)? {
        version if version > SCHEMA_VERSION => return Err(unsupported(version)),
        SCHEMA_VERSION => return Ok(()),
        _ => {}
    }
    transaction.execute_batch(SCHEMA).map_err(failure)?;
    transaction.commit().map_err(failure)
}

/// Отпечаток прежнего файла: по нему перенос узнаёт, что файл не менялся.
#[derive(PartialEq)]
struct Snapshot {
    identity: String,
    size: i64,
    mtime: String,
}

fn snapshot(file: &fs::File) -> Outcome<Snapshot> {
    let info = file.metadata().map_err(failure)?;
    let nanoseconds = i128::from(info.mtime()) * 1_000_000_000 + i128::from(info.mtime_nsec());
    Ok(Snapshot { identity: format!("{}:{}", info.dev(), info.ino()), size: info.size() as i64, mtime: nanoseconds.to_string() })
}

/// Что перенос помнит о прежнем файле.
struct Imported {
    seen: Snapshot,
    offset: i64,
    corrupted: i64,
}

fn imported(db: &Connection) -> Outcome<Option<Imported>> {
    db.query_row("SELECT identity, offset, size, mtime, corrupted FROM usage_legacy_import WHERE id = 1", [], |row| {
        Ok(Imported { seen: Snapshot { identity: row.get(0)?, size: row.get(2)?, mtime: row.get(3)? }, offset: row.get(1)?, corrupted: row.get(4)? })
    })
    .optional()
    .map_err(failure)
}

/// Перенести в базу то, что дописано в прежний `usage.ndjson` с прошлого переноса.
fn import_legacy(db: &mut Connection, runs_root: &Path) -> Outcome<()> {
    let file = match fs::File::open(runs_root.join("usage.ndjson")) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(failure(error)),
    };
    if imported(db)?.is_some_and(|saved| saved.seen == snapshot(&file).unwrap_or(Snapshot { identity: String::new(), size: -1, mtime: String::new() })) {
        return Ok(());
    }
    let transaction = db.transaction_with_behavior(TransactionBehavior::Immediate).map_err(failure)?;
    let now = snapshot(&file)?;
    let saved = imported(&transaction)?;
    if saved.as_ref().is_some_and(|saved| saved.seen == now) {
        return Ok(());
    }
    // Тот же файл вырос — читается только хвост; иначе перенос идёт с начала.
    let continuing = saved.as_ref().filter(|saved| saved.seen.identity == now.identity && now.size > saved.seen.size);
    let offset = continuing.map_or(0, |saved| saved.offset);
    let mut corrupted = continuing.map_or(0, |saved| saved.corrupted);
    let mut torn = 0;
    let mut buffer = vec![0u8; (now.size - offset).max(0) as usize];
    file.read_exact_at(&mut buffer, offset as u64).map_err(|_| "Legacy usage store changed during migration; retry".to_string())?;
    let (mut start, mut consumed) = (0, 0);
    {
        let mut put = transaction
            .prepare(
                "INSERT INTO usage_records (address, record, source) VALUES (?, ?, 'legacy')
        ON CONFLICT(address) DO UPDATE SET record = excluded.record
        WHERE usage_records.source = 'legacy' AND usage_records.record IS NOT excluded.record",
            )
            .map_err(failure)?;
        while start < buffer.len() {
            let newline = buffer[start..].iter().position(|byte| *byte == b'\n').map(|at| start + at);
            let line = String::from_utf8_lossy(&buffer[start..newline.unwrap_or(buffer.len())]).into_owned();
            if !line.trim().is_empty() {
                match serde_json::from_str::<UsageRecord>(&line) {
                    Ok(record) => drop(put.execute(params![address_of(&record), record_text(&record)?]).map_err(failure)?),
                    // Последняя строка без перевода строки — оборванная запись: её дочитает следующий перенос.
                    Err(_) if newline.is_none() => {
                        torn = 1;
                        break;
                    }
                    Err(_) => corrupted += 1,
                }
            }
            consumed = newline.map_or(buffer.len(), |at| at + 1);
            start = consumed;
        }
    }
    transaction
        .execute(
            "INSERT INTO usage_legacy_import VALUES (1, ?, ?, ?, ?, ?, ?)
        ON CONFLICT(id) DO UPDATE SET identity = excluded.identity, offset = excluded.offset,
        size = excluded.size, mtime = excluded.mtime, corrupted = excluded.corrupted, torn = excluded.torn",
            params![now.identity, offset + consumed as i64, now.size, now.mtime, corrupted, torn],
        )
        .map_err(failure)?;
    transaction.commit().map_err(failure)
}

/// Открыть базу на запись: файл заводится с правами владельца, схема и перенос доводятся до конца.
fn with_database<T>(runs_root: &Path, action: impl FnOnce(&mut Connection) -> Outcome<T>) -> Outcome<T> {
    let path = runs_root.join("usage.sqlite");
    match fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&path) {
        Err(error) if error.kind() != std::io::ErrorKind::AlreadyExists => return Err(failure(error)),
        _ => {}
    }
    let mut db = Connection::open(&path).map_err(failure)?;
    db.busy_timeout(Duration::from_millis(5000)).map_err(failure)?;
    initialize(&mut db)?;
    import_legacy(&mut db, runs_root)?;
    action(&mut db)
}

fn store_exists(runs_root: &Path) -> bool {
    runs_root.join("usage.sqlite").exists() || runs_root.join("usage.ndjson").exists()
}

/// Записать прогон в хранилище; прежняя запись того же адреса заменяется.
pub fn append_usage_record(runs_root: &Path, record: &UsageRecord) -> Outcome<()> {
    let text = record_text(record)?;
    with_database(runs_root, |db| {
        db.execute(
            "INSERT INTO usage_records (address, record, source) VALUES (?, ?, 'native')
      ON CONFLICT(address) DO UPDATE SET record = excluded.record, source = 'native'
      WHERE usage_records.record IS NOT excluded.record OR usage_records.source != 'native'",
            params![address_of(record), text],
        )
        .map(drop)
        .map_err(failure)
    })
}

/// Снять записи по адресам: строка остаётся пустой отметкой, чтобы перенос прежнего
/// файла не вернул запись. Возвращает число снятых.
pub fn remove_usage_records(runs_root: &Path, addresses: &[String]) -> Outcome<usize> {
    if addresses.is_empty() || !store_exists(runs_root) {
        return Ok(0);
    }
    with_database(runs_root, |db| {
        let transaction = db.transaction_with_behavior(TransactionBehavior::Immediate).map_err(failure)?;
        let mut removed = 0;
        let mut seen: Vec<&String> = Vec::new();
        for address in addresses {
            if seen.contains(&address) {
                continue;
            }
            seen.push(address);
            removed += transaction.execute("UPDATE usage_records SET record = NULL, source = 'native' WHERE address = ? AND record IS NOT NULL", params![address]).map_err(failure)?;
        }
        transaction.commit().map_err(failure)?;
        Ok(removed)
    })
}

/// Записать в хранилище прогон, который не идёт и чья сводка расхода уже есть.
/// `Ok(true)` — запись сделана.
pub fn ensure_usage_record(runs_root: &Path, key: &str, run_id: &str) -> Outcome<bool> {
    let paths = Paths::new(runs_root, key, run_id);
    if is_run_alive(&paths) {
        return Ok(false);
    }
    let (Some(manifest), Some(status), Some(report)) = (read_manifest_soft(&paths).data, read_status_soft(&paths).data, read_usage_soft(&paths).data) else { return Ok(false) };
    append_usage_record(runs_root, &usage_record(key, &manifest, &status, &report))?;
    Ok(true)
}

/// Записи хранилища вместе с переносом прежнего файла и число испорченных строк. Корень,
/// в который нельзя писать, читается как есть.
pub fn open_usage_store(runs_root: &Path) -> Outcome<(Records, usize)> {
    if !store_exists(runs_root) {
        return Ok((Records::new(), 0));
    }
    let opened = with_database(runs_root, |db| {
        let imported: Option<i64> = db.query_row("SELECT corrupted + torn FROM usage_legacy_import WHERE id = 1", [], |row| row.get(0)).optional().map_err(failure)?;
        let mut corrupted = imported.unwrap_or(0) as usize;
        let mut records = Records::new();
        let mut statement = db.prepare("SELECT record FROM usage_records WHERE record IS NOT NULL").map_err(failure)?;
        for text in statement.query_map([], |row| row.get::<_, String>(0)).map_err(failure)? {
            match serde_json::from_str::<UsageRecord>(&text.map_err(failure)?) {
                Ok(record) => drop(records.insert(address_of(&record), record)),
                Err(_) => corrupted += 1,
            }
        }
        Ok((records, corrupted))
    });
    let read_only = |reason: &String| ["readonly database", "Permission denied", "Read-only file system"].iter().any(|sign| reason.contains(sign));
    match opened {
        Err(reason) if read_only(&reason) => {
            let legacy = fs::read_to_string(runs_root.join("usage.ndjson")).unwrap_or_default();
            let corrupted = legacy.split('\n').filter(|line| !line.trim().is_empty() && serde_json::from_str::<UsageRecord>(line).is_err()).count();
            Ok((read_usage_store(runs_root)?, corrupted))
        }
        opened => opened,
    }
}

/// Дописать в хранилище прогоны всех проектов, которых в нём ещё нет. Первый же отказ
/// записи обход прекращает: причина у всех записей одна, а чтению он не мешает.
pub fn backfill_usage_store(runs_root: &Path) -> Outcome<()> {
    let (known, _) = open_usage_store(runs_root)?;
    for (key, _) in list_projects(runs_root) {
        for run_id in list_runs(runs_root, &key) {
            if !known.contains_key(&format!("{key}/{run_id}")) && ensure_usage_record(runs_root, &key, &run_id).is_err() {
                return Ok(());
            }
        }
    }
    Ok(())
}
