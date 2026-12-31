//! Наложение вклада дорожки на дерево одним диффом между якорями состояния
//! (`run/apply.ts`, ветка `lane`; якорь — `domain/anchor/git.ts`). Изменение
//! вычисляется из якорей, а не из каталога прогона: каталог мог быть тронут.

use std::fs;
use std::path::Path;

use anyhow::Result;
use burnex_base::GitIndex;
use burnex_journal::{JobRecord, RunManifest, RunManifestAnchorKind, RunPaths, RunStatus, read_document};

use crate::git::{Call, git_plain, stderr_of};
use crate::record::{LaneMergeRecord, read_lane_merge};
use crate::util::{fault, text};

fn read_journal<T: serde::de::DeserializeOwned>(paths: &RunPaths, file: &Path, missing: &str, damaged: &str) -> Result<T> {
    if !file.exists() {
        return Err(fault(missing).file(Some(&text(file))).into());
    }
    read_document(paths, file).map_err(|error| fault(format!("{damaged}: {error:#}")).file(Some(&text(file))).into())
}

/// Состояние прогона; отказ называет файл.
pub fn read_status(paths: &RunPaths) -> Result<RunStatus> {
    read_journal(paths, &paths.status(), "Состояние прогона не найдено", "Состояние прогона повреждено")
}

/// Манифест прогона; отказ называет файл.
pub fn read_manifest(paths: &RunPaths) -> Result<RunManifest> {
    read_journal(paths, &paths.manifest(), "Манифест прогона не найден", "Манифест прогона повреждён")
}

/// Изолированные работы дорожки в порядке `status.jobs`.
fn lane_isolated_jobs<'a>(status: &'a RunStatus, lane: &str) -> Vec<&'a JobRecord> {
    status.jobs.iter().filter(|job| job.lane.as_deref() == Some(lane) && job.workspace.as_ref().is_some_and(|workspace| workspace.mode != "cwd")).collect()
}

/// Пара состояний, между которыми наложится вклад дорожки: `tree_before`
/// первого шага дорожки и последний непустой `tree_id`.
pub fn lane_anchor_range(status: &RunStatus, lane: &str) -> Option<(String, String)> {
    let jobs = lane_isolated_jobs(status, lane);
    let from = jobs.iter().flat_map(|job| &job.steps).next()?.tree_before.clone()?;
    let to = jobs.iter().flat_map(|job| &job.steps).rev().find_map(|step| step.tree_id.clone())?;
    Some((from, to))
}

/// Пути, вокруг которых наложение не сошлось, — по формам отказа `git apply`.
fn conflicting_paths(output: &str) -> Vec<String> {
    let mut paths: Vec<String> = Vec::new();
    for line in output.split('\n').map(str::trim) {
        let Some(rest) = line.strip_prefix("error: ") else { continue };
        let patch_failed = rest.strip_prefix("patch failed: ").and_then(|tail| tail.rsplit_once(':')).filter(|(_, number)| !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit())).map(|(path, _)| path);
        let found = patch_failed.or_else(|| [": patch does not apply", ": does not match index", ": does not exist in index", ": No such file or directory"].iter().find_map(|ending| rest.strip_suffix(ending)));
        if let Some(path) = found.filter(|path| !path.is_empty())
            && !paths.iter().any(|known| known == path)
        {
            paths.push(path.to_string());
        }
    }
    paths.sort_by(|left, right| left.encode_utf16().cmp(right.encode_utf16()));
    paths
}

/// Исход наложения дорожки.
#[derive(Debug, Clone, PartialEq)]
pub enum ApplyOutcome {
    Applied { jobs: Vec<String> },
    NothingToApply,
}

/// Наложить дорожку на дерево `cwd`. Несошедшееся наложение — отказ, а дерево
/// возвращается ровно в состояние до него.
pub fn apply_lane(paths: &RunPaths, cwd: &Path, lane: &str, force: bool) -> Result<ApplyOutcome> {
    let manifest = read_manifest(paths)?;
    if !force
        && let Some(record) = read_lane_merge(&paths.dir, lane)?.filter(LaneMergeRecord::is_merged)
    {
        return Err(fault(format!("Дорожка «{lane}» уже сведена ({})", describe_commits(record.commits.as_ref())))
            .hint("Повторное наложение сведённой дорожки отсекается — если это осознанное решение, передайте --force")
            .into());
    }
    let status = read_status(paths)?;
    let jobs = lane_isolated_jobs(&status, lane);
    let Some((from, to)) = lane_anchor_range(&status, lane) else { return Ok(ApplyOutcome::NothingToApply) };
    match manifest.anchor_kind {
        Some(RunManifestAnchorKind::Git) => {}
        Some(RunManifestAnchorKind::Composite) => return Err(anyhow::anyhow!("наложение составного прогона (project.nested_repos) на Rust не перенесено")),
        _ => return Err(fault(format!("Дорожка {lane} снята вне git: накладывать нечего")).hint("Объектов деревьев нет, поэтому дифф не вычислить.").into()),
    }
    if from == to {
        return Ok(ApplyOutcome::NothingToApply);
    }

    let state = tempfile::Builder::new().prefix("stepcast-apply-").tempdir()?;
    let index = state.path().join("apply.index");
    let anchor = Call { plain_paths: true, index_file: Some(&index), ..Call::default() };
    anchor.run(cwd, &["add", "-A"])?;
    let before = anchor.run(cwd, &["write-tree"])?.trim().to_string();

    let patch = git_plain(cwd, &["diff", "--binary", &from, &to])?;
    if patch.is_empty() {
        return Ok(ApplyOutcome::NothingToApply);
    }
    let patch_file = state.path().join(format!("lane-{lane}.patch"));
    fs::write(&patch_file, &patch)?;
    let user_index = GitIndex::capture(cwd)?;
    if let Err(error) = git_plain(cwd, &["apply", "--3way", &patch_file.to_string_lossy()]) {
        let conflicts = conflicting_paths(&stderr_of(&error));
        let hint = match conflicts.is_empty() {
            true => "Текущее дерево изменилось несовместимо с результатом прогона".to_string(),
            false => format!("Конфликтующие пути:\n{}\nЗакоммитьте или отложите свои правки в этих файлах и повторите", conflicts.iter().map(|path| format!("  {path}")).collect::<Vec<_>>().join("\n")),
        };
        user_index.restore()?;
        // Возврат к состоянию до наложения: объекты проверяются до записи.
        if git_plain(cwd, &["cat-file", "-e", &format!("{before}^{{tree}}")]).is_err() {
            return Err(fault(format!("Объекты состояния {before} недоступны в этом репозитории")).hint("Прогон мог быть снят в другом репозитории или объекты удалены уборкой git").into());
        }
        anchor.run(cwd, &["add", "-A"])?;
        anchor.run(cwd, &["read-tree", "-u", "--reset", &before])?;
        return Err(fault(format!("Наложение дорожки {lane} не сошлось с текущим деревом")).hint(hint).into());
    }
    Ok(ApplyOutcome::Applied { jobs: jobs.iter().map(|job| job.id.clone()).collect() })
}

/// Коммиты сведения дорожки текстом для отказа.
pub(crate) fn describe_commits(commits: Option<&indexmap::IndexMap<String, String>>) -> String {
    let listed: Vec<String> = commits.into_iter().flatten().map(|(repo, sha)| format!("{repo}: {sha}")).collect();
    if listed.is_empty() { "коммиты не записаны".to_string() } else { listed.join(", ") }
}
