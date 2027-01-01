//! Файл очереди как файл (`backlog/file.ts`): чтение и разбор с приложенным
//! путём, запись, сохраняющая режим доступа, сведение чужого текста к
//! однострочной причине и проставление исхода пункту.

use std::fs;
use std::io::ErrorKind;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use crate::edit::with_fields;
use crate::lock::{LockWait, with_backlog_lock};
use crate::parse::{Entry, parse};
use crate::text::{Fail, Kind, Res, dirname, flatten, join, read_text, utf16_len};

/// Длина причины отказа, после которой она урезается.
pub const REASON_LIMIT: usize = 500;

pub fn read_backlog_file(path: &str) -> Res<String> {
    read_text(path).map_err(|error| match error.kind() {
        ErrorKind::NotFound => Fail::new(format!("Файл очереди не найден: {path}")).file(path).kind(Kind::Missing),
        _ => Fail::new(format!("Не удалось прочитать файл очереди: {}", burnex_base::io_message(&error, "open", path))).file(path),
    })
}

/// Разбор с приложенным путём: разборщик сам о файле ничего не знает.
pub fn parse_backlog_file(path: &str, text: &str) -> Res<Vec<Entry>> {
    parse(text).map_err(|error| error.file(path))
}

/// Файл решённых пунктов рядом с очередью.
pub fn archived_path_for(file: &str) -> String {
    join(dirname(file), "archived.md")
}

/// Пункты соседнего `archived.md`. Нет файла — пустой архив; неразбираемый —
/// отказ с путём архива, а не пустота.
pub fn read_archived_entries(file: &str) -> Res<Vec<Entry>> {
    let path = archived_path_for(file);
    match read_text(&path) {
        Ok(text) => parse_backlog_file(&path, &text),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(Fail::new(format!("Не удалось прочитать архив очереди: {}", burnex_base::io_message(&error, "open", &path))).file(&path)),
    }
}

/// Записать файл очереди, сохранив его исходный режим доступа: запись подменяет
/// файл временным с режимом `0o600`.
pub fn write_backlog_file(path: &str, content: &str) -> Res<()> {
    let mode = fs::metadata(path).ok().map(|meta| meta.permissions().mode() & 0o777);
    burnex_journal::atomic_write(Path::new(path), content).map_err(|error| Fail::new(format!("{error:#}")).kind(Kind::Internal))?;
    if let Some(mode) = mode {
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).map_err(|error| Fail::new(burnex_base::io_message(&error, "chmod", path)).kind(Kind::Internal))?;
    }
    Ok(())
}

/// Первые `units` единиц UTF-16 строки; половина суррогатной пары на границе —
/// знак замены, каким её записал бы Node.
fn utf16_prefix(text: &str, units: usize) -> String {
    let mut out = String::new();
    let mut taken = 0;
    for symbol in text.chars() {
        if taken + symbol.len_utf16() > units {
            if taken < units {
                out.push('\u{fffd}');
            }
            break;
        }
        taken += symbol.len_utf16();
        out.push(symbol);
    }
    out
}

/// Свести чужой текст к одной строке не длиннее `REASON_LIMIT`. Урезка идёт с
/// конца: причина, написанная для человека, начинается с сути.
pub fn one_line(value: &str) -> String {
    let flat = flatten(value);
    if utf16_len(&flat) <= REASON_LIMIT { flat } else { format!("{}…", utf16_prefix(&flat, REASON_LIMIT - 1)) }
}

/// Хвост чужого вывода в одну строку, не длиннее `limit`: у вывода упавшей
/// команды суть оседает в последних строках.
pub fn tail_line(value: &str, limit: usize) -> String {
    let flat = flatten(value);
    if limit <= 1 {
        return String::new();
    }
    let length = utf16_len(&flat);
    if length <= limit {
        return flat;
    }
    // Хвост в `limit - 1` единиц: с начала срезается всё лишнее.
    let mut skip = length - (limit - 1);
    let mut tail = String::new();
    for symbol in flat.chars() {
        if skip >= symbol.len_utf16() {
            skip -= symbol.len_utf16();
        } else if skip > 0 {
            skip = 0;
            tail.push('\u{fffd}');
        } else {
            tail.push(symbol);
        }
    }
    format!("…{tail}")
}

/// Исход попытки проставить пункту очереди его исход.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FinishOutcome {
    Set,
    AlreadyFinal,
    ForeignOwner,
}

fn is_final(entry: &Entry) -> bool {
    matches!(entry.data.status.as_str(), "done" | "failed")
}

/// Предикат «свой»: владелец пункта (`claimed_by`) — сам проставляющий либо его
/// предок по `resume`. Родство прогонов живёт в журнале, а очередь журнала не знает.
pub type IsOwn<'a> = &'a mut dyn FnMut(&str) -> Res<bool>;

/// Чужой владелец пункта — `claimed_by`, который `is_own` своим не признаёт, —
/// либо `None`: владельца нет, он свой, исход уже проставлен или пункта нет.
pub fn foreign_owner_of(file: &str, command: &str, slug: &str, is_own: IsOwn) -> Res<Option<String>> {
    with_backlog_lock(file, command, LockWait::default(), || {
        let entries = parse_backlog_file(file, &read_backlog_file(file)?)?;
        let Some(entry) = entries.iter().find(|entry| entry.slug == slug).filter(|entry| !is_final(entry)) else { return Ok(None) };
        match &entry.data.claimed_by {
            Some(claimed_by) if !is_own(claimed_by)? => Ok(Some(claimed_by.clone())),
            _ => Ok(None),
        }
    })
}

/// Проставить пункту исход (`done` либо `failed`), если он ещё не проставлен:
/// первый проставленный исход и есть окончательный. Отсутствующий пункт — отказ.
///
/// С `is_own` пункт, которым владеет чужой прогон, не правится; владелец
/// возвращается вторым значением. Пункт без `claimed_by` правится.
pub fn finish_item(file: &str, command: &str, slug: &str, status: &str, reason: Option<&str>, is_own: Option<IsOwn>) -> Res<(FinishOutcome, Option<String>)> {
    // Чтение, проверка исхода и запись — один цикл под lock'ом очереди.
    with_backlog_lock(file, command, LockWait::default(), || {
        let text = read_backlog_file(file)?;
        let entries = parse_backlog_file(file, &text)?;
        let Some(entry) = entries.iter().find(|entry| entry.slug == slug) else {
            return Err(Fail::new(format!("пункт «{slug}» в очереди не найден")).file(file).at(slug));
        };
        if is_final(entry) {
            return Ok((FinishOutcome::AlreadyFinal, None));
        }
        if let (Some(is_own), Some(claimed_by)) = (is_own, &entry.data.claimed_by)
            && !is_own(claimed_by)?
        {
            return Ok((FinishOutcome::ForeignOwner, Some(claimed_by.clone())));
        }
        let reason = one_line(reason.unwrap_or_default());
        let values: &[(&str, &str)] = if status == "failed" { &[("status", status), ("reason", &reason)] } else { &[("status", status)] };
        write_backlog_file(file, &with_fields(&text, slug, values)?)?;
        Ok((FinishOutcome::Set, None))
    })
}
