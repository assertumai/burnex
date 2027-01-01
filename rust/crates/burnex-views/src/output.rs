//! Файл журнала и вывод шага (`GET /api/file`, `GET /api/step-output`) —
//! `src/parts/ui/file.ts`, `stepOutput.ts`, `reviewLayout.ts`.

use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};

use crate::reader::{Paths, dir_names, find_step_dir, is_run_alive, list_loop_passes, put};

/// Потолок отдачи одного ответа.
pub const MAX_FILE_BYTES: u64 = 1024 * 1024;

/// Отбросить обрубок многобайтового символа: у хвоста — в начале окна, у головы — в конце.
fn trim_partial_utf8(buffer: &[u8], tail: bool) -> &[u8] {
    if tail {
        let start = buffer.iter().position(|byte| byte & 0xc0 != 0x80).unwrap_or(buffer.len());
        return &buffer[start..];
    }
    for back in 1..=3.min(buffer.len()) {
        let lead = buffer[buffer.len() - back];
        if lead & 0xc0 == 0x80 {
            continue;
        }
        let expected = if lead < 0x80 { 1 } else if lead < 0xe0 { 2 } else if lead < 0xf0 { 3 } else { 4 };
        return if expected > back { &buffer[..buffer.len() - back] } else { buffer };
    }
    buffer
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// До `length` байт файла от `start`.
fn read_slice(path: &Path, start: u64, length: u64) -> std::io::Result<Vec<u8>> {
    let mut file = File::open(path)?;
    file.seek(SeekFrom::Start(start))?;
    let mut buffer = Vec::with_capacity(length as usize);
    file.take(length).read_to_end(&mut buffer)?;
    Ok(buffer)
}

/// Лексически нормализованный путь внутри каталога прогона (`path.resolve`).
fn resolve_inside(run_dir: &Path, requested: &str) -> Result<PathBuf, String> {
    if requested.starts_with('/') {
        return Err("Journal file path must be relative".to_string());
    }
    let root: Vec<String> = run_dir.to_string_lossy().split('/').filter(|part| !part.is_empty()).map(str::to_string).collect();
    let mut target = root.clone();
    for part in requested.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                target.pop();
            }
            part => target.push(part.to_string()),
        }
    }
    if target.len() < root.len() || target[..root.len()] != root[..] {
        return Err("Path leads outside the run directory".to_string());
    }
    Ok(PathBuf::from(format!("/{}", target.join("/"))))
}

/// Файл журнала не больше потолка; `tail` — какой конец крупного файла отдать.
pub fn read_journal_file(run_dir: &Path, requested: &str, tail: bool) -> Result<Value, (u16, String)> {
    let target = resolve_inside(run_dir, requested).map_err(|message| (400, message))?;
    let unreadable = |_| (404, "File cannot be read".to_string());
    // Лексической проверки мало: шаг мог положить в каталог прогона ссылку наружу.
    let target = target.canonicalize().map_err(unreadable)?;
    if !target.starts_with(run_dir.canonicalize().map_err(unreadable)?) {
        return Err((400, "Path leads outside the run directory".to_string()));
    }
    let bytes = fs::metadata(&target).map_err(unreadable)?.len();
    if bytes <= MAX_FILE_BYTES {
        let content = fs::read(&target).map_err(unreadable)?;
        return Ok(json!({ "path": requested, "bytes": bytes, "content": text(&content), "truncated": false, "side": "head" }));
    }
    let mut window = read_slice(&target, if tail { bytes - MAX_FILE_BYTES } else { 0 }, MAX_FILE_BYTES).map_err(unreadable)?;
    // Node читает в буфер потолочного размера: недочитанный остаток — нули.
    window.resize(MAX_FILE_BYTES as usize, 0);
    Ok(json!({ "path": requested, "bytes": bytes, "content": text(trim_partial_utf8(&window, tail)), "truncated": true, "side": if tail { "tail" } else { "head" } }))
}

/// Параметры адреса вывода шага.
#[derive(Debug, Default, Clone)]
pub struct StepOutputQuery {
    pub attempt: Option<u64>,
    pub pass: Option<u64>,
    pub participant: Option<String>,
    pub round: Option<u64>,
    pub thread: Option<String>,
    pub stdout_offset: Option<u64>,
    pub stderr_offset: Option<u64>,
}

/// Каталог вызова участника шага `review`.
pub fn participant_dir(step_dir: &Path, participant: &str) -> PathBuf {
    step_dir.join("participants").join(participant)
}

pub fn reply_dir(step_dir: &Path, participant: &str, round: u64) -> PathBuf {
    participant_dir(step_dir, participant).join("rounds").join(round.to_string())
}

pub fn thread_turn_dir(step_dir: &Path, participant: &str, thread: &str, round: u64) -> PathBuf {
    participant_dir(step_dir, participant).join(thread).join("rounds").join(round.to_string())
}

/// Номер попытки из имени `stdout.log`, `stderr.3.log`.
fn attempt_of(name: &str) -> Option<u64> {
    let rest = name.strip_prefix("stdout").or_else(|| name.strip_prefix("stderr"))?.strip_suffix(".log")?;
    if rest.is_empty() {
        return Some(1);
    }
    let digits = rest.strip_prefix('.')?;
    (!digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit())).then(|| digits.parse().ok())?
}

struct Chunk {
    value: Map<String, Value>,
    unread: bool,
}

fn chunk(exists: bool, content: String, bytes: u64, offset: u64, truncated_from: Option<u64>) -> Chunk {
    let mut value = Map::new();
    value.insert("exists".into(), json!(exists));
    value.insert("content".into(), json!(content));
    value.insert("bytes".into(), json!(bytes));
    value.insert("offset".into(), json!(offset));
    value.insert("truncated".into(), json!(truncated_from.is_some()));
    put(&mut value, "truncatedFrom", truncated_from.map(Value::from));
    value.insert("restarted".into(), json!(false));
    Chunk { value, unread: offset < bytes }
}

/// Дописанное после смещения, не больше потолка, по границам символов.
fn read_appended(path: &Path, requested: u64) -> std::io::Result<Chunk> {
    if !path.exists() {
        return Ok(chunk(false, String::new(), 0, 0, None));
    }
    let bytes = fs::metadata(path)?.len();
    if requested > bytes {
        let mut again = read_appended(path, 0)?;
        again.value.insert("restarted".into(), json!(true));
        return Ok(again);
    }
    if requested == 0 && bytes > MAX_FILE_BYTES {
        let start = bytes - MAX_FILE_BYTES;
        let window = read_slice(path, start, MAX_FILE_BYTES)?;
        let from_start = trim_partial_utf8(&window, true);
        let shown = trim_partial_utf8(from_start, false);
        let begin = start + (window.len() - from_start.len()) as u64;
        return Ok(chunk(true, text(shown), bytes, begin + shown.len() as u64, Some(begin)));
    }
    let length = (bytes - requested).min(MAX_FILE_BYTES);
    if length == 0 {
        return Ok(chunk(true, String::new(), bytes, requested, None));
    }
    let slice = read_slice(path, requested, length)?;
    let trimmed = trim_partial_utf8(&slice, false);
    Ok(chunk(true, text(trimmed), bytes, requested + trimmed.len() as u64, None))
}

/// Вывод шага по логическому адресу.
pub fn read_step_output(paths: &Paths, job: &str, step: &str, query: &StepOutputQuery) -> std::io::Result<Value> {
    let passes = list_loop_passes(paths, job);
    let last_pass = passes.last().copied();
    if query.pass.is_some() && last_pass.is_none() {
        return Ok(json!({ "attempts": [], "done": !is_run_alive(paths) }));
    }
    let pass = last_pass.map(|last| query.pass.unwrap_or(last));
    let past_pass = pass.zip(last_pass).is_some_and(|(pass, last)| pass < last);
    let empty = || json!({ "attempts": [], "done": past_pass || !is_run_alive(paths) });

    let Some(step_dir) = find_step_dir(paths, job, step, pass) else { return Ok(empty()) };
    let dir = match (&query.participant, query.round, &query.thread) {
        (None, _, _) => step_dir,
        (Some(participant), None, _) => participant_dir(&step_dir, participant),
        (Some(participant), Some(round), None) => reply_dir(&step_dir, participant, round),
        (Some(participant), Some(round), Some(thread)) => thread_turn_dir(&step_dir, participant, thread, round),
    };
    if !dir.exists() {
        return Ok(empty());
    }
    let mut attempts: Vec<u64> = fs::read_dir(&dir)?.flatten().filter_map(|entry| attempt_of(&entry.file_name().to_string_lossy())).collect();
    attempts.sort_unstable();
    attempts.dedup();
    let Some(last_attempt) = attempts.last().copied() else { return Ok(empty()) };
    let attempt = query.attempt.filter(|wanted| attempts.contains(wanted)).unwrap_or(last_attempt);
    let suffix = if attempt == 1 { String::new() } else { format!(".{attempt}") };

    let stdout = query.stdout_offset.map(|offset| read_appended(&dir.join(format!("stdout{suffix}.log")), offset)).transpose()?;
    let stderr = query.stderr_offset.map(|offset| read_appended(&dir.join(format!("stderr{suffix}.log")), offset)).transpose()?;
    let writing = !dir.join("step.json").exists() && attempt == last_attempt && !past_pass && is_run_alive(paths);
    let unread = |chunk: &Option<Chunk>| chunk.as_ref().is_some_and(|chunk| chunk.unread);

    let mut out = Map::new();
    out.insert("attempts".into(), json!(attempts));
    out.insert("attempt".into(), json!(attempt));
    put(&mut out, "pass", pass.map(Value::from));
    out.insert("done".into(), json!(!writing && !unread(&stdout) && !unread(&stderr)));
    put(&mut out, "stdout", stdout.map(|chunk| Value::Object(chunk.value)));
    put(&mut out, "stderr", stderr.map(|chunk| Value::Object(chunk.value)));
    Ok(Value::Object(out))
}

/// Имена подкаталогов по возрастанию.
pub fn list_dirs(dir: &Path) -> Vec<String> {
    dir_names(dir).into_iter().filter(|name| fs::symlink_metadata(dir.join(name)).is_ok_and(|meta| meta.is_dir())).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_link_does_not_lead_outside_the_run() {
        let base = tempfile::tempdir().unwrap();
        let run = base.path().join("run");
        fs::create_dir(&run).unwrap();
        fs::write(base.path().join("secret"), "чужое").unwrap();
        fs::write(run.join("stdout.log"), "своё").unwrap();
        for (target, link) in [("../secret", "file"), ("..", "dir"), ("stdout.log", "own")] {
            std::os::unix::fs::symlink(target, run.join(link)).unwrap();
        }
        let read = |path: &str| read_journal_file(&run, path, true);
        assert_eq!(read("file").unwrap_err().0, 400);
        assert_eq!(read("dir/secret").unwrap_err().0, 400);
        assert_eq!(read("absent").unwrap_err().0, 404);
        assert_eq!(read("own").unwrap()["content"], "своё");
    }
}
