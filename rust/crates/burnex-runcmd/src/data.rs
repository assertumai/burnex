//! `burnex data set|merge|get` — данные работы (`data.json` в её каталоге) и,
//! с ключом `--run`, поля прогона `description` и `result`. Каталоги берутся из
//! окружения шага. Перенос `commands/data.ts`, `commands/runData.ts` и их
//! файлов журнала (`run/journal/data.ts`, `run/journal/runData.ts`).

use std::fs;
use std::path::Path;

use burnex_base::units::js_number;
use burnex_document::paths::join;
use burnex_journal::atomic_write;
use indexmap::IndexMap;
use serde_json::{Map, Value};

use crate::args::Parsed;
use crate::{Call, Halt, Outcome, Output, Refusal};

const RUN_KEYS: [&str; 2] = ["description", "result"];

/// Переменная движка: нынешнее имя, затем прежнее.
fn engine_env<'a>(call: &'a Call, suffix: &str) -> Option<&'a str> {
    ["BURNEX_", "STEPCAST_"].iter().find_map(|prefix| call.env.get(&format!("{prefix}{suffix}")).map(String::as_str).filter(|value| !value.is_empty())).filter(|value| !value.trim().is_empty())
}

/// Номер ключа, если он выглядит индексом массива: такие ключи объект JS держит первыми, по возрастанию.
fn index_key(key: &str) -> Option<u32> {
    let canonical = key == "0" || (!key.starts_with('0') && !key.is_empty() && key.bytes().all(|byte| byte.is_ascii_digit()));
    key.parse::<u32>().ok().filter(|number| canonical && *number < u32::MAX)
}

/// Ключи в порядке объекта JS.
fn js_order<V>(map: IndexMap<String, V>) -> IndexMap<String, V> {
    let (mut indexed, named): (Vec<_>, Vec<_>) = map.into_iter().partition(|(key, _)| index_key(key).is_some());
    indexed.sort_by_key(|(key, _)| index_key(key));
    indexed.into_iter().chain(named).collect()
}

fn pretty(data: &IndexMap<String, String>) -> Outcome<String> {
    Ok(serde_json::to_string_pretty(data).map_err(anyhow::Error::from)?)
}

fn valid_key(key: &str) -> bool {
    !key.is_empty() && key.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
}

fn assert_key(key: &str) -> Result<(), Refusal> {
    if valid_key(key) {
        return Ok(());
    }
    Err(Refusal::new(format!("Недопустимый ключ данных «{key}»")).hint("Ключ — латинские буквы, цифры, подчёркивание и дефис; точка сделала бы ${jobs.<работа>.data.<ключ>} двусмысленным"))
}

/// Опубликованные данные работы; нечитаемый файл — пустая карта.
fn read_job_data(dir: &str) -> IndexMap<String, String> {
    let parsed: Option<Map<String, Value>> = fs::read_to_string(join(&[dir, "data.json"])).ok().and_then(|text| serde_json::from_str(&text).ok());
    js_order(parsed.into_iter().flatten().filter_map(|(key, value)| Some((key, value.as_str()?.to_string())).filter(|(key, _)| valid_key(key))).collect())
}

/// Дописать данные работы, сверив ключи с объявленным составом (`resolved.json`).
fn merge_job_data(dir: &str, patch: IndexMap<String, String>) -> Outcome<IndexMap<String, String>> {
    for key in patch.keys() {
        assert_key(key)?;
    }
    let resolved = join(&[dir, "resolved.json"]);
    let declaration: Option<Value> = fs::read_to_string(&resolved).ok().and_then(|text| serde_json::from_str(&text).ok()).filter(|value: &Value| value.is_object() || value.is_array());
    let job = declaration.as_ref().and_then(|record| record.get("id")).and_then(Value::as_str);
    let declared: Vec<&str> = declaration.as_ref().and_then(|record| record.get("data")).and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).collect();
    let subject = job.map_or_else(|| "Работа".to_string(), |job| format!("Работа {job}"));
    if let Some(key) = patch.keys().find(|key| !declared.contains(&key.as_str())) {
        if declaration.is_none() {
            return Err(Refusal::new(format!("Раскрытого определения работы нет — записать ключ данных «{key}» не с чем"))
                .hint(format!("Ожидался {resolved}: его кладёт движок перед первым шагом работы, и по нему сверяется объявленный состав данных"))
                .into());
        }
        let hint = if declared.is_empty() { format!("{subject} не объявляет ни одного ключа данных — добавьте data: [...] в её определение") } else { format!("Объявлены: {}", declared.join(", ")) };
        return Err(Refusal::new(format!("{subject} не объявляла ключ данных «{key}»")).hint(hint).into());
    }
    let mut next = read_job_data(dir);
    next.extend(patch);
    let next = js_order(next);
    atomic_write(Path::new(&join(&[dir, "data.json"])), &format!("{}\n", pretty(&next)?))?;
    Ok(next)
}

fn job_data(args: &Parsed, call: &Call, output: &mut Output) -> Outcome<i32> {
    let (action, key, value) = (args.positional(0), args.positional(1), args.positional(2));
    let Some(dir) = engine_env(call, "JOB_DIR") else {
        return Err(Refusal::new("Команда data работает только внутри шага прогона")
            .hint("Целевая работа берётся из переменной BURNEX_JOB_DIR, которую движок инжектирует в каждый шаг; вне прогона писать некуда")
            .into());
    };
    match action {
        Some("set") => {
            let Some(key) = key else { return Err(Refusal::new("set требует ключ первым позиционным аргументом").into()) };
            let Some(value) = value else {
                return Err(Refusal::new("set требует значение вторым позиционным аргументом").hint("Пустое значение объявляется явно: burnex data set ключ \"\"").into());
            };
            assert_key(key)?;
            merge_job_data(dir, IndexMap::from([(key.to_string(), value.to_string())]))?;
            output.out(format!("{key}: {value}"));
        }
        Some("merge") => {
            let Some(raw) = args.text("json") else { return Err(Refusal::new("merge требует ключа --json с объектом значений").into()) };
            // Отказ разбора несёт текст ошибки V8: такой вызов ведёт движок.
            let parsed: Value = serde_json::from_str(raw).map_err(|_| Halt::Delegate)?;
            let Value::Object(fields) = parsed else { return Err(Refusal::new("ключ --json требует объекта вида {\"ключ\": \"значение\"}").into()) };
            let mut patch = IndexMap::new();
            for (key, value) in js_order(fields.into_iter().collect()) {
                assert_key(&key)?;
                let text = match value {
                    Value::String(text) => text,
                    Value::Number(number) => js_number(number.as_f64().unwrap_or_default()),
                    Value::Bool(flag) => flag.to_string(),
                    _ => {
                        return Err(Refusal::new(format!("значение ключа «{key}» непредставимо строкой")).hint("Данные работы — плоская карта строк: вложенный объект или список здесь не хранится").into());
                    }
                };
                patch.insert(key, text);
            }
            output.out(pretty(&merge_job_data(dir, patch)?)?);
        }
        Some("get") => {
            let data = read_job_data(dir);
            let Some(key) = key else {
                output.out(pretty(&data)?);
                return Ok(0);
            };
            assert_key(key)?;
            let Some(value) = data.get(key) else {
                let mut published: Vec<&str> = data.keys().map(String::as_str).collect();
                published.sort_unstable();
                let hint = if published.is_empty() { "Работа не публиковала данных вовсе".to_string() } else { format!("Опубликованы: {}", published.join(", ")) };
                return Err(Refusal::new(format!("Работа не публиковала данных по ключу «{key}»")).hint(hint).into());
            };
            output.out(value.clone());
        }
        other => return Err(Refusal::new(format!("неизвестное действие «{}» у команды data, ожидалось одно из set, merge, get", other.unwrap_or_default())).into()),
    }
    Ok(0)
}

fn assert_run_key(key: &str) -> Result<(), Refusal> {
    if RUN_KEYS.contains(&key) { Ok(()) } else { Err(Refusal::new(format!("Недопустимое поле прогона «{key}»: ожидалось description или result"))) }
}

/// Опубликованные поля прогона: у каждого свой файл.
fn read_run_data(dir: &str) -> IndexMap<String, String> {
    RUN_KEYS.iter().filter_map(|key| Some((key.to_string(), serde_json::from_str::<Value>(&fs::read_to_string(join(&[dir, &format!("run-{key}.json")])).ok()?).ok()?.as_str()?.to_string()))).collect()
}

/// Записать поля прогона; весь набор проверяется до первой записи.
fn publish_run_data(dir: &str, patch: &[(String, Value)]) -> Outcome<()> {
    for (key, value) in patch {
        assert_run_key(key)?;
        if !value.is_string() {
            return Err(Refusal::new(format!("Поле {key} должно быть строкой")).into());
        }
    }
    for (key, value) in patch {
        atomic_write(Path::new(&join(&[dir, &format!("run-{key}.json")])), &format!("{value}\n"))?;
    }
    Ok(())
}

fn run_data(args: &Parsed, call: &Call, output: &mut Output) -> Outcome<i32> {
    let Some(dir) = engine_env(call, "RUN_DIR") else {
        return Err(Refusal::new("Команда data --run работает только внутри шага прогона (BURNEX_RUN_DIR)").into());
    };
    let (key, value) = (args.positional(1), args.positional(2));
    match args.positional(0) {
        Some("get") => match key {
            None => output.out(pretty(&read_run_data(dir))?),
            Some(key) => {
                assert_run_key(key)?;
                let Some(published) = read_run_data(dir).swap_remove(key) else { return Err(Refusal::new(format!("Прогон не публиковал поле «{key}»")).into()) };
                output.out(published);
            }
        },
        Some("set") => {
            let (Some(key), Some(value)) = (key, value) else { return Err(Refusal::new("set требует ключ и значение").into()) };
            assert_run_key(key)?;
            publish_run_data(dir, &[(key.to_string(), Value::String(value.to_string()))])?;
            output.out(format!("{key}: {value}"));
        }
        Some("merge") => {
            let Some(raw) = args.text("json") else { return Err(Refusal::new("merge требует --json с объектом значений").into()) };
            let Ok(parsed) = serde_json::from_str::<Value>(raw) else { return Err(Refusal::new("--json содержит невалидный JSON").into()) };
            let Value::Object(fields) = parsed else { return Err(Refusal::new("--json должен содержать объект строковых значений").into()) };
            let patch: Vec<(String, Value)> = js_order(fields.into_iter().collect()).into_iter().collect();
            publish_run_data(dir, &patch)?;
            output.out(pretty(&read_run_data(dir))?);
        }
        _ => return Err(Refusal::new("data --run: ожидалось set, merge или get").into()),
    }
    Ok(0)
}

pub(crate) fn run(args: &Parsed, call: &Call, output: &mut Output) -> Outcome<i32> {
    if args.on("run") { run_data(args, call, output) } else { job_data(args, call, output) }
}
