use std::fmt;

use serde::{Deserialize, Serialize};

/// Отказ, который читает человек: что не так, где и что с этим делать.
/// Сообщение, место и подсказка — часть контракта: их сверяют общие векторы.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fault {
    pub message: String,
    /// Место в документе: путь к полю.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
}

impl Fault {
    pub fn new(message: impl Into<String>) -> Self {
        Self { message: message.into(), at: None, hint: None, file: None }
    }

    pub fn at(mut self, at: Option<&str>) -> Self {
        self.at = at.map(str::to_string);
        self
    }

    pub fn hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = Some(hint.into());
        self
    }

    pub fn file(mut self, file: Option<&str>) -> Self {
        self.file = file.map(str::to_string);
        self
    }
}

impl fmt::Display for Fault {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(out, "{}", self.message)?;
        if let Some(at) = &self.at {
            write!(out, " ({at})")?;
        }
        if let Some(hint) = &self.hint {
            write!(out, "\n  {hint}")?;
        }
        Ok(())
    }
}

impl std::error::Error for Fault {}
