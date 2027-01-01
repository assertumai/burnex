//! Экран «Secrets» (`GET /api/secrets`): разрешается ли каждый объявленный секрет и каждая запись учётных
//! данных. Проверка — настоящее обращение к источнику, теми же словами, какими отказал бы запуск.
//!
//! Значение из этого модуля не выходит: проба сворачивается в исход, где для него нет места.

use std::path::{Path, PathBuf};
use std::time::Duration;

use axum::extract::State;
use axum::http::{HeaderMap, Method, StatusCode, Uri};
use axum::response::Response;
use burnex_document::packages::package_secrets;
use burnex_document::uses::SECRET_COMMAND;
use burnex_engine::secrets::parse_env_file;
use burnex_journal::clock::{iso, now_ms};
use burnex_project::secrets::declared_secrets;
use futures_util::future::join_all;
use serde_json::{Map, Value, json};

use crate::exec::{Ended, Spawn, run};
use crate::{Shared, forward, node_fail, node_json, project_place, schedule};

/// Срок проб одного проекта: сетевое хранилище пакета не должно держать страницу.
const LIMIT: Duration = Duration::from_secs(10);
/// Заблокированная связка ключей поднимает системный диалог: столько его ждут.
const KEYCHAIN_LIMIT: Duration = Duration::from_secs(5);
/// Код `security`, когда записи нет.
const ITEM_NOT_FOUND: i32 = 44;
const MIN_LENGTH: usize = 8;
const ENV_FILE: &str = "env-file";
const KEYCHAIN: &str = "keychain";

/// Почему значения нет: статус записи, причина и подсказка.
struct Refused {
    status: &'static str,
    reason: String,
    hint: Option<String>,
}

fn not_found(reason: impl Into<String>) -> Refused {
    Refused { status: "not-found", reason: reason.into(), hint: None }
}

fn unavailable(reason: impl Into<String>) -> Refused {
    Refused { status: "provider-unavailable", ..not_found(reason) }
}

/// Запись, которую проверяют: секрет пайплайна либо учётные данные бэкенда.
struct Target<'a> {
    /// Начало текста отказа.
    refused: String,
    at: String,
    provider: &'a str,
    params: &'a Map<String, Value>,
    /// Имя записи в словах источника.
    secret: &'a str,
    env: &'a str,
    /// Каталог, от которого отсчитываются пути параметров.
    root: &'a Path,
    project: &'a Path,
}

/// Чем параметры не подходят источнику: обязательные поля, лишние поля, непустые строки.
fn params_issue(params: &Map<String, Value>, known: &[&str], required: &[&str]) -> Option<String> {
    let missing = required.iter().filter(|key| !params.contains_key(**key)).map(|key| format!("параметры must have required property '{key}'"));
    let extra = params.keys().filter(|key| !known.contains(&key.as_str())).map(|_| "параметры must NOT have additional properties".to_string());
    let wrong = known.iter().filter_map(|key| match params.get(*key)? {
        Value::String(text) if text.is_empty() => Some(format!("/{key} must NOT have fewer than 1 characters")),
        Value::String(_) => None,
        _ => Some(format!("/{key} must be string")),
    });
    let issues: Vec<String> = missing.chain(extra).chain(wrong).collect();
    (!issues.is_empty()).then(|| issues.join("; "))
}

impl Target<'_> {
    fn text(&self, key: &str) -> Option<&str> {
        self.params.get(key).and_then(Value::as_str)
    }

    /// Значение от источника, ещё не проверенное. Ответ источника без его имени и записи.
    async fn value(&self) -> Result<String, Refused> {
        match self.provider {
            ENV_FILE => self.file_value(),
            KEYCHAIN => self.keychain_value().await,
            _ => self.packaged_value().await,
        }
    }

    fn file_value(&self) -> Result<String, Refused> {
        let file = self.text("file").unwrap_or_default();
        let path = burnex_document::paths::resolve(&self.root.to_string_lossy(), file);
        if !Path::new(&path).exists() {
            return Err(not_found(format!("файл {file} не найден (искали {path})")));
        }
        let key = self.text("key").unwrap_or(self.env);
        let found = parse_env_file(Path::new(&path)).into_iter().rev().find(|(name, _)| name == key);
        found.map(|(_, value)| value).ok_or_else(|| not_found(format!("в файле {file} нет ключа {key}")))
    }

    /// Запись связки ключей. В отказ не попадает вывод `security`: в нём бывают чужие секреты.
    async fn keychain_value(&self) -> Result<String, Refused> {
        let (service, account) = (self.text("service").unwrap_or_default(), self.text("account").unwrap_or_default());
        let entry = format!("service={service}, account={account}");
        if !cfg!(target_os = "macos") {
            return Err(unavailable(format!("провайдер keychain доступен только на macOS ({entry})")));
        }
        let argv = ["security", "find-generic-password", "-a", account, "-s", service, "-w"].map(String::from);
        match run(Spawn { argv: &argv, cwd: self.root, env: None, stdin: "", timeout: Some(KEYCHAIN_LIMIT) }).await {
            Ended::Exited { code: Some(0), stdout, .. } => Ok(stdout.strip_suffix('\n').unwrap_or(&stdout).to_string()),
            Ended::Exited { code: Some(ITEM_NOT_FOUND), .. } => Err(not_found(format!("в связке ключей нет записи {entry}"))),
            Ended::Exited { code, .. } => Err(not_found(format!("security завершилась с кодом {} ({entry})", code.map_or("null".to_string(), |code| code.to_string())))),
            Ended::Timeout => Err(unavailable(format!("security не ответила за {} с или запуск отменён ({entry}); связка ключей заблокирована? Разблокируйте её или разрешите доступ security к записи («Always Allow»)", KEYCHAIN_LIMIT.as_secs()))),
            Ended::NotStarted(error) if error.kind() == std::io::ErrorKind::NotFound => Err(unavailable(format!("команда security не найдена ({entry})"))),
            Ended::NotStarted(error) => Err(not_found(format!("security не запустилась: {error} ({entry})"))),
        }
    }

    /// Источник из пакета: его код исполняет в песочнице сам `burnex` отдельным процессом.
    async fn packaged_value(&self) -> Result<String, Refused> {
        let (package, name) = self.provider.split_once('/').unwrap_or_default();
        let burnex = std::env::current_exe().map_err(|error| unavailable(error.to_string()))?;
        let argv = [burnex.to_string_lossy().into_owned(), SECRET_COMMAND.to_string(), package.to_string(), name.to_string(), self.project.to_string_lossy().into_owned()];
        let input = json!({ "params": self.params, "secret": self.secret, "env": self.env }).to_string();
        match run(Spawn { argv: &argv, cwd: self.project, env: None, stdin: &input, timeout: Some(LIMIT) }).await {
            Ended::Exited { code: Some(0), stdout, .. } => Ok(stdout),
            Ended::Exited { stderr, .. } => Err(not_found(stderr.trim())),
            Ended::NotStarted(error) => Err(unavailable(error.to_string())),
            Ended::Timeout => Err(unavailable(format!("нет ответа за {} с", LIMIT.as_secs()))),
        }
    }

    /// Годится ли запись: источник известен, параметры по его схеме, значение можно замаскировать в журнале.
    async fn check(&self, providers: &[String]) -> Result<(), Refused> {
        let provider = self.provider;
        if !providers.iter().any(|known| known == provider) {
            return Err(Refused { hint: Some(format!("Доступны: {}", providers.join(", "))), ..unavailable(format!("провайдер {provider} не зарегистрирован")) });
        }
        let issue = match provider {
            ENV_FILE => params_issue(self.params, &["file", "key"], &["file"]),
            KEYCHAIN => params_issue(self.params, &["service", "account"], &["service", "account"]),
            // Параметры источника из пакета проверяет его код.
            _ => None,
        };
        if let Some(issue) = issue {
            return Err(not_found(format!("параметры не соответствуют схеме провайдера {provider}: {issue}")));
        }
        let value = self.value().await.map_err(|refused| Refused { reason: format!("провайдер {provider} завершился ошибкой: секрет {}: {}", self.secret, refused.reason), ..refused })?;
        if value.is_empty() {
            return Err(not_found(format!("провайдер {provider} вернул пустое значение")));
        }
        if value.encode_utf16().count() < MIN_LENGTH {
            return Err(Refused { hint: Some("Короткое значение нельзя надёжно замаскировать в журнале: оно совпадало бы с обычным текстом".to_string()), ..not_found(format!("значение короче {MIN_LENGTH} символов")) });
        }
        if value.contains(['\r', '\n']) {
            return Err(Refused { hint: Some("Маскирование построчное; многострочный материал (например, PEM) передайте путём к файлу".to_string()), ..not_found("значение содержит перевод строки") });
        }
        Ok(())
    }

    /// Исход записи: статус, а при отказе — причина, место и подсказка.
    async fn outcome(&self, providers: &[String]) -> Map<String, Value> {
        let checked = tokio::time::timeout(LIMIT, self.check(providers)).await.unwrap_or_else(|_| Err(unavailable(format!("провайдер {} не ответил до истечения срока пробы или отмены запроса", self.provider))));
        let mut view = Map::new();
        let Err(refused) = checked else {
            view.insert("status".into(), json!("resolved"));
            return view;
        };
        view.insert("status".into(), json!(refused.status));
        view.insert("reason".into(), json!(format!("{}: {}", self.refused, refused.reason)));
        view.insert("reasonAt".into(), json!(self.at));
        if let Some(hint) = refused.hint {
            view.insert("reasonHint".into(), json!(hint));
        }
        view
    }
}

fn word<'a>(entry: &'a Value, key: &str) -> &'a str {
    entry[key].as_str().unwrap_or_default()
}

/// Запись экрана с исходом её пробы; `target` берёт из записи то, что проверяется.
async fn settled<'a>(entries: &'a Value, providers: &[String], target: impl Fn(&'a Value, &'a Map<String, Value>) -> Target<'a>) -> Value {
    let probes = entries.as_array().into_iter().flatten().filter_map(|entry| Some((entry, target(entry, entry["params"].as_object()?)))).map(|(entry, target)| async move {
        let mut view = entry.as_object().cloned().unwrap_or_default();
        view.extend(target.outcome(providers).await);
        Value::Object(view)
    });
    // Пробы одного проекта идут вместе: время ответа задаёт самый медленный источник, а не сумма всех.
    join_all(probes).await.into()
}

/// Проект экрана с исходами проб и перечнем источников секретов.
async fn project_view(project: &Value, burnex_home: &Path) -> Value {
    let root = PathBuf::from(word(project, "projectPath"));
    let refused = project.get("error").is_some();
    let mut named: Vec<(String, String)> = Vec::new();
    if !refused {
        named.extend([ENV_FILE, KEYCHAIN].map(|name| (name.to_string(), "встроенный".to_string())));
        named.extend(package_secrets(Some(&root), burnex_home).into_iter().map(|name| (name.clone(), name.split('/').next().unwrap_or_default().to_string())));
        named.sort();
    }
    let providers: Vec<String> = named.iter().map(|(name, _)| name.clone()).collect();
    let secrets = settled(&project["secrets"], &providers, |entry, params| {
        let name = word(entry, "name");
        Target { refused: format!("Секрет {name} не разрешён"), at: format!("secrets.{name}"), provider: word(entry, "provider"), params, secret: name, env: word(entry, "env"), root: &root, project: &root }
    });
    let credentials = settled(&project["credentials"], &providers, |entry, params| {
        let at = word(entry, "at");
        Target { refused: format!("Учётные данные {at} не разрешены"), at: at.to_string(), provider: word(entry, "provider"), params, secret: at, env: word(entry, "variable"), root: burnex_home, project: &root }
    });
    let (secrets, credentials) = tokio::join!(secrets, credentials);

    let mut view = Map::new();
    for (key, value) in project.as_object().into_iter().flatten() {
        let value = match key.as_str() {
            "secrets" => {
                view.insert("providers".into(), named.iter().map(|(name, owner)| json!({ "name": name, "owner": owner })).collect());
                secrets.clone()
            }
            "credentials" => credentials.clone(),
            _ => value.clone(),
        };
        view.insert(key.clone(), value);
    }
    Value::Object(view)
}

pub(crate) async fn list(State(app): Shared, uri: Uri, headers: HeaderMap) -> Response {
    let Some(place) = app.place.clone() else { return forward(&app, Method::GET, uri, headers, Default::default()).await };
    let burnex_home = place.burnex_home.clone();
    let declared = tokio::task::spawn_blocking(move || {
        let cwd = std::env::current_dir().unwrap_or_else(|_| place.user_home.clone());
        let daemon = place.resolve(&cwd).map_err(|fault| fault.message)?;
        Ok::<_, String>(declared_secrets(&project_place(&place), &schedule::runs_root(&place), &daemon.config, &iso(now_ms())))
    });
    let mut view = match declared.await {
        Ok(Ok(Some(view))) => view,
        Ok(Ok(None)) => return forward(&app, Method::GET, uri, headers, Default::default()).await,
        Ok(Err(reason)) => return node_fail(StatusCode::INTERNAL_SERVER_ERROR, reason),
        Err(error) => return node_fail(StatusCode::INTERNAL_SERVER_ERROR, error),
    };
    let mut projects = Vec::new();
    for project in view["projects"].as_array().into_iter().flatten() {
        projects.push(project_view(project, &burnex_home).await);
    }
    view["projects"] = json!(projects);
    node_json(StatusCode::OK, &view)
}
