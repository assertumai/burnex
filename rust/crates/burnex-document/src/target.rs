//! Цель, которой человек называет пайплайн: `burnex:<имя>` — пайплайн поставки,
//! `<пакет>:<имя>` — пайплайн пакета, остальное — путь от каталога вызова. Правило
//! одно у команд, экранов и расписаний.

use std::fs;
use std::path::Path;

use burnex_base::Fault;

use crate::packages::{build_package_index, describe_package_failure, find_package};
use crate::paths::{join, resolve};

/// Где ищут пайплайн.
#[derive(Debug, Clone, Copy)]
pub struct TargetPlace<'a> {
    /// Каталог вызова: от него считается путь.
    pub cwd: &'a str,
    /// Корень проекта: его пакеты перекрывают домашние.
    pub project_root: &'a str,
    /// Каталог глобальной конфигурации: пакеты дома лежат рядом с ней.
    pub global_config_dir: &'a str,
    /// Корень поставки движка.
    pub engine_root: &'a str,
}

/// Найденный пайплайн.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PipelineTarget {
    pub path: String,
    /// Файл лежит вне проекта, в поставке либо в пакете: слои шагов и скриптов ищутся
    /// от каталога вызова, а не от каталога файла.
    pub outside_project: bool,
    /// Адрес `<пакет>:<имя>`, как цель назвали; у поставки и пути его нет.
    pub address: Option<String>,
}

fn is_kebab(text: &str) -> bool {
    text.split('-').all(|word| !word.is_empty() && word.bytes().all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit()))
}

/// Узкая форма адреса пайплайна пакета. Всё, что под неё не подходит, — путь.
fn package_address(target: &str) -> Option<(&str, &str)> {
    let (package, name) = target.split_once(':')?;
    let named = !name.is_empty() && name.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'));
    (is_kebab(package) && named).then_some((package, name))
}

/// Имена файлов каталога с одним из окончаний, без него, по порядку и без повторов.
fn names_in(dir: &str, suffixes: &[&str]) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter_map(|file| suffixes.iter().find_map(|suffix| file.strip_suffix(suffix)).filter(|name| !name.is_empty()).map(str::to_string))
        .collect();
    names.sort();
    names.dedup();
    names
}

fn shipped_pipeline(name: &str, engine_root: &str) -> Result<String, Fault> {
    if !is_kebab(name) {
        return Err(Fault::new(format!("Имя пайплайна поставки burnex:{name} не является слагом в kebab-case")).hint("Слаг — латиница в нижнем регистре, цифры и дефис; путь, точка и .. в имени недопустимы"));
    }
    let dir = join(&[engine_root, "src/builtin/pipelines"]);
    let path = join(&[&dir, &format!("{name}.yml")]);
    if Path::new(&path).exists() {
        return Ok(path);
    }
    let known = names_in(&dir, &[".yml"]);
    Err(Fault::new(format!("Пайплайн burnex:{name} не поставляется пакетом burnex")).hint(if known.is_empty() { format!("Каталог {dir} пуст или недоступен — установка пакета burnex неполна") } else { format!("Пакет поставляет: {}", known.join(", ")) }))
}

fn package_pipeline(address: &str, package: &str, name: &str, place: &TargetPlace) -> Result<String, Fault> {
    let index = build_package_index(Some(place.project_root), &join(&[place.global_config_dir, "config.yml"]));
    let Some(entry) = find_package(&index, package) else {
        let known: Vec<&str> = index.packages.iter().filter(|entry| !entry.shadowed).map(|entry| entry.name.as_str()).collect();
        return Err(Fault::new(format!("Пакет {package} не найден (цель {address})")).hint(if known.is_empty() { "Пакетов нет ни в проекте (.burnex/packages), ни в домашнем слое".to_string() } else { format!("Известные пакеты: {}", known.join(", ")) }));
    };
    if let Err(failure) = &entry.manifest {
        return Err(Fault::new(format!("Пакет {package} сломан: {}", describe_package_failure(failure))).file(Some(&failure.file)).hint("Исправьте package.yml пакета — burnex package list покажет все пакеты и их состояние"));
    }
    if let Some(reason) = &entry.inactive {
        return Err(Fault::new(format!("Пакет {package} {reason}")).hint(format!("Цель {address} — пайплайн этого пакета")));
    }
    let dir = join(&[&entry.dir, "pipelines"]);
    if let Some(path) = [".yml", ".yaml"].iter().map(|suffix| join(&[&dir, &format!("{name}{suffix}")])).find(|path| Path::new(path).exists()) {
        return Ok(path);
    }
    let names = names_in(&dir, &[".yml", ".yaml"]);
    Err(Fault::new(format!("В пакете {package} нет пайплайна {name}")).hint(if names.is_empty() { format!("В пакете нет каталога pipelines/ с пайплайнами ({})", entry.dir) } else { format!("Пайплайны пакета: {}", names.join(", ")) }))
}

/// Найти пайплайн по цели. Существование файла, названного путём, проверяет раскрытие.
pub fn resolve_pipeline_target(target: &str, place: &TargetPlace) -> Result<PipelineTarget, Fault> {
    // `stepcast:` — прежнее имя поставки.
    if let Some(name) = target.strip_prefix("burnex:").or_else(|| target.strip_prefix("stepcast:")) {
        return Ok(PipelineTarget { path: shipped_pipeline(name, place.engine_root)?, outside_project: true, address: None });
    }
    if let Some((package, name)) = package_address(target) {
        return Ok(PipelineTarget { path: package_pipeline(target, package, name, place)?, outside_project: true, address: Some(target.to_string()) });
    }
    Ok(PipelineTarget { path: resolve(place.cwd, target), outside_project: false, address: None })
}
