//! Загрузка документа пайплайна и файла работы: чтение YAML, ранние отказы,
//! проверка схемой. Правила те же, что в `src/parts/pipeline/document/load.ts`.
//!
//! Ранние отказы идут до схемы и говорят точнее неё: «секреты объявляет только
//! пайплайн» полезнее, чем «неизвестный ключ secrets».

use std::path::Path;

use burnex_base::Fault;
use serde_json::{Map, Value};

use crate::schema::{Kind, explain, normalized, pattern_matches, schema_of};

/// Ключи связывания работы: задаются на месте подключения, а не в файле работы.
pub const WIRING_KEYS: [&str; 9] = ["needs", "on", "if", "with", "triggers", "lane", "display", "session_group", "budget_exempt"];
const SECRET_NAME_PATTERN: &str = "^[a-z][a-z0-9_-]{0,63}$";
const SECRET_ENV_PATTERN: &str = "^[A-Za-z_][A-Za-z0-9_]*$";
const AGENT_SECRET_REFUSAL: &str = "Агенту секрет не передаётся: ключ secrets есть только у командных шагов и шагов плагинных видов";

/// Имя переменной принадлежит движку.
pub fn is_engine_variable(name: &str) -> bool {
    name.starts_with("BURNEX_") || name.starts_with("STEPCAST_")
}

/// Прочитать файл YAML деревом значений.
pub fn read_yaml_document(path: &Path) -> Result<Value, Fault> {
    let shown = path.to_string_lossy();
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Err(Fault::new(format!("Файл не найден: {shown}")).file(Some(&shown))),
        Err(error) => return Err(Fault::new(format!("Не удалось прочитать файл: {error}")).file(Some(&shown))),
    };
    yaml_serde::from_str(&text).map_err(|error| Fault::new(format!("Документ не разбирается как YAML: {error}")).file(Some(&shown)))
}

fn refuse(message: impl Into<String>, file: &str, at: &str) -> Fault {
    Fault::new(message).file(Some(file)).at(Some(at))
}

fn reject_wiring_keys(document: &Value, file: &str) -> Result<(), Fault> {
    let Some(fields) = document.as_object() else { return Ok(()) };
    match WIRING_KEYS.iter().find(|key| fields.contains_key(**key)) {
        Some(key) => Err(refuse(format!("Ключ {key} недопустим внутри файла работы"), file, key).hint("Зависимости и условия описываются на месте подключения работы в пайплайне")),
        None => Ok(()),
    }
}

fn reject_proposals_key(document: &Value, file: &str) -> Result<(), Fault> {
    if document.get("project").and_then(Value::as_object).is_some_and(|project| project.contains_key("proposals")) {
        return Err(refuse("Режим доставки правки кабинета объявляет только конфигурация репозитория", file, "project.proposals")
            .hint("Перенесите значение в .burnex/config.yml — документ пайплайна его не принимает"));
    }
    Ok(())
}

fn reject_job_secrets_key(record: &Map<String, Value>, file: &str, at: &str) -> Result<(), Fault> {
    if record.contains_key("secrets") {
        return Err(refuse("Ключ secrets недопустим на уровне работы: секреты объявляются только пайплайном", file, at)
            .hint("Объявите секрет верхним ключом secrets: в документе пайплайна, а в шаге назовите его списком secrets: [имя]"));
    }
    Ok(())
}

/// Предикат `judge` — тоже агент: секрет ему не передаётся.
fn check_judge_secrets(list: Option<&Value>, file: &str, at: &str) -> Result<(), Fault> {
    for (index, predicate) in list.and_then(Value::as_array).into_iter().flatten().enumerate() {
        if predicate.as_object().is_some_and(|fields| fields.contains_key("judge") && fields.contains_key("secrets")) {
            return Err(refuse(AGENT_SECRET_REFUSAL, file, &format!("{at}.{index}.secrets")));
        }
    }
    Ok(())
}

fn check_steps_secrets(steps: Option<&Value>, file: &str, at: &str) -> Result<(), Fault> {
    for (index, step) in steps.and_then(Value::as_array).into_iter().flatten().enumerate() {
        let Some(step) = step.as_object() else { continue };
        if step.contains_key("prompt") && step.contains_key("secrets") {
            return Err(refuse(AGENT_SECRET_REFUSAL, file, &format!("{at}.{index}.secrets")).hint("Секрет нужен командному шагу: вынесите обращение к сервису в шаг run или script"));
        }
        check_judge_secrets(step.get("expect"), file, &format!("{at}.{index}.expect"))?;
    }
    Ok(())
}

fn check_secret_declarations(secrets: Option<&Value>, file: &str) -> Result<(), Fault> {
    let Some(secrets) = secrets else { return Ok(()) };
    let Some(secrets) = secrets.as_object() else { return Err(refuse("Ключ secrets — словарь секретов по имени", file, "secrets")) };
    for (name, entry) in secrets {
        let at = format!("secrets.{name}");
        if pattern_matches(SECRET_NAME_PATTERN, name) != Some(true) {
            return Err(refuse(format!("Имя секрета {name} не соответствует шаблону {SECRET_NAME_PATTERN}"), file, &at)
                .hint("Имя секрета — строчные латинские буквы, цифры, дефис и подчёркивание, начиная с буквы"));
        }
        let declaration = entry.as_object();
        if !declaration.and_then(|fields| fields.get("provider")).and_then(Value::as_str).is_some_and(|provider| !provider.is_empty()) {
            return Err(refuse(format!("Секрет {name} не называет провайдера"), file, &format!("{at}.provider")).hint("Например, provider: env-file; доступные провайдеры показывает burnex plugins"));
        }
        let Some(env) = declaration.and_then(|fields| fields.get("env")) else { continue };
        let Some(env) = env.as_str().filter(|env| pattern_matches(SECRET_ENV_PATTERN, env) == Some(true)) else {
            return Err(refuse(format!("env секрета {name} — не имя переменной окружения"), file, &format!("{at}.env")));
        };
        if is_engine_variable(env) {
            return Err(refuse(format!("env секрета {name} начинается с BURNEX_ или STEPCAST_: префикс принадлежит движку"), file, &format!("{at}.env"))
                .hint("Выберите другое имя переменной: движок не даёт переопределять свои BURNEX_* и их прежние имена STEPCAST_*"));
        }
    }
    Ok(())
}

fn reject_secret_misuse(document: &Value, file: &str, kind: Kind) -> Result<(), Fault> {
    let Some(record) = document.as_object() else { return Ok(()) };
    let until_check = |record: &Map<String, Value>| record.get("until").and_then(Value::as_object).and_then(|until| until.get("check")).cloned();
    if kind == Kind::Job {
        reject_job_secrets_key(record, file, "secrets")?;
    }
    check_steps_secrets(record.get("steps"), file, "steps")?;
    check_judge_secrets(until_check(record).as_ref(), file, "until.check")?;
    if kind == Kind::Job {
        return Ok(());
    }
    check_secret_declarations(record.get("secrets"), file)?;
    for (id, job) in record.get("jobs").and_then(Value::as_object).into_iter().flatten() {
        let Some(job) = job.as_object() else { continue };
        reject_job_secrets_key(job, file, &format!("jobs.{id}.secrets"))?;
        check_steps_secrets(job.get("steps"), file, &format!("jobs.{id}.steps"))?;
        check_judge_secrets(until_check(job).as_ref(), file, &format!("jobs.{id}.until.check"))?;
    }
    Ok(())
}

/// Проверить прочитанный документ: ранние отказы, затем схема. Возвращает
/// документ в виде, в котором его видит остальной движок (строки обрезаны там,
/// где это делает схема).
///
/// Схема — для встроенного набора видов шага и предикатов; виды, которые
/// добавляют плагины, расширяют её вместе с загрузкой плагинов.
pub fn check_document(kind: Kind, document: &Value, file: &str) -> Result<Value, Fault> {
    match kind {
        Kind::Pipeline => reject_proposals_key(document, file)?,
        Kind::Job => reject_wiring_keys(document, file)?,
        _ => {}
    }
    reject_secret_misuse(document, file, kind)?;
    conform(kind, document, file)
}

/// Проверка схемой и вид, в котором документ идёт дальше.
fn conform(kind: Kind, document: &Value, file: &str) -> Result<Value, Fault> {
    let schema = schema_of(kind);
    if let Some(failure) = explain(schema, document) {
        return Err(Fault::new(format!("Документ не соответствует схеме: {}", failure.message)).file(Some(file)).at(failure.at.as_deref()).hint("Сверьтесь с docs/pipeline-format.md"));
    }
    Ok(normalized(schema, document))
}

/// Проверить документ пайплайна при раскрытии.
pub fn check_pipeline_document(document: &Value, file: &str) -> Result<Value, Fault> {
    check_document(Kind::Pipeline, document, file)
}

/// Проверить файл работы при раскрытии: `extra` — проверка состава шагов,
/// она идёт после ранних отказов и до схемы.
pub fn check_job_document(document: &Value, file: &str, extra: &dyn Fn(&Value) -> Result<(), Fault>) -> Result<Value, Fault> {
    reject_wiring_keys(document, file)?;
    reject_secret_misuse(document, file, Kind::Job)?;
    extra(document)?;
    conform(Kind::Job, document, file)
}

/// Прочитать и проверить документ пайплайна или файл работы.
pub fn load_document(kind: Kind, path: &Path) -> Result<Value, Fault> {
    check_document(kind, &read_yaml_document(path)?, &path.to_string_lossy())
}
