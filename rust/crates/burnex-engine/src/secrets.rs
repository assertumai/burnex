//! Секреты пайплайна и учётные данные бэкендов: разрешение до каталога прогона и маскирование значений.
//! Перенос `run/secrets.ts`, провайдеров `secrets/envFile.ts` и `secrets/keychain.ts`, `run/journal/mask.ts`.
//!
//! Значение доходит до двух мест: окружения процесса шага и маскировщика журнала. Ни в замок,
//! ни в ключ шага, ни в манифест оно не попадает. Провайдеров три: `env-file`, `keychain`
//! и источник из пакета, `<пакет>/<имя>`; провайдеры плагинов остаются движку. Параметры сверяет проверка пайплайна.

use std::io::{Read as _, Write as _};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use burnex_document::config::typed::Config;
use burnex_document::model::{Pipeline, Predicate, StepBody};
use burnex_document::packages::is_package_address;
use burnex_document::uses::SECRET_COMMAND;
use indexmap::IndexMap;
use serde_json::{Map, Value, json};

use crate::step::own_binary;

/// Порог длины значения: короткое замаскировало бы половину журнала.
const MIN_LENGTH: usize = 8;
/// Чем заменяется значение секрета.
const MASK: &str = "***";
/// Сколько ждать связку ключей: заблокированная поднимает системный диалог, и прогон без человека ждал бы вечно.
const KEYCHAIN_TIMEOUT: Duration = Duration::from_secs(5);
/// Код `security`, когда записи нет.
const ITEM_NOT_FOUND: i32 = 44;

/// Маскировщик значений секретов: длинные значения заменяются раньше коротких.
#[derive(Clone, Default)]
pub(crate) struct Masker {
    values: Vec<String>,
}

/// Значение внутри строки JSON, без кавычек вокруг.
fn json_form(value: &str) -> String {
    let quoted = Value::from(value).to_string();
    quoted[1..quoted.len() - 1].to_string()
}

impl Masker {
    pub(crate) fn new(values: impl IntoIterator<Item = String>) -> Self {
        let mut ordered: Vec<String> = Vec::new();
        // Значение с кавычкой или обратной чертой узнаётся и в том виде, в каком его печатает JSON.
        for value in values.into_iter().flat_map(|value| [json_form(&value), value]) {
            if !value.is_empty() && !ordered.contains(&value) {
                ordered.push(value);
            }
        }
        ordered.sort_by_key(|value| std::cmp::Reverse(value.encode_utf16().count()));
        Self { values: ordered }
    }

    pub fn active(&self) -> bool {
        !self.values.is_empty()
    }

    /// Длина самого длинного значения в байтах: столько без одного хвоста нельзя сбрасывать до конца строки.
    pub fn longest(&self) -> usize {
        self.values.iter().map(String::len).max().unwrap_or(0)
    }

    pub fn mask(&self, text: &str) -> String {
        let mut out = text.to_string();
        for value in &self.values {
            if out.contains(value.as_str()) {
                out = out.replace(value.as_str(), MASK);
            }
        }
        out
    }

    /// То же, но лишь в тексте причин и подробностей: остальное в документе — данные прогона.
    pub fn mask_reasons(&self, value: &mut Value) {
        match value {
            Value::Array(items) => items.iter_mut().for_each(|item| self.mask_reasons(item)),
            Value::Object(fields) => fields.iter_mut().for_each(|(key, item)| match item {
                Value::String(text) if key == "reason" || key == "detail" => *text = self.mask(text),
                item => self.mask_reasons(item),
            }),
            _ => {}
        }
    }

    /// То же во всех строках значения JSON, включая ключи объектов.
    pub fn mask_value(&self, value: Value) -> Value {
        if !self.active() {
            return value;
        }
        match value {
            Value::String(text) => Value::String(self.mask(&text)),
            Value::Array(items) => Value::Array(items.into_iter().map(|item| self.mask_value(item)).collect()),
            Value::Object(fields) => Value::Object(fields.into_iter().map(|(key, item)| (self.mask(&key), self.mask_value(item))).collect()),
            other => other,
        }
    }
}

/// Разрешённые значения прогона.
#[derive(Default)]
pub(crate) struct Vault {
    /// Секреты, названные шагами: имя и значение.
    pub secrets: IndexMap<String, String>,
    /// Учётные данные используемых бэкендов: переменная и значение.
    pub credentials: IndexMap<String, Vec<(String, String)>>,
    pub masker: Masker,
}

impl Vault {
    /// Значения с именем владельца: секрет либо путь записи учётных данных.
    pub fn holders(&self) -> impl Iterator<Item = (String, &str)> {
        let credentials = self.credentials.iter().flat_map(|(backend, variables)| variables.iter().map(move |(variable, value)| (format!("backends.{backend}.credentials.{variable}"), value.as_str())));
        self.secrets.iter().map(|(name, value)| (name.clone(), value.as_str())).chain(credentials)
    }
}

/// Строки файла окружения: `ИМЯ=значение`, кавычки вокруг значения снимаются; позднее объявление заменяет раннее.
pub(crate) fn parse_env_file(path: &Path) -> Vec<(String, String)> {
    let Ok(text) = std::fs::read_to_string(path) else { return Vec::new() };
    text.split('\n')
        .filter_map(|raw| {
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') {
                return None;
            }
            let (name, value) = line.split_once('=')?;
            let name = name.trim();
            let name = name.strip_prefix("export").filter(|rest| rest.starts_with(char::is_whitespace)).map_or(name, str::trim_start);
            let value = value.trim();
            let quoted = value.len() >= 2 && ((value.starts_with('"') && value.ends_with('"')) || (value.starts_with('\'') && value.ends_with('\'')));
            Some((name.to_string(), if quoted { value[1..value.len() - 1].to_string() } else { value.to_string() }))
        })
        .collect()
}

/// Отказ разрешения: прогон не начинается. Слова, место и подсказка — те же, что у движка.
#[derive(Debug)]
pub struct Refusal {
    pub message: String,
    pub at: String,
    pub hint: Option<String>,
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for Refusal {}

/// Запись, значение которой разрешается: секрет пайплайна либо учётные данные бэкенда.
struct Target<'a> {
    /// Начало текста отказа.
    refused: String,
    at: String,
    provider: &'a str,
    params: &'a Map<String, Value>,
    /// Имя записи в словах провайдера.
    secret: String,
    env: &'a str,
}

impl Target<'_> {
    fn text(&self, key: &str) -> Option<&str> {
        self.params.get(key).and_then(Value::as_str).filter(|text| !text.is_empty())
    }

    fn refusal(&self, reason: String, hint: Option<&str>) -> Refusal {
        Refusal { message: format!("{}: {reason}", self.refused), at: self.at.clone(), hint: hint.map(str::to_string) }
    }

    fn failed(&self, what: &str) -> Refusal {
        self.refusal(format!("провайдер {} завершился ошибкой: секрет {}: {what}", self.provider, self.secret), None)
    }

    /// Значение записи; путь файла отсчитывается от `root`.
    fn resolve(&self, root: &Path, project: &Path, cancel: &AtomicBool) -> Result<String, Refusal> {
        let value = match self.provider {
            "env-file" => self.file_value(root)?,
            "keychain" => self.keychain_value("security", KEYCHAIN_TIMEOUT, cancel)?,
            provider if is_package_address(provider) => self.packaged_value(project)?,
            provider => return Err(self.refusal(format!("провайдер {provider} не зарегистрирован"), Some("Доступны: env-file, keychain"))),
        };
        if value.is_empty() {
            return Err(self.refusal(format!("провайдер {} вернул пустое значение", self.provider), None));
        }
        if value.encode_utf16().count() < MIN_LENGTH {
            return Err(self.refusal(format!("значение короче {MIN_LENGTH} символов"), Some("Короткое значение нельзя надёжно замаскировать в журнале: оно совпадало бы с обычным текстом")));
        }
        if value.contains(['\r', '\n']) {
            return Err(self.refusal("значение содержит перевод строки".to_string(), Some("Маскирование построчное; многострочный материал (например, PEM) передайте путём к файлу")));
        }
        Ok(value)
    }

    /// Провайдер `keychain`: вывод `security find-generic-password`. Учётка обязательна: без неё команда взяла бы
    /// первую подходящую запись. Вывод команды в отказ не входит: он несёт чужие секреты и подробности связки.
    fn keychain_value(&self, command: &str, timeout: Duration, cancel: &AtomicBool) -> Result<String, Refusal> {
        let (service, account) = (self.text("service").unwrap_or_default(), self.text("account").unwrap_or_default());
        let entry = format!("service={service}, account={account}");
        if !cfg!(target_os = "macos") {
            return Err(self.failed(&format!("провайдер keychain доступен только на macOS ({entry})")));
        }
        let ended = |code: &str| self.failed(&format!("{command} завершилась с кодом {code} ({entry})"));
        let mut child = match Command::new(command).args(["find-generic-password", "-a", account, "-s", service, "-w"]).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn() {
            Ok(child) => child,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Err(self.failed(&format!("команда {command} не найдена ({entry})"))),
            Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => return Err(ended("EACCES")),
            Err(error) => return Err(ended(&error.to_string())),
        };
        let (told, output) = mpsc::channel();
        if let Some(mut stdout) = child.stdout.take() {
            std::thread::spawn(move || {
                let mut bytes = Vec::new();
                let _ = stdout.read_to_end(&mut bytes);
                let _ = told.send(bytes);
            });
        }
        let started = Instant::now();
        let mut read = None;
        let finished = loop {
            read = read.or_else(|| output.recv_timeout(Duration::from_millis(10)).ok());
            if read.is_some() && let Ok(Some(status)) = child.try_wait() {
                break Some(status);
            }
            if started.elapsed() >= timeout || cancel.load(Ordering::SeqCst) {
                break None;
            }
            if read.is_some() {
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        let Some(status) = finished else {
            let _ = child.kill();
            let _ = child.wait();
            return Err(self.failed(&format!("{command} не ответила за {} с или запуск отменён ({entry}); связка ключей заблокирована? Разблокируйте её или разрешите доступ {command} к записи («Always Allow»)", timeout.as_secs_f64())));
        };
        match status.code() {
            Some(0) => {
                let value = String::from_utf8_lossy(&read.unwrap_or_default()).into_owned();
                Ok(value.strip_suffix('\n').map(str::to_string).unwrap_or(value))
            }
            Some(ITEM_NOT_FOUND) => Err(self.failed(&format!("в связке ключей нет записи {entry}"))),
            code => Err(ended(&code.map_or_else(|| "null".to_string(), |code| code.to_string()))),
        }
    }

    /// Источник из пакета: его зовёт сам `burnex` отдельным процессом. Срок ставит песочница.
    fn packaged_value(&self, project: &Path) -> Result<String, Refusal> {
        let failed = |what: String| self.failed(&what);
        let (package, name) = self.provider.split_once('/').unwrap_or_default();
        let input = json!({ "params": self.params, "secret": self.secret, "env": self.env }).to_string();
        let mut child = Command::new(own_binary()).args([SECRET_COMMAND, package, name]).arg(project).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().map_err(|error| failed(error.to_string()))?;
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(input.as_bytes());
        }
        let output = child.wait_with_output().map_err(|error| failed(error.to_string()))?;
        if !output.status.success() {
            return Err(failed(String::from_utf8_lossy(&output.stderr).trim().to_string()));
        }
        String::from_utf8(output.stdout).map_err(|_| failed("значение не текст".to_string()))
    }

    /// Провайдер `env-file`.
    fn file_value(&self, root: &Path) -> Result<String, Refusal> {
        let failed = |what: String| self.failed(&what);
        let file = self.text("file").unwrap_or_default();
        let path = if Path::new(file).is_absolute() { Path::new(file).to_path_buf() } else { root.join(file) };
        if !path.exists() {
            return Err(failed(format!("файл {file} не найден (искали {})", path.display())));
        }
        let key = self.text("key").unwrap_or(self.env);
        let Some((_, value)) = parse_env_file(&path).into_iter().rev().find(|(name, _)| name == key) else { return Err(failed(format!("в файле {file} нет ключа {key}"))) };
        Ok(value)
    }
}

/// Записи прогона: секреты, названные шагами, и учётные данные используемых бэкендов (с именем бэкенда).
/// Объявленный, но никем не названный секрет не разрешается, как и запись неиспользуемого бэкенда.
fn targets<'a>(pipeline: &'a Pipeline, config: &'a Config) -> Vec<(Option<String>, Target<'a>)> {
    let named = |name: &String| pipeline.jobs.iter().flat_map(|job| &job.steps).any(|step| step.common.secrets.iter().flatten().any(|secret| secret == name));
    let mut out: Vec<(Option<String>, Target)> = pipeline.secrets.iter().filter(|secret| named(&secret.name)).map(|secret| (None, Target { refused: format!("Секрет {} не разрешён", secret.name), at: format!("secrets.{}", secret.name), provider: &secret.provider, params: &secret.params, secret: secret.name.clone(), env: &secret.env })).collect();
    for backend in backends_in_use(pipeline, &config.defaults.agent) {
        for (variable, credential) in config.backends.get(&backend).into_iter().flat_map(|declared| &declared.credentials) {
            let at = format!("backends.{backend}.credentials.{variable}");
            out.push((Some(backend.clone()), Target { refused: format!("Учётные данные {at} не разрешены"), secret: at.clone(), at, provider: &credential.provider, params: &credential.params, env: variable }));
        }
    }
    out
}

/// Бэкенды, которыми идёт хотя бы один вызов агента (шаг либо участник `review` и `discuss`) или судья пайплайна.
pub(crate) fn backends_in_use(pipeline: &Pipeline, default_agent: &str) -> Vec<String> {
    let mut used: Vec<String> = Vec::new();
    let mut add = |name: &str| {
        if !used.iter().any(|known| known == name) {
            used.push(name.to_string());
        }
    };
    let judges = |predicates: &[Predicate], add: &mut dyn FnMut(&str)| {
        for predicate in predicates {
            if let Predicate::Judge { agent, .. } = predicate {
                add(agent.as_deref().unwrap_or(default_agent));
            }
        }
    };
    for job in &pipeline.jobs {
        for step in &job.steps {
            match &step.body {
                StepBody::Agent { agent, .. } => add(agent),
                _ => crate::panel::members(step).into_iter().for_each(|(_, who)| add(&who.agent)),
            }
            judges(&step.common.expect, &mut add);
        }
        judges(job.until.as_ref().map_or(&[][..], |until| &until.check[..]), &mut add);
    }
    used
}

/// Разрешить секреты и учётные данные прогона. Путь секрета отсчитывается от корня проекта,
/// путь учётных данных — от каталога глобальной конфигурации.
pub(crate) fn resolve(pipeline: &Pipeline, config: &Config, project_root: &Path, cancel: &AtomicBool) -> Result<Vault, Refusal> {
    let mut vault = Vault::default();
    for (backend, target) in targets(pipeline, config) {
        match backend {
            None => drop(vault.secrets.insert(target.secret.clone(), target.resolve(project_root, project_root, cancel)?)),
            Some(backend) => vault.credentials.entry(backend).or_default().push((target.env.to_string(), target.resolve(Path::new(&config.global_config_dir), project_root, cancel)?)),
        }
    }
    vault.masker = Masker::new(vault.secrets.values().cloned().chain(vault.credentials.values().flatten().map(|(_, value)| value.clone())));
    Ok(vault)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn longer_values_are_masked_first_and_keys_are_masked_too() {
        let masker = Masker::new(["токен-1".to_string(), "токен-12345".to_string(), "токен-1".to_string()]);
        assert_eq!(masker.mask("а токен-12345 б токен-1 в"), "а *** б *** в");
        assert_eq!(masker.mask_value(json!({ "токен-1": ["x токен-12345", 5] })), json!({ "***": ["x ***", 5] }));
        assert!(!Masker::default().active());
        let mut status = json!({ "jobs": [{ "id": "токен-1", "reason": "вот токен-1", "last_check": [{ "detail": "токен-1" }] }] });
        masker.mask_reasons(&mut status);
        assert_eq!(status, json!({ "jobs": [{ "id": "токен-1", "reason": "вот ***", "last_check": [{ "detail": "***" }] }] }));
        let quoted = Masker::new([r#"па"ро\ль"#.to_string()]);
        assert_eq!(quoted.mask(&json!({ "text": r#"до па"ро\ль после"# }).to_string()), r#"{"text":"до *** после"}"#);
    }

    #[test]
    fn env_file_gives_a_value_or_refuses_in_the_words_of_the_engine() {
        let dir = std::env::temp_dir().join(format!("burnex-secrets-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("vault.env"), "# заметка\nexport TOKEN=\"значение-длинное\"\nSHORT=abc\nEMPTY=\nTOKEN_TWO = 'второе значение'\n").unwrap();
        let target = |provider: &'static str, params: Value, env: &'static str| {
            let params: &'static Map<String, Value> = Box::leak(Box::new(params.as_object().cloned().unwrap()));
            Target { refused: "Секрет x не разрешён".into(), at: "secrets.x".into(), provider, params, secret: "x".into(), env }
        };
        let refused = |params: Value, env: &'static str| target("env-file", params, env).resolve(&dir, &dir, &AtomicBool::new(false)).unwrap_err();
        assert_eq!(target("env-file", json!({ "file": "vault.env" }), "TOKEN").resolve(&dir, &dir, &AtomicBool::new(false)).unwrap(), "значение-длинное");
        assert_eq!(target("env-file", json!({ "file": "vault.env", "key": "TOKEN_TWO" }), "TOKEN").resolve(&dir, &dir, &AtomicBool::new(false)).unwrap(), "второе значение");
        let short = refused(json!({ "file": "vault.env" }), "SHORT");
        assert_eq!((short.message.as_str(), short.at.as_str(), short.hint.is_some()), ("Секрет x не разрешён: значение короче 8 символов", "secrets.x", true));
        assert_eq!(refused(json!({ "file": "vault.env" }), "EMPTY").message, "Секрет x не разрешён: провайдер env-file вернул пустое значение");
        assert_eq!(refused(json!({ "file": "vault.env" }), "NONE").message, "Секрет x не разрешён: провайдер env-file завершился ошибкой: секрет x: в файле vault.env нет ключа NONE");
        assert_eq!(refused(json!({ "file": "нет.env" }), "TOKEN").message, format!("Секрет x не разрешён: провайдер env-file завершился ошибкой: секрет x: файл нет.env не найден (искали {})", dir.join("нет.env").display()));
        assert_eq!(target("чужой", json!({}), "TOKEN").resolve(&dir, &dir, &AtomicBool::new(false)).unwrap_err().message, "Секрет x не разрешён: провайдер чужой не зарегистрирован");
        // Связка ключей подменена: настоящую проверка не зовёт.
        if cfg!(target_os = "macos") {
            let stub = concat!(env!("CARGO_MANIFEST_DIR"), "/../../pairs/bin/security");
            let ask = |service: &str, command: &str, cancel: bool| target("keychain", json!({ "service": service, "account": "я" }), "TOKEN").keychain_value(command, Duration::from_millis(1500), &AtomicBool::new(cancel)).map_err(|refusal| refusal.message);
            let words = |what: &str| Err(format!("Секрет x не разрешён: провайдер keychain завершился ошибкой: секрет x: {what}"));
            assert_eq!(ask("служба", stub, false), Ok("значение-я-служба".to_string()));
            assert_eq!(ask("pairs-нет", stub, false), words("в связке ключей нет записи service=pairs-нет, account=я"));
            assert_eq!(ask("pairs-отказ", stub, false), words(&format!("{stub} завершилась с кодом 51 (service=pairs-отказ, account=я)")));
            assert_eq!(ask("служба", "нет-такой-команды", false), words("команда нет-такой-команды не найдена (service=служба, account=я)"));
            for cancel in [false, true] {
                assert!(ask("pairs-молчит", stub, cancel).unwrap_err().contains("не ответила за 1.5 с или запуск отменён"));
            }
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
