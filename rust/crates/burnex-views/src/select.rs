//! Отбор прогонов и записей хранилища к снятию (`GET /api/runs`,
//! `GET /api/usage-records`) — `src/parts/pipeline/run/cleanup.ts`,
//! `usageStore.ts` (`selectUsageRecords`) и обработчики экранов `runs`, `cleanup`.

use std::fs;
use std::path::Path;
use std::time::UNIX_EPOCH;

use burnex_journal::{StatusValue, clock};
use serde_json::{Value, json};

use crate::reader::{Paths, date_ms, is_run_alive, list_projects, list_runs, plain, read_manifest_soft, read_status_soft};
use crate::store::Records;

/// Размер каталога рекурсивным обходом; ссылки не считаются.
pub(crate) fn dir_size(path: &Path) -> u64 {
    let mut total = 0;
    for entry in fs::read_dir(path).into_iter().flatten().flatten() {
        let Ok(kind) = entry.file_type() else { continue };
        if kind.is_symlink() {
            continue;
        }
        total += if kind.is_dir() { dir_size(&entry.path()) } else { fs::metadata(entry.path()).map_or(0, |meta| meta.len()) };
    }
    total
}

pub fn is_failure(status: &StatusValue) -> bool {
    matches!(status, StatusValue::Failed | StatusValue::BudgetExceeded | StatusValue::Canceled)
}

/// Прогон как кандидат на уборку, строкой ответа без метки хранилища.
struct Candidate {
    address: String,
    ended_at: String,
    age_ms: i64,
    size_bytes: u64,
    unreadable: bool,
}

fn candidate_of(paths: &Paths, now_ms: i64) -> Candidate {
    let ended = read_manifest_soft(paths).data.map(|manifest| manifest.finished_at.unwrap_or(manifest.started_at));
    let moment = ended.clone().unwrap_or_else(|| {
        // Журнала нет: возраст по времени каталога.
        let modified = fs::metadata(&paths.dir).and_then(|meta| meta.modified()).ok().and_then(|time| time.duration_since(UNIX_EPOCH).ok());
        // Node округляет дробные миллисекунды времени файла до ближайшей.
        clock::iso(modified.map_or(now_ms, |since| (since.as_secs_f64() * 1000.0).round() as i64))
    });
    Candidate {
        address: format!("{}/{}", paths.key, paths.run_id),
        age_ms: (now_ms - date_ms(&moment).unwrap_or(now_ms)).max(0),
        ended_at: moment,
        size_bytes: dir_size(&paths.dir),
        unreadable: ended.is_none(),
    }
}

fn status_of(paths: &Paths) -> Option<StatusValue> {
    read_status_soft(paths).data.map(|status| status.status).or_else(|| read_manifest_soft(paths).data.and_then(|manifest| manifest.status))
}

fn selection(selected: &[Candidate], unchecked: u64, records: &Records) -> Value {
    let runs: Vec<Value> = selected
        .iter()
        .map(|candidate| {
            json!({
                "address": candidate.address,
                "sizeBytes": candidate.size_bytes,
                "ageMs": candidate.age_ms,
                "endedAt": candidate.ended_at,
                "unreadable": candidate.unreadable,
                "hasUsageRecord": records.contains_key(&candidate.address),
            })
        })
        .collect();
    json!({
        "runs": runs,
        "count": selected.len(),
        "totalBytes": selected.iter().map(|candidate| candidate.size_bytes).sum::<u64>(),
        "uncheckedCount": unchecked,
    })
}

/// Отбор по явным адресам: адрес без каталога пропускается.
pub fn select_by_addresses(runs_root: &Path, addresses: &[(String, String)], records: &Records, now_ms: i64) -> Value {
    let selected: Vec<Candidate> = addresses.iter().map(|(key, run_id)| Paths::new(runs_root, key, run_id)).filter(|paths| paths.dir.exists()).map(|paths| candidate_of(&paths, now_ms)).collect();
    selection(&selected, 0, records)
}

pub struct Traits {
    pub abandoned: bool,
    pub failed: bool,
    pub older_than_ms: Option<f64>,
}

/// Отбор по признакам: исходы складываются по «или», срок сужает по «и».
pub fn select_candidates(runs_root: &Path, traits: &Traits, project: Option<&str>, records: &Records, now_ms: i64) -> Value {
    let keys: Vec<String> = match project {
        Some(key) => vec![key.to_string()],
        None => list_projects(runs_root).into_iter().map(|(key, _)| key).collect(),
    };
    let outcome_asked = traits.abandoned || traits.failed;
    let asked = outcome_asked || traits.older_than_ms.is_some();
    let mut selected = Vec::new();
    let mut unchecked = 0;
    for key in keys {
        for run_id in list_runs(runs_root, &key) {
            let paths = Paths::new(runs_root, &key, &run_id);
            let candidate = candidate_of(&paths, now_ms);
            let status = status_of(&paths);
            let outcome_matches = !outcome_asked
                || (traits.abandoned && status == Some(StatusValue::Running) && !is_run_alive(&paths))
                || (traits.failed && status.as_ref().is_some_and(is_failure));
            let age_matches = traits.older_than_ms.is_none_or(|threshold| candidate.age_ms as f64 >= threshold);
            if asked && outcome_matches && age_matches {
                selected.push(candidate);
            } else if status.is_none() {
                unchecked += 1;
            }
        }
    }
    selection(&selected, unchecked, records)
}

/// Отбор записей хранилища: исход, срок и проект сужают по «и»; без признаков пусто.
pub fn select_usage_records(records: &Records, failed: bool, older_than_ms: Option<f64>, project: Option<&str>, now_ms: i64) -> Value {
    let mut selected = Vec::new();
    if failed || older_than_ms.is_some() || project.is_some() {
        for (address, record) in records {
            if project.is_some_and(|project| record.project.key != project) {
                continue;
            }
            let moment = record.finished_at.as_ref().unwrap_or(&record.started_at);
            let age_ms = (now_ms - date_ms(moment).unwrap_or(now_ms)).max(0);
            if (failed && !is_failure(&record.status)) || older_than_ms.is_some_and(|threshold| (age_ms as f64) < threshold) {
                continue;
            }
            selected.push(json!({ "address": address, "ageMs": age_ms, "endedAt": moment, "status": plain(&record.status) }));
        }
    }
    let count = selected.len();
    json!({ "records": selected, "count": count })
}
