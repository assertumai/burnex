//! Сборка действующей конфигурации: встроенные умолчания, файл пользователя
//! (`~/.burnex/config.yml`), файл проекта (`.burnex/config.yml`), флаги.
//! Правила те же, что в `src/parts/pipeline/config/resolve.ts`.
//!
//! Плагины на JavaScript в процесс на Rust не загружаются. Из ключа `plugins`
//! узнаются только бэкенды поставки: их умолчания ложатся слоем после
//! встроенных. Остальные модули названы в `foreign_plugins` — команда решает,
//! отказать или передать работу движку Node.

use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use burnex_base::Fault;
use indexmap::IndexMap;
use serde::Deserialize;
use serde_json::Value;

use super::merge::{Layer, MergeOptions, MergeResult, Source, flatten, matches_key_pattern, merge_layers, unflatten};
use super::typed::{Config, SHIPPED, build_config};
use crate::packages::package_agents;
use crate::schema::{Kind, explain, normalized, schema_of};

pub const CABINET_DIR_NAME: &str = ".burnex";
pub const LEGACY_CABINET_DIR_NAME: &str = ".stepcast";

/// Правила ключей, выгруженные из `config/schema.ts`.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct KeyRules {
    #[serde(flatten)]
    merge: MergeOptions,
    /// Ключи, допустимые только в файле пользователя: проектный файл попадает в репозиторий.
    global_only: Vec<String>,
    /// Ключи, допустимые только в файле проекта.
    project_only: Vec<String>,
}

static RULES: LazyLock<KeyRules> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../../schemas/config.rules.json")).unwrap_or(KeyRules { merge: MergeOptions::default(), global_only: Vec::new(), project_only: Vec::new() })
});
static DEFAULTS: LazyLock<Value> = LazyLock::new(|| serde_json::from_str(include_str!("../../schemas/config.defaults.json")).unwrap_or(Value::Null));

fn prefer_existing(current: PathBuf, legacy: PathBuf) -> PathBuf {
    if !current.exists() && legacy.exists() { legacy } else { current }
}

/// Каталог Burnex в доме пользователя; прежнее имя берётся, когда нового нет.
///
/// `BURNEX_HOME` называет его прямо, но только для самого пользователя процесса: дом, заданный
/// вызывающим (другой пользователь, проверка), переменная не подменяет.
pub fn home_root(home: &Path) -> PathBuf {
    let variable = |name: &str| std::env::var_os(name).filter(|value| !value.is_empty()).map(PathBuf::from);
    if variable("HOME").is_some_and(|own| own == home)
        && let Some(root) = variable("BURNEX_HOME").or_else(|| variable("STEPCAST_HOME"))
    {
        return root;
    }
    prefer_existing(home.join(CABINET_DIR_NAME), home.join(LEGACY_CABINET_DIR_NAME))
}

/// Кабинет проекта.
pub fn cabinet_dir(root: &Path) -> PathBuf {
    prefer_existing(root.join(CABINET_DIR_NAME), root.join(LEGACY_CABINET_DIR_NAME))
}

/// Развернуть `~` в начале пути.
pub fn expand_home(input: &str, home: &Path) -> PathBuf {
    match input.strip_prefix('~') {
        Some("") => home.to_path_buf(),
        Some(rest) if rest.starts_with('/') => home.join(&rest[1..]),
        _ => PathBuf::from(input),
    }
}

/// Какой файл проекта читать.
#[derive(Debug, Clone, Default)]
pub enum ProjectFile {
    /// `config.yml` в кабинете каталога `cwd`.
    #[default]
    Cabinet,
    /// Проектный слой не читается вовсе.
    Skip,
    At(PathBuf),
}

#[derive(Debug, Clone, Default)]
pub struct ResolveOptions {
    pub cwd: PathBuf,
    /// Дом пользователя.
    pub home: PathBuf,
    pub global_path: Option<PathBuf>,
    pub project: ProjectFile,
    /// Флаги командной строки: ключ через точку и значение.
    pub flags: Vec<(String, Value)>,
}

/// Действующая конфигурация плоскими ключами, с происхождением каждого значения.
#[derive(Debug, Clone)]
pub struct Resolved {
    pub merged: MergeResult,
    pub global_path: PathBuf,
    pub project_path: Option<PathBuf>,
    pub config: Config,
    /// Модули ключа `plugins`, которые Rust исполнить не может.
    pub foreign_plugins: Vec<String>,
    /// Поставляемые модули ключа `plugins`, принятые в расчёт.
    pub shipped_plugins: Vec<String>,
    /// Агенты действующих пакетов, `<пакет>/<имя>`: каждый — бэкенд со своим именем.
    pub package_agents: Vec<String>,
    cwd: PathBuf,
    home: PathBuf,
}

impl Resolved {
    pub fn value(&self, key: &str) -> Option<&Value> {
        self.merged.values.get(key)
    }

    /// Корень прогонов: `runs.root` с развёрнутым `~`, относительный путь — от `cwd`.
    pub fn runs_root(&self) -> Result<PathBuf, Fault> {
        let root = self.value("runs.root").and_then(Value::as_str).ok_or_else(|| Fault::new("Ключ runs.root не задан").at(Some("runs.root")))?;
        Ok(self.cwd.join(expand_home(root, &self.home)))
    }
}

/// Прочитать файл конфигурации. Отсутствующий файл — не отказ, пустой — пустой слой.
pub fn read_config_file(path: &Path) -> Result<Option<Value>, Fault> {
    let shown = path.to_string_lossy();
    let file = Some(shown.as_ref());
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(Fault::new(format!("Не удалось прочитать конфигурацию: {error}")).file(file)),
    };
    let document: Value = match yaml_serde::from_str(&text) {
        Ok(document) => document,
        Err(error) => return Err(Fault::new(format!("Конфигурация не разбирается как YAML: {error}")).file(file)),
    };
    if document.is_null() {
        return Ok(Some(Value::Object(serde_json::Map::new())));
    }
    let schema = schema_of(Kind::Config);
    if let Some(failure) = explain(schema, &document) {
        return Err(Fault::new(format!("Конфигурация не соответствует схеме: {}", failure.message))
            .at(failure.at.as_deref())
            .hint("Неизвестный ключ почти всегда опечатка — сверьтесь с docs/config.md")
            .file(file));
    }
    Ok(Some(normalized(schema, &document)))
}

/// Отказать, если файл называет ключ, которому в нём не место.
fn reject_misplaced(config: &Value, path: &Path, patterns: &[String], place: &str, hint: &str) -> Result<(), Fault> {
    for (key, _) in flatten(config) {
        for pattern in patterns {
            if matches_key_pattern(&key, pattern)? {
                return Err(Fault::new(format!("Ключ {key} допустим только в {place} конфигурации")).file(Some(&path.to_string_lossy())).at(Some(&key)).hint(hint));
            }
        }
    }
    Ok(())
}

/// Собрать конфигурацию. Каждый следующий источник перекрывает предыдущий;
/// исключения — объединяемые списки запретов и потолки, которые можно только ужесточить.
pub fn resolve_config(options: &ResolveOptions) -> Result<Resolved, Fault> {
    let global_path = options.global_path.clone().unwrap_or_else(|| home_root(&options.home).join("config.yml"));
    let project_path = match &options.project {
        ProjectFile::Cabinet => Some(cabinet_dir(&options.cwd).join("config.yml")),
        ProjectFile::Skip => None,
        ProjectFile::At(path) => Some(path.clone()),
    };
    let file_source = |path: &Path| Source::File { path: path.to_string_lossy().into_owned() };
    let mut layers = vec![Layer { source: Source::Builtin, values: DEFAULTS.clone() }];
    let mut plugins: Vec<String> = Vec::new();
    let mut listed = |config: &Value| {
        for module in config.get("plugins").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str) {
            let module = module.strip_prefix("stepcast/").map_or_else(|| module.to_string(), |rest| format!("burnex/{rest}"));
            if !plugins.contains(&module) {
                plugins.push(module);
            }
        }
    };
    let global = read_config_file(&global_path)?;
    let project = match &project_path {
        Some(path) => read_config_file(path)?,
        None => None,
    };
    global.iter().chain(&project).for_each(&mut listed);
    let mut foreign_plugins = Vec::new();
    let mut shipped_plugins = Vec::new();
    for module in plugins {
        match SHIPPED.backends.iter().find(|shipped| shipped.specifier == module) {
            Some(shipped) => {
                layers.push(Layer { source: Source::Plugin { name: shipped.plugin.clone() }, values: serde_json::json!({ "backends": shipped.backends }) });
                shipped_plugins.push(module);
            }
            None => foreign_plugins.push(module),
        }
    }
    let home = global_path.parent().unwrap_or(&options.home);
    let package_agents = package_agents(burnex_kernel::Paths::find_project(&options.cwd, home).as_deref(), home);
    for agent in &package_agents {
        let package = agent.split('/').next().unwrap_or_default().to_string();
        layers.push(Layer { source: Source::Plugin { name: package }, values: serde_json::json!({ "backends": { agent: { "command": agent } } }) });
    }
    if let Some(config) = global {
        reject_misplaced(&config, &global_path, &RULES.project_only, "проектной", "Перенесите значение в .burnex/config.yml")?;
        layers.push(Layer { source: file_source(&global_path), values: config });
    }
    if let Some(path) = &project_path
        && let Some(config) = project
    {
        reject_misplaced(&config, path, &RULES.global_only, "глобальной", "Проектный конфиг попадает в репозиторий — перенесите значение в ~/.burnex/config.yml")?;
        layers.push(Layer { source: file_source(path), values: config });
    }
    for (name, value) in &options.flags {
        let flag = name.rsplit('.').next().unwrap_or(name);
        layers.push(Layer { source: Source::Flag { name: format!("--{flag}") }, values: unflatten(&IndexMap::from([(name.clone(), value.clone())])) });
    }
    let merged = merge_layers(&layers, &RULES.merge)?;
    let config = build_config(&merged, &options.cwd.to_string_lossy(), &options.home.to_string_lossy(), &global_path.to_string_lossy())?;
    Ok(Resolved { merged, global_path, project_path, config, foreign_plugins, shipped_plugins, package_agents, cwd: options.cwd.clone(), home: options.home.clone() })
}

/// Браузерная половина плагина, у которого есть только она (`src/kernel/tree/manifest.ts`): её исполняет
/// страница, движок для такого плагина не нужен. `None` — у плагина есть серверная половина либо манифест негоден.
pub fn page_plugin(dir: &Path) -> Option<PathBuf> {
    let manifest: Value = serde_json::from_str(&std::fs::read_to_string(dir.join("plugin.json")).ok()?).ok()?;
    let named = |(field, value): (&String, &Value)| ["version", "description", "browser"].contains(&field.as_str()) && value.as_str().is_some_and(|text| !text.is_empty());
    let half = manifest.as_object().filter(|fields| fields.iter().all(named))?.get("browser")?.as_str()?;
    let root = dir.canonicalize().ok()?;
    // Ссылка наружу вынесла бы на страницу любой файл диска. `join` от корня отбросил бы сам каталог.
    dir.join(half.trim_start_matches('/')).canonicalize().ok().filter(|file| file.starts_with(&root))
}

/// Есть ли в каталоге плагинов такой, который исполняет движок.
fn has_engine_plugins(dir: &Path) -> bool {
    std::fs::read_dir(dir).is_ok_and(|entries| entries.flatten().any(|entry| entry.path().is_dir() && page_plugin(&entry.path()).is_none()))
}

/// Участвуют ли в проекте плагины: ключ `plugins`, каталоги плагинов, патчи состава, плагины пакетов.
pub fn has_plugins(resolved: &Resolved, cwd: &Path) -> bool {
    !resolved.shipped_plugins.is_empty() || has_foreign_plugins(resolved, cwd)
}

/// Участвуют ли плагины помимо встроенных в поставку бэкендов.
pub fn has_foreign_plugins(resolved: &Resolved, cwd: &Path) -> bool {
    let home = resolved.global_path.parent().unwrap_or(Path::new("")).to_path_buf();
    let cabinet = cabinet_dir(cwd);
    if !resolved.foreign_plugins.is_empty() {
        return true;
    }
    if [&home, &cabinet].iter().any(|dir| has_engine_plugins(&dir.join("plugins")) || dir.join("plugins.patch.yml").exists()) {
        return true;
    }
    let index = crate::packages::build_package_index(Some(&cwd.to_string_lossy()), &resolved.global_path.to_string_lossy());
    index.packages.iter().filter(|package| package.is_active()).any(|package| has_engine_plugins(&Path::new(&package.dir).join("plugins")))
}
