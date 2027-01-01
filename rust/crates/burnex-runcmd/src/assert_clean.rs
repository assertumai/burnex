//! `burnex assert-clean [--allow <пути>]` — проверить чистоту рабочего дерева и
//! объявленных вложенных репозиториев, ничего не правя. Перенос `commands/assert-clean.ts`.

use std::path::{Path, PathBuf};

use burnex_base::Fault;
use burnex_base::cli::Args;
use burnex_base::units::js_trim;
use burnex_document::paths::resolve;
use burnex_journal::find_project_root;
use burnex_lanes::tree::assert_clean_tree;

use crate::{Call, Outcome};

pub(crate) fn run(args: &Args, call: &Call) -> Outcome<i32> {
    // Основание путей `--allow` — каталог запуска с разрешёнными ссылками, как и корень проекта.
    let base = call.cwd.canonicalize()?;
    let mut allow: Vec<PathBuf> = Vec::new();
    for path in args.text("allow").into_iter().flat_map(|raw| raw.split(',')).map(js_trim) {
        if path.is_empty() {
            return Err(Fault::new("ключ --allow требует непустого перечня путей через запятую").into());
        }
        allow.push(resolve(&base.to_string_lossy(), path).into());
    }
    let root = find_project_root(call.cwd);
    let config = call.config_at(&root)?;
    let allow: Vec<&Path> = allow.iter().map(PathBuf::as_path).collect();
    assert_clean_tree(&root, &allow, config.config.project.nested_repos.as_deref().unwrap_or_default())?;
    Ok(0)
}
