//! Бэкенды агентов: команда запуска и разбор потока вывода в общие события.
//! Перенос адаптеров `backends/claude`, `codex`, `cursor`, `copilot`, `antigravity`.

use std::path::Path;

use anyhow::{Result, bail};
use burnex_base::Fault;
use burnex_document::config::typed::BackendConfig;
use burnex_document::model::{McpServers, Permissions};
use burnex_document::packages::is_package_address;
use burnex_document::uses::AGENT_COMMAND;
use burnex_journal::clock::{iso, now_ms};
use burnex_manifest::split_address;
use serde_json::{Map, Value, json};

use crate::step::own_binary;

/// Разрешение, без которого агент в строгом режиме не опубликует данные работы.
const DATA_COMMAND_PERMISSION: &str = "Bash(burnex data *)";
/// Предел длины запроса, передаваемого аргументом запуска.
const MAX_ARG_BYTES: usize = 128 * 1024;

/// Что бэкенд умеет.
pub(crate) struct Caps {
    /// Продолжает диалог между вызовами.
    pub sessions: bool,
    /// Начинает диалог форком чужого, не трогая исходный.
    pub forks: bool,
    /// Идентификатор диалога выдаёт бэкенд, а не движок.
    pub backend_ids: bool,
    pub effort: bool,
    /// Применяет права при `enforce: strict`.
    pub strict: bool,
    /// Получает серверы MCP, объявленные шагом.
    pub mcp: bool,
    /// Как вызов получает структуру по схеме: флагом бэкенда (`native`) либо из текста ответа (`text`).
    pub schema: Option<&'static str>,
}

pub(crate) fn capabilities(name: &str, config: &BackendConfig) -> Caps {
    let sessions = name != "copilot" && config.sessions;
    let native = config.structured_output && matches!(name, "claude" | "codex" | "antigravity");
    // Схема claude входит в начало запроса: в сессии её держит движок, иначе смена схемы между ходами переписывала бы кеш.
    let schema = match (native, name) {
        (true, "claude") if sessions => Some("text"),
        (true, _) => Some("native"),
        (false, "codex") => None,
        (false, _) => Some("text"),
    };
    Caps { sessions, forks: sessions && matches!(name, "claude" | "codex"), backend_ids: name != "claude", effort: matches!(name, "claude" | "codex" | "antigravity") || is_package_address(name), strict: name == "claude" && config.strict_permissions, mcp: matches!(name, "claude" | "codex") && config.mcp, schema }
}

/// Подсказка отказа от строгих прав.
pub(crate) const STRICT_HINT: &str = "Снимите enforce: strict либо переведите шаг на бэкенд, объявляющий эту возможность";

/// Тариф, который codex просит у OpenAI: переменная `BURNEX_CODEX_SERVICE_TIER` записи бэкенда.
pub(crate) fn service_tier<'c>(name: &str, config: &'c BackendConfig) -> Result<&'c str, Fault> {
    let tier = config.env.get("BURNEX_CODEX_SERVICE_TIER").filter(|_| name == "codex").map_or("standard", String::as_str);
    if !["standard", "fast", "flex"].contains(&tier) {
        return Err(Fault::new(format!("BURNEX_CODEX_SERVICE_TIER: неизвестный тариф {tier}; допустимы standard, fast, flex")));
    }
    Ok(tier)
}

/// Режим доступа, который понимает бэкенд: `modes` — его словарь, пустой — режимов нет вовсе.
/// Права, которых он не применяет, — отказ: молча их потерять значило бы объявить границу, которой нет.
fn access_mode(name: &str, policy: Option<Permissions>, modes: &[&str]) -> Result<Option<String>, Fault> {
    let Some(policy) = policy else { return Ok(None) };
    let words = modes.join(", ");
    if name != "codex" {
        if policy.enforce.as_deref() == Some("strict") {
            return Err(Fault::new(format!("Бэкенд {name} не умеет применять enforce: strict")).hint(STRICT_HINT));
        }
        if let Some(mode) = policy.mode.as_ref().filter(|_| modes.is_empty()) {
            return Err(Fault::new(format!("Бэкенд {name} не применяет permissions.mode ({mode})")).hint(format!("{name} запускается с --allow-all и режимов доступа не знает; снимите mode")));
        }
        for (key, rules) in [("allow", &policy.allow), ("deny", &policy.deny)] {
            if rules.as_ref().is_some_and(|rules| !rules.is_empty()) {
                let why = if modes.is_empty() { format!("{name} запускается с --allow-all; снимите {key}") } else { format!("У {name} есть только permissions.mode ({words}); снимите {key}") };
                return Err(Fault::new(format!("Бэкенд {name} не применяет permissions.{key}")).hint(why));
            }
        }
    }
    match policy.mode {
        Some(mode) if !modes.contains(&mode.as_str()) => Err(Fault::new(format!("Бэкенд {name} не знает режима доступа {mode}")).hint(format!("Допустимые значения permissions.mode для {name}: {words}"))),
        mode => Ok(mode),
    }
}

/// Расход, пришедший записью потока: счётчики под именами журнала и, если есть, `pricing`.
pub(crate) struct Delta {
    pub usage: Map<String, Value>,
    /// Сообщение, которому принадлежит расход: одно сообщение приходит несколькими записями.
    pub message: Option<String>,
}

/// Итог вызова, как его сообщил бэкенд.
#[derive(Default)]
pub(crate) struct Outcome {
    pub text: Option<String>,
    /// Счётчики за весь вызов: заменяют накопленное по сообщениям.
    pub usage: Option<Map<String, Value>>,
    /// Цена диалога с его начала.
    pub session_cost_usd: Option<f64>,
    pub rate_limits: Option<Value>,
    pub refusal: Option<Refusal>,
    /// Отказы в правах: инструмент и его вход.
    pub denials: Vec<(String, Option<Value>)>,
    /// Структура по схеме, если бэкенд её выдал.
    pub structured: Option<Value>,
}

/// Запись потока бэкенда.
pub(crate) enum Event {
    Ignored,
    Unparsed(String),
    Init { data: Value, session: Option<String> },
    Tool { name: String, input: Value, usage: Option<Delta> },
    Usage(Delta),
    Result(Outcome),
    /// Строка ответа бэкенда, который пишет простым текстом.
    Text(String),
}

/// Команда запуска.
pub(crate) struct Launch {
    pub command: Vec<String>,
    /// Переменные, которые запуск добавляет окружению шага.
    pub env: Vec<(String, String)>,
    /// Вход процесса: запрос, если он не в аргументах.
    pub stdin: String,
}

pub(crate) fn launch(name: &str, config: &BackendConfig, invocation: &Invocation) -> Result<Launch> {
    let model = invocation.model.or(config.default_model.as_deref());
    // Агента пакета зовёт сам `burnex`: команду называет код в песочнице, ядро сверяет её с правами.
    let policy = effective_permissions(invocation.permissions, config.permissions.as_ref());
    if let Some((package, agent)) = split_address(name) {
        access_mode(name, policy, &[])?;
        let command = vec![own_binary(), AGENT_COMMAND.to_string(), package.to_string(), agent.to_string(), invocation.project.to_string_lossy().into_owned()];
        let call = json!({ "prompt": invocation.prompt, "model": model, "effort": invocation.effort, "session": invocation.session, "resume": invocation.resume, "scratch": invocation.scratch });
        return Ok(Launch { command, env: config.env.iter().map(|(name, value)| (name.clone(), value.clone())).collect(), stdin: call.to_string() });
    }
    let session = invocation.session.filter(|_| invocation.resume && config.sessions);
    let mut command = vec![config.command.clone()];
    let mut push = |items: &[&str]| command.extend(items.iter().map(|item| (*item).to_string()));
    let mut prompt_on_stdin = false;
    match name {
        "claude" => {
            let (command, env) = launch_claude(config, invocation);
            return Ok(Launch { command, env, stdin: invocation.prompt.to_string() });
        }
        "codex" => {
            push(&["exec"]);
            if let Some(session) = session {
                push(&["resume", session]);
            } else if let Some(source) = invocation.fork {
                push(&["fork", source]);
            }
            let tier = service_tier(name, config)?;
            // CLI может опустить запрошенный тариф, а фактический поток не сообщает.
            push(&["--json", "--skip-git-repo-check", "--ignore-user-config", "-c", &format!("service_tier={}", json!(match tier { "fast" => "priority", "flex" => "flex", _ => "default" }))]);
            // Priority для этой модели CLI отбрасывает, а GPT-6.2 не поддерживает Flex.
            if let Some(model) = model.filter(|model| tier == "fast" && *model == "gpt-5.4-mini" || tier == "flex" && ["gpt-6.2-astra", "gpt-6.2-sol"].contains(model)) {
                return Err(Fault::new(format!("BURNEX_CODEX_SERVICE_TIER: модель {model} не поддерживает тариф {tier} через Codex CLI")).into());
            }
            if let Some(model) = model {
                push(&["-m", model]);
            }
            if let Some(effort) = invocation.effort {
                push(&["-c", &format!("model_reasoning_effort={}", json!(effort))]);
            }
            if let Some(schema) = invocation.schema {
                push(&["--output-schema", &schema.to_string_lossy()]);
            }
            push(&["-c", "approval_policy=\"never\""]);
            // Из прав codex переводит только режим песочницы; allow, deny и enforce он не исполняет.
            if let Some(mode) = access_mode(name, policy, &["read-only", "workspace-write", "danger-full-access"])? {
                push(&["-c", &format!("sandbox_mode={}", json!(mode))]);
            }
            // Серверы шага — переопределениями `mcp_servers.<имя>.*`: флага с файлом серверов у `codex exec` нет.
            for (name, server) in invocation.mcp.into_iter().flatten().filter(|_| config.mcp) {
                let bare = !name.is_empty() && name.chars().all(|sign| sign.is_ascii_alphanumeric() || sign == '_' || sign == '-');
                let prefix = format!("mcp_servers.{}", if bare { name.clone() } else { json!(name).to_string() });
                let table = |entries: &Value| format!("{{ {} }}", entries.as_object().into_iter().flatten().map(|(key, value)| format!("{} = {value}", json!(key))).collect::<Vec<_>>().join(", "));
                let mut entries: Vec<(&str, String)> = Vec::new();
                if let Some(argv) = server["command"].as_array() {
                    entries.push(("command", argv.first().cloned().unwrap_or_else(|| json!("")).to_string()));
                    if argv.len() > 1 {
                        entries.push(("args", json!(argv[1..]).to_string()));
                    }
                    if server.get("env").is_some() {
                        entries.push(("env", table(&server["env"])));
                    }
                } else {
                    entries.push(("url", server["url"].to_string()));
                    if server.get("headers").is_some() {
                        entries.push(("http_headers", table(&server["headers"])));
                    }
                }
                for (key, value) in entries {
                    push(&["-c", &format!("{prefix}.{key}={value}")]);
                }
                // Объявленный сервер обещан шагу: без него codex обязан отказать.
                push(&["-c", &format!("{prefix}.required=true")]);
            }
            push(&["-"]);
            prompt_on_stdin = true;
        }
        "cursor-agent" => {
            push(&["-p", "--output-format", "stream-json", "--force"]);
            if let Some(model) = model {
                push(&["--model", model]);
            }
            if let Some(session) = session {
                push(&["--resume", session]);
            }
            if let Some(mode) = access_mode(name, policy, &["enabled", "disabled"])? {
                push(&["--sandbox", &mode]);
            }
            push(&["--", invocation.prompt]);
        }
        "copilot" | "antigravity" => {
            if name == "copilot" {
                access_mode(name, policy.clone(), &[])?;
                push(&["--allow-all", "--no-color", "-s"]);
            } else {
                push(&["--output-format", "stream-json"]);
            }
            if let Some(model) = model {
                push(&["--model", model]);
            }
            if name == "antigravity" {
                if let Some(effort) = invocation.effort {
                    push(&["--effort", effort]);
                }
                if let Some(schema) = invocation.schema {
                    push(&["--json-schema", &schema.to_string_lossy()]);
                }
                if let Some(session) = session {
                    push(&["--conversation", session]);
                }
                // Без режима подтверждения пропускаются: иначе CLI мягко отклоняет каждую правку.
                match access_mode(name, policy, &["accept-edits", "auto", "plan"])? {
                    Some(mode) => push(&["--mode", &mode]),
                    None => push(&["--dangerously-skip-permissions"]),
                }
            }
            let argument = format!("--prompt={}", invocation.prompt);
            if argument.len() + 1 > MAX_ARG_BYTES {
                let limit = MAX_ARG_BYTES / 1024;
                return Err(Fault::new(format!("Промпт шага не помещается в аргумент запуска {name}: предел {limit} KiB вместе с --prompt=")).hint(format!("Сократите контекст шага (context, выход прошлых работ): {name} получает промпт аргументом, не через stdin")).into());
            }
            push(&[&argument]);
        }
        other => bail!("бэкенд {other} исполнитель не ведёт"),
    }
    Ok(Launch { command, env: config.env.iter().map(|(name, value)| (name.clone(), value.clone())).collect(), stdin: if prompt_on_stdin { invocation.prompt.to_string() } else { String::new() } })
}

/// Разобрать строку потока. `fresh` — вызов начал диалог, а не продолжил его; `tier` — тариф, запрошенный у codex.
pub(crate) fn parse(name: &str, line: &str, fresh: bool, tier: &str) -> Event {
    if name == "copilot" {
        return Event::Text(line.trim_end_matches('\r').to_string());
    }
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return Event::Ignored;
    }
    let Ok(record) = serde_json::from_str::<Value>(trimmed) else { return Event::Unparsed(trimmed.to_string()) };
    match name {
        "claude" => parse_claude(record),
        "codex" => parse_codex(record, fresh, tier),
        "cursor-agent" => parse_cursor(record),
        "antigravity" => parse_antigravity(record),
        _ => parse_packaged(record),
    }
}

fn text_of(value: &Value) -> Option<String> {
    value.as_str().map(str::to_string)
}

/// Событие агента из пакета: его строку уже перевёл `agent-parse`. Незнакомое событие видно в журнале.
fn parse_packaged(mut record: Value) -> Event {
    let usage = |raw: &Value| counters(["tokens_in", "tokens_out", "cache_read", "cache_write"].map(|name| (name, raw[name].as_f64())));
    match record["type"].as_str() {
        Some("init") => Event::Init { session: text_of(&record["session"]), data: record },
        Some("tool") => Event::Tool { name: text_of(&record["name"]).unwrap_or_default(), input: record["input"].take(), usage: None },
        Some("usage") => usage(&record["usage"]).map_or(Event::Ignored, |usage| Event::Usage(Delta { usage, message: text_of(&record["message"]) })),
        Some("text") => Event::Text(text_of(&record["text"]).unwrap_or_default()),
        Some("result") => {
            let refused = &record["error"];
            let class = ["rate_limit", "unauthenticated"].into_iter().find(|class| refused["class"] == *class);
            let refusal = class.map(|class| {
                let message = text_of(&refused["message"]).unwrap_or_default();
                Refusal { class, reset_at: parse_reset_at(&message, burnex_journal::clock::now_ms()).filter(|_| class == "rate_limit"), message, status_code: None }
            });
            Event::Result(Outcome { text: text_of(&record["text"]), usage: usage(&record["usage"]), session_cost_usd: record["cost_usd"].as_f64(), refusal, ..Outcome::default() })
        }
        _ => Event::Unparsed(record.to_string()),
    }
}

fn parse_claude(record: Value) -> Event {
    match record["type"].as_str() {
        Some("system") if record["subtype"] == "init" => Event::Init { data: record, session: None },
        Some("assistant") => {
            let message = &record["message"];
            let usage = read_usage(&message["usage"]).map(|usage| Delta { usage, message: text_of(&message["id"]) });
            let tool = message["content"].as_array().into_iter().flatten().find(|block| block["type"] == "tool_use" && block["name"].is_string());
            match (tool, usage) {
                (Some(tool), usage) => Event::Tool { name: tool["name"].as_str().unwrap_or_default().to_string(), input: tool["input"].clone(), usage },
                (None, Some(usage)) => Event::Usage(usage),
                (None, None) => Event::Ignored,
            }
        }
        Some("result") => {
            let usage = read_usage(&record["usage"]);
            let denials = record["permission_denials"].as_array().into_iter().flatten().filter(|denial| denial.is_object());
            Event::Result(Outcome {
                text: text_of(&record["result"]),
                session_cost_usd: usage.as_ref().and_then(|_| record["total_cost_usd"].as_f64()),
                rate_limits: usage.as_ref().and_then(|_| read_rate_limits(&record)),
                usage,
                refusal: read_refusal(&record),
                denials: denials.filter_map(|denial| Some((denial.get("tool_name").or_else(|| denial.get("name")).and_then(Value::as_str)?.to_string(), denial.get("tool_input").or_else(|| denial.get("input")).cloned()))).collect(),
                structured: record.get("structured_output").cloned(),
            })
        }
        _ => Event::Ignored,
    }
}

/// Счётчики под именами журнала: то, что есть в записи.
fn counters(fields: [(&str, Option<f64>); 4]) -> Option<Map<String, Value>> {
    let out: Map<String, Value> = fields.iter().filter_map(|(name, value)| value.map(|value| ((*name).to_string(), json!(value)))).collect();
    (!out.is_empty()).then_some(out)
}

fn failure(message: String, refusal: Option<Refusal>) -> Event {
    Event::Result(Outcome { text: Some(message), refusal, ..Outcome::default() })
}

fn parse_codex(record: Value, fresh: bool, tier: &str) -> Event {
    let failed = |raw: &Value| {
        let message = raw.as_str().map_or_else(|| raw.to_string(), str::to_string);
        let refusal = codex_refusal(&message);
        failure(message, refusal)
    };
    match record["type"].as_str() {
        Some("thread.started") => Event::Init { session: text_of(&record["thread_id"]), data: record },
        Some("item.completed") => {
            let item = &record["item"];
            match item["type"].as_str() {
                Some("agent_message") => {
                    let text = text_of(&item["text"]);
                    // Отдельной записи со структурой нет: ответ по схеме codex пишет текстом сообщения.
                    let structured = text.as_deref().map(str::trim).filter(|text| text.starts_with(['{', '['])).and_then(|text| serde_json::from_str(text).ok());
                    Event::Result(Outcome { text, structured, ..Outcome::default() })
                }
                Some("mcp_tool_call") => Event::Tool { name: format!("mcp__{}__{}", item["server"].as_str().unwrap_or("?"), item["tool"].as_str().unwrap_or("?")), input: item["arguments"].clone(), usage: None },
                Some(kind @ ("command_execution" | "file_change" | "web_search" | "collab_tool_call")) => Event::Tool { name: kind.to_string(), input: item.clone(), usage: None },
                _ => Event::Ignored,
            }
        }
        Some("turn.completed") => {
            let raw = &record["usage"];
            let number = |key: &str| raw.get(key).and_then(Value::as_f64);
            let (cached, written) = (number("cached_input_tokens"), number("cache_write_input_tokens"));
            let input = number("input_tokens").map(|input| (input - cached.unwrap_or(0.0) - written.unwrap_or(0.0)).max(0.0));
            // Продолженный диалог сообщает вход за весь диалог либо за ход: прирост считает попытка (`turn_tokens`), без него цены нет.
            let mut usage = Map::from_iter([("pricing".to_string(), json!({ "input_scope": if fresh { "turn" } else { "thread_or_turn" }, "requested_service_tier": tier }))]);
            if raw.is_object() {
                usage.extend(counters([("tokens_in", input), ("cache_read", cached), ("cache_write", written), ("tokens_out", number("output_tokens"))]).unwrap_or_default());
                Event::Usage(Delta { usage, message: None })
            } else {
                Event::Usage(Delta { usage: Map::new(), message: None })
            }
        }
        Some("turn.failed") => failed(&record["error"]["message"]),
        Some("error") => failed(&record["message"]),
        _ => Event::Ignored,
    }
}

/// Отказ codex: сообщение — запись ошибки API либо свободный текст.
fn codex_refusal(message: &str) -> Option<Refusal> {
    let parsed = serde_json::from_str::<Value>(message).ok().filter(Value::is_object);
    let error = parsed.as_ref().map(|record| &record["error"]);
    let status_code = parsed.as_ref().and_then(|record| record["status"].as_i64());
    let text = error.and_then(|error| error["message"].as_str()).unwrap_or(message).to_lowercase();
    let class = match status_code {
        Some(429) => "rate_limit",
        Some(401 | 403) => "unauthenticated",
        Some(_) => return None,
        None if ["rate limit", "usage limit", "quota"].iter().any(|mark| text.contains(mark)) => "rate_limit",
        None if ["unauthorized", "not logged in", "authentication"].iter().any(|mark| text.contains(mark)) => "unauthenticated",
        None => return None,
    };
    let reset_at = error.filter(|_| class == "rate_limit").and_then(|error| match &error["resets_at"] {
        Value::Number(at) => at.as_f64().map(|at| if at < 1e12 { at * 1000.0 } else { at } as i64),
        Value::String(at) => burnex_journal::clock::parse_iso(at),
        _ => error["resets_in_seconds"].as_f64().map(|seconds| now_ms() + (seconds * 1000.0) as i64),
    });
    Some(Refusal { class, message: message.to_string(), status_code, reset_at })
}

/// Отказ по тексту ошибки: окно подписки либо аутентификация.
fn refusal_by_text(message: &str, limit: &[&str], auth: &[&str]) -> Option<Refusal> {
    let text = message.to_lowercase();
    let class = if limit.iter().any(|mark| text.contains(mark)) {
        "rate_limit"
    } else if auth.iter().any(|mark| text.contains(mark)) {
        "unauthenticated"
    } else {
        return None;
    };
    Some(Refusal { class, message: message.to_string(), status_code: None, reset_at: None })
}

fn parse_cursor(record: Value) -> Event {
    match record["type"].as_str() {
        Some("system") if record["subtype"] == "init" => Event::Init { session: text_of(&record["session_id"]), data: record },
        Some("assistant") => {
            let parts: Vec<&str> = record["message"]["content"].as_array().into_iter().flatten().filter_map(|part| part["text"].as_str()).collect();
            if parts.is_empty() { Event::Ignored } else { Event::Result(Outcome { text: Some(parts.concat()), ..Outcome::default() }) }
        }
        Some("tool_call") if record["subtype"] == "completed" => {
            let Some((kind, body)) = record["tool_call"].as_object().and_then(|call| call.iter().next()) else { return Event::Ignored };
            let name = kind.strip_suffix("ToolCall").filter(|name| !name.is_empty()).unwrap_or(kind);
            Event::Tool { name: name.to_string(), input: body.get("args").cloned().unwrap_or(Value::Null), usage: None }
        }
        Some("result") => {
            let text = text_of(&record["result"]);
            if record["is_error"] == true {
                let refusal = refusal_by_text(text.as_deref().unwrap_or_default(), &["rate limit", "usage limit"], &["unauthorized", "not logged in", "authentication"]);
                return Event::Result(Outcome { text, refusal, ..Outcome::default() });
            }
            let raw = &record["usage"];
            let number = |key: &str| raw.get(key).and_then(Value::as_f64);
            let anthropic_read = number("cache_read_input_tokens");
            // Счётчик OpenAI включает кешированный вход во вход; счётчик Anthropic — нет.
            let openai_cached = if anthropic_read.is_none() { number("cached_input_tokens") } else { None };
            let input = number("input_tokens").map(|input| (input - openai_cached.unwrap_or(0.0)).max(0.0));
            let written = number("cache_creation_input_tokens").or_else(|| number("cache_write_input_tokens"));
            let usage = counters([("tokens_in", input), ("tokens_out", number("output_tokens")), ("cache_read", anthropic_read.or(openai_cached)), ("cache_write", written)]);
            Event::Result(Outcome { text, usage, ..Outcome::default() })
        }
        _ => Event::Ignored,
    }
}

fn parse_antigravity(record: Value) -> Event {
    match record["event"].as_str() {
        Some("init") => Event::Init { session: text_of(&record["conversation_id"]).filter(|id| !id.is_empty()), data: record },
        Some("step_update") => {
            let step = &record["step_update"];
            if step["step_type"] != "tool" || step["state"] != "DONE" {
                return Event::Ignored;
            }
            let Some(name) = step["tool_info"]["name"].as_str().or_else(|| step["tool_name"].as_str()) else { return Event::Ignored };
            Event::Tool { name: name.to_string(), input: step["tool_info"]["parameters"].clone(), usage: None }
        }
        Some("result") if record["result"].is_object() => {
            let result = &record["result"];
            let raw = &result["usage"];
            let number = |key: &str| raw.get(key).and_then(Value::as_f64);
            let read = number("cache_read_tokens");
            let (output, thinking) = (number("output_tokens"), number("thinking_tokens"));
            let spoken = (output.is_some() || thinking.is_some()).then(|| output.unwrap_or(0.0) + thinking.unwrap_or(0.0));
            let usage = counters([("tokens_in", number("input_tokens").map(|input| (input - read.unwrap_or(0.0)).max(0.0))), ("tokens_out", spoken), ("cache_read", read), ("cache_write", None)]);
            let text = text_of(&result["response"]);
            if result["status"] != "SUCCESS" {
                let message = result["error"].as_str().filter(|error| !error.is_empty()).map_or_else(|| result["status"].as_str().unwrap_or_default().to_string(), str::to_string);
                let exhausted = message.to_lowercase().split("resource").skip(1).any(|rest| rest.starts_with("exhausted") || rest.chars().skip(1).collect::<String>().starts_with("exhausted"));
                let refusal = if exhausted { Some(Refusal { class: "rate_limit", message: message.clone(), status_code: None, reset_at: None }) } else { refusal_by_text(&message, &["rate limit", "quota", "limit remaining"], &["authentication required", "unauthenticated", "not logged in"]) };
                return Event::Result(Outcome { text: text.filter(|text| !text.is_empty()), usage, refusal, ..Outcome::default() });
            }
            Event::Result(Outcome { text, usage, structured: result.get("structured_output").cloned(), ..Outcome::default() })
        }
        _ => Event::Ignored,
    }
}

/// Отказ самого бэкенда: окно подписки либо аутентификация.
pub(crate) struct Refusal {
    pub class: &'static str,
    pub message: String,
    pub status_code: Option<i64>,
    pub reset_at: Option<i64>,
}

impl Refusal {
    pub fn document(&self) -> Value {
        let mut refusal = json!({ "class": self.class, "message": self.message });
        if let Some(code) = self.status_code {
            refusal["statusCode"] = json!(code);
        }
        if let Some(at) = self.reset_at {
            refusal["resetAt"] = json!(at);
        }
        refusal
    }

    pub fn describe(&self) -> String {
        if self.class == "unauthenticated" {
            return format!("отказ аутентификации бэкенда: {}. Обновите аутентификацию бэкенда и возобновите прогон командой burnex resume.", self.message);
        }
        let resets = self.reset_at.map_or_else(String::new, |at| format!("; окно сбросится {}", iso(at)));
        format!("упор в окно лимита подписки бэкенда: {}{resets}", self.message)
    }
}

/// Счётчики токенов записи бэкенда под именами журнала.
fn read_usage(raw: &Value) -> Option<Map<String, Value>> {
    let mapping = [("input_tokens", "tokens_in"), ("output_tokens", "tokens_out"), ("cache_read_input_tokens", "cache_read"), ("cache_creation_input_tokens", "cache_write")];
    let out: Map<String, Value> = mapping.iter().filter_map(|(from, to)| raw.get(*from).filter(|value| value.is_number()).map(|value| ((*to).to_string(), value.clone()))).collect();
    (!out.is_empty()).then_some(out)
}

fn read_rate_limits(record: &Value) -> Option<Value> {
    let mut out = Map::new();
    for (window, item) in record["rate_limits"].as_object()? {
        let Some(used) = item.get("used_percentage").or_else(|| item.get("used_pct")).filter(|value| value.is_number()) else { continue };
        let mut limit = json!({ "used_pct": used });
        if let Some(resets) = item.get("resets_at").filter(|value| value.is_number()) {
            limit["resets_at"] = resets.clone();
        }
        out.insert(window.clone(), limit);
    }
    (!out.is_empty()).then_some(Value::Object(out))
}

fn read_refusal(record: &Value) -> Option<Refusal> {
    if record["is_error"] != true {
        return None;
    }
    let status_code = record["api_error_status"].as_i64();
    if status_code.is_none() && record["terminal_reason"] != "api_error" {
        return None;
    }
    let message = record["result"].as_str().unwrap_or_default().to_string();
    let lower = message.to_lowercase();
    let class = match status_code {
        Some(429) => "rate_limit",
        Some(401 | 403) => "unauthenticated",
        Some(_) => return None,
        None if lower.contains("session limit") || lower.contains("usage limit") => "rate_limit",
        None if ["failed to authenticate", "authentication failed", "oauth session"].iter().any(|mark| lower.contains(mark)) => "unauthenticated",
        None => return None,
    };
    let reset_at = if class == "rate_limit" { parse_reset_at(&message, burnex_journal::clock::now_ms()) } else { None };
    Some(Refusal { class, message, status_code, reset_at })
}

/// Момент сброса окна лимита из текста отказа. Распознаются две формы: метка ISO 8601 со смещением или `Z`
/// (`resets 2026-05-01T10:00:00Z`) и настенное время с поясом (`resets 3pm (Europe/Berlin)`).
/// Момент в прошлом, неизвестный пояс и нераспознанная форма момента не дают: он не угадывается.
fn parse_reset_at(message: &str, now: i64) -> Option<i64> {
    let find = |pattern: &str| regress::Regex::with_flags(pattern, "i").ok()?.find(message);
    let group = |found: &regress::Match, index: usize| found.group(index).map(|range| &message[range]);
    if let Some(found) = find(r"resets?\s+(\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d+)?(?:Z|[+-]\d{2}:\d{2}))") {
        let parsed = group(&found, 1)?.parse::<jiff::Timestamp>().ok()?.as_millisecond();
        return (parsed > now).then_some(parsed);
    }
    let found = find(r"resets?\s+(\d{1,2})(?::(\d{2}))?\s*(am|pm)\s*\(([^)]+)\)")?;
    let hour: i64 = group(&found, 1)?.parse().ok()?;
    let minute: i64 = group(&found, 2).map_or(Some(0), |text| text.parse().ok())?;
    if !(1..=12).contains(&hour) {
        return None;
    }
    let hour = if group(&found, 3)?.eq_ignore_ascii_case("pm") { hour % 12 + 12 } else { hour % 12 };
    let zone = jiff::tz::TimeZone::get(group(&found, 4)?).ok()?;
    let offset = |utc_ms: i64| Some(i64::from(zone.to_offset(jiff::Timestamp::from_millisecond(utc_ms).ok()?).seconds()) * 1000);
    // Смещение пояса берётся в точке-кандидате, как у движка: в пределах суток оно почти никогда не меняется.
    const DAY: i64 = 86_400_000;
    let today = (now + offset(now)?).div_euclid(DAY) * DAY + hour * 3_600_000 + minute * 60_000;
    let candidate = today - offset(today)?;
    if candidate > now {
        return Some(candidate);
    }
    Some(today + DAY - offset(today + DAY)?)
}

/// Действующие права шага: объявленные им, иначе права бэкенда; строгость наследуется.
pub(crate) fn effective_permissions(declared: Option<&Permissions>, base: Option<&Value>) -> Option<Permissions> {
    let list = |value: &Value| value.as_array().map(|items| items.iter().filter_map(Value::as_str).map(str::to_string).collect());
    let base = base.map(|base| Permissions { mode: base["mode"].as_str().map(str::to_string), allow: list(&base["allow"]), deny: list(&base["deny"]), enforce: base["enforce"].as_str().map(str::to_string) });
    let enforce = declared.and_then(|policy| policy.enforce.clone()).or_else(|| base.as_ref().and_then(|policy| policy.enforce.clone()));
    let mut policy = declared.cloned().or(base)?;
    if enforce.is_some() {
        policy.enforce = enforce;
    }
    Some(policy)
}

/// Что известно о вызове к моменту запуска.
pub(crate) struct Invocation<'i> {
    pub prompt: &'i str,
    pub model: Option<&'i str>,
    pub effort: Option<&'i str>,
    /// Диалог: его заводит движок либо сообщил бэкенд прошлым вызовом.
    pub session: Option<&'i str>,
    /// Продолжать диалог `session`, а не начинать новый.
    pub resume: bool,
    /// Начать диалог форком этого, чужого.
    pub fork: Option<&'i str>,
    pub permissions: Option<&'i Permissions>,
    pub scratch: &'i Path,
    /// Схема ответа, которую получает сам бэкенд.
    pub schema: Option<&'i Path>,
    /// Серверы MCP, объявленные шагу.
    pub mcp: Option<&'i McpServers>,
    /// Корень проекта: по нему ядро находит пакеты.
    pub project: &'i Path,
}

/// Команда запуска `claude` и переменные, которые она добавляет окружению.
fn launch_claude(config: &BackendConfig, invocation: &Invocation) -> (Vec<String>, Vec<(String, String)>) {
    let mut command: Vec<String> = [config.command.as_str(), "--print", "--output-format", "stream-json", "--verbose"].map(str::to_string).to_vec();
    let mut push = |items: &[&str]| command.extend(items.iter().map(|item| (*item).to_string()));
    if let Some(model) = invocation.model.or(config.default_model.as_deref()) {
        push(&["--model", model]);
    }
    if let Some(effort) = invocation.effort {
        push(&["--effort", effort]);
    }
    if config.sessions {
        if let Some(source) = invocation.fork {
            push(&["--resume", source, "--fork-session"]);
        }
        push(&[if invocation.resume { "--resume" } else { "--session-id" }, invocation.session.unwrap_or_default()]);
    }
    // Схема уходит значением; `$schema` бэкенд не принимает.
    if let Some(schema) = invocation.schema {
        let mut parsed: Value = std::fs::read_to_string(schema).ok().and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default();
        if let Some(fields) = parsed.as_object_mut() {
            fields.shift_remove("$schema");
        }
        push(&["--json-schema", &parsed.to_string()]);
    }
    let permissions = effective_permissions(invocation.permissions, config.permissions.as_ref());
    let strict = permissions.as_ref().is_some_and(|policy| policy.enforce.as_deref() == Some("strict"));
    let mode = permissions.as_ref().and_then(|policy| policy.mode.as_deref());
    let mut strict_mcp = false;
    if strict {
        push(&["--setting-sources", "project"]);
        if mode.is_none() {
            push(&["--permission-mode", "manual"]);
        }
        push(&["--add-dir", &invocation.scratch.to_string_lossy()]);
        if config.mcp {
            push(&["--strict-mcp-config"]);
            strict_mcp = true;
        }
    }
    if let Some(mode) = mode {
        push(&["--permission-mode", mode]);
    }
    let mut allow: Vec<&str> = permissions.as_ref().and_then(|policy| policy.allow.as_ref()).into_iter().flatten().map(String::as_str).collect();
    if strict && !allow.contains(&DATA_COMMAND_PERMISSION) {
        allow.push(DATA_COMMAND_PERMISSION);
    }
    if !allow.is_empty() {
        push(&["--allowedTools", &allow.join(" ")]);
    }
    if let Some(deny) = permissions.as_ref().and_then(|policy| policy.deny.as_ref()).filter(|deny| !deny.is_empty()) {
        push(&["--disallowedTools", &deny.join(" ")]);
    }
    // Серверы шага — в виде, который принимает `--mcp-config`: argv делится на `command` и `args`.
    if let Some(servers) = invocation.mcp.filter(|_| config.mcp) {
        let servers: serde_json::Map<String, Value> = servers
            .iter()
            .map(|(name, server)| {
                let mut entry = serde_json::Map::new();
                if let Some(argv) = server["command"].as_array() {
                    entry.insert("command".into(), argv.first().cloned().unwrap_or(Value::Null));
                    if argv.len() > 1 {
                        entry.insert("args".into(), json!(argv[1..]));
                    }
                    if let Some(env) = server.get("env") {
                        entry.insert("env".into(), env.clone());
                    }
                } else {
                    entry.insert("type".into(), json!("http"));
                    entry.insert("url".into(), server["url"].clone());
                    if let Some(headers) = server.get("headers") {
                        entry.insert("headers".into(), headers.clone());
                    }
                }
                (name.clone(), Value::Object(entry))
            })
            .collect();
        push(&["--mcp-config", &json!({ "mcpServers": servers }).to_string()]);
    }
    let mut env = Vec::new();
    if !config.user_mcp {
        if !strict_mcp {
            push(&["--strict-mcp-config"]);
        }
        env.push(("ENABLE_CLAUDEAI_MCP_SERVERS".to_string(), "false".to_string()));
    }
    env.extend(config.env.iter().map(|(name, value)| (name.clone(), value.clone())));
    (command, env)
}

#[cfg(test)]
mod tests {
    use super::*;
    use burnex_base::units::Num;
    use indexmap::IndexMap;

    fn backend() -> BackendConfig {
        BackendConfig {
            command: "claude".into(),
            enabled: true,
            default_model: Some("sonnet".into()),
            model_tiers: IndexMap::new(),
            concurrency: Num(1.0),
            cache_read_weight: Num(0.1),
            sessions: true,
            structured_output: true,
            strict_permissions: true,
            mcp: true,
            user_mcp: true,
            permissions: None,
            env: IndexMap::new(),
            credentials: IndexMap::new(),
        }
    }

    #[test]
    fn launch_starts_a_session_with_the_default_model() {
        let invocation = Invocation { prompt: "", model: None, effort: None, session: Some("s-1"), resume: false, fork: None, permissions: None, scratch: Path::new("/scratch"), schema: None, mcp: None, project: Path::new("/project") };
        let (command, env) = launch_claude(&backend(), &invocation);
        assert_eq!(command, ["claude", "--print", "--output-format", "stream-json", "--verbose", "--model", "sonnet", "--session-id", "s-1"]);
        assert!(env.is_empty());
    }

    #[test]
    fn reset_moment_is_read_from_the_refusal_text_and_never_guessed() {
        // 2026-05-01T10:00:00Z.
        let now = burnex_journal::clock::parse_iso("2026-05-01T10:00:00.000Z").unwrap();
        let at = |text: &str| burnex_journal::clock::parse_iso(text).unwrap();
        assert_eq!(parse_reset_at("usage limit reached; resets 2026-05-01T12:30:00Z", now), Some(at("2026-05-01T12:30:00.000Z")));
        assert_eq!(parse_reset_at("limit. Reset 2026-05-01T14:30:00.500+02:00.", now), Some(at("2026-05-01T12:30:00.500Z")));
        assert_eq!(parse_reset_at("resets 2026-05-01T09:00:00Z", now), None);
        // Настенное время — ближайшее будущее наступление в названном поясе.
        assert_eq!(parse_reset_at("Claude usage limit reached. Your limit resets 3pm (Europe/Berlin)", now), Some(at("2026-05-01T13:00:00.000Z")));
        assert_eq!(parse_reset_at("resets 11:30am (Europe/Berlin)", now), Some(at("2026-05-02T09:30:00.000Z")));
        assert_eq!(parse_reset_at("resets 12am (UTC)", now), Some(at("2026-05-02T00:00:00.000Z")));
        assert_eq!(parse_reset_at("resets 3pm (Нигде/Такого)", now), None);
        assert_eq!(parse_reset_at("resets 13pm (UTC)", now), None);
        assert_eq!(parse_reset_at("usage limit reached", now), None);
    }

    #[test]
    fn launch_resumes_under_strict_permissions_without_user_connectors() {
        let config = BackendConfig { user_mcp: false, permissions: Some(json!({ "enforce": "strict" })), env: IndexMap::from([("X".to_string(), "1".to_string())]), ..backend() };
        let declared = Permissions { mode: None, allow: Some(vec!["Read".into()]), deny: Some(vec!["WebFetch".into(), "Write".into()]), enforce: None };
        let invocation = Invocation { prompt: "", model: Some("opus"), effort: Some("high"), session: Some("s-2"), resume: true, fork: None, permissions: Some(&declared), scratch: Path::new("/scratch"), schema: None, mcp: None, project: Path::new("/project") };
        let (command, env) = launch_claude(&config, &invocation);
        let expected = ["claude", "--print", "--output-format", "stream-json", "--verbose", "--model", "opus", "--effort", "high", "--resume", "s-2", "--setting-sources", "project", "--permission-mode", "manual", "--add-dir", "/scratch", "--strict-mcp-config", "--allowedTools", "Read Bash(burnex data *)", "--disallowedTools", "WebFetch Write"];
        assert_eq!(command, expected);
        assert_eq!(env, [("ENABLE_CLAUDEAI_MCP_SERVERS".to_string(), "false".to_string()), ("X".to_string(), "1".to_string())]);
    }

    #[test]
    fn other_backends_launch_with_the_prompt_where_they_read_it() {
        let config = |command: &str| BackendConfig { command: command.into(), default_model: None, ..backend() };
        let invocation = |session, resume| Invocation { prompt: "вопрос", model: Some("m"), effort: Some("high"), session, resume, fork: None, permissions: None, scratch: Path::new("/scratch"), schema: None, mcp: None, project: Path::new("/project") };
        let codex = launch("codex", &config("codex"), &invocation(Some("t-1"), true)).unwrap();
        assert_eq!(codex.command, ["codex", "exec", "resume", "t-1", "--json", "--skip-git-repo-check", "--ignore-user-config", "-c", "service_tier=\"default\"", "-m", "m", "-c", "model_reasoning_effort=\"high\"", "-c", "approval_policy=\"never\"", "-"]);
        assert_eq!(codex.stdin, "вопрос");
        let cursor = launch("cursor-agent", &config("cursor-agent"), &invocation(None, false)).unwrap();
        assert_eq!(cursor.command, ["cursor-agent", "-p", "--output-format", "stream-json", "--force", "--model", "m", "--", "вопрос"]);
        assert!(cursor.stdin.is_empty());
        let copilot = launch("copilot", &config("copilot"), &invocation(Some("x"), true)).unwrap();
        assert_eq!(copilot.command, ["copilot", "--allow-all", "--no-color", "-s", "--model", "m", "--prompt=вопрос"]);
        let antigravity = launch("antigravity", &config("agy"), &invocation(Some("c-1"), true)).unwrap();
        assert_eq!(antigravity.command, ["agy", "--output-format", "stream-json", "--model", "m", "--effort", "high", "--conversation", "c-1", "--dangerously-skip-permissions", "--prompt=вопрос"]);
    }

    #[test]
    fn rights_are_translated_or_refused_in_the_words_of_the_engine() {
        let launched = |name: &str, permissions: Value, config: BackendConfig| {
            let declared: Permissions = serde_json::from_value(permissions).unwrap();
            let invocation = Invocation { prompt: "вопрос", model: Some("gpt-5.4-mini"), effort: None, session: None, resume: false, fork: None, permissions: Some(&declared), scratch: Path::new("/scratch"), schema: None, mcp: None, project: Path::new("/project") };
            launch(name, &config, &invocation).map(|launch| launch.command).map_err(|error| error.downcast::<Fault>().unwrap())
        };
        let config = || BackendConfig { command: "cli".into(), ..backend() };
        assert_eq!(launched("cursor-agent", json!({ "mode": "disabled" }), config()).unwrap()[5..], ["--model", "gpt-5.4-mini", "--sandbox", "disabled", "--", "вопрос"]);
        assert_eq!(launched("antigravity", json!({ "mode": "plan" }), config()).unwrap()[5..], ["--mode", "plan", "--prompt=вопрос"]);
        let strict = BackendConfig { permissions: Some(json!({ "enforce": "strict" })), ..config() };
        for name in ["cursor-agent", "copilot", "antigravity", "pack/agent"] {
            let refused = launched(name, json!({ "allow": ["Read"] }), strict.clone()).unwrap_err();
            assert_eq!((refused.message, refused.hint.as_deref()), (format!("Бэкенд {name} не умеет применять enforce: strict"), Some(STRICT_HINT)));
        }
        assert_eq!(launched("copilot", json!({ "allow": [], "deny": ["Write"] }), config()).unwrap_err().hint.unwrap(), "copilot запускается с --allow-all; снимите deny");
        let tier = |tier: &str| BackendConfig { env: IndexMap::from([("BURNEX_CODEX_SERVICE_TIER".to_string(), tier.to_string())]), ..config() };
        assert!(launched("codex", json!({}), tier("flex")).unwrap().contains(&"service_tier=\"flex\"".to_string()));
        assert_eq!(launched("codex", json!({}), tier("fast")).unwrap_err().message, "BURNEX_CODEX_SERVICE_TIER: модель gpt-5.4-mini не поддерживает тариф fast через Codex CLI");
        assert!(launched("codex", json!({}), tier("turbo")).unwrap_err().message.contains("неизвестный тариф turbo"));
    }

    #[test]
    fn codex_usage_excludes_cached_input_and_marks_a_continued_thread() {
        let line = r#"{"type":"turn.completed","usage":{"input_tokens":1500,"cached_input_tokens":300,"output_tokens":40}}"#;
        let Event::Usage(delta) = parse("codex", line, false, "standard") else { panic!("ждали расход") };
        assert_eq!(Value::Object(delta.usage), json!({ "pricing": { "input_scope": "thread_or_turn", "requested_service_tier": "standard" }, "tokens_in": 1200.0, "cache_read": 300.0, "tokens_out": 40.0 }));
        let refused = r#"{"type":"error","message":"{\"status\":429,\"error\":{\"message\":\"usage limit reached\",\"resets_at\":1900000000}}"}"#;
        let Event::Result(outcome) = parse("codex", refused, true, "standard") else { panic!("ждали итог") };
        let refusal = outcome.refusal.expect("отказ");
        assert_eq!((refusal.class, refusal.status_code, refusal.reset_at), ("rate_limit", Some(429), Some(1_900_000_000_000)));
    }
}
