//! Источник знания по объявленной практике: встроенный каталог файлов либо
//! внешняя команда (`src/parts/pipeline/domain/knowledge/source.ts`).

use std::io::{Read, Write};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::Result;
use burnex_base::Fault;
use burnex_base::units::json_number;
use burnex_document::config::typed::Knowledge;
use serde_json::{Map, Value, json};

use crate::fs::{FsKnowledgeSource, FsSourceOptions, render_index};
use crate::text::{estimate_tokens, js_trim, utf16_head};
use crate::types::{
    CheckResponse, Entry, IndexEntry, KnowledgeSource, Selector, WriteRequest, WriteResponse, check_response_from, check_response_shape, entry_from, index_entry_from, index_response_shape,
    select_response_shape, write_response_from, write_response_shape,
};
use crate::zod::{self, Shape};

/// Собрать источник знания по объявленной практике. Практика не объявлена —
/// источника нет, и это законное состояние: ошибку даёт вызывающий, который
/// знает, что именно потребовало источника.
///
/// `root` — корень дерева, по которому идут отбор и проверка: у работы в режиме
/// `worktree` это её копия, а не каталог запуска.
pub fn create_knowledge_source(knowledge: &Knowledge, root: &str, spec_dir: Option<&str>, now: Option<i64>) -> Result<Option<Box<dyn KnowledgeSource>>, Fault> {
    match knowledge.provider.as_deref() {
        None => Ok(None),
        Some("fs") => {
            let Some(dir) = &knowledge.dir else {
                return Err(Fault::new("Встроенный источник знания объявлен без каталога").at(Some("project.knowledge.dir")));
            };
            Ok(Some(Box::new(FsKnowledgeSource::new(FsSourceOptions {
                root: root.to_string(),
                dir: dir.clone(),
                spec_dir: spec_dir.map(str::to_string),
                index_max_tokens: knowledge.index_max_tokens.0,
                spec_index_max_tokens: knowledge.spec_index_max_tokens.0,
                unit_max_tokens: knowledge.unit_max_tokens.0,
                stale_after_ms: knowledge.stale_after_ms.0,
                now,
            }))))
        }
        Some(_) => {
            let Some(command) = &knowledge.command else {
                return Err(Fault::new("Источник знания cmd объявлен без команды").at(Some("project.knowledge.command")));
            };
            Ok(Some(Box::new(CommandKnowledgeSource { command: command.clone(), cwd: root.to_string(), timeout_ms: knowledge.timeout_ms.0 })))
        }
    }
}

/// Источник за внешней командой. Глагол — первый аргумент, запрос JSON на
/// стандартном вводе, ответ JSON на стандартном выводе. Запускается движком, а
/// не агентом: права шага на источник не распространяются.
struct CommandKnowledgeSource {
    command: String,
    cwd: String,
    timeout_ms: f64,
}

/// Исход запуска: код возврата (`None` — убит сигналом), вывод и ошибки.
struct Finished {
    code: Option<i32>,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

impl CommandKnowledgeSource {
    /// Запустить команду оболочкой и дождаться её в пределах отведённого времени; `None` — время вышло.
    fn spawn(&self, verb: &str, input: &str) -> std::io::Result<Option<Finished>> {
        let mut child = Command::new("/bin/sh").arg("-c").arg(format!("{} {verb}", self.command)).current_dir(&self.cwd).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
        let mut stdin = child.stdin.take();
        let input = input.to_string();
        let feeder = std::thread::spawn(move || {
            // Источник вправе не читать запрос: закрытый им ввод — не отказ.
            if let Some(stdin) = stdin.as_mut() {
                let _ = stdin.write_all(input.as_bytes());
            }
        });
        let drain = |stream: Option<Box<dyn Read + Send>>| {
            std::thread::spawn(move || {
                let mut bytes = Vec::new();
                if let Some(mut stream) = stream {
                    let _ = stream.read_to_end(&mut bytes);
                }
                bytes
            })
        };
        let stdout = drain(child.stdout.take().map(|stream| Box::new(stream) as Box<dyn Read + Send>));
        let stderr = drain(child.stderr.take().map(|stream| Box::new(stream) as Box<dyn Read + Send>));
        let deadline = Instant::now() + Duration::from_millis(self.timeout_ms.max(0.0) as u64);
        let status = loop {
            if let Some(status) = child.try_wait()? {
                break status;
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                return Ok(None);
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        let _ = feeder.join();
        Ok(Some(Finished { code: status.code(), stdout: stdout.join().unwrap_or_default(), stderr: stderr.join().unwrap_or_default() }))
    }

    fn call(&self, verb: &str, request: &Value, shape: &Shape) -> Result<Value, Fault> {
        let name = format!("{} {verb}", self.command);
        let finished = match self.spawn(verb, &request.to_string()) {
            Ok(Some(finished)) => finished,
            Ok(None) => return Err(Fault::new(format!("Источник знания не ответил за отведённое время: {name}")).hint("Поднимите project.knowledge.timeout или ускорьте источник")),
            Err(error) => return Err(Fault::new(format!("Источник знания не запустился: {error}"))),
        };
        if finished.code != Some(0) {
            // Отказ источника — отказ шага: пустой контекст здесь был бы хуже отказа.
            let code = finished.code.map_or("неизвестно".to_string(), |code| code.to_string());
            let fault = Fault::new(format!("Источник знания завершился кодом {code}: {name}"));
            let stderr = String::from_utf8_lossy(&finished.stderr);
            let detail = js_trim(&stderr);
            return Err(if detail.is_empty() { fault } else { fault.hint(utf16_head(detail, 400)) });
        }
        let payload: Value = serde_json::from_slice(&finished.stdout).map_err(|_| Fault::new(format!("Источник знания отдал не JSON: {name}")))?;
        zod::parse(shape, &payload).map_err(|messages| Fault::new(format!("Ответ источника знания не соответствует контракту: {name}")).hint(zod::hint(&messages)))
    }
}

impl KnowledgeSource for CommandKnowledgeSource {
    fn index(&self) -> Result<Vec<IndexEntry>> {
        let response = self.call("index", &json!({}), &index_response_shape())?;
        Ok(response["entries"].as_array().into_iter().flatten().map(index_entry_from).collect())
    }

    fn select(&self, selector: &Selector) -> Result<Vec<Entry>> {
        let (key, names, budget) = match selector {
            Selector::Index => {
                // Оглавление — отдельный глагол контракта, а не поле запроса `select`.
                let text = render_index(&self.index()?);
                let tokens = estimate_tokens(&text);
                return Ok(vec![Entry { id: "index".into(), title: "Оглавление знания".into(), path: None, text: Some(text), tokens }]);
            }
            Selector::Scope { scope, budget } => ("scope", scope, budget),
            Selector::Id { id, budget } => ("id", id, budget),
        };
        let mut request = Map::new();
        request.insert(key.to_string(), json!(names));
        if let Some(budget) = budget {
            request.insert("budget".to_string(), json_number(*budget));
        }
        let response = self.call("select", &Value::Object(request), &select_response_shape())?;
        Ok(response["entries"].as_array().into_iter().flatten().map(entry_from).collect())
    }

    fn check(&self, record: bool) -> Result<CheckResponse> {
        // Чем `record` оборачивается за внешней командой — дело источника; контракт лишь передаёт запрос дальше.
        let request = if record { json!({ "record": true }) } else { json!({}) };
        Ok(check_response_from(&self.call("check", &request, &check_response_shape())?))
    }

    fn write(&self, request: &WriteRequest) -> Result<WriteResponse> {
        Ok(write_response_from(&self.call("write", &request.to_json(), &write_response_shape())?))
    }
}
