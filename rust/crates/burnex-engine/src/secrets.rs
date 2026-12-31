//! Секреты пайплайна и учётные данные бэкендов: разрешение до каталога прогона и маскирование значений.
//! Перенос `run/secrets.ts`, провайдера `secrets/envFile.ts` и `run/journal/mask.ts`.
//!
//! Значение доходит до двух мест: окружения процесса шага и маскировщика журнала. Ни в замок,
//! ни в ключ шага, ни в манифест оно не попадает. Провайдеров два: `env-file` и источник
//! из пакета, `<пакет>/<имя>`; связку ключей и провайдеров плагинов исполнитель называет неумением.

use std::io::Write as _;
use std::path::Path;
use std::process::{Command, Stdio};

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
/// Провайдер, который исполнитель ведёт сам.
pub(crate) const PROVIDER: &str = "env-file";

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

    /// Чего исполнитель с записью не умеет: чужой провайдер либо параметры не по его схеме — их объясняет движок.
    fn unsupported(&self) -> Option<String> {
        if is_package_address(self.provider) {
            return None;
        }
        if self.provider != PROVIDER {
            return Some(format!("провайдер секретов {} ({})", self.provider, self.at));
        }
        let known = self.params.iter().all(|(key, value)| matches!(key.as_str(), "file" | "key") && value.as_str().is_some_and(|text| !text.is_empty()));
        (!known || self.text("file").is_none()).then(|| format!("параметры провайдера {PROVIDER} не по схеме ({})", self.at))
    }

    fn refusal(&self, reason: String, hint: Option<&str>) -> Refusal {
        Refusal { message: format!("{}: {reason}", self.refused), at: self.at.clone(), hint: hint.map(str::to_string) }
    }

    /// Значение записи; путь файла отсчитывается от `root`.
    fn resolve(&self, root: &Path, project: &Path) -> Result<String, Refusal> {
        let value = if is_package_address(self.provider) { self.packaged_value(project)? } else { self.file_value(root)? };
        if value.is_empty() {
            return Err(self.refusal(format!("провайдер {} вернул пустое значение", self.provider), None));
        }
        // Журнал маскируется построчно: значение из нескольких строк в нём осталось бы видно.
        if value.contains('\n') {
            return Err(self.refusal(format!("провайдер {} вернул значение из нескольких строк", self.provider), Some("Передайте такой материал путём к файлу")));
        }
        if value.encode_utf16().count() < MIN_LENGTH {
            return Err(self.refusal(format!("значение короче {MIN_LENGTH} символов"), Some("Короткое значение нельзя надёжно замаскировать в журнале: оно совпадало бы с обычным текстом")));
        }
        Ok(value)
    }

    /// Источник из пакета: его зовёт сам `burnex` отдельным процессом. Срок ставит песочница.
    fn packaged_value(&self, project: &Path) -> Result<String, Refusal> {
        let failed = |what: String| self.refusal(format!("провайдер {} завершился ошибкой: секрет {}: {what}", self.provider, self.secret), None);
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
        let failed = |what: String| self.refusal(format!("провайдер {PROVIDER} завершился ошибкой: секрет {}: {what}", self.secret), None);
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

/// Чего исполнитель не умеет в секретах и учётных данных прогона. Файлов не читает.
pub(crate) fn unsupported(pipeline: &Pipeline, config: &Config) -> Option<String> {
    targets(pipeline, config).iter().find_map(|(_, target)| target.unsupported())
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
pub(crate) fn resolve(pipeline: &Pipeline, config: &Config, project_root: &Path) -> Result<Vault, Refusal> {
    let mut vault = Vault::default();
    for (backend, target) in targets(pipeline, config) {
        match backend {
            None => drop(vault.secrets.insert(target.secret.clone(), target.resolve(project_root, project_root)?)),
            Some(backend) => vault.credentials.entry(backend).or_default().push((target.env.to_string(), target.resolve(Path::new(&config.global_config_dir), project_root)?)),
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
        let refused = |params: Value, env: &'static str| target("env-file", params, env).resolve(&dir, &dir).unwrap_err();
        assert_eq!(target("env-file", json!({ "file": "vault.env" }), "TOKEN").resolve(&dir, &dir).unwrap(), "значение-длинное");
        assert_eq!(target("env-file", json!({ "file": "vault.env", "key": "TOKEN_TWO" }), "TOKEN").resolve(&dir, &dir).unwrap(), "второе значение");
        let short = refused(json!({ "file": "vault.env" }), "SHORT");
        assert_eq!((short.message.as_str(), short.at.as_str(), short.hint.is_some()), ("Секрет x не разрешён: значение короче 8 символов", "secrets.x", true));
        assert_eq!(refused(json!({ "file": "vault.env" }), "EMPTY").message, "Секрет x не разрешён: провайдер env-file вернул пустое значение");
        assert_eq!(refused(json!({ "file": "vault.env" }), "NONE").message, "Секрет x не разрешён: провайдер env-file завершился ошибкой: секрет x: в файле vault.env нет ключа NONE");
        assert_eq!(refused(json!({ "file": "нет.env" }), "TOKEN").message, format!("Секрет x не разрешён: провайдер env-file завершился ошибкой: секрет x: файл нет.env не найден (искали {})", dir.join("нет.env").display()));
        // Связка ключей и параметры не по схеме — неумение: провайдер при этом не вызывается.
        assert_eq!(target("keychain", json!({ "service": "x" }), "TOKEN").unsupported().as_deref(), Some("провайдер секретов keychain (secrets.x)"));
        assert_eq!(target("env-file", json!({ "file": "vault.env", "лишнее": 1 }), "TOKEN").unsupported().as_deref(), Some("параметры провайдера env-file не по схеме (secrets.x)"));
        assert_eq!(target("env-file", json!({ "file": "vault.env" }), "TOKEN").unsupported(), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
