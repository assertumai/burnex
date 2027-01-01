//! Каталог рабочего дерева в режимах `copy` и `worktree`: завести, засеять, снять.
//! Перенос `run/workspace.ts` и `run/worktrees.ts`. В режиме `worktree` объявленные вложенные
//! репозитории (`project.nested_repos`) выкладываются собственными рабочими деревьями внутри каталога.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use burnex_document::model::Pipeline;
use burnex_lanes::composite::canonical_nested;
use indexmap::IndexMap;

use crate::anchor::{Anchor, Anchorer, Kind, git_in, is_git_worktree, walk};
use crate::make_dir;

/// Чем наполняется новый каталог дерева.
pub(crate) enum Seed<'a> {
    /// Состоянием проекта на момент запуска.
    None,
    /// Содержимым каталога другой работы.
    Copy(&'a Path),
    /// Состоянием, снятым якорем.
    Anchor(&'a Anchor),
}

/// Где лежит каталог дерева: свой у работы либо общий именованный.
pub(crate) fn tree_dir_path(run_dir: &Path, path: Option<&str>, shared: Option<&str>, job: &str) -> PathBuf {
    let base = path.map_or_else(|| run_dir.join("workspace"), PathBuf::from);
    match shared {
        Some(name) => base.join("trees").join(name),
        None => base.join("jobs").join(job),
    }
}

/// Файлы проекта, которые видит прогон: в git — отслеживаемые и новые не игнорируемые.
fn visible_files(root: &Path) -> Result<Vec<String>> {
    if is_git_worktree(root) {
        let listing = git_in(root, &["ls-files", "-z", "--cached", "--others", "--exclude-standard"], &[])?;
        return Ok(listing.split('\0').filter(|path| !path.is_empty()).map(str::to_string).collect());
    }
    Ok(walk(root, true))
}

/// Перенести видимые прогону файлы проекта в каталог дерева: ссылка остаётся ссылкой, файл,
/// названный индексом git, но удалённый с диска, пропускается, подмодуль без объявления — тоже.
fn copy_visible(from: &Path, to: &Path, kept: &[String]) -> Result<()> {
    for relative in visible_files(from)? {
        let source = from.join(&relative);
        if kept.contains(&relative) || !fs::symlink_metadata(&source).is_ok_and(|meta| !meta.is_dir()) {
            continue;
        }
        let target = to.join(&relative);
        if let Some(parent) = target.parent() {
            make_dir(parent)?;
        }
        burnex_lanes::live::copy_tree(&source, &target).with_context(|| format!("не скопирован {}", source.display()))?;
    }
    Ok(())
}

fn copy_file(from: &Path, to: &Path) -> Result<()> {
    if let Some(parent) = to.parent() {
        make_dir(parent)?;
    }
    fs::copy(from, to).with_context(|| format!("не скопирован {}", from.display()))?;
    Ok(())
}

/// Перенести содержимое каталога целиком, кроме `.git` его самого и вложенных репозиториев; ссылки переносятся как есть.
fn transfer_content(from: &Path, to: &Path, nested: &[String]) -> Result<()> {
    fn visit(from: &Path, to: &Path, skipped: &[PathBuf]) -> Result<()> {
        make_dir(to)?;
        for entry in fs::read_dir(from).with_context(|| format!("не прочитан {}", from.display()))? {
            let entry = entry?;
            let (source, target) = (entry.path(), to.join(entry.file_name()));
            if skipped.contains(&source) {
                continue;
            }
            let kind = entry.file_type()?;
            if kind.is_dir() {
                visit(&source, &target, skipped)?;
            } else if kind.is_symlink() {
                if target.is_symlink() || target.exists() {
                    fs::remove_file(&target)?;
                }
                std::os::unix::fs::symlink(fs::read_link(&source)?, &target)?;
            } else {
                copy_file(&source, &target)?;
            }
        }
        Ok(())
    }
    let skipped: Vec<PathBuf> = std::iter::once(from.join(".git")).chain(nested.iter().map(|relative| from.join(relative).join(".git"))).collect();
    visit(from, to, &skipped)
}

/// Перенести индекс git: у каталога-источника со своим `.git` — файлом, иначе — по HEAD.
fn transfer_index(from: &Path, to: &Path) -> Result<()> {
    let index = |dir: &Path| git_in(dir, &["rev-parse", "--path-format=absolute", "--git-path", "index"], &[]).map(|text| PathBuf::from(text.trim()));
    if from.join(".git").exists() {
        let source = index(from)?;
        if source.exists() {
            fs::copy(&source, index(to)?)?;
            return Ok(());
        }
    }
    git_in(to, &["read-tree", "HEAD"], &[]).map(drop)
}

fn head_of(dir: &Path) -> Option<String> {
    if !dir.join(".git").exists() {
        return None;
    }
    git_in(dir, &["rev-parse", "HEAD"], &[]).ok().map(|text| text.trim().to_string())
}

fn add_worktree(repo: &Path, path: &Path, reference: &str, no_checkout: bool) -> Result<()> {
    if let Some(parent) = path.parent() {
        make_dir(parent)?;
    }
    let path = path.to_string_lossy();
    let mut args = vec!["worktree", "add", "--detach", "--quiet"];
    if no_checkout {
        args.push("--no-checkout");
    }
    args.extend([path.as_ref(), reference]);
    git_in(repo, &args, &[]).map(drop)
}

/// Путь с раскрытыми ссылками у существующей части.
fn canonical(path: &Path) -> PathBuf {
    let mut tail = Vec::new();
    let mut head = path.to_path_buf();
    loop {
        if let Ok(real) = fs::canonicalize(&head) {
            return tail.iter().rev().fold(real, |path, part| path.join(part));
        }
        let Some(name) = head.file_name().map(|name| name.to_os_string()) else { return path.to_path_buf() };
        tail.push(name);
        if !head.pop() {
            return path.to_path_buf();
        }
    }
}

/// Снять рабочее дерево git вместе с записью о нём. `Err` — запись могла остаться.
fn remove_worktree(repo: &Path, path: &Path, run_dir: &Path) -> Result<std::result::Result<(), String>> {
    if !path.starts_with(run_dir) || path == run_dir {
        bail!("Путь рабочего дерева лежит вне директории прогона: {}", path.display());
    }
    if git_in(repo, &["worktree", "remove", "--force", &path.to_string_lossy()], &[]).is_ok() {
        return Ok(Ok(()));
    }
    if path.exists() {
        fs::remove_dir_all(path)?;
    }
    let Ok(common) = git_in(repo, &["rev-parse", "--git-common-dir"], &[]) else { return Ok(Err(format!("репозиторий {} не отвечает, запись могла остаться", repo.display()))) };
    let worktrees = repo.join(common.trim()).join("worktrees");
    let wanted = canonical(path);
    for entry in fs::read_dir(&worktrees).into_iter().flatten().flatten() {
        let Ok(gitdir) = fs::read_to_string(entry.path().join("gitdir")) else { continue };
        if Path::new(gitdir.trim()).parent().is_some_and(|dir| canonical(dir) == wanted) {
            fs::remove_dir_all(entry.path())?;
        }
    }
    Ok(Ok(()))
}

/// Часть дерева в режиме `worktree`: объявленный каталог и репозиторий, которому он принадлежит.
pub(crate) type Part = (String, PathBuf);

/// Части дерева режима `mode` в каноническом порядке состава.
fn parts_of(mode: &str, cwd: &Path, nested: &[String]) -> Vec<Part> {
    if mode != "worktree" {
        return Vec::new();
    }
    canonical_nested(nested).into_iter().map(|relative| (relative.clone(), cwd.join(relative))).collect()
}

/// Снять каталог дерева: части в обратном порядке, затем корень. Возвращает, что снять не удалось.
pub(crate) fn discard_tree_dir(mode: &str, dir: &Path, parts: &[Part], cwd: &Path, run_dir: &Path) -> Result<Vec<String>> {
    match mode {
        "copy" => {
            if dir.exists() {
                fs::remove_dir_all(dir)?;
            }
            Ok(Vec::new())
        }
        "worktree" => {
            let mut failures = Vec::new();
            for (relative, repo) in parts.iter().rev() {
                failures.extend(remove_worktree(repo, &dir.join(relative), run_dir)?.err());
            }
            failures.extend(remove_worktree(cwd, dir, run_dir)?.err());
            Ok(failures)
        }
        _ => Ok(Vec::new()),
    }
}

/// Привести перенятый каталог к исходному состоянию нового прогона, не трогая игнорируемое:
/// отслеживаемое — к коммиту начала прогона (`worktree`) либо к каталогу запуска (`copy`),
/// новое неигнорируемое снимается. Установленные зависимости и сборка остаются на месте.
/// `kept` — пути, которые приводить нечем и потому не трогают (только `copy`).
pub(crate) fn reset_to_initial(mode: &str, dir: &Path, parts: &[Part], cwd: &Path, source_commits: &IndexMap<String, String>, kept: &[String]) -> Result<()> {
    if mode == "worktree" {
        // Корень не снимает каталоги частей: это чужие рабочие деревья.
        let keep: Vec<String> = parts.iter().map(|(part, _)| format!("--exclude=/{part}")).collect();
        for rel in std::iter::once(".").chain(parts.iter().map(|(part, _)| part.as_str())) {
            let at = dir.join(rel);
            git_in(&at, &["reset", "--quiet", "--hard", source_commits.get(rel).map_or("HEAD", String::as_str)], &[])?;
            let mut clean = vec!["clean", "-fdq"];
            if rel == "." {
                clean.extend(keep.iter().map(String::as_str));
            }
            git_in(&at, &clean, &[])?;
        }
        return Ok(());
    }
    for path in visible_files(dir)?.into_iter().filter(|path| !kept.contains(path)) {
        match fs::remove_file(dir.join(&path)) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error).with_context(|| format!("не снят {}", dir.join(path).display())),
            _ => {}
        }
    }
    copy_visible(cwd, dir, kept)
}

/// Свободен ли существующий каталог дерева: чужой — не заведённый ни одним прогоном проекта либо занятый
/// идущим — снимать нельзя. Внутри каталога прогона чужого не бывает; снаружи (`workspace.path`) о владельце
/// говорят записи работ в `status.json` прогонов проекта.
pub(crate) fn check_dir_owner(dir: &Path, run_dir: &Path) -> Result<()> {
    if !dir.exists() || dir.starts_with(run_dir) {
        return Ok(());
    }
    let owners = dir_owners(dir, run_dir);
    if let Some(live) = owners.iter().find(|run| run.as_path() != run_dir && live_run(run).is_some()) {
        bail!("каталог {} занят идущим прогоном {}", dir.display(), burnex_journal::short_run_id(&live.file_name().unwrap_or_default().to_string_lossy()));
    }
    if owners.is_empty() {
        bail!("каталог {} уже существует, и ни один прогон проекта его не заводил — уберите его или назовите другой workspace.path", dir.display());
    }
    Ok(())
}

/// Записи прогона, если он ещё идёт.
fn live_run(dir: &Path) -> Option<burnex_journal::Run> {
    burnex_journal::Run::read(burnex_journal::RunPaths { dir: dir.to_path_buf() }).ok().filter(burnex_journal::alive::is_run_alive)
}

/// Занят ли каталог дерева исходного прогона другим идущим: тот либо записал в нём работу, либо сам
/// продолжает этот источник — такой мог уже перенять каталог, а запись работы появляется позже.
pub(crate) fn taken_by_live(dir: &Path, source: &Path, run_dir: &Path) -> bool {
    let source_id = source.file_name().map(|name| name.to_string_lossy());
    project_runs(source).filter(|run| run != run_dir && run != source).any(|run| {
        live_run(&run).is_some_and(|live| live.manifest.and_then(|manifest| manifest.resumed_from).as_deref() == source_id.as_deref() || works_in(&run, dir))
    })
}

/// Каталоги прогонов проекта, которому принадлежит `run_dir`.
fn project_runs(run_dir: &Path) -> impl Iterator<Item = PathBuf> {
    run_dir.parent().and_then(|runs| fs::read_dir(runs).ok()).into_iter().flatten().flatten().map(|entry| entry.path()).filter(|path| !path.is_symlink())
}

/// Шла ли в каталоге `dir` хотя бы одна работа прогона.
fn works_in(run: &Path, dir: &Path) -> bool {
    let status: serde_json::Value = fs::read(run.join("status.json")).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default();
    status["jobs"].as_array().into_iter().flatten().any(|job| job["workspace"]["mode"] != "cwd" && job["workspace"]["path"].as_str().is_some_and(|path| Path::new(path) == dir))
}

/// Прогоны проекта, чьи работы шли в каталоге `dir`, новейшие первыми.
pub(crate) fn dir_owners(dir: &Path, run_dir: &Path) -> Vec<PathBuf> {
    let mut owners: Vec<PathBuf> = project_runs(run_dir).filter(|run| works_in(run, dir)).collect();
    owners.sort();
    owners.reverse();
    owners
}

/// Что нужно, чтобы завести каталог дерева.
pub(crate) struct OpenTree<'a> {
    pub mode: &'a str,
    pub dir: &'a Path,
    /// Каталог проекта, откуда запущен прогон.
    pub cwd: &'a Path,
    pub run_dir: &'a Path,
    pub seed: Seed<'a>,
    /// Объявленный состав вложенных репозиториев.
    pub nested: &'a [String],
    /// Коммиты начала прогона: `.` у корня и относительный путь у каждой части.
    pub source_commits: &'a IndexMap<String, String>,
    pub anchor_kind: Kind,
    pub anchors_dir: &'a Path,
    pub anchor_scope: &'a str,
}

/// Завести каталог дерева и наполнить его; возвращает заведённые части. При отказе начатое снимается.
pub(crate) fn open_tree_dir(options: &OpenTree) -> Result<Vec<Part>> {
    let OpenTree { mode, dir, cwd, run_dir, .. } = *options;
    let parts = parts_of(mode, cwd, options.nested);
    let nested: Vec<String> = parts.iter().map(|(relative, _)| relative.clone()).collect();
    if dir.exists() {
        let failures = discard_tree_dir(mode, dir, &parts, cwd, run_dir)?;
        if !failures.is_empty() {
            bail!("Прежний каталог дерева снять не удалось: {}", failures.join("; "));
        }
    }
    let prepared = (|| -> Result<()> {
        if mode == "worktree" {
            let from = match options.seed {
                Seed::Copy(from) => Some(from),
                _ => None,
            };
            let reference = |from: Option<PathBuf>, key: &str| from.and_then(|from| head_of(&from)).or_else(|| options.source_commits.get(key).cloned()).unwrap_or_else(|| "HEAD".to_string());
            add_worktree(cwd, dir, &reference(from.map(Path::to_path_buf), "."), from.is_some())?;
            // Часть выкладывается из HEAD своего репозитория, а не из записи gitlink корня.
            for (relative, repo) in &parts {
                add_worktree(repo, &dir.join(relative), &reference(from.map(|from| from.join(relative)), relative), from.is_some())?;
            }
            if let Some(from) = from {
                transfer_content(from, dir, &nested)?;
                transfer_index(from, dir)?;
                for relative in &nested {
                    transfer_index(&from.join(relative), &dir.join(relative))?;
                }
            }
        } else {
            make_dir(dir)?;
            match options.seed {
                Seed::Copy(from) => transfer_content(from, dir, &[])?,
                _ => copy_visible(cwd, dir, &[])?,
            }
        }
        if let Seed::Anchor(anchor) = options.seed {
            Anchorer::of(dir, options.anchors_dir, options.anchor_kind, options.anchor_scope, cwd, &nested)?.restore(anchor)?;
        }
        Ok(())
    })();
    if prepared.is_err() {
        let _ = discard_tree_dir(mode, dir, &parts, cwd, run_dir);
    }
    prepared.map(|()| parts)
}

/// Предстартовый отказ в виде, который печатается диагностикой: сообщение — первое предложение, остальное — подсказка.
pub(crate) fn preflight(text: String, at: &str, file: &str) -> burnex_base::Fault {
    let fault = match text.split_once(". ") {
        Some((message, hint)) => burnex_base::Fault::new(message).hint(hint),
        None => burnex_base::Fault::new(text),
    };
    fault.file(Some(file)).at(Some(at))
}

/// Настоящий путь; несозданный хвост дописывается как есть: ссылок в нём быть не может.
fn real_or_literal(path: &Path) -> PathBuf {
    match (fs::canonicalize(path), path.parent(), path.file_name()) {
        (Ok(real), _, _) => real,
        (Err(_), Some(parent), Some(name)) => real_or_literal(parent).join(name),
        _ => path.to_path_buf(),
    }
}

/// Журнал прогона обязан лежать вне рабочего дерева: иначе каждый шаг менял бы дерево записью собственного журнала.
pub(crate) fn check_runs_root(runs_root: &Path, cwd: &Path, file: &str) -> Result<()> {
    let runs = real_or_literal(runs_root);
    if !runs.starts_with(real_or_literal(cwd)) {
        return Ok(());
    }
    Err(burnex_base::Fault::new(format!("Каталог прогонов лежит внутри рабочего дерева: {}", runs.display()))
        .file(Some(file))
        .at(Some("runs.root"))
        .hint("Журнал прогона попал бы в состояние дерева и обесценил бы каждый шаг. Вынесите runs.root за пределы проекта")
        .into())
}

/// Пригоден ли объявленный состав вложенных репозиториев для прогона: те же отказы, что у предстартовой проверки движка.
pub(crate) fn check_nested(pipeline: &Pipeline, cwd: &Path, nested: &[String]) -> Result<()> {
    if nested.is_empty() {
        return Ok(());
    }
    if let Some(job) = pipeline.jobs.iter().find(|job| job.workspace.mode == "copy") {
        return Err(preflight(format!("Работа {} объявляет режим copy, а вложенные репозитории объявлены составом дерева (project.nested_repos). Копия не содержит .git, и объявленная часть в ней была бы каталогом без репозитория. Уберите nested_repos или переведите работу в режим cwd либо worktree", job.id), &format!("jobs.{}.workspace.mode", job.id), &job.source).into());
    }
    if !is_git_worktree(cwd) {
        return Err(preflight("Корень рабочего дерева не является репозиторием git, а вложенные репозитории объявлены составом (project.nested_repos)".to_string(), "project.nested_repos", &pipeline.file).into());
    }
    let uses_worktree = pipeline.jobs.iter().any(|job| job.workspace.mode == "worktree");
    let has_commit = |dir: &Path| git_in(dir, &["rev-parse", "--verify", "HEAD"], &[]).is_ok();
    for relative in nested {
        let full = cwd.join(relative);
        let Ok(meta) = fs::metadata(&full) else { return Err(preflight(format!("Объявленный вложенный репозиторий не существует: {relative}. Проверьте путь в project.nested_repos — опечатку или несклонированный подмодуль"), "project.nested_repos", &pipeline.file).into()) };
        if !meta.is_dir() || !is_git_worktree(&full) {
            return Err(preflight(format!("Объявленный вложенный репозиторий не является рабочим деревом git: {relative}. project.nested_repos называет каталог, который сам является отдельным git-репозиторием"), "project.nested_repos", &pipeline.file).into());
        }
        // Часть без коммита корневой `add -A` встроить не умеет, если только корень её не игнорирует.
        if !has_commit(&full) && git_in(cwd, &["check-ignore", "-q", "--", relative], &[]).is_err() {
            return Err(preflight(format!("Объявленный вложенный репозиторий {relative} не имеет ни одного коммита, а корневой репозиторий его не игнорирует. Корневой git не умеет встроить такой каталог ссылкой на коммит и отказывает целиком. Сделайте в {relative} первый коммит или добавьте его в .gitignore корня"), "project.nested_repos", &pipeline.file).into());
        }
        let top = git_in(&full, &["rev-parse", "--show-toplevel"], &[])?;
        if fs::canonicalize(top.trim())? != fs::canonicalize(&full)? {
            return Err(preflight(format!("Объявленный вложенный репозиторий {relative} принадлежит репозиторию {}, а не собственному. project.nested_repos называет каталог собственного репозитория, а не подкаталог корневого", top.trim()), "project.nested_repos", &pipeline.file).into());
        }
        if !uses_worktree {
            continue;
        }
        if !has_commit(&full) {
            return Err(preflight(format!("Объявленный вложенный репозиторий {relative} не имеет ни одного коммита, а режим worktree заводит его дерево из HEAD. git worktree add … HEAD невозможен в репозитории без коммита. Сделайте в {relative} первый коммит либо переведите работы в режим cwd"), "project.nested_repos", &pipeline.file).into());
        }
        // Запись gitlink (режим 160000) — не файл части: её корень вправе держать.
        let tracked = git_in(cwd, &["ls-files", "-s", "--", &format!("{relative}/")], &[]).is_ok_and(|listing| listing.split('\n').any(|line| !line.is_empty() && !line.starts_with("160000 ")));
        if tracked {
            return Err(preflight(format!("Корневой репозиторий отслеживает файлы по пути объявленного вложенного репозитория {relative}. Выкладка корня в режиме worktree займёт этот каталог, и git worktree add части откажет посреди подготовки. Уберите файлы части из индекса корня либо переведите работы в режим cwd"), "project.nested_repos", &pipeline.file).into());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn directory_of_a_live_run_is_not_taken() {
        let base = tempfile::tempdir().unwrap();
        let (dir, runs) = (base.path().join("tree"), base.path().join("runs"));
        let (other, own) = (runs.join("2026-01-01T00-00-00Z-aaaa"), runs.join("2026-01-01T00-00-01Z-bbbb"));
        for path in [&dir, &other, &own] {
            fs::create_dir_all(path).unwrap();
        }
        let refusal = || check_dir_owner(&dir, &own).unwrap_err().to_string();
        assert!(refusal().contains("ни один прогон проекта его не заводил"));

        let workspace = json!({ "mode": "copy", "path": dir.to_string_lossy() });
        let record = |status: &str| {
            let started = burnex_journal::clock::iso(burnex_journal::clock::now_ms());
            let manifest = json!({ "run_id": "a", "pipeline": "demo", "pipeline_file": "demo.yml", "lock_hash": "0", "project_root": "/", "workspace": { "mode": "copy" }, "inputs": {}, "git": {}, "backends": {}, "started_at": started, "pid": std::process::id() });
            let state = json!({ "run_id": "a", "pipeline": "demo", "lock_hash": "0", "status": status, "workspace": { "mode": "copy" }, "inputs": {}, "jobs": [{ "id": "build", "status": status, "workspace": workspace, "steps": [] }], "budget": { "tokens_used": 0, "wallclock_ms": 0 }, "updated_at": started });
            fs::write(other.join("run.json"), manifest.to_string()).unwrap();
            fs::write(other.join("status.json"), state.to_string()).unwrap();
        };
        record("running");
        assert!(refusal().contains("занят идущим прогоном aaaa"), "{}", refusal());
        record("success");
        check_dir_owner(&dir, &own).unwrap();
    }
}
