//! Где лежит прогон: корень проекта, ключ проекта, выбор прогона, каталог шага.
//! Правила те же, что в `src/parts/pipeline/run/journal/paths.ts` и `reader.ts`.

use std::fs;
use std::path::{Path, PathBuf};

use burnex_base::Fault;
use sha2::{Digest, Sha256};

use crate::RunPaths;

fn real(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

/// Основной корень репозитория по файлу `.git` рабочего дерева.
fn main_root_of_worktree(git_file: &Path) -> Option<PathBuf> {
    let text = fs::read_to_string(git_file).ok()?;
    let git_dir = text.lines().find_map(|line| line.strip_prefix("gitdir:"))?.trim();
    let marker = format!("{0}.git{0}worktrees{0}", std::path::MAIN_SEPARATOR);
    git_dir.find(&marker).map(|index| PathBuf::from(&git_dir[..index]))
}

/// Корень проекта: ближайший вверх каталог с `.git` или с `config.yml` в кабинете.
/// Рабочее дерево git приводится к основному корню, иначе у прогонов был бы другой ключ.
pub fn find_project_root(from: &Path) -> PathBuf {
    let start = real(from);
    let mut current = start.clone();
    loop {
        let git = current.join(".git");
        if git.is_dir() {
            return current;
        }
        if git.exists() {
            return match main_root_of_worktree(&git) {
                Some(main) if main.exists() => real(&main),
                _ => current,
            };
        }
        // Кабинет под прежним именем читается, пока нет нового.
        let cabinet = if current.join(".burnex").exists() { current.join(".burnex") } else { current.join(".stepcast") };
        if cabinet.join("config.yml").exists() {
            return current;
        }
        match current.parent() {
            Some(parent) if parent.parent().is_some() => current = parent.to_path_buf(),
            _ => return start,
        }
    }
}

/// Ключ проекта: первые 12 знаков sha256 от настоящего пути корня.
pub fn project_key(root: &Path) -> String {
    let digest = Sha256::digest(real(root).to_string_lossy().as_bytes());
    digest.iter().map(|byte| format!("{byte:02x}")).collect::<String>()[..12].to_string()
}

/// Хвост идентификатора прогона: то, чем прогон называют в выводе.
pub fn short_run_id(run_id: &str) -> &str {
    run_id.rsplit('-').next().unwrap_or(run_id)
}

/// Прогоны проекта, от нового к старому. Ссылка прогоном не считается: уборка прошла бы по ней в чужой каталог.
pub fn list_runs(runs_root: &Path, key: &str) -> Vec<String> {
    let Ok(entries) = fs::read_dir(runs_root.join(key)) else { return Vec::new() };
    let mut runs: Vec<String> = entries
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| name != "latest")
        .collect();
    runs.sort();
    runs.reverse();
    runs
}

/// Прогон по идентификатору, его хвосту или слову `latest`; без указания — последний.
pub fn resolve_run(runs_root: &Path, project_root: &Path, run_id: Option<&str>) -> Result<RunPaths, Fault> {
    let key = project_key(project_root);
    let runs = list_runs(runs_root, &key);
    let found = match run_id {
        None | Some("latest") => match runs.first() {
            Some(latest) => latest,
            None => return Err(Fault::new("Прогонов ещё не было").hint("Запустите пайплайн командой burnex run")),
        },
        Some(wanted) => match runs.iter().find(|name| *name == wanted || name.ends_with(&format!("-{wanted}"))) {
            Some(exact) => exact,
            None if runs.is_empty() => return Err(Fault::new(format!("Прогон {wanted} не найден")).hint("Прогонов ещё не было")),
            None => return Err(Fault::new(format!("Прогон {wanted} не найден")).hint(format!("Последние: {}", runs.iter().take(5).cloned().collect::<Vec<_>>().join(", ")))),
        },
    };
    Ok(RunPaths::new(runs_root, &key, found))
}

/// Номера подкаталогов вида `<слово>-<число>`, по возрастанию.
fn numbered(dir: &Path, prefix: &str) -> Vec<u64> {
    let Ok(entries) = fs::read_dir(dir) else { return Vec::new() };
    let mut numbers: Vec<u64> = entries
        .flatten()
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter_map(|name| name.strip_prefix(prefix).filter(|rest| !rest.is_empty() && rest.bytes().all(|byte| byte.is_ascii_digit())).and_then(|rest| rest.parse().ok()))
        .collect();
    numbers.sort_unstable();
    numbers
}

/// Каталог шага в последнем проходе цикла, последней попытке работы и последней итерации.
pub fn find_step_dir(paths: &RunPaths, job: &str, step: &str) -> Option<PathBuf> {
    find_step_dir_at(paths, job, step, [None; 3])
}

/// То же с названными номерами прохода, попытки работы и итерации; `None` — последний. Раскладка без уровня его не требует.
pub fn find_step_dir_at(paths: &RunPaths, job: &str, step: &str, at: [Option<u32>; 3]) -> Option<PathBuf> {
    let mut dir = paths.dir.join("jobs").join(job).join("steps");
    if !dir.exists() {
        return None;
    }
    for (prefix, wanted) in ["pass-", "attempt-", "iter-"].into_iter().zip(at) {
        if let Some(last) = numbered(&dir, prefix).last() {
            dir = dir.join(format!("{prefix}{}", wanted.map_or(*last, u64::from)));
        }
    }
    fs::read_dir(&dir).ok()?.flatten().find_map(|entry| {
        let name = entry.file_name().into_string().ok()?;
        let (index, id) = name.split_once('-')?;
        (id == step && !index.is_empty() && index.bytes().all(|byte| byte.is_ascii_digit())).then(|| entry.path())
    })
}
