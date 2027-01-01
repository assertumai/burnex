//! Скрытые команды, которыми прогон зовёт части пакетов: шаг, проверку, источник секретов
//! и агента. Код пакета работает в песочнице этого процесса.

use std::io::{Read as _, Write as _};
use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use burnex_document::uses::{AGENT_COMMAND, CHECK_COMMAND, SANDBOX_COMMAND, SECRET_COMMAND};
use burnex_kernel::{Kernel, PartKind, Status, Verdict};
use burnex_sandbox::{Sandbox, find_program};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

use crate::kernel_of;

/// Исполнить скрытую команду. `None` — слова не её.
pub fn run(words: &[&str]) -> Result<Option<i32>> {
    match words {
        [SANDBOX_COMMAND, package, step, project] => run_step(package, step, Path::new(project)),
        [CHECK_COMMAND, package, check, project, params] => run_check(package, check, Path::new(project), params),
        [SECRET_COMMAND, package, name, project] => run_secret(package, name, Path::new(project)),
        [AGENT_COMMAND, package, agent, project] => run_agent(package, agent, Path::new(project)),
        _ => return Ok(None),
    }
    .map(Some)
}

fn sandbox(project: &Path) -> Result<(Sandbox, Arc<Kernel>)> {
    let kernel = Arc::new(kernel_of(project)?);
    Ok((Sandbox::new(kernel.clone())?, kernel))
}

fn runtime() -> Result<tokio::runtime::Runtime> {
    Ok(tokio::runtime::Builder::new_current_thread().enable_all().build()?)
}

/// Документ, который прогон положил на вход шага или проверки.
fn step_input() -> Result<String> {
    match std::env::var_os("BURNEX_INPUT") {
        Some(file) => std::fs::read_to_string(&file).with_context(|| format!("не прочитан вход шага {}", file.to_string_lossy())),
        None => Ok("{}".to_string()),
    }
}

fn step_output(text: &str) -> Result<()> {
    let Some(file) = std::env::var_os("BURNEX_OUTPUT") else { return Ok(()) };
    std::fs::write(&file, text).with_context(|| format!("не записан выход шага {}", file.to_string_lossy()))
}

fn run_step(package: &str, step: &str, project: &Path) -> Result<i32> {
    let output = runtime()?.block_on(sandbox(project)?.0.run(package, PartKind::Step, step, &step_input()?))?;
    println!("{output}");
    // Выход шага — документ JSON; обычный текст остаётся печатью.
    if serde_json::from_str::<Value>(&output).is_ok() {
        step_output(&output)?;
    }
    Ok(0)
}

fn run_check(package: &str, check: &str, project: &Path, params: &str) -> Result<i32> {
    let told: Value = serde_json::from_str(&step_input()?)?;
    let input = json!({ "params": serde_json::from_str::<Value>(params)?, "exit_code": told["exit_code"], "text": told["text"], "structured": told["structured"] });
    let verdict = runtime()?.block_on(sandbox(project)?.0.run(package, PartKind::Check, check, &input.to_string()));
    let Err(reason) = verdict else { return Ok(0) };
    step_output(&json!({ "reason": format!("{reason:#}") }).to_string())?;
    eprintln!("{reason:#}");
    Ok(1)
}

fn run_secret(package: &str, name: &str, project: &Path) -> Result<i32> {
    let mut input = String::new();
    std::io::stdin().read_to_string(&mut input)?;
    let value = runtime()?.block_on(sandbox(project)?.0.run(package, PartKind::Secret, name, &input))?;
    // Без перевода строки: он стал бы частью значения.
    std::io::stdout().write_all(value.as_bytes())?;
    Ok(0)
}

/// Чем пакет велит запустить агента.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AgentLaunch {
    command: Vec<String>,
    #[serde(default)]
    env: std::collections::BTreeMap<String, String>,
    #[serde(default)]
    stdin: String,
}

/// Мост между прогоном и агентом пакета: команду называет код пакета, программу запускает
/// ядро, строки её вывода код пакета переводит в события прогона. Процессы остаются в группе
/// прогона: отмена и срок снимают их вместе.
fn run_agent(package: &str, agent: &str, project: &Path) -> Result<i32> {
    let mut invocation = String::new();
    std::io::stdin().read_to_string(&mut invocation)?;
    let (sandbox, kernel) = sandbox(project)?;
    runtime()?.block_on(async {
        let launch = sandbox.run(package, PartKind::Agent, agent, &invocation).await?;
        let launch: AgentLaunch = serde_json::from_str(&launch).with_context(|| format!("агент {package}/{agent} вернул не команду запуска"))?;
        let Some((program, args)) = launch.command.split_first() else { bail!("агент {package}/{agent} не назвал программу") };
        let entry = kernel.target(package, PartKind::Agent, agent)?;
        let record = |verdict, reason: &str| kernel.access.record(package, &entry.package.version(), &[], "program", program, verdict, reason);
        if !entry.package.manifest.permissions.programs.contains(program) {
            let reason = "пакет не просил эту программу в permissions.programs";
            record(Verdict::Denied, reason);
            bail!("«{program}»: {reason}");
        }
        let Some(file) = find_program(program) else {
            record(Verdict::Failed, "программа не найдена в PATH");
            bail!("программа {program} не найдена в PATH");
        };
        let mut child = tokio::process::Command::new(file).args(args).envs(&launch.env).stdin(Stdio::piped()).stdout(Stdio::piped()).kill_on_drop(true).spawn().with_context(|| format!("программа {program} не запущена"))?;
        record(Verdict::Allowed, "");
        let (stdin, stdout) = (child.stdin.take(), child.stdout.take().context("нет вывода программы")?);
        let feed = async {
            // Агент вправе не читать вход: закрытый поток — не ошибка.
            if let Some(mut pipe) = stdin {
                let _ = pipe.write_all(launch.stdin.as_bytes()).await;
            }
            Ok(())
        };
        let translate = async {
            let mut lines = BufReader::new(stdout).split(b'\n');
            while let Some(line) = lines.next_segment().await? {
                let event = sandbox.agent_event(package, agent, &String::from_utf8_lossy(&line)).await?;
                if !event.is_empty() {
                    // Одна строка — одно событие: перевод строки внутри ответа пакета потока не рвёт.
                    let event = serde_json::from_str::<Value>(&event).unwrap_or_else(|_| json!({ "type": "unparsed", "line": event }));
                    println!("{event}");
                }
            }
            anyhow::Ok(())
        };
        tokio::try_join!(feed, translate)?;
        Ok(child.wait().await?.code().unwrap_or(1))
    })
}

/// Сообщить пакетам, что прогон закончился. Отказ подписчика прогон не роняет.
pub fn run_finished(project: &Path, outcome: &Value) {
    const EVENT: &str = "pipelines/run-finished";
    let told = || -> Result<()> {
        let kernel = Arc::new(kernel_of(project)?);
        let heard = kernel.snapshot()?.entries.values().any(|entry| entry.status == Status::Active && entry.package.manifest.permissions.events.iter().any(|event| event == EVENT));
        if heard {
            runtime()?.block_on(Sandbox::new(kernel)?.publish(EVENT, &outcome.to_string()));
        }
        Ok(())
    };
    if let Err(error) = told() {
        eprintln!("пакеты не узнали о конце прогона: {error:#}");
    }
}
