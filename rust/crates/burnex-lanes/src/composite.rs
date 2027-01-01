//! Идентификатор составного состояния: отпечаток состава, дерево корня и деревья
//! вложенных репозиториев (`project.nested_repos`) через `+` (`domain/anchor/composite.ts`).

use sha2::{Digest, Sha256};

/// Канонический состав вложенных репозиториев: в порядке строк JavaScript.
pub fn canonical_nested(nested: &[String]) -> Vec<String> {
    let mut sorted = nested.to_vec();
    sorted.sort_by_cached_key(|item| item.encode_utf16().collect::<Vec<u16>>());
    sorted
}

/// Первые 12 знаков sha256 от состава, склеенного переводами строк.
pub fn fingerprint_of(nested: &[String]) -> String {
    Sha256::digest(nested.join("\n").as_bytes()).iter().take(6).map(|byte| format!("{byte:02x}")).collect()
}

/// Разобрать идентификатор составного якоря в действующий состав: дерево корня и
/// деревья частей в каноническом порядке. Состояние другого состава отвергается.
pub fn split_composite<'a>(id: &'a str, nested: &[String]) -> Result<(&'a str, Vec<&'a str>), String> {
    let segments: Vec<&str> = id.split('+').collect();
    let shaped = segments.len() >= 2 && segments[0].len() == 12 && segments[0].bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f')) && segments[1..].iter().all(|part| !part.is_empty());
    if !shaped {
        return Err(format!("идентификатор {id} не в форме составного якоря"));
    }
    let canonical = canonical_nested(nested);
    if segments[0] != fingerprint_of(&canonical) || segments.len() - 2 != canonical.len() {
        return Err(format!("состав вложенных репозиториев состояния {id} не совпадает с действующим ({})", if canonical.is_empty() { "(нет)".to_string() } else { canonical.join(", ") }));
    }
    Ok((segments[1], segments[2..].to_vec()))
}
