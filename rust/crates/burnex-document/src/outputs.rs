//! Выходы работы: файл `ключ=значение`, который шаги `run` пишут по пути из
//! `BURNEX_JOB_OUTPUTS`. Правила те же, что в `src/parts/pipeline/run/jobOutputs.ts`.

use serde_json::{Map, Value};

use crate::glob::matches_name_glob;

pub const MAX_OUTPUT_VALUE_BYTES: usize = 4096;
pub const MAX_OUTPUT_KEYS: usize = 32;
const KEY_SHAPE: &str = "^[A-Za-z_][A-Za-z0-9_]{0,63}$";

/// Имя работы в имени переменной: заглавными, всё кроме букв, цифр и `_` заменено на `_`.
pub fn needs_job_segment(job: &str) -> String {
    job.to_uppercase().encode_utf16().map(|unit| char::from_u32(u32::from(unit)).filter(|symbol| symbol.is_ascii_alphanumeric() || *symbol == '_').unwrap_or('_')).collect()
}

/// Переменная окружения, в которой зависимая работа видит выход.
pub fn needs_var_name(job: &str, key: &str) -> String {
    format!("NEEDS_{}_{key}", needs_job_segment(job))
}

/// Что запрещает публиковать выход: шаблоны `env_deny` и переменные объявленных секретов.
#[derive(Debug, Clone, Default, serde::Deserialize)]
pub struct OutputPolicy {
    #[serde(rename = "envDeny")]
    pub env_deny: Vec<String>,
    #[serde(rename = "secretEnvs")]
    pub secret_envs: Vec<String>,
}

fn key_fits(key: &str) -> bool {
    let mut bytes = key.bytes();
    bytes.next().is_some_and(|first| first.is_ascii_alphabetic() || first == b'_') && key.len() <= 64 && bytes.all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}

/// Причина, по которой ключ не публикуется, если она есть.
pub fn key_rejection(job: &str, key: &str, policy: &OutputPolicy) -> Option<String> {
    if !key_fits(key) {
        return Some(format!("ключ «{key}» не подходит под {KEY_SHAPE}"));
    }
    let variable = needs_var_name(job, key);
    if let Some(pattern) = policy.env_deny.iter().find(|pattern| matches_name_glob(&variable, pattern)) {
        return Some(format!("переменная {variable} подпадает под шаблон env_deny «{pattern}»: похоже на учётные данные"));
    }
    policy.secret_envs.iter().any(|env| matches_name_glob(&variable, env)).then(|| format!("переменная {variable} совпадает с переменной объявленного секрета"))
}

/// Разобрать файл выходов. Ключи идут в порядке первого появления, при повторе
/// действует последнее значение.
pub fn parse_job_outputs(job: &str, text: &str, policy: &OutputPolicy) -> Result<Map<String, Value>, String> {
    let mut outputs = Map::new();
    for (index, raw) in text.split('\n').enumerate() {
        let line = raw.strip_suffix('\r').unwrap_or(raw);
        if line.is_empty() {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            return Err(format!("работа {job}: строка {} файла выходов без «=»; ожидалось ключ=значение", index + 1));
        };
        if let Some(rejection) = key_rejection(job, key, policy) {
            return Err(format!("работа {job}: выход отклонён — {rejection}"));
        }
        if value.len() > MAX_OUTPUT_VALUE_BYTES {
            return Err(format!("работа {job}: значение выхода «{key}» занимает {} байт, предел {MAX_OUTPUT_VALUE_BYTES}", value.len()));
        }
        // Нынешний движок хранит выходы в объекте JavaScript, где такой ключ значением не становится.
        if key != "__proto__" {
            outputs.insert(key.to_string(), Value::String(value.to_string()));
        }
        if outputs.len() > MAX_OUTPUT_KEYS {
            return Err(format!("работа {job}: больше {MAX_OUTPUT_KEYS} различных ключей выходов"));
        }
    }
    Ok(outputs)
}
