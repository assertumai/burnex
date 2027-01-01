//! Строгое чтение манифеста и состояния прогона командами: отказ называет файл, место в
//! документе и вид беды теми же словами, что `readManifest` и `readStatus` читателя TypeScript.

use std::fs;
use std::path::Path;

use burnex_base::{Fault, parse_json};
use burnex_document::schema::{Kind, explain, schema_of};
use serde::de::DeserializeOwned;

use crate::{JOURNAL_FORMAT, RunManifest, RunPaths, RunStatus, probe_format};

/// Подлежащее отказа и формы, которые с ним согласуются.
struct Subject {
    name: &'static str,
    missing: &'static str,
    written: &'static str,
    damaged: &'static str,
}

fn read<T: DeserializeOwned>(paths: &RunPaths, file: &Path, kind: Kind, subject: &Subject) -> Result<T, Fault> {
    let Subject { name, missing, written, damaged } = subject;
    let fault = |message: String| Fault::new(message).file(Some(&file.to_string_lossy()));
    if !file.exists() {
        return Err(fault(format!("{name} {missing}")));
    }
    let broken = |detail: String| fault(format!("{name} {damaged}: {detail}"));
    let text = fs::read(file).map_err(|error| broken(format!("не удалось прочитать: {error}")))?;
    let raw = parse_json(&String::from_utf8_lossy(&text)).map_err(|error| broken(format!("документ не разбирается как JSON: {error}")))?;
    let Some(failure) = explain(schema_of(kind), &raw) else {
        return serde_json::from_value(raw).map_err(|error| broken(error.to_string()));
    };
    // Строгая схема отвергает ключ тогда, когда читатель его не знает: разошлись версии, а
    // не файл пострадал. Куда разошлись, говорит версия, объявленная манифестом.
    let message = match (failure.message.starts_with("неизвестны"), probe_format(&paths.manifest())) {
        (false, _) => return Err(broken(failure.message).at(failure.at.as_deref())),
        (true, Some(format)) if format < JOURNAL_FORMAT => format!("{name} {written} прежней формой журнала, которой читатель уже не знает: {}", failure.message),
        (true, _) => format!("{name} {written} более новой версией журнала, чем знает читатель: {}", failure.message),
    };
    Err(fault(message).at(failure.at.as_deref()))
}

/// Манифест прогона: способ фиксации якоря, входы, происхождение.
pub fn read_manifest(paths: &RunPaths) -> Result<RunManifest, Fault> {
    read(paths, &paths.manifest(), Kind::RunManifest, &Subject { name: "Манифест прогона", missing: "не найден", written: "записан", damaged: "повреждён" })
}

/// Состояние прогона.
pub fn read_status(paths: &RunPaths) -> Result<RunStatus, Fault> {
    read(paths, &paths.status(), Kind::RunStatus, &Subject { name: "Состояние прогона", missing: "не найдено", written: "записано", damaged: "повреждено" })
}
