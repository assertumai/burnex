//! Разрешение скриптов и переиспользуемых шагов: файл по слоям, раннер,
//! обёртка, манифест шага и его параметры. Правила те же, что в
//! `document/steps.ts` и в скриптовой части `document/expand.ts`.

use std::fs;

use burnex_base::Fault;
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use crate::ajv;
use crate::config::typed::{Config, RunnerConfig, SHIPPED, packaged_address_name};
use crate::interpolate::placeholder_namespaces;
use crate::model::{Pipeline, Predicate, ResolvedScript, ScriptOutcome, ScriptUnresolved, StepBody, UsesOrigin};
use crate::packages::{LayerSearch, Roots, find_in_layers, package_part, read_kernel_manifest};
use crate::paths::{dirname, extname, is_absolute, join, resolve};
use crate::schema::{Kind, explain, normalized, schema_of};
use crate::strategy::hex;

/// Пространства, значения которых известны только в прогоне.
pub const DEFERRED_NAMESPACES: [&str; 3] = ["jobs", "run", "env"];

pub fn deferred_namespaces(text: &str) -> Vec<&str> {
    placeholder_namespaces(text).into_iter().filter(|namespace| DEFERRED_NAMESPACES.contains(namespace)).collect()
}

pub fn is_file(path: &str) -> bool {
    fs::metadata(path).is_ok_and(|meta| meta.is_file())
}

/// Короткий отпечаток содержимого: первые 16 знаков sha256.
pub fn fingerprint_content(content: &str) -> String {
    hex(&Sha256::digest(content.as_bytes()))[..16].to_string()
}

fn read_lossy(path: &str) -> Result<String, std::io::Error> {
    fs::read(path).map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
}

/// Путь, объявленный в документе: относительный считается от каталога документа.
pub fn resolve_declared_path(value: &str, declaring_file: &str) -> String {
    if is_absolute(value) { value.to_string() } else { resolve(&dirname(declaring_file), value) }
}

fn is_slug(name: &str) -> bool {
    !name.is_empty() && name.split('-').all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit()))
}

/// Путь схемы поставки `burnex:<имя>`.
pub fn packaged_schema_path(name: &str, engine_root: &str, file: &str, at: &str) -> Result<String, Fault> {
    let place = |fault: Fault| fault.file(Some(file)).at(Some(at));
    if !is_slug(name) {
        return Err(place(Fault::new(format!("Имя схемы burnex:{name} не является слагом в kebab-case")).hint("Слаг — латиница в нижнем регистре, цифры и дефис; путь, точка и .. в имени недопустимы")));
    }
    let dir = join(&[engine_root, "schema"]);
    let path = join(&[&dir, &format!("{name}.schema.json")]);
    if fs::exists(&path).unwrap_or(false) {
        return Ok(path);
    }
    let mut known: Vec<String> =
        fs::read_dir(&dir).into_iter().flatten().flatten().filter_map(|entry| entry.file_name().into_string().ok()).filter_map(|entry| entry.strip_suffix(".schema.json").map(str::to_string)).collect();
    known.sort();
    let hint = if known.is_empty() { format!("Каталог {dir} пуст или недоступен — установка пакета burnex неполна") } else { format!("Пакет поставляет: {}", known.join(", ")) };
    Err(place(Fault::new(format!("Схема burnex:{name} не поставляется пакетом burnex")).hint(hint)))
}

/// Путь схемы: адрес поставки либо путь от объявившего документа.
pub fn resolve_schema_path(value: &str, declaring_file: &str, at: &str, engine_root: &str) -> Result<String, Fault> {
    match packaged_address_name(value) {
        Some(name) => packaged_schema_path(name, engine_root, declaring_file, at),
        None => Ok(resolve_declared_path(value, declaring_file)),
    }
}

fn packaged_wrapper_path(name: &str, engine_root: &str) -> Result<String, Fault> {
    let Some(relative) = SHIPPED.wrappers.get(name) else {
        let mut known: Vec<&str> = SHIPPED.wrappers.keys().map(String::as_str).collect();
        known.sort_unstable();
        return Err(Fault::new(format!("Обёртка burnex:{name} не поставляется пакетом burnex")).hint(format!("Пакет поставляет: {}", known.join(", "))));
    };
    let path = join(&[engine_root, relative]);
    if !fs::exists(&path).unwrap_or(false) {
        return Err(Fault::new(format!("Обёртка burnex:{name} не найдена по пути {path}")).hint("Установка пакета burnex неполна — соберите его (npm run build) либо переустановите"));
    }
    Ok(path)
}

enum Located {
    File { path: String, layer: String, package: Option<String> },
    Missing { searched: Vec<String>, broken: Vec<String> },
    Conflict([String; 2]),
}

fn resolve_script_file(value: &str, declaring_file: &str, roots: &Roots) -> Located {
    if is_absolute(value) || value.starts_with("./") || value.starts_with("../") {
        let path = resolve_declared_path(value, declaring_file);
        return if is_file(&path) { Located::File { path, layer: "explicit".to_string(), package: None } } else { Located::Missing { searched: vec![dirname(&path)], broken: Vec::new() } };
    }
    match find_in_layers("scripts", value, roots, &is_file) {
        LayerSearch::Hit(hit) => Located::File { path: hit.path, layer: hit.layer.to_string(), package: hit.package },
        LayerSearch::Conflict(packages) => Located::Conflict(packages),
        LayerSearch::Miss { searched, broken } => Located::Missing { searched, broken },
    }
}

/// Имя интерпретатора из первой строки `#!`.
fn shebang_name(content: &str) -> Option<String> {
    let line = content.strip_prefix("#!")?.lines().next().unwrap_or_default();
    let mut parts = burnex_base::units::js_trim(line).split_whitespace();
    let name = parts.next()?.rsplit('/').next().unwrap_or_default();
    if name != "env" {
        return (!name.is_empty()).then(|| name.to_string());
    }
    parts.find(|part| !part.starts_with('-')).map(str::to_string)
}

/// Раннер файла: объявленный, по расширению, по shebang.
pub fn select_runner(declared: Option<&str>, absolute_path: &str, content: &str, config: &Config) -> Result<(String, Vec<String>), ScriptUnresolved> {
    if let Some(declared) = declared {
        return match config.runners.get(declared) {
            Some(runner) => Ok((declared.to_string(), runner.command.clone())),
            None => {
                let mut known: Vec<String> = config.runners.keys().cloned().collect();
                known.sort();
                Err(ScriptUnresolved::UnknownRunner { runner: declared.to_string(), known })
            }
        };
    }
    let extension = extname(absolute_path);
    let by_extension = if extension.is_empty() { None } else { config.runners_by_extension.get(extension) };
    let named = by_extension.cloned().or_else(|| shebang_name(content)).and_then(|name| config.runners.get(&name).map(|runner| (name, runner.command.clone())));
    named.ok_or_else(|| {
        let mut extensions: Vec<String> = config.runners_by_extension.keys().cloned().collect();
        extensions.sort();
        ScriptUnresolved::RunnerUndetermined { extensions }
    })
}

/// Путь обёртки раннера: адрес поставки, путь либо имя из слоёв скриптов.
pub fn resolve_wrapper(runner: &RunnerConfig, roots: &Roots, engine_root: &str) -> Result<Option<String>, Fault> {
    let Some(value) = runner.wrapper.as_deref() else { return Ok(None) };
    if let Some(name) = packaged_address_name(value) {
        return packaged_wrapper_path(name, engine_root).map(Some);
    }
    let declaring_file = runner.wrapper_file.as_deref().unwrap_or(&roots.builtin);
    if is_absolute(value) || value.starts_with("./") || value.starts_with("../") {
        return Ok(Some(resolve_declared_path(value, declaring_file)));
    }
    match resolve_script_file(value, declaring_file, roots) {
        Located::Conflict(packages) => Err(Fault::new(format!("Обёртка {value} есть в двух пакетах одного слоя — {}", packages.join(" и "))).hint("Переименуйте один из файлов или уберите один из пакетов")),
        Located::Missing { searched, .. } => Err(Fault::new(format!("Обёртка {value} не найдена")).hint(format!("Искали: {}", searched.join(", ")))),
        Located::File { path, .. } => Ok(Some(path)),
    }
}

/// Где искать и чем запускать.
pub struct ScriptEnv<'a> {
    pub config: &'a Config,
    pub script_roots: &'a Roots,
    pub step_roots: &'a Roots,
    /// Корень поставки движка: схемы, обёртка, каталог цен.
    pub engine_root: &'a str,
}

/// Разрешить скрипт шага или предиката.
pub fn resolve_script(path: &str, args: &[String], declared_runner: Option<&str>, declaring_file: &str, env: &ScriptEnv, at: &str) -> Result<ScriptOutcome, Fault> {
    let deferred = deferred_namespaces(path);
    if !deferred.is_empty() {
        return Err(Fault::new(format!("Значение script ссылается на отложенное пространство {}", deferred.join(", ")))
            .file(Some(declaring_file))
            .at(Some(at))
            .hint("Пространства jobs, run и env известны только в прогоне — путь скрипта разрешается при раскрытии пайплайна"));
    }
    let (absolute_path, layer, package) = match resolve_script_file(path, declaring_file, env.script_roots) {
        Located::Conflict(packages) => return Ok(ScriptOutcome::Unresolved(ScriptUnresolved::ResourceConflict { resource: "script".to_string(), name: path.to_string(), packages })),
        Located::Missing { searched, broken } => return Ok(ScriptOutcome::Unresolved(ScriptUnresolved::FileNotFound { searched, broken: (!broken.is_empty()).then_some(broken) })),
        Located::File { path, layer, package } => (path, layer, package),
    };
    let content = read_lossy(&absolute_path).map_err(|error| Fault::new(format!("Не удалось прочитать скрипт {absolute_path}: {error}")).file(Some(declaring_file)).at(Some(at)))?;
    let (runner, command) = match select_runner(declared_runner, &absolute_path, &content, env.config) {
        Ok(runner) => runner,
        Err(unresolved) => return Ok(ScriptOutcome::Unresolved(unresolved)),
    };
    let wrapper = resolve_wrapper(&env.config.runners[&runner], env.script_roots, env.engine_root)?;
    let argv = command.into_iter().chain(wrapper).chain([absolute_path.clone()]).chain(args.iter().cloned()).collect();
    Ok(ScriptOutcome::Resolved(ResolvedScript { fingerprint: fingerprint_content(&content), absolute_path, layer, package, runner, argv }))
}

struct Manifest {
    layer: String,
    package: Option<String>,
    step_dir: String,
    path: String,
    fingerprint: String,
    /// Файл шага; `None` — шаг пакета, который исполняется в песочнице.
    file: Option<String>,
    runner: Option<String>,
    output_schema: Option<String>,
    params_schema: Option<Value>,
}

fn params_schema_defect(schema: &Value) -> Option<String> {
    if !schema.is_object() {
        return Some("params обязана быть объектом — JSON Schema, описывающей with".to_string());
    }
    if schema.get("type").and_then(Value::as_str) != Some("object") || !schema.get("properties").is_some_and(|properties| properties.is_object() || properties.is_array()) {
        return Some("params обязана быть объектной схемой — type: object с properties".to_string());
    }
    ajv::schema_defect(schema).map(|defect| format!("params не компилируется как JSON Schema: {defect}"))
}

fn read_manifest(name: &str, layer: &str, step_dir: &str, package: Option<String>) -> Result<Manifest, ScriptUnresolved> {
    let path = join(&[step_dir, "step.yml"]);
    let invalid = |detail: String| ScriptUnresolved::ManifestInvalid { name: name.to_string(), manifest_path: path.clone(), detail };
    let text = read_lossy(&path).map_err(|error| invalid(format!("не удалось прочитать файл: {error}")))?;
    let raw: Value = yaml_serde::from_str(&text).map_err(|error| invalid(format!("документ не разбирается как YAML: {error}")))?;
    if raw.as_object().is_some_and(|fields| fields.contains_key("secrets")) {
        return Err(invalid("ключ secrets недопустим в манифесте: секреты называет шаг uses на месте подключения".to_string()));
    }
    let schema = schema_of(Kind::StepManifest);
    if let Some(failure) = explain(schema, &raw) {
        return Err(invalid(failure.at.map_or_else(|| failure.message.clone(), |at| format!("{at}: {}", failure.message))));
    }
    let doc = normalized(schema, &raw);
    let field = |key: &str| doc.get(key).and_then(Value::as_str).map(str::to_string);
    let declared = field("name").unwrap_or_default();
    if declared != name {
        return Err(ScriptUnresolved::NameMismatch { name: name.to_string(), manifest_name: declared, manifest_path: path });
    }
    let (file, wasm) = (field("file"), doc.get("wasm").is_some());
    if file.is_some() == wasm {
        return Err(invalid("манифест объявляет ровно одно из file и wasm".to_string()));
    }
    if wasm && field("runner").is_some() {
        return Err(invalid("runner неприменим к шагу в песочнице".to_string()));
    }
    if let Some(defect) = doc.get("params").and_then(params_schema_defect) {
        return Err(invalid(defect));
    }
    if let Some(detail) = doc.get("params").and_then(ajv::unsupported) {
        return Err(ScriptUnresolved::ParamsForeign { name: name.to_string(), manifest_path: path, detail });
    }
    Ok(Manifest {
        layer: layer.to_string(),
        package,
        step_dir: step_dir.to_string(),
        fingerprint: fingerprint_content(&text),
        file,
        runner: field("runner"),
        output_schema: field("output_schema"),
        params_schema: doc.get("params").cloned(),
        path,
    })
}

fn within_step_dir(value: &str, step_dir: &str) -> Result<String, String> {
    let absolute = if is_absolute(value) { value.to_string() } else { resolve(step_dir, value) };
    let base = if step_dir.ends_with('/') { step_dir.to_string() } else { format!("{step_dir}/") };
    if absolute != step_dir && !absolute.starts_with(&base) {
        return Err(format!("путь {value} выходит за пределы каталога шага {step_dir}"));
    }
    Ok(absolute)
}

fn has_deferred_value(value: &Value) -> bool {
    match value {
        Value::String(text) => !deferred_namespaces(text).is_empty(),
        Value::Array(items) => items.iter().any(has_deferred_value),
        Value::Object(fields) => fields.values().any(has_deferred_value),
        _ => false,
    }
}

/// Свести `with` с объявлением параметров манифеста: умолчания и требования.
fn compose_params(schema: Option<&Value>, provided: &Map<String, Value>) -> Result<Map<String, Value>, String> {
    let Some(schema) = schema else {
        return if provided.is_empty() { Ok(Map::new()) } else { Err(format!("шаг не объявляет params — переданы: {}", provided.keys().cloned().collect::<Vec<_>>().join(", "))) };
    };
    let empty = Map::new();
    let properties = schema.get("properties").and_then(Value::as_object).unwrap_or(&empty);
    let required: Vec<&str> = schema.get("required").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).collect();
    if let Some(key) = provided.keys().find(|key| !properties.contains_key(*key)) {
        let declared = if properties.is_empty() { "—".to_string() } else { properties.keys().cloned().collect::<Vec<_>>().join(", ") };
        return Err(format!("параметр {key} не объявлен. Объявлены: {declared}"));
    }
    let mut params = Map::new();
    for (key, property) in properties {
        if let Some(value) = provided.get(key).or_else(|| property.get("default")) {
            params.insert(key.clone(), value.clone());
        } else if required.contains(&key.as_str()) {
            return Err(format!("не передан обязательный параметр {key}"));
        }
    }
    Ok(params)
}

/// Проверить сведённые параметры схемой манифеста; параметры с отложенными
/// ссылками из проверки исключаются — их значения известны только в прогоне.
pub fn uses_params_defect(schema: Option<&Value>, params: &Map<String, Value>) -> Option<String> {
    let schema = schema?;
    let deferred: Vec<&String> = params.iter().filter(|(_, value)| has_deferred_value(value)).map(|(key, _)| key).collect();
    let mut schema = schema.clone();
    let mut value = params.clone();
    if !deferred.is_empty() {
        value.retain(|key, _| !deferred.contains(&key));
        if let Some(properties) = schema.get_mut("properties").and_then(Value::as_object_mut) {
            properties.retain(|key, _| !deferred.contains(&key));
        }
        if let Some(required) = schema.get_mut("required").and_then(Value::as_array_mut) {
            required.retain(|key| !key.as_str().is_some_and(|key| deferred.iter().any(|name| *name == key)));
        }
    }
    let remarks = ajv::validate(&schema, &Value::Object(value));
    (!remarks.is_empty()).then(|| remarks.iter().map(|remark| format!("{}: {}", if remark.path.is_empty() { "/" } else { &remark.path }, remark.message)).collect::<Vec<_>>().join("\n"))
}

/// Шаг `uses`, разрешённый насколько вышло.
pub struct UsesBuild {
    pub uses: UsesOrigin,
    pub outcome: ScriptOutcome,
    pub output_schema_path: Option<String>,
}

/// Файл шага и раннер, который его исполнит.
fn step_file(name: &str, file: &str, manifest: &Manifest, env: &ScriptEnv) -> Result<Result<ResolvedScript, ScriptUnresolved>, Fault> {
    let file = match within_step_dir(file, &manifest.step_dir) {
        Ok(file) => file,
        Err(detail) => return Ok(Err(ScriptUnresolved::ManifestInvalid { name: name.to_string(), manifest_path: manifest.path.clone(), detail })),
    };
    if !is_file(&file) {
        return Ok(Err(ScriptUnresolved::StepFileMissing { name: name.to_string(), manifest_path: manifest.path.clone(), expected_path: file }));
    }
    let content = read_lossy(&file).map_err(|error| Fault::new(format!("Не удалось прочитать файл шага {file}: {error}")))?;
    let (runner, command) = match select_runner(manifest.runner.as_deref(), &file, &content, env.config) {
        Ok(runner) => runner,
        Err(unresolved) => return Ok(Err(unresolved)),
    };
    let wrapper = resolve_wrapper(&env.config.runners[&runner], env.script_roots, env.engine_root)?;
    Ok(Ok(ResolvedScript {
        argv: command.into_iter().chain(wrapper).chain([file.clone()]).collect(),
        fingerprint: fingerprint_content(&content),
        absolute_path: file,
        layer: manifest.layer.clone(),
        package: manifest.package.clone(),
        runner,
    }))
}

/// Раннер шага в песочнице; приставка `burnex:` — поставки, в таблице раннеров его нет.
pub const SANDBOX_RUNNER: &str = "burnex:wasm";

/// Команда `burnex`, которой прогон вызывает шаг в песочнице.
pub const SANDBOX_COMMAND: &str = "package-step";

/// Скрытые команды остальных частей пакета, которые зовёт прогон.
pub const CHECK_COMMAND: &str = "package-check";
pub const AGENT_COMMAND: &str = "package-agent";
pub const SECRET_COMMAND: &str = "package-secret";

/// Предикат `check`: проверка из пакета, исполняемая в песочнице.
pub fn resolve_check(address: &str, with: Option<&Value>, env: &ScriptEnv, at: &str) -> Result<ScriptOutcome, Fault> {
    let params = with.cloned().unwrap_or_else(|| Value::Object(Map::new()));
    if has_deferred_value(&params) {
        return Err(Fault::new(format!("Параметры проверки {address} ссылаются на отложенное пространство")).at(Some(&format!("{at}.with"))).hint("Пространства jobs, run и env известны только в прогоне — передайте значение через вывод шага"));
    }
    let resolved = package_part(&env.script_roots.packages, address, |parts| &parts.checks).and_then(|(entry, declared)| {
        let (component, fingerprint) = component(&entry.dir, &declared)?;
        let name = address.rsplit('/').next().unwrap_or_default();
        Ok(ResolvedScript {
            argv: ["burnex", CHECK_COMMAND, &entry.name, name, &env.script_roots.project, &params.to_string()].map(str::to_string).to_vec(),
            fingerprint,
            absolute_path: component,
            layer: entry.layer.name().to_string(),
            package: Some(entry.name.clone()),
            runner: SANDBOX_RUNNER.to_string(),
        })
    });
    Ok(match resolved {
        Ok(resolved) => ScriptOutcome::Resolved(resolved),
        Err(detail) => ScriptOutcome::Unresolved(ScriptUnresolved::CheckUnavailable { name: address.to_string(), detail }),
    })
}

/// Компонент пакета и отпечаток его кода.
fn component(dir: &str, declared: &burnex_manifest::PackageManifest) -> Result<(String, String), String> {
    let path = join(&[dir, declared.wasm.as_deref().ok_or_else(|| format!("у пакета {} нет компонента wasm", declared.name))?]);
    let code = fs::read(&path).map_err(|error| format!("не прочитан компонент {path}: {error}"))?;
    Ok((path, hex(&Sha256::digest(&code))[..16].to_string()))
}

/// Шаг пакета в песочнице: код лежит в компоненте пакета, имя шага — в его манифесте.
/// Первое слово команды — `burnex` без пути: им становится исполняемый файл, который ведёт прогон.
fn sandboxed_step(name: &str, manifest: &Manifest, env: &ScriptEnv) -> Result<ResolvedScript, String> {
    let package = manifest.package.as_deref().ok_or("wasm: true действует только у шага пакета: код берётся из его компонента")?;
    let dir = dirname(&dirname(&manifest.step_dir));
    let declared = read_kernel_manifest(&dir, package)?;
    if !declared.parts.steps.contains_key(name) {
        return Err(format!("пакет {package} не объявляет шаг {name} в parts.steps"));
    }
    let (component, fingerprint) = component(&dir, &declared)?;
    Ok(ResolvedScript {
        argv: ["burnex", SANDBOX_COMMAND, package, name, &env.step_roots.project].map(str::to_string).to_vec(),
        fingerprint,
        absolute_path: component,
        layer: manifest.layer.clone(),
        package: manifest.package.clone(),
        runner: SANDBOX_RUNNER.to_string(),
    })
}

/// Разрешить переиспользуемый шаг: каталог по слоям, манифест, файл, параметры.
pub fn resolve_uses_step(name: &str, provided: &Map<String, Value>, env: &ScriptEnv) -> Result<UsesBuild, Fault> {
    let bare = |unresolved: ScriptUnresolved| UsesBuild { uses: UsesOrigin { name: name.to_string(), ..UsesOrigin::default() }, outcome: ScriptOutcome::Unresolved(unresolved), output_schema_path: None };
    let hit = match find_in_layers("steps", name, env.step_roots, &|dir| is_file(&join(&[dir, "step.yml"]))) {
        LayerSearch::Conflict(packages) => return Ok(bare(ScriptUnresolved::ResourceConflict { resource: "step".to_string(), name: name.to_string(), packages })),
        LayerSearch::Miss { searched, broken } => return Ok(bare(ScriptUnresolved::StepNotFound { name: name.to_string(), searched, broken: (!broken.is_empty()).then_some(broken) })),
        LayerSearch::Hit(hit) => hit,
    };
    let manifest = match read_manifest(name, hit.layer, &hit.path, hit.package) {
        Ok(manifest) => manifest,
        Err(unresolved) => return Ok(bare(unresolved)),
    };
    let origin = |params: Option<Map<String, Value>>| UsesOrigin {
        name: name.to_string(),
        layer: Some(manifest.layer.clone()),
        package: manifest.package.clone(),
        manifest_path: Some(manifest.path.clone()),
        manifest_fingerprint: Some(manifest.fingerprint.clone()),
        params,
        params_schema: manifest.params_schema.clone(),
    };
    let invalid = |detail: String| ScriptUnresolved::ManifestInvalid { name: name.to_string(), manifest_path: manifest.path.clone(), detail };
    let failed = |params: Option<Map<String, Value>>, unresolved: ScriptUnresolved, output_schema_path: Option<String>| UsesBuild { uses: origin(params), outcome: ScriptOutcome::Unresolved(unresolved), output_schema_path };

    let output_schema_path = match manifest.output_schema.as_deref() {
        None => None,
        Some(value) => {
            let resolved = match packaged_address_name(value) {
                Some(packaged) => packaged_schema_path(packaged, env.engine_root, &manifest.path, "output_schema").map_err(|fault| fault.message),
                None => within_step_dir(value, &manifest.step_dir),
            };
            match resolved {
                Ok(path) => Some(path),
                Err(detail) => return Ok(failed(None, invalid(detail), None)),
            }
        }
    };

    let resolved = match &manifest.file {
        Some(file) => step_file(name, file, &manifest, env)?,
        None => sandboxed_step(name, &manifest, env).map_err(invalid),
    };
    let resolved = match resolved {
        Ok(resolved) => resolved,
        Err(unresolved) => return Ok(failed(None, unresolved, output_schema_path)),
    };

    let params_invalid = |detail: String| ScriptUnresolved::ParamsInvalid { name: name.to_string(), manifest_path: manifest.path.clone(), detail };
    let params = match compose_params(manifest.params_schema.as_ref(), provided) {
        Ok(params) => params,
        Err(detail) => return Ok(failed(None, params_invalid(detail), output_schema_path)),
    };
    if let Some(detail) = uses_params_defect(manifest.params_schema.as_ref(), &params) {
        return Ok(failed(Some(params), params_invalid(detail), output_schema_path));
    }
    Ok(UsesBuild { uses: origin(Some(params)), outcome: ScriptOutcome::Resolved(resolved), output_schema_path })
}

/// Что в схемах пайплайна проверит только движок на Node: параметры шага `uses`, форма выхода шага и работы,
/// проверка `schema`. Файл, которого ещё нет, не судится: его проверит шаг, и неумение там — отказ.
pub fn foreign_schema(pipeline: &Pipeline) -> Option<String> {
    let in_file = |path: &String| ajv::unsupported(&serde_json::from_str(&fs::read_to_string(path).ok()?).ok()?);
    pipeline.jobs.iter().find_map(|job| {
        let checks = job.until.iter().flat_map(|until| &until.check).chain(job.steps.iter().flat_map(|step| &step.common.expect));
        let named = checks.filter_map(|predicate| if let Predicate::Schema { path } = predicate { Some(path) } else { None });
        let declared = job.steps.iter().filter_map(|step| match &step.body {
            StepBody::Run { output_schema_path, .. } | StepBody::Script { output_schema_path, .. } | StepBody::Agent { output_schema_path, .. } => output_schema_path.as_ref(),
            StepBody::Review { output_schema_path, .. } | StepBody::Discuss { output_schema_path, .. } => Some(output_schema_path),
            _ => None,
        });
        let params = job.steps.iter().find_map(|step| match &step.body {
            StepBody::Script { outcome: ScriptOutcome::Unresolved(ScriptUnresolved::ParamsForeign { detail, .. }), .. } => Some(detail.clone()),
            _ => None,
        });
        params.or_else(|| named.chain(declared).chain(job.output.iter().filter_map(|output| output.schema_path.as_ref())).find_map(in_file)).map(|what| format!("{what} (работа {})", job.id))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Готовые пакеты: каждый шаг из `parts.steps` можно позвать из пайплайна.
    #[test]
    fn every_declared_step_of_the_ready_packages_has_a_manifest() {
        for package in ["github", "jira"] {
            let dir = format!("{}/../../packages/{package}", env!("CARGO_MANIFEST_DIR"));
            let declared = burnex_manifest::PackageManifest::parse(&fs::read_to_string(format!("{dir}/package.yml")).unwrap(), package).unwrap();
            assert!(!declared.parts.steps.is_empty());
            for name in declared.parts.steps.keys() {
                let manifest = read_manifest(name, "home", &format!("{dir}/steps/{name}"), Some(package.to_string())).unwrap_or_else(|refusal| panic!("{package}/{name}: {refusal:?}"));
                assert!(manifest.file.is_none() && manifest.params_schema.is_some(), "{package}/{name}");
            }
        }
    }
}
