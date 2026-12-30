//! `burnex knowledge index|select|check|write` — тот же контракт источника, что
//! читает сборка контекста, доступный человеку и любому агенту вне пайплайна
//! (`src/parts/pipeline/commands/knowledge.ts`).

use std::path::Path;

use anyhow::Result;
use burnex_base::Fault;
use serde_json::{Map, Value, json};

use crate::cli::{CommandSpec, FlagKind, Io, JOB_FAILED, ParsedArgs, Place, parse_args};
use crate::fs::render_index;
use crate::source::create_knowledge_source;
use crate::text::{js_key_order, js_trim_end, node_read_error, read_text};
use crate::types::{KnowledgeSource, Level, Selector, WriteRequest, write_request_shape};
use crate::zod;

const ACTIONS: [&str; 4] = ["index", "select", "check", "write"];

const SPEC: CommandSpec = CommandSpec {
    name: "knowledge",
    description: "читать и проверять память репозитория: index|select|check|write, см. docs/knowledge.md",
    positional: &["action"],
    flags: &[
        ("scope", FlagKind::Text, "select: области через запятую — src/**,test/**"),
        ("id", FlagKind::Text, "select: идентификаторы через запятую"),
        ("file", FlagKind::Text, "write: файл с описанием единицы знания"),
        ("stdin", FlagKind::Switch, "write: читать описание со стандартного ввода"),
        ("json", FlagKind::Switch, "вывести ответ источника как есть, машинным JSON"),
        ("publish", FlagKind::Text, "check: опубликовать данными работы ключом true/false — есть ли среди нарушений index-overflow; только внутри шага прогона"),
        ("record", FlagKind::Switch, "check: датировать обнаруженные расхождения по якорям — без этого ключа check дерева не правит"),
    ],
};

fn pretty(value: &Value) -> String {
    serde_json::to_string_pretty(value).unwrap_or_default()
}

/// Перечень через запятую — той же формой, что `backlog pick --lanes a,b`.
fn list_flag(args: &ParsedArgs, name: &str) -> Result<Option<Vec<String>>, Fault> {
    let Some(value) = args.text(name) else { return Ok(None) };
    let items: Vec<String> = value.split(',').map(crate::text::js_trim).filter(|item| !item.is_empty()).map(str::to_string).collect();
    if items.is_empty() {
        return Err(Fault::new(format!("Флаг --{name} не называет ни одного значения")));
    }
    Ok(Some(items))
}

/// `Ok(None)` — вызов целиком не исполнен, пусть ведёт прежний движок.
pub(crate) fn run(rest: &[String], place: &Place, io: &mut Io) -> Result<Option<i32>> {
    let Some(resolved) = place.startup()? else { return Ok(None) };
    let args = parse_args(&SPEC, rest)?;
    let action = args.positional.first().map(String::as_str);
    let Some(action) = action.filter(|action| ACTIONS.contains(action)) else {
        return Err(Fault::new(format!("Неизвестная подкоманда knowledge: {}", action.unwrap_or("нет"))).hint(format!("Допустимы: {}", ACTIONS.join(", "))).into());
    };
    let project = &resolved.config.project;
    let root = place.cwd.to_string_lossy();
    let Some(source) = create_knowledge_source(&project.knowledge, &root, project.spec.dir.as_deref(), None)? else {
        return Err(Fault::new("Практика памяти не объявлена").hint("Объявите project.knowledge в .burnex/config.yml или разверните её: burnex init --knowledge fs").into());
    };
    let as_json = args.switch("json");
    let code = match action {
        "index" => run_index(source.as_ref(), as_json, io),
        "select" => run_select(source.as_ref(), &args, as_json, io, place.cwd),
        "check" => run_check(source.as_ref(), &args, as_json, io, place),
        _ => run_write(source.as_ref(), &args, as_json, io, place),
    }?;
    Ok(Some(code))
}

fn run_index(source: &dyn KnowledgeSource, as_json: bool, io: &mut Io) -> Result<i32> {
    let entries = source.index()?;
    if as_json {
        io.out(&pretty(&json!({ "entries": entries.iter().map(|entry| entry.to_json()).collect::<Vec<_>>() })));
    } else {
        io.out(&render_index(&entries));
    }
    Ok(0)
}

fn run_select(source: &dyn KnowledgeSource, args: &ParsedArgs, as_json: bool, io: &mut Io, cwd: &Path) -> Result<i32> {
    let scope = list_flag(args, "scope")?;
    let id = list_flag(args, "id")?;
    let selector = match (scope, id) {
        (Some(scope), None) => Selector::Scope { scope, budget: None },
        (None, Some(id)) => Selector::Id { id, budget: None },
        _ => return Err(Fault::new("Отбор требует ровно одного из --scope и --id").hint("burnex knowledge select --scope \"src/**\"  ·  burnex knowledge select --id <id>").into()),
    };
    let entries = source.select(&selector)?;
    if as_json {
        io.out(&pretty(&json!({ "entries": entries.iter().map(|entry| entry.to_json()).collect::<Vec<_>>() })));
        return Ok(0);
    }
    for entry in &entries {
        io.out(&format!("### {} — {}", entry.id, entry.title));
        io.out("");
        // Тело читается здесь, а не источником: источник отдаёт ссылку намеренно, а человеку у терминала нужно тело.
        match (&entry.text, &entry.path) {
            (Some(text), _) => io.out(text),
            (None, path) => {
                let absolute = burnex_document::paths::resolve(&cwd.to_string_lossy(), path.as_deref().unwrap_or_default());
                let text = read_text(Path::new(&absolute)).map_err(|error| anyhow::anyhow!("Error: {}", node_read_error(&error, &absolute)))?;
                io.out(js_trim_end(&text));
            }
        }
        io.out("");
    }
    Ok(0)
}

fn run_check(source: &dyn KnowledgeSource, args: &ParsedArgs, as_json: bool, io: &mut Io, place: &Place) -> Result<i32> {
    // Отказ до вызова проверки: вне шага прогона публиковать некуда.
    let publish_key = args.text("publish");
    let job_dir = place.engine_env("JOB_DIR").filter(|dir| !crate::text::js_trim(dir).is_empty());
    if publish_key.is_some() && job_dir.is_none() {
        return Err(Fault::new("Флаг --publish работает только внутри шага прогона")
            .hint("Целевая работа берётся из переменной BURNEX_JOB_DIR, которую движок инжектирует в каждый шаг; вне прогона публиковать некуда")
            .into());
    }
    let record = args.switch("record");
    let verdict = source.check(record)?;

    if as_json {
        io.out(&pretty(&verdict.to_json()));
    } else {
        // Правка рабочего дерева печатается всегда, даже когда её не случилось.
        if record {
            let recorded = verdict.recorded.clone().unwrap_or_default();
            for item in &recorded.dated {
                io.out(&format!("датировано  {}: {} — известно с {}", item.id, item.path, item.since));
            }
            for item in &recorded.cleared {
                io.out(&format!("снято  {}: {} — расхождения больше нет", item.id, item.path));
            }
            if recorded.dated.is_empty() && recorded.cleared.is_empty() {
                io.out("Датировать нечего: дерево не изменено.");
            }
        }
        if verdict.problems.is_empty() {
            io.out("Память цела.");
        }
        for problem in &verdict.problems {
            let place = match &problem.id {
                Some(id) => format!("{id} ({})", problem.kind),
                None => problem.kind.clone(),
            };
            io.out(&format!("{}  {place}: {}", if problem.level == Level::Red { "красное" } else { "жёлтое" }, problem.detail));
        }
    }

    if let (Some(key), Some(job_dir)) = (publish_key, job_dir) {
        let overflowing = verdict.problems.iter().any(|problem| problem.kind == "index-overflow");
        // Необъявленный ключ отказывает саму команду: назвать флаг и тихо не сделать названного нельзя.
        merge_job_data(Path::new(job_dir), key, if overflowing { "true" } else { "false" })?;
    }
    // Код возврата отражает исход: команда встаёт гейтом. Публикация на него не влияет.
    Ok(if verdict.ok { 0 } else { JOB_FAILED })
}

fn run_write(source: &dyn KnowledgeSource, args: &ParsedArgs, as_json: bool, io: &mut Io, place: &Place) -> Result<i32> {
    let file = args.text("file");
    let from_stdin = args.switch("stdin");
    if from_stdin == file.is_some() {
        return Err(Fault::new("Запись требует ровно одного из --file и --stdin").hint("burnex knowledge write --file unit.json  ·  … --stdin").into());
    }
    let text = match file {
        Some(file) => read_text(&place.cwd.join(file)).map_err(|error| anyhow::anyhow!("Error: {}", node_read_error(&error, file)))?,
        None => (place.stdin)().unwrap_or_default(),
    };
    let payload: Value = serde_json::from_str(&text).map_err(|_| Fault::new("Описание единицы знания не разбирается как JSON"))?;
    // Список наравне с одиночным описанием; каждое описание списка — своя транзакция.
    let payload = if payload.is_array() { payload } else { Value::Array(vec![payload]) };
    let parsed = zod::parse(&zod::list(write_request_shape()), &payload).map_err(|messages| Fault::new("Описание единицы знания не соответствует контракту").hint(zod::hint(&messages)))?;

    let mut results = Vec::new();
    for request in parsed.as_array().into_iter().flatten().map(WriteRequest::from_parsed) {
        let result = source.write(&request)?;
        results.push((request, result));
    }
    let ok = results.iter().all(|(_, result)| result.ok);
    if as_json {
        io.out(&pretty(&json!({ "ok": ok, "entries": results.iter().map(|(_, result)| result.to_json()).collect::<Vec<_>>() })));
    } else {
        for (request, result) in &results {
            if result.ok {
                io.out(&format!("Записано: {}", result.path.as_deref().unwrap_or(&request.id)));
                continue;
            }
            for problem in &result.problems {
                io.out(&format!("отказ {}  {}: {}", request.id, problem.kind, problem.detail));
            }
        }
    }
    Ok(if ok { 0 } else { JOB_FAILED })
}

fn is_data_key(key: &str) -> bool {
    !key.is_empty() && key.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}

/// Дописать значение в данные работы (`jobs/<работа>/data.json`) поверх уже
/// опубликованных. Запись ограничена объявлением работы из `resolved.json`:
/// необъявленный ключ отказывает раньше, чем коснулся файла.
fn merge_job_data(job_dir: &Path, key: &str, value: &str) -> Result<()> {
    if !is_data_key(key) {
        return Err(Fault::new(format!("Недопустимый ключ данных «{key}»")).hint("Ключ — латинские буквы, цифры, подчёркивание и дефис; точка сделала бы ${jobs.<работа>.data.<ключ>} двусмысленным").into());
    }
    let resolved_file = job_dir.join("resolved.json");
    let declaration = std::fs::read(&resolved_file).ok().and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok()).filter(|parsed| parsed.is_object() || parsed.is_array());
    let Some(declaration) = declaration else {
        return Err(Fault::new(format!("Раскрытого определения работы нет — записать ключ данных «{key}» не с чем"))
            .hint(format!("Ожидался {}: его кладёт движок перед первым шагом работы, и по нему сверяется объявленный состав данных", resolved_file.display()))
            .into());
    };
    let declared: Vec<&str> = declaration.get("data").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).collect();
    if !declared.contains(&key) {
        let subject = match declaration.get("id").and_then(Value::as_str) {
            Some(id) => format!("Работа {id}"),
            None => "Работа".to_string(),
        };
        let hint = if declared.is_empty() { format!("{subject} не объявляет ни одного ключа данных — добавьте data: [...] в её определение") } else { format!("Объявлены: {}", declared.join(", ")) };
        return Err(Fault::new(format!("{subject} не объявляла ключ данных «{key}»")).hint(hint).into());
    }
    let data_file = job_dir.join("data.json");
    let mut data: Vec<(String, String)> = match std::fs::read(&data_file).ok().and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok()) {
        Some(Value::Object(fields)) => fields.into_iter().filter_map(|(name, value)| Some((name, value.as_str()?.to_string()))).filter(|(name, _)| is_data_key(name)).collect(),
        _ => Vec::new(),
    };
    match data.iter_mut().find(|(name, _)| name == key) {
        Some(slot) => slot.1 = value.to_string(),
        None => data.push((key.to_string(), value.to_string())),
    }
    let mut out = Map::new();
    for name in js_key_order(data.iter().map(|(name, _)| name.clone()).collect()) {
        let value = data.iter().find(|(known, _)| *known == name).map(|(_, value)| value.clone()).unwrap_or_default();
        out.insert(name, Value::String(value));
    }
    burnex_journal::atomic_write(&data_file, &format!("{}\n", pretty(&Value::Object(out)))).map_err(|error| Fault::new(format!("{error:#}")).file(Some(&data_file.to_string_lossy())))?;
    Ok(())
}
