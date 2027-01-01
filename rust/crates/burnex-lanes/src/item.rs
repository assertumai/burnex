//! Чтение `item-<дорожка>.json` каталога прогона — файла, который пишет
//! `burnex backlog pick --lanes --run-dir` (`domain/lanes/item.ts`).

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::Result;
use serde_json::Value;

use crate::util::{fault, text};

#[derive(Debug, Clone, PartialEq)]
pub struct LaneItem {
    pub lane: String,
    pub slug: String,
    pub title: Option<String>,
}

fn item_path(run_dir: &Path, lane: &str) -> PathBuf {
    run_dir.join(format!("item-{lane}.json"))
}

/// Имена дорожек из файлов вида `<приставка><дорожка>.json` каталога прогона.
pub(crate) fn lanes_of_files(run_dir: &Path, prefix: &str) -> Vec<String> {
    let Ok(entries) = fs::read_dir(run_dir) else { return Vec::new() };
    let mut lanes: Vec<String> = entries
        .flatten()
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter_map(|name| name.strip_prefix(prefix).and_then(|rest| rest.strip_suffix(".json")).filter(|lane| !lane.is_empty()).map(str::to_string))
        .collect();
    lanes.sort();
    lanes
}

/// Дорожке в этом прогоне достался пункт очереди.
pub fn has_lane_item(run_dir: &Path, lane: &str) -> bool {
    item_path(run_dir, lane).exists()
}

/// Дорожки, которым в этом прогоне достался пункт очереди.
pub fn taken_lanes(run_dir: &Path) -> Vec<String> {
    lanes_of_files(run_dir, "item-")
}

/// Слаг и заголовок пункта, взятого дорожкой. Файл без слага — отказ, называющий файл.
pub fn read_lane_item(run_dir: &Path, lane: &str) -> Result<LaneItem> {
    let path = item_path(run_dir, lane);
    let raw: Value = fs::read_to_string(&path)
        .map_err(|error| burnex_base::io_message(&error, "open", &path.to_string_lossy()))
        .and_then(|content| burnex_base::parse_json(&content))
        .map_err(|error| fault(format!("Не удалось прочитать файл пункта дорожки {lane}: {error}")).file(Some(&text(&path))))?;
    let slug = raw.get("slug").and_then(Value::as_str).filter(|slug| !slug.is_empty());
    let Some(slug) = slug else {
        return Err(fault(format!("Файл пункта дорожки {lane} не содержит слага")).file(Some(&text(&path))).into());
    };
    Ok(LaneItem { lane: lane.to_string(), slug: slug.to_string(), title: raw.get("title").and_then(Value::as_str).map(str::to_string) })
}
