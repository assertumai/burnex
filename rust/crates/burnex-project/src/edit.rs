//! Правка файла настроек пользователя (`~/.burnex/config.yml`) по пути ключа —
//! те же действия, что у `Document` библиотеки `yaml` в `src/parts/ui/settings.ts`:
//! `setIn`, `deleteIn`, `hasIn`, `getIn` с теми же отказами.
//!
//! Библиотека правит дерево с сохранением комментариев и вида записи. Здесь
//! дерево — простые значения, поэтому правится только файл в каноническом
//! виде (печать разобранного текста даёт тот же текст). Остальные файлы
//! правит движок на Node: `Stop::Foreign`.

use std::fs;
use std::path::Path;

use burnex_document::schema::{Kind, explain, schema_of};
use burnex_document::yaml_out::stringify;
use serde_json::{Map, Value};

/// Почему правка не состоялась.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stop {
    /// Случай, который знает только движок на Node.
    Foreign,
    /// Отказ библиотеки `yaml`: текст ошибки. У Node это ответ 500.
    Failed(String),
}

/// Дерево файла настроек. `None` — пустой файл.
#[derive(Debug, Clone, PartialEq)]
pub struct Document {
    pub contents: Option<Value>,
}

fn expected(key: &str, rest: &[&str]) -> Stop {
    Stop::Failed(format!("Expected YAML collection at {key}. Remaining path: {}", rest.join(",")))
}

fn collection_from(path: &[&str], value: Value) -> Value {
    path.iter().rev().fold(value, |inner, key| Value::Object(Map::from_iter([(key.to_string(), inner)])))
}

/// Строка, которую библиотека печатает не простым словом: у заменяемого значения она сохранила бы вид записи.
fn styled(value: &Value) -> bool {
    value.is_string() && stringify(value, &[]).starts_with(['"', '\'', '|', '>'])
}

impl Document {
    fn fields(&mut self) -> Result<Option<&mut Map<String, Value>>, Stop> {
        match &mut self.contents {
            None => Ok(None),
            Some(Value::Object(fields)) => Ok(Some(fields)),
            Some(_) => Err(Stop::Foreign),
        }
    }

    /// Значение по пути; `None` — пути нет.
    pub fn get_in(&self, path: &[&str]) -> Option<&Value> {
        path.iter().try_fold(self.contents.as_ref()?, |node, key| node.as_object()?.get(*key))
    }

    pub fn has_in(&self, path: &[&str]) -> bool {
        self.get_in(path).is_some()
    }

    /// Записать значение, создав недостающие объекты по дороге.
    pub fn set_in(&mut self, path: &[&str], value: Value) -> Result<(), Stop> {
        let Some(mut node) = self.fields()? else {
            self.contents = Some(collection_from(path, value));
            return Ok(());
        };
        for (index, key) in path.iter().enumerate() {
            let rest = &path[index + 1..];
            if rest.is_empty() {
                if node.get(*key).is_some_and(|old| !old.is_object() && !old.is_array() && !value.is_object() && !value.is_array() && styled(old)) {
                    return Err(Stop::Foreign);
                }
                node.insert(key.to_string(), value);
                return Ok(());
            }
            match node.get(*key) {
                None => {
                    node.insert(key.to_string(), collection_from(rest, value));
                    return Ok(());
                }
                Some(Value::Object(_)) => {}
                Some(Value::Array(_)) => return Err(Stop::Foreign),
                Some(_) => return Err(expected(key, rest)),
            }
            node = node.get_mut(*key).and_then(Value::as_object_mut).ok_or(Stop::Foreign)?;
        }
        Ok(())
    }

    /// Удалить ключ. Отсутствие самого ключа — не отказ; отсутствие объекта по дороге — отказ, как у библиотеки.
    pub fn delete_in(&mut self, path: &[&str]) -> Result<bool, Stop> {
        let Some(mut node) = self.fields()? else { return Ok(false) };
        for (index, key) in path.iter().enumerate() {
            let rest = &path[index + 1..];
            if rest.is_empty() {
                return Ok(node.shift_remove(*key).is_some());
            }
            node = match node.get_mut(*key) {
                Some(Value::Object(inner)) => inner,
                Some(Value::Array(_)) => return Err(Stop::Foreign),
                _ => return Err(expected(key, rest)),
            };
        }
        Ok(false)
    }

    /// Убрать опустевшие объекты пути, от глубокого к верхнему.
    pub fn prune_empty(&mut self, path: &[&str]) -> Result<(), Stop> {
        for depth in (1..=path.len()).rev() {
            let prefix = &path[..depth];
            match self.get_in(prefix) {
                None => {}
                Some(Value::Object(fields)) if fields.is_empty() => {}
                Some(_) => break,
            }
            self.delete_in(prefix)?;
        }
        Ok(())
    }
}

/// Прочитать файл настроек для правки. Файла нет — пустой документ.
pub fn read_document(file: &Path) -> Result<Document, Stop> {
    let text = match fs::read_to_string(file) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(_) => return Err(Stop::Foreign),
    };
    if text.is_empty() {
        return Ok(Document { contents: None });
    }
    let value: Value = yaml_serde::from_str(&text).map_err(|_| Stop::Foreign)?;
    // Комментарии, кавычки по вкусу автора, запись в строку: такой файл правит Node.
    if !value.is_object() || stringify(&value, &[]) != text {
        return Err(Stop::Foreign);
    }
    Ok(Document { contents: Some(value) })
}

/// Проверить правленый документ схемой конфигурации и записать его: временный файл, затем подмена.
pub fn write_document(file: &Path, document: &Document) -> Result<(), Stop> {
    let Some(value) = &document.contents else { return Err(Stop::Foreign) };
    let text = stringify(value, &[]);
    // Библиотека переносит строки длиннее 80 знаков; здесь переноса нет.
    if text.lines().any(|line| line.chars().count() > 80) || explain(schema_of(Kind::Config), value).is_some() {
        return Err(Stop::Foreign);
    }
    let failed = |error: std::io::Error| Stop::Failed(error.to_string());
    if let Some(dir) = file.parent() {
        fs::create_dir_all(dir).map_err(failed)?;
    }
    let temporary = file.with_file_name(format!("{}.tmp", file.file_name().unwrap_or_default().to_string_lossy()));
    fs::write(&temporary, text).map_err(failed)?;
    fs::rename(&temporary, file).map_err(failed)
}
