//! Конфигурация: слои (встроенные умолчания, плагины, файл пользователя, файл
//! проекта, флаги) и их слияние. Правила те же, что в `src/parts/pipeline/config`.

pub mod merge;
pub mod resolve;
pub mod typed;
