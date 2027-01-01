//! `GET /api/models`: какие модели называет CLI каждого агента (`src/parts/ui/models.ts`,
//! `src/parts/pipeline/backend/models.ts`). Проба — короткий процесс без обращения к сети моделей;
//! её исход держится до перезапуска демона или `?refresh=1`.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use axum::extract::{Query, State};
use axum::http::{HeaderMap, Method, StatusCode, Uri};
use axum::response::Response;
use burnex_document::config::typed::Config;
use burnex_document::lint::name_glob_matches;
use burnex_document::load::is_engine_variable;
use burnex_project::settings::{home_config, home_fault, read_settings};
use futures_util::future::join_all;
use serde_json::{Map, Value, json};
use tokio::sync::OnceCell;

use crate::exec::{Ended, Spawn, run};
use crate::{Shared, forward, node_fail, node_json, project_place};

const LIMIT: Duration = Duration::from_secs(10);
/// Текст CLI показывается как есть, но не безгранично.
const MAX_TEXT: usize = 2_000;

/// Исходы проб: бэкенд и команда, которой его пробовали.
#[derive(Default)]
pub(crate) struct Memory(Mutex<HashMap<(String, String), Probes>>);

#[derive(Default)]
struct Probes {
    /// Последняя проба: одновременные запросы ждут её, а не запускают свою.
    latest: Arc<OnceCell<Value>>,
    /// Последний известный исход: пока идёт новая проба, виден прежний.
    settled: Option<Value>,
}

impl Memory {
    fn with<T>(&self, name: &str, command: &str, work: impl FnOnce(&mut Probes) -> T) -> T {
        work(self.0.lock().unwrap_or_else(PoisonError::into_inner).entry((name.to_string(), command.to_string())).or_default())
    }

    /// Исход без новой пробы: экран здоровья CLI не запускает.
    pub(crate) fn held(&self, name: &str, command: &str) -> Option<Value> {
        self.with(name, command, |probes| probes.settled.clone())
    }

    async fn discover(&self, name: &str, config: &Config, cwd: &Path, refresh: bool) -> Value {
        let (Some(backend), Some((args, parse))) = (config.backends.get(name), probe_of(name)) else { return json!({ "status": "unsupported" }) };
        let cell = self.with(name, &backend.command, |probes| {
            if refresh {
                probes.latest = Arc::default();
            }
            probes.latest.clone()
        });
        let result = cell.get_or_init(|| probe(name, config, cwd, args, parse)).await.clone();
        self.with(name, &backend.command, |probes| {
            // Исход пробы, которую обогнало обновление, последним не считается.
            if Arc::ptr_eq(&probes.latest, &cell) {
                probes.settled = Some(result.clone());
            }
        });
        result
    }
}

type Parse = fn(&str) -> Vec<Value>;

/// Аргументы пробы и разбор её вывода; у остальных бэкендов списка моделей нет.
fn probe_of(name: &str) -> Option<(&'static [&'static str], Parse)> {
    Some(match name {
        "claude" => (&["--help"], claude_models),
        "codex" => (&["debug", "models"], codex_models),
        "cursor-agent" => (&["models"], cursor_models),
        _ => return None,
    })
}

/// Окружение команды бэкенда: окружение демона, поверх — переменные бэкенда, за вычетом `env_deny`.
pub(crate) fn backend_env(config: &Config, name: &str) -> BTreeMap<String, String> {
    let own = config.backends.get(name).into_iter().flat_map(|backend| backend.env.clone());
    let inherited = std::env::vars_os().filter_map(|(name, value)| Some((name.into_string().ok()?, value.into_string().ok()?)));
    let mut env: BTreeMap<String, String> = inherited.chain(own).collect();
    env.retain(|name, _| is_engine_variable(name) || !config.env_deny.iter().any(|pattern| name_glob_matches(pattern, name)));
    env
}

async fn probe(name: &str, config: &Config, cwd: &Path, args: &[&str], parse: Parse) -> Value {
    let command = &config.backends[name].command;
    let argv: Vec<String> = std::iter::once(command.clone()).chain(args.iter().map(|arg| (*arg).to_string())).collect();
    let env = backend_env(config, name).into_iter().collect();
    match run(Spawn { argv: &argv, cwd, env: Some(env), stdin: "", timeout: Some(LIMIT) }).await {
        Ended::NotStarted(_) => json!({ "status": "not_installed", "command": command }),
        Ended::Timeout => json!({ "status": "timeout" }),
        Ended::Exited { code: Some(0), stdout, .. } => {
            let mut seen = HashSet::new();
            let models: Vec<Value> = parse(&stdout).into_iter().filter(|model| seen.insert(model["name"].as_str().unwrap_or_default().to_string())).collect();
            if models.is_empty() { json!({ "status": "unparsed" }) } else { json!({ "status": "ok", "models": models }) }
        }
        Ended::Exited { stdout, stderr, .. } => {
            let text = if stderr.trim().is_empty() { stdout } else { stderr };
            json!({ "status": "failed", "message": text.trim().chars().take(MAX_TEXT).collect::<String>() })
        }
    }
}

/// Непустой текст поля без пробелов по краям.
fn text(value: &Value) -> Option<&str> {
    value.as_str().map(str::trim).filter(|text| !text.is_empty())
}

fn named(name: &str, fields: impl IntoIterator<Item = (&'static str, Option<Value>)>) -> Value {
    let mut model = Map::from_iter([("name".to_string(), json!(name))]);
    model.extend(fields.into_iter().filter_map(|(key, value)| Some((key.to_string(), value?))));
    Value::Object(model)
}

/// Каталог `codex debug models`: только показываемые модели, по приоритету.
fn codex_models(stdout: &str) -> Vec<Value> {
    let source: Value = serde_json::from_str(stdout).unwrap_or_default();
    let mut models: Vec<(f64, &str, Value)> = Vec::new();
    for model in source["models"].as_array().into_iter().flatten().filter(|model| model["visibility"] == "list") {
        let Some(slug) = text(&model["slug"]) else { continue };
        let mut efforts: Vec<Value> = Vec::new();
        for level in model["supported_reasoning_levels"].as_array().into_iter().flatten() {
            let Some(name) = text(&level["effort"]).filter(|name| !efforts.iter().any(|known| known["name"] == *name)) else { continue };
            efforts.push(named(name, [("description", text(&level["description"]).map(Value::from))]));
        }
        let fields = [
            ("label", text(&model["display_name"]).map(Value::from)),
            ("title", text(&model["description"]).map(Value::from)),
            ("defaultEffort", text(&model["default_reasoning_level"]).map(Value::from)),
            ("efforts", (!efforts.is_empty()).then(|| json!(efforts))),
        ];
        models.push((model["priority"].as_f64().unwrap_or(f64::INFINITY), slug, named(slug, fields)));
    }
    models.sort_by(|left, right| left.0.total_cmp(&right.0).then_with(|| left.1.cmp(right.1)));
    models.into_iter().map(|(.., model)| model).collect()
}

/// Список `cursor-agent models`: строки `<имя> - <название>`.
fn cursor_models(stdout: &str) -> Vec<Value> {
    let line_of = |line: &str| {
        let (name, label) = line.trim().split_once(" - ")?;
        let valid = name.starts_with(|first: char| first.is_ascii_alphanumeric()) && name.chars().all(|unit| unit.is_ascii_alphanumeric() || "._:/-".contains(unit)) && !label.is_empty();
        // Пометка текущей или умолчательной модели — не часть названия.
        let lower = label.to_ascii_lowercase();
        let marker = ["(current)", "(default)"].iter().find(|marker| lower.ends_with(*marker));
        let label = marker.map_or(label, |marker| &label[..label.len() - marker.len()]).trim();
        valid.then(|| named(name, [("label", (!label.is_empty()).then(|| json!(label)))]))
    };
    stdout.lines().filter_map(line_of).collect()
}

/// Имена в одинарных кавычках из описания `--model` в `claude --help`.
fn claude_models(help: &str) -> Vec<Value> {
    let word = |unit: char| unit.is_ascii_alphanumeric() || unit == '_';
    let mut lines = help.split('\n').skip_while(|line| !line.strip_prefix("  --model").is_some_and(|rest| !rest.starts_with(word)));
    let Some(first) = lines.next() else { return Vec::new() };
    let rest = lines.take_while(|line| line.starts_with("   ") && !line.trim().is_empty());
    let section = std::iter::once(first).chain(rest).collect::<Vec<_>>().join(" ");
    let mut models = Vec::new();
    let mut left = section.as_str();
    while let Some(open) = left.find('\'') {
        left = &left[open + 1..];
        let end = left.find(|unit| !word(unit) && unit != '.' && unit != '-').unwrap_or(left.len());
        // Апостроф притяжательной формы именем не кончается кавычкой.
        if end > 0 && left[end..].starts_with('\'') {
            models.push(json!({ "name": left[..end] }));
            left = &left[end + 1..];
        }
    }
    models
}

pub(crate) async fn list(State(app): Shared, uri: Uri, headers: HeaderMap) -> Response {
    let Some(place) = app.place.as_ref().map(project_place) else { return forward(&app, Method::GET, uri, headers, Default::default()).await };
    let refresh = Query::<Vec<(String, String)>>::try_from_uri(&uri).is_ok_and(|Query(query)| query.iter().find(|(key, _)| key == "refresh").is_some_and(|(_, value)| value == "1"));
    let cwd = std::env::current_dir().unwrap_or_else(|_| place.user_home.clone());
    // Состав агентов — тот же, что у `/api/settings`.
    let read = tokio::task::spawn_blocking(move || match (read_settings(&place), home_config(&place)) {
        (Some(settings), Some(resolved)) => Ok(Some((settings, resolved.config))),
        _ => home_fault(&place).map_or(Ok(None), Err),
    });
    let (settings, config) = match read.await {
        Ok(Ok(Some(read))) => read,
        Ok(Ok(None)) => return forward(&app, Method::GET, uri, headers, Default::default()).await,
        Ok(Err(refusal)) => return node_fail(StatusCode::INTERNAL_SERVER_ERROR, refusal.message),
        Err(error) => return node_fail(StatusCode::INTERNAL_SERVER_ERROR, error),
    };
    let probes = settings["backends"].as_array().into_iter().flatten().map(|backend| {
        let (app, config, cwd) = (&app, &config, &cwd);
        async move {
            let name = backend["name"].as_str().unwrap_or_default();
            let result = if backend["available"] == true { app.models.discover(name, config, cwd, refresh).await } else { json!({ "status": "unsupported" }) };
            (name.to_string(), result)
        }
    });
    let backends: Map<String, Value> = join_all(probes).await.into_iter().collect();
    node_json(StatusCode::OK, &json!({ "backends": backends }))
}
