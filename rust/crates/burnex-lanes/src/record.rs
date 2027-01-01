//! Чтение и запись `merge-<дорожка>.json` каталога прогона — исход сведения
//! дорожки (`domain/lanes/mergeRecord.ts`).

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::Result;
use burnex_journal::atomic_write;
use indexmap::IndexMap;
use serde_json::{Map, Value, json};

use crate::item::lanes_of_files;
use crate::util::{fault, text};

pub const MERGE_KINDS: [&str; 11] = ["merged", "empty", "no_item", "unfit", "conflict", "publication_conflict", "check_failed", "no_contribution", "not_reached", "already_merged", "foreign_owner"];

#[derive(Debug, Clone, PartialEq)]
pub struct LaneMergeRecord {
    pub lane: String,
    pub kind: String,
    pub slug: Option<String>,
    pub reason: Option<String>,
    /// Затронутые репозитории — только у исхода `merged`.
    pub repos: Option<Vec<String>>,
    /// Коммит сведения на репозиторий, где он действительно возник.
    pub commits: Option<IndexMap<String, String>>,
    pub at: String,
}

impl LaneMergeRecord {
    /// Дорожка сведена этим или прежним обходом. `already_merged` писали прежние
    /// версии поверх записи `merged`, поэтому и он закрывает повторное наложение.
    pub fn is_merged(&self) -> bool {
        matches!(self.kind.as_str(), "merged" | "already_merged")
    }
}

fn merge_path(run_dir: &Path, lane: &str) -> PathBuf {
    run_dir.join(format!("merge-{lane}.json"))
}

/// Записать исход сведения дорожки — тем же атомарным писателем, что и журнал.
pub fn write_lane_merge(run_dir: &Path, record: &LaneMergeRecord) -> Result<()> {
    let mut document = Map::new();
    document.insert("lane".into(), json!(record.lane));
    document.insert("kind".into(), json!(record.kind));
    document.insert("at".into(), json!(record.at));
    if let Some(slug) = &record.slug {
        document.insert("slug".into(), json!(slug));
    }
    if let Some(reason) = &record.reason {
        document.insert("reason".into(), json!(reason));
    }
    if let Some(repos) = &record.repos {
        document.insert("repos".into(), json!(repos));
    }
    if let Some(commits) = &record.commits {
        document.insert("commits".into(), json!(commits));
    }
    let path = merge_path(run_dir, &record.lane);
    atomic_write(&path, &format!("{}\n", serde_json::to_string_pretty(&Value::Object(document))?)).map_err(|error| fault(format!("{error:#}")).file(Some(&text(&path))))?;
    Ok(())
}

/// Исход сведения дорожки; файла нет — `None`: сведение не пробовалось. Запись
/// с незнакомым исходом или без момента — отказ, называющий файл.
pub fn read_lane_merge(run_dir: &Path, lane: &str) -> Result<Option<LaneMergeRecord>> {
    let path = merge_path(run_dir, lane);
    if !path.exists() {
        return Ok(None);
    }
    let file = text(&path);
    let raw: Value = fs::read_to_string(&path)
        .map_err(|error| burnex_base::io_message(&error, "open", &path.to_string_lossy()))
        .and_then(|content| burnex_base::parse_json(&content))
        .map_err(|error| fault(format!("Не удалось прочитать запись сведения дорожки {lane}: {error}")).file(Some(&file)))?;
    let kind = raw.get("kind");
    let Some(known) = kind.and_then(Value::as_str).filter(|kind| MERGE_KINDS.contains(kind)) else {
        let shown = kind.map_or_else(|| "поле kind отсутствует".to_string(), |kind| format!("kind = {kind}"));
        return Err(fault(format!("Запись сведения дорожки {lane} не называет знакомого исхода: {shown}"))
            .file(Some(&file))
            .hint("Запись писал движок другой версии либо файл повреждён — удалите его, чтобы свести дорожку заново")
            .into());
    };
    let Some(at) = raw.get("at").and_then(Value::as_str).filter(|at| !at.is_empty()) else {
        return Err(fault(format!("Запись сведения дорожки {lane} не называет момента")).file(Some(&file)).into());
    };
    let word = |key: &str| raw.get(key).and_then(Value::as_str).map(str::to_string);
    let repos = raw.get("repos").and_then(Value::as_array).and_then(|list| list.iter().map(|entry| entry.as_str().map(str::to_string)).collect::<Option<Vec<_>>>());
    let commits = raw.get("commits").and_then(Value::as_object).and_then(|map| map.iter().map(|(repo, sha)| sha.as_str().map(|sha| (repo.clone(), sha.to_string()))).collect::<Option<IndexMap<_, _>>>());
    Ok(Some(LaneMergeRecord { lane: lane.to_string(), kind: known.to_string(), slug: word("slug"), reason: word("reason"), repos, commits, at: at.to_string() }))
}

/// Дорожки, у которых в этом прогоне есть запись исхода сведения.
pub fn merged_lanes(run_dir: &Path) -> Vec<String> {
    lanes_of_files(run_dir, "merge-")
}
