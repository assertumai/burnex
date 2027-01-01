//! Правка файла настроек пользователя (`~/.burnex/config.yml`) по пути ключа —
//! те же действия, что у `Document` библиотеки `yaml` в `src/parts/ui/settings.ts`:
//! `setIn`, `deleteIn`, `hasIn`, `getIn` с теми же отказами.
//!
//! Правится дерево значений, а текст файла — только там, где значение изменилось (`yaml_edit`):
//! комментарии и вид остальной записи остаются.

use std::fs;
use std::path::Path;

use burnex_document::schema::{Kind, first_failure, schema_of};
use burnex_document::yaml_edit::edit;
use serde_json::{Map, Value};

use crate::Refusal;

/// Почему правка не состоялась.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stop {
    /// Правку нельзя записать: файл негоден либо станет таким.
    Refused(String),
    /// Отказ библиотеки `yaml`: текст ошибки. У Node это ответ 500.
    Failed(String),
}

impl From<Stop> for Refusal {
    fn from(stop: Stop) -> Self {
        match stop {
            Stop::Refused(message) => Self::bad(message),
            Stop::Failed(message) => Self::internal(message),
        }
    }
}

/// Дерево файла настроек. `None` — пустой файл.
#[derive(Debug, Clone, PartialEq)]
pub struct Document {
    pub contents: Option<Value>,
    /// Текст файла до правки.
    source: String,
}

/// На пути ключа стоит не объект: схема настроек такого не пропускает.
pub(crate) fn misplaced(key: &str) -> Stop {
    Stop::Refused(format!("The configuration file has an unexpected value at {key}: fix it by hand"))
}

fn expected(key: &str, rest: &[&str]) -> Stop {
    Stop::Failed(format!("Expected YAML collection at {key}. Remaining path: {}", rest.join(",")))
}

fn collection_from(path: &[&str], value: Value) -> Value {
    path.iter().rev().fold(value, |inner, key| Value::Object(Map::from_iter([(key.to_string(), inner)])))
}

impl Document {
    fn fields(&mut self) -> Result<Option<&mut Map<String, Value>>, Stop> {
        match &mut self.contents {
            None => Ok(None),
            Some(Value::Object(fields)) => Ok(Some(fields)),
            Some(_) => Err(misplaced("the top level")),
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
                node.insert(key.to_string(), value);
                return Ok(());
            }
            match node.get(*key) {
                None => {
                    node.insert(key.to_string(), collection_from(rest, value));
                    return Ok(());
                }
                Some(Value::Object(_)) => {}
                Some(Value::Array(_)) => return Err(misplaced(key)),
                Some(_) => return Err(expected(key, rest)),
            }
            node = node.get_mut(*key).and_then(Value::as_object_mut).ok_or_else(|| misplaced(key))?;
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
                Some(Value::Array(_)) => return Err(misplaced(key)),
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
    let source = match fs::read_to_string(file) {
        Ok(source) => source,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(error) => return Err(Stop::Failed(error.to_string())),
    };
    let value: Value = yaml_serde::from_str(&source).map_err(|error| Stop::Refused(format!("{} is not valid YAML: {error}", file.display())))?;
    Ok(Document { contents: Some(value).filter(|value| !value.is_null()), source })
}

/// Проверить правленый документ схемой конфигурации и записать его: временный файл, затем подмена.
pub fn write_document(file: &Path, document: &Document) -> Result<(), Stop> {
    // В пустом файле нечего было удалять: записывать тоже нечего.
    let Some(value) = &document.contents else { return Ok(()) };
    if let Some(failure) = first_failure(schema_of(Kind::Config), value) {
        return Err(Stop::Refused(format!("The patch does not pass the configuration schema: {}", failure.message)));
    }
    let text = edit(&document.source, value).map_err(|reason| Stop::Refused(format!("{} cannot be edited from the dashboard, edit it by hand: {reason}", file.display())))?;
    let failed = |error: std::io::Error| Stop::Failed(error.to_string());
    if let Some(dir) = file.parent() {
        fs::create_dir_all(dir).map_err(failed)?;
    }
    let temporary = file.with_file_name(format!("{}.tmp", file.file_name().unwrap_or_default().to_string_lossy()));
    fs::write(&temporary, text).map_err(failed)?;
    fs::rename(&temporary, file).map_err(failed)
}
