//! Команда `project repos`: документ дорожек (`backlog pick --lanes`),
//! дополненный объявлениями репозиториев из конфигурации. Правила те же, что в
//! `src/parts/pipeline/commands/project.ts` и `domain/project/repos.ts`.

use std::io::{IsTerminal, Read};
use std::path::Path;
use std::sync::LazyLock;

use anyhow::Result;
use burnex_base::Fault;
use burnex_base::units::js_trim;
use burnex_document::config::resolve::{ResolveOptions, has_foreign_plugins, resolve_config};
use burnex_document::config::typed::{Config, SpecPractice};
use burnex_document::schema::explain;
use serde_json::{Map, Value, json};

use crate::cli::{Flag, parse, report};
use crate::pipelines::js_keys;

/// Схема `burnex:backlog-slots` — та же, что `BacklogSlotsResponseSchema`.
static SLOTS: LazyLock<Value> = LazyLock::new(|| {
    let text = json!({ "type": "string" });
    let list = json!({ "type": "array", "items": text });
    let object = |fields: &[(&str, &Value)], optional: &[&str]| {
        let properties: Map<String, Value> = fields.iter().map(|(name, schema)| (name.to_string(), (*schema).clone())).collect();
        let required: Vec<&str> = fields.iter().map(|(name, _)| *name).filter(|name| !optional.contains(name)).collect();
        json!({ "type": "object", "properties": properties, "required": required, "additionalProperties": false })
    };
    let record = object(&[("slug", &text), ("title", &text), ("why", &text), ("done_when", &text), ("group", &text), ("track", &text), ("repos", &list), ("needs", &list), ("goal", &text), ("details", &list)], &[]);
    let spec = object(&[("dir", &text), ("rules", &text), ("tool", &text), ("check", &text)], &[]);
    let tools = json!({ "type": "array", "items": text, "minItems": 1 });
    let repo = object(&[("dir", &text), ("check", &text), ("tools", &tools), ("spec", &spec)], &["tools"]);
    let lane = object(&[("filled", &json!({ "type": "boolean" })), ("slug", &text), ("title", &text), ("group", &text), ("track", &text), ("item", &record), ("repo", &repo)], &["repo"]);
    let lanes = json!({ "type": "object", "additionalProperties": lane });
    object(&[("lanes", &lanes)], &[])
});

/// Значение в порядке ключей схемы: так его отдаёт разбор движка.
fn ordered(schema: &Value, value: &Value) -> Value {
    match value {
        Value::Object(fields) => match schema.get("properties").and_then(Value::as_object) {
            Some(properties) => Value::Object(properties.iter().filter_map(|(name, inner)| Some((name.clone(), ordered(inner, fields.get(name)?)))).collect()),
            None => Value::Object(js_keys(fields.keys()).into_iter().map(|name| (name.clone(), ordered(&schema["additionalProperties"], &fields[name]))).collect()),
        },
        other => other.clone(),
    }
}

fn join_from_root(dir: &str, sub: &str) -> String {
    if dir == "." { sub.to_string() } else { format!("{dir}/{sub}") }
}

/// Репозиторий пункта: корень либо вложенный, объявленный составом проекта.
pub fn resolve_item_repo(config: &Config, slug: &str, repos: &[&str]) -> Result<Value, Fault> {
    if repos.len() > 1 {
        return Err(Fault::new(format!("пункт «{slug}» называет несколько репозиториев ({}): дорожка ведёт один репозиторий", repos.join(", "))).at(Some(slug)));
    }
    let name = repos.first().copied().unwrap_or(".");
    let project = &config.project;
    let complete = |label: &str, check: Option<&String>, spec: Option<&SpecPractice>| -> Result<(String, [String; 4]), Fault> {
        let fields = [("check", check), ("spec.dir", spec.and_then(|spec| spec.dir.as_ref())), ("spec.rules", spec.and_then(|spec| spec.rules.as_ref())), ("spec.tool", spec.and_then(|spec| spec.tool.as_ref())), ("spec.check", spec.and_then(|spec| spec.check.as_ref()))];
        if let Some((missing, _)) = fields.iter().find(|(_, value)| value.is_none()) {
            return Err(Fault::new(format!("пункт «{slug}»: репозиторий «{label}» не объявляет {missing}")).at(Some(slug)).hint("Объявите его в .burnex/config.yml"));
        }
        let [check, dir, rules, tool, spec_check] = fields.map(|(_, value)| value.cloned().unwrap_or_default());
        Ok((check, [dir, rules, tool, spec_check]))
    };
    let (check, [dir, rules, tool, spec_check], own_tools) = if name == "." {
        let (check, spec) = complete("корень", project.check.as_ref(), Some(&project.spec))?;
        (check, spec, None)
    } else {
        let declared = project.nested_repos.clone().unwrap_or_default();
        if !declared.iter().any(|dir| dir == name) {
            let known = if declared.is_empty() { "(нет)".to_string() } else { declared.join(", ") };
            return Err(Fault::new(format!("пункт «{slug}» называет репозиторий «{name}», не объявленный составом: объявлены {known}")).at(Some(slug)));
        }
        let declaration = project.nested_repo_declarations.as_ref().and_then(|known| known.get(name));
        let (check, [dir, rules, tool, spec_check]) = complete(name, declaration.and_then(|own| own.check.as_ref()), declaration.map(|own| &own.spec))?;
        (check, [join_from_root(name, &dir), join_from_root(name, &rules), tool, spec_check], declaration.and_then(|own| own.tools.as_ref()))
    };
    let mut repo = Map::new();
    repo.insert("dir".into(), json!(name));
    repo.insert("check".into(), json!(check));
    if project.tools.is_some() || own_tools.is_some() {
        let mut tools: Vec<&String> = Vec::new();
        for tool in project.tools.iter().flatten().chain(own_tools.into_iter().flatten()) {
            if !tools.contains(&tool) {
                tools.push(tool);
            }
        }
        repo.insert("tools".into(), json!(tools));
    }
    repo.insert("spec".into(), json!({ "dir": dir, "rules": rules, "tool": tool, "check": spec_check }));
    Ok(Value::Object(repo))
}

/// Дополнить документ дорожек репозиториями. `Err(None)` — документ не разбирается как JSON.
pub fn with_repos(config: &Config, text: &str) -> Result<Value, Option<Fault>> {
    if js_trim(text).is_empty() {
        return Err(Some(Fault::new("Пуст стандартный ввод: ожидался документ дорожек backlog pick --lanes")));
    }
    let document: Value = serde_json::from_str(text).map_err(|_| None)?;
    // Пункт дорожки может быть пуст (`null`): схема описывает заполненный, пустой при проверке опускается.
    let mut checked = document.clone();
    for lane in checked.get_mut("lanes").and_then(Value::as_object_mut).into_iter().flat_map(Map::values_mut) {
        if let Some(item) = lane.get_mut("item").filter(|item| item.is_null()) {
            *item = json!({ "slug": "", "title": "", "why": "", "done_when": "", "group": "", "track": "", "repos": [], "needs": [], "goal": "", "details": [] });
        }
    }
    if let Some(failure) = explain(&SLOTS, &checked) {
        return Err(Some(Fault::new(format!("Документ дорожек не соответствует схеме burnex:backlog-slots: {}", failure.message)).at(failure.at.as_deref())));
    }
    let mut document = ordered(&SLOTS, &document);
    for lane in document["lanes"].as_object_mut().into_iter().flat_map(Map::values_mut) {
        if lane["filled"] != true || lane["item"].is_null() {
            continue;
        }
        let repos: Vec<&str> = lane["item"]["repos"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
        let repo = resolve_item_repo(config, lane["item"]["slug"].as_str().unwrap_or_default(), &repos).map_err(Some)?;
        lane["repo"] = repo;
    }
    Ok(document)
}

/// Исполнить `project`. `None` — вызов ведёт движок: ошибка в аргументах, проект с плагинами,
/// конфигурация, которая не разрешилась, файл дорожек с негодным JSON.
pub fn run(args: &[String], cwd: &Path, burnex_home: &Path) -> Result<Option<i32>> {
    let Some(parsed) = parse(args, &[("file", Flag::Text)], 1) else { return Ok(None) };
    let action = parsed.positional.first().map(String::as_str).unwrap_or_default();
    if action != "repos" {
        return Ok(Some(report(&Fault::new(format!("неизвестное действие «{action}» у команды project, ожидалось одно из repos")))));
    }
    let root = burnex_journal::find_project_root(cwd);
    let home = std::env::var_os("HOME").map(std::path::PathBuf::from).unwrap_or_default();
    let Ok(resolved) = resolve_config(&ResolveOptions { cwd: root.clone(), home, global_path: Some(burnex_home.join("config.yml")), ..ResolveOptions::default() }) else { return Ok(None) };
    if has_foreign_plugins(&resolved, &root) {
        return Ok(None);
    }
    let from_file = parsed.texts.get("file").map(|file| burnex_document::paths::resolve(&cwd.to_string_lossy(), file));
    let text = match &from_file {
        // Причину, по которой файл не читается, называет движок.
        Some(path) => match std::fs::read(path) {
            Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
            Err(_) => return Ok(None),
        },
        None if std::io::stdin().is_terminal() => String::new(),
        None => {
            let mut bytes = Vec::new();
            std::io::stdin().read_to_end(&mut bytes)?;
            String::from_utf8_lossy(&bytes).into_owned()
        }
    };
    match with_repos(&resolved.config, &text) {
        Ok(document) => {
            println!("{}", serde_json::to_string_pretty(&document)?);
            Ok(Some(0))
        }
        Err(Some(fault)) => Ok(Some(report(&fault))),
        // Текст ошибки разбора JSON у движка свой: файл он перечитает сам, стандартный ввод уже прочитан.
        Err(None) if from_file.is_some() => Ok(None),
        Err(None) => Ok(Some(report(&Fault::new(format!("Документ дорожек не разбирается как JSON: {}", serde_json::from_str::<Value>(&text).err().map(|error| error.to_string()).unwrap_or_default()))))),
    }
}
