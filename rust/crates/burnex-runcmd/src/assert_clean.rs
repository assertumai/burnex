//! `burnex assert-clean [--allow <пути>]` — проверить чистоту рабочего дерева,
//! ничего не правя. Перенос `commands/assert-clean.ts` и `assertCleanTree` из
//! `domain/lanes/tree.ts`. Проект с вложенными репозиториями ведёт движок.

use std::collections::HashSet;

use burnex_base::units::js_trim;
use burnex_document::paths::{relative, resolve};
use burnex_journal::find_project_root;

use crate::args::Parsed;
use crate::git::git_plain;
use crate::{Call, Halt, Outcome, Refusal};

/// Пути строки `git status --porcelain`: один либо пара «было -> стало».
fn porcelain_paths(line: &str) -> Vec<String> {
    let rest: String = line.chars().skip(3).collect();
    rest.split(" -> ")
        .map(|part| match part.starts_with('"') {
            // Путь в кавычках git экранировал; неразбираемый остаётся как есть.
            true => serde_json::from_str::<String>(part).unwrap_or_else(|_| part.to_string()),
            false => part.to_string(),
        })
        .collect()
}

pub(crate) fn run(args: &Parsed, call: &Call) -> Outcome<i32> {
    let place = call.place()?;
    // Основание путей `--allow` — каталог запуска с разрешёнными ссылками, как и корень проекта.
    let base = call.cwd.canonicalize().map_err(|_| Halt::Delegate)?;
    let allow: Option<Vec<String>> = match args.text("allow") {
        None => None,
        Some(raw) => {
            let paths: Vec<&str> = raw.split(',').map(js_trim).collect();
            if paths.iter().any(|path| path.is_empty()) {
                return Err(Refusal::new("ключ --allow требует непустого перечня путей через запятую").into());
            }
            Some(paths.into_iter().map(|path| resolve(&base.to_string_lossy(), path)).collect())
        }
    };

    let root = find_project_root(call.cwd);
    let dir = root.to_string_lossy().into_owned();
    let config = if root == call.cwd { place.resolved } else { call.config_at(&root)? };
    if config.config.project.nested_repos.as_ref().is_some_and(|nested| !nested.is_empty()) {
        return Err(Halt::Delegate);
    }

    let refusal = |message: String, hint: &str| Halt::Refuse(Refusal::new(message).file(dir.clone()).hint(hint));
    let Ok(status) = git_plain(&root, &["status", "--porcelain"]) else {
        return Err(refusal(format!("Дерево запуска не является репозиторием git: {dir}"), "Сведение дорожек опирается на git — откатывать красную проверку больше нечем"));
    };
    let allowed: HashSet<String> = allow.iter().flatten().map(|path| relative(&dir, &resolve(&dir, path))).collect();
    let dirty = status.split('\n').filter(|line| !js_trim(line).is_empty()).any(|line| porcelain_paths(line).iter().any(|path| !allowed.contains(path)));
    if dirty {
        return Err(refusal("Дерево запуска не чисто: есть незакоммиченные либо неотслеживаемые изменения".to_string(), "Закоммитьте или отложите правки и повторите — откат красной проверки стирает их безвозвратно"));
    }
    Ok(0)
}
