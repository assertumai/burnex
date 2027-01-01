//! Очередь предложений правки кабинета проекта: форма записи и разбор цели
//! (`src/parts/pipeline/domain/proposals/entry.ts`), хранилище на диске
//! (`store.ts`). Запись очереди живёт значением JSON в порядке ключей схемы —
//! тем же текстом, каким её пишет прежний движок.

use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use anyhow::Result;
use burnex_base::Fault;
use burnex_base::units::json_number;
use burnex_document::config::resolve::cabinet_dir;
use serde_json::{Map, Value, json};

use crate::text::js_cmp;
use crate::time::{iso_millis, now_ms};
use crate::zod::{self, Shape, optional, record, required, text};

/// Предел содержимого записи: слишком большое содержимое не встаёт в очередь.
pub const PROPOSAL_MAX_CONTENT_BYTES: usize = 256 * 1024;

const CABINET_PREFIXES: [&str; 2] = [".burnex/", ".stepcast/"];

/// Происхождение предложения — прогон, работа и шаг; пусто, если команда вызвана вне прогона.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ProposalOrigin {
    pub run: Option<String>,
    pub job: Option<String>,
    pub step: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProposalTargetKind {
    Widget,
    Dashboard,
    Plugin,
}

/// Цель, разобранная на вид кабинета и сегменты пути внутри `.burnex/`.
#[derive(Debug, Clone, PartialEq)]
pub struct ParsedProposalTarget {
    pub kind: ProposalTargetKind,
    /// Сегменты пути внутри кабинета, например `["widgets", "clock.tsx"]`.
    pub segments: Vec<String>,
    /// Идентификатор виджета, дашборда или плагина.
    pub id: String,
}

/// Отказ, если содержимое превышает предел записи, с названным пределом в тексте.
pub fn check_proposal_content_size(content: &str) -> Result<(), Fault> {
    if content.len() > PROPOSAL_MAX_CONTENT_BYTES {
        return Err(Fault::new(format!("Содержимое предложения весит {} байт — больше предела записи очереди ({PROPOSAL_MAX_CONTENT_BYTES} байт, 256 КиБ)", content.len())));
    }
    Ok(())
}

fn is_safe_segment(value: &str) -> bool {
    !value.is_empty() && !value.contains("..") && !value.contains('/') && !value.contains('\\')
}

fn strip_extension<'a>(name: &'a str, extension: &str) -> Option<&'a str> {
    name.strip_suffix(extension).filter(|stem| !stem.is_empty())
}

/// Разобрать и проверить цель предложения: ровно один из трёх видов кабинета,
/// каждый сегмент — безопасный сегмент пути. Цель проверяется как строка; диск
/// смотрит [`resolve_proposal_target`].
pub fn parse_proposal_target(target: &str) -> Result<ParsedProposalTarget, Fault> {
    let Some(inner) = CABINET_PREFIXES.iter().find_map(|prefix| target.strip_prefix(prefix)) else {
        return Err(Fault::new(format!("Цель {target} вне кабинета проекта: допустимы только .burnex/widgets/<id>.tsx, .burnex/dashboards/<id>.yml и файл внутри .burnex/plugins/<id>/")));
    };
    let segments: Vec<String> = inner.split('/').map(str::to_string).collect();
    if segments.iter().any(|segment| !is_safe_segment(segment)) {
        return Err(Fault::new(format!("Цель {target} несёт недопустимый сегмент пути")));
    }
    let found = match segments.as_slice() {
        [dir, name] if dir == "widgets" => strip_extension(name, ".tsx").map(|id| (ProposalTargetKind::Widget, id.to_string())),
        [dir, name] if dir == "dashboards" => strip_extension(name, ".yml").map(|id| (ProposalTargetKind::Dashboard, id.to_string())),
        [dir, id, _, ..] if dir == "plugins" => Some((ProposalTargetKind::Plugin, id.clone())),
        _ => None,
    };
    match found {
        Some((kind, id)) => Ok(ParsedProposalTarget { kind, segments, id }),
        None => Err(Fault::new(format!(
            "Цель {target} не считается ни виджетом (.burnex/widgets/<id>.tsx, непосредственно в каталоге), ни дашбордом (.burnex/dashboards/<id>.yml, непосредственно в каталоге), ни файлом плагина (.burnex/plugins/<id>/…, на любой глубине)"
        ))),
    }
}

/// `<id>` записи — момент постановки первым, чтобы сортировка имён файлов была
/// порядком очереди, и цель вторым, чтобы каталог читался `ls`.
pub fn build_proposal_id(now_ms: i64, target: &str) -> Result<String, Fault> {
    let mut parts = parse_proposal_target(target)?.segments;
    if let Some(last) = parts.last_mut()
        && let Some(dot) = last.rfind('.').filter(|dot| *dot > 0)
    {
        last.truncate(dot);
    }
    Ok(format!("{}Z-{}", iso_millis(now_ms)[..19].replace(':', "-"), parts.join("-")))
}

pub fn proposals_dir_path(project: &Path) -> PathBuf {
    cabinet_dir(project).join("proposals")
}

fn proposal_record_path(project: &Path, id: &str) -> PathBuf {
    proposals_dir_path(project).join(format!("{id}.json"))
}

/// Форма файла записи на диске: неразбираемый файл — негодная запись, не отказ чтения каталога целиком.
fn record_shape() -> Shape {
    let fingerprint = record(vec![required("mtimeMs", Shape::Number { min_zero: false }), required("size", Shape::Number { min_zero: false })]);
    let origin = record(vec![optional("run", text()), optional("job", text()), optional("step", text())]);
    record(vec![
        required("id", zod::filled()),
        required("target", zod::filled()),
        required("action", Shape::Either(vec![Shape::OneOf(&["create"]), Shape::OneOf(&["update"])])),
        required("content", text()),
        optional("reason", text()),
        required("origin", origin),
        required("baseFingerprint", Shape::Either(vec![fingerprint, Shape::Null])),
        required("state", Shape::Either(vec![Shape::OneOf(&["pending"]), Shape::OneOf(&["accepted"]), Shape::OneOf(&["rejected"])])),
        required("createdAt", text()),
        optional("decidedAt", text()),
    ])
}

/// Очередь проекта: годные записи по порядку идентификаторов и негодные файлы по именам.
#[derive(Debug, Clone, Default)]
pub struct ProposalsRead {
    /// Записи — объекты JSON в порядке ключей схемы.
    pub records: Vec<Value>,
    /// Негодные файлы: `{ file, reason }`.
    pub invalid: Vec<Value>,
}

/// Имена файлов записей верхнего уровня каталога очереди, по порядку.
pub(crate) fn list_proposal_files(dir: &Path) -> Option<Vec<String>> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_file()))
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| name.ends_with(".json"))
        .collect();
    names.sort_by(|left, right| js_cmp(left, right));
    Some(names)
}

/// Прочитать очередь предложений проекта. Файл, не разбираемый как запись, не
/// отказывает чтению целиком и не стирается — он идёт в негодные по имени.
pub fn read_proposals_dir(project: &Path) -> Result<ProposalsRead> {
    let dir = proposals_dir_path(project);
    let shape = record_shape();
    let mut read = ProposalsRead::default();
    for file in list_proposal_files(&dir).unwrap_or_default() {
        let path = dir.join(&file);
        let text = crate::text::read_text(&path).map_err(|error| anyhow::anyhow!("Error: {}", burnex_base::io_message(&error, "open", &path.to_string_lossy())))?;
        let raw: Value = match serde_json::from_str(&text) {
            Ok(raw) => raw,
            Err(error) => {
                read.invalid.push(json!({ "file": file, "reason": format!("не разбирается как JSON: {error}") }));
                continue;
            }
        };
        match zod::parse(&shape, &raw) {
            Ok(parsed) => read.records.push(parsed),
            Err(messages) => read.invalid.push(json!({ "file": file, "reason": format!("не соответствует формату записи очереди: {}", messages[0]) })),
        }
    }
    read.records.sort_by(|left, right| js_cmp(left["id"].as_str().unwrap_or_default(), right["id"].as_str().unwrap_or_default()));
    Ok(read)
}

pub fn find_proposal(project: &Path, id: &str) -> Result<Option<Value>> {
    Ok(read_proposals_dir(project)?.records.into_iter().find(|record| record["id"] == id))
}

/// Ближайший существующий предок пути, приведённый к реальному, плюс хвост,
/// которого ещё нет на диске. Символическая ссылка среди существующих предков
/// остаётся пойманной: реальный путь у неё — путь цели ссылки.
fn real_with_missing_tail(path: &Path) -> Result<PathBuf> {
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    let mut current = path.to_path_buf();
    while !current.exists() {
        let (Some(name), Some(parent)) = (current.file_name(), current.parent()) else { break };
        tail.push(name.to_os_string());
        current = parent.to_path_buf();
    }
    let mut real = current.canonicalize().map_err(|error| anyhow::anyhow!("Error: {}: {error}, realpath '{}'", crate::text::errno_name(&error), current.display()))?;
    real.extend(tail.iter().rev());
    Ok(real)
}

/// Цель, приведённая к пути на диске.
#[derive(Debug, Clone)]
pub struct ResolvedTarget {
    pub absolute_path: PathBuf,
    /// `update`, если файл цели уже есть, иначе `create`.
    pub action: &'static str,
    /// Отпечаток файла цели: `{ mtimeMs, size }` либо `null`, если файла нет.
    pub fingerprint: Value,
}

/// Отпечаток файла — время правки тем же числом, что `Stats.mtimeMs` у Node, и размер.
pub(crate) fn mtime_ms(meta: &std::fs::Metadata) -> f64 {
    meta.mtime() as f64 * 1e3 + meta.mtime_nsec() as f64 / 1e6
}

fn fingerprint_of(path: &Path) -> Value {
    match std::fs::metadata(path) {
        Ok(meta) => json!({ "mtimeMs": json_number(mtime_ms(&meta)), "size": meta.len() }),
        Err(_) => Value::Null,
    }
}

fn fingerprints_equal(left: &Value, right: &Value) -> bool {
    if left.is_null() || right.is_null() {
        return left.is_null() && right.is_null();
    }
    left["mtimeMs"].as_f64() == right["mtimeMs"].as_f64() && left["size"].as_f64() == right["size"].as_f64()
}

/// Проверить цель и привести к пути на диске: разбор строки плюс приведение к
/// реальному пути с проверкой вложенности в каталог кабинета — выход по
/// символической ссылке ловит сравнение реальных путей.
pub fn resolve_proposal_target(project: &Path, target: &str) -> Result<ResolvedTarget> {
    let parsed = parse_proposal_target(target)?;
    let cabinet = cabinet_dir(project);
    let cabinet_real = real_with_missing_tail(&cabinet)?;
    let mut absolute_path = cabinet.clone();
    absolute_path.extend(&parsed.segments);
    let real = real_with_missing_tail(&absolute_path)?;
    if real != cabinet_real && !real.starts_with(&cabinet_real) {
        return Err(Fault::new(format!("Цель {target} ведёт за пределы кабинета проекта (символическая ссылка?)")).into());
    }
    let exists = absolute_path.exists();
    let fingerprint = if exists { fingerprint_of(&absolute_path) } else { Value::Null };
    Ok(ResolvedTarget { absolute_path, action: if exists { "update" } else { "create" }, fingerprint })
}

#[derive(Debug, Clone, Default)]
pub struct ProposeInput {
    pub target: String,
    pub content: String,
    pub reason: Option<String>,
    pub origin: ProposalOrigin,
    /// Момент постановки; без него — текущее время.
    pub now_ms: Option<i64>,
}

/// Замена файла целиком с правами записи журнала; отказ называет файл.
fn atomic_write(path: &Path, content: &str) -> Result<(), Fault> {
    burnex_journal::atomic_write(path, content).map_err(|error| {
        let cause = error.root_cause().to_string();
        Fault::new(format!("Не удалось записать {}: {cause}", path.display())).file(Some(&path.to_string_lossy()))
    })
}

fn write_record(project: &Path, record: &Value) -> Result<(), Fault> {
    let id = record["id"].as_str().unwrap_or_default();
    atomic_write(&proposal_record_path(project, id), &format!("{}\n", serde_json::to_string_pretty(record).unwrap_or_default()))
}

fn make_dirs(dir: &Path) -> Result<()> {
    std::fs::create_dir_all(dir).map_err(|error| anyhow::anyhow!("Error: {}: {error}, mkdir '{}'", crate::text::errno_name(&error), dir.display()))
}

/// Свободный `<id>`: штамп момента в имени — до секунды, и два предложения
/// одной цели в пределах секунды разводит суффикс `-2`, `-3`.
fn free_proposal_id(project: &Path, base: String) -> String {
    if !proposal_record_path(project, &base).exists() {
        return base;
    }
    (2..).map(|next| format!("{base}-{next}")).find(|candidate| !proposal_record_path(project, candidate).exists()).unwrap_or(base)
}

/// Поставить предложение в очередь. Отказ (недопустимая цель, предел
/// содержимого, повтор отклонённого) не создаёт ни одного файла.
pub fn propose_entry(project: &Path, input: &ProposeInput) -> Result<Value> {
    check_proposal_content_size(&input.content)?;
    let resolved = resolve_proposal_target(project, &input.target)?;
    // Отклонённое не предлагается заново: сравнение — по цели и содержимому, причина у агента каждый раз своя.
    let repeated = read_proposals_dir(project)?.records.into_iter().find(|record| record["state"] == "rejected" && record["target"] == input.target.as_str() && record["content"] == input.content.as_str());
    if let Some(repeated) = repeated {
        return Err(Fault::new(format!("Это предложение повторяет уже отклонённую запись {} — цель и содержимое совпадают", repeated["id"].as_str().unwrap_or_default())).into());
    }
    let now = input.now_ms.unwrap_or_else(now_ms);
    make_dirs(&proposals_dir_path(project))?;
    let id = free_proposal_id(project, build_proposal_id(now, &input.target)?);
    let mut origin = Map::new();
    for (key, value) in [("run", &input.origin.run), ("job", &input.origin.job), ("step", &input.origin.step)] {
        if let Some(value) = value {
            origin.insert(key.to_string(), json!(value));
        }
    }
    let mut record = Map::new();
    record.insert("id".into(), json!(id));
    record.insert("target".into(), json!(input.target));
    record.insert("action".into(), json!(resolved.action));
    record.insert("content".into(), json!(input.content));
    if let Some(reason) = &input.reason {
        record.insert("reason".into(), json!(reason));
    }
    record.insert("origin".into(), Value::Object(origin));
    record.insert("baseFingerprint".into(), resolved.fingerprint);
    record.insert("state".into(), json!("pending"));
    record.insert("createdAt".into(), json!(iso_millis(now)));
    let record = Value::Object(record);
    write_record(project, &record)?;
    Ok(record)
}

fn pending_record(project: &Path, id: &str) -> Result<Value> {
    let Some(record) = find_proposal(project, id)? else {
        return Err(Fault::new(format!("Запись очереди {id} не найдена")).into());
    };
    if record["state"] != "pending" {
        return Err(Fault::new(format!("Запись {id} уже решена ({}) — решить её повторно нельзя", record["state"].as_str().unwrap_or_default())).into());
    }
    Ok(record)
}

fn decided(mut record: Value, state: &str, now: Option<i64>) -> Value {
    record["state"] = json!(state);
    record["decidedAt"] = json!(iso_millis(now.unwrap_or_else(now_ms)));
    record
}

/// Отклонить запись: перевести в `rejected` с моментом решения, цель не трогать.
pub fn reject_proposal(project: &Path, id: &str, now: Option<i64>) -> Result<Value> {
    let record = decided(pending_record(project, id)?, "rejected", now);
    write_record(project, &record)?;
    Ok(record)
}

/// Принять запись: сверить отпечаток цели с диском и при совпадении записать
/// цель атомарной заменой. Расхождение отпечатка — отказ, запись остаётся открытой.
pub fn accept_proposal(project: &Path, id: &str, now: Option<i64>) -> Result<Value> {
    let record = pending_record(project, id)?;
    let target = record["target"].as_str().unwrap_or_default();
    let resolved = resolve_proposal_target(project, target)?;
    if !fingerprints_equal(&record["baseFingerprint"], &resolved.fingerprint) {
        return Err(Fault::new(format!("Файл цели {target} изменился с момента предложения — принятие отменено, запись осталась открытой")).into());
    }
    if let Some(parent) = resolved.absolute_path.parent() {
        make_dirs(parent)?;
    }
    atomic_write(&resolved.absolute_path, record["content"].as_str().unwrap_or_default())?;
    let record = decided(record, "accepted", now);
    write_record(project, &record)?;
    Ok(record)
}

/// Режим `direct`: записать цель немедленно теми же проверками пути и той же
/// атомарной заменой, не создавая записи очереди вовсе.
pub fn write_proposal_target_direct(project: &Path, target: &str, content: &str) -> Result<PathBuf> {
    check_proposal_content_size(content)?;
    let resolved = resolve_proposal_target(project, target)?;
    if let Some(parent) = resolved.absolute_path.parent() {
        make_dirs(parent)?;
    }
    atomic_write(&resolved.absolute_path, content)?;
    Ok(resolved.absolute_path)
}
