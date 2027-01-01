//! Наложение вклада дорожки на дерево одним диффом между якорями состояния
//! (`run/apply.ts`, ветка `lane`; якорь — `domain/anchor/git.ts`). Изменение
//! вычисляется из якорей, а не из каталога прогона: каталог мог быть тронут.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::Result;
use burnex_base::GitIndex;
use burnex_journal::{JobRecord, RunManifest, RunManifestAnchorKind, RunPaths, RunStatus};

use crate::composite::{canonical_nested, split_composite};
use crate::git::{Call, git_plain, stderr_of};
use crate::record::{LaneMergeRecord, read_lane_merge};
use crate::tree::is_worktree;
use crate::util::fault;

/// Состояние прогона; отказ называет файл.
pub fn read_status(paths: &RunPaths) -> Result<RunStatus> {
    Ok(burnex_journal::read_status(paths)?)
}

/// Манифест прогона; отказ называет файл.
pub fn read_manifest(paths: &RunPaths) -> Result<RunManifest> {
    Ok(burnex_journal::read_manifest(paths)?)
}

/// Изолированные работы дорожки в порядке `status.jobs`.
fn lane_isolated_jobs<'a>(status: &'a RunStatus, lane: &str) -> Vec<&'a JobRecord> {
    status.jobs.iter().filter(|job| job.lane.as_deref() == Some(lane) && job.workspace.as_ref().is_some_and(|workspace| workspace.mode != "cwd")).collect()
}

/// Пара состояний, между которыми наложится вклад дорожки.
pub fn lane_anchor_range(status: &RunStatus, lane: &str) -> Option<(String, String)> {
    anchor_range(&lane_isolated_jobs(status, lane))
}

/// Состояния до и после работ: `tree_before` первого шага и последний непустой `tree_id`.
pub fn anchor_range(jobs: &[&JobRecord]) -> Option<(String, String)> {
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

/// Один накладываемый вклад: работа либо дорожка.
pub struct Contribution {
    /// Имя файла патча; у работы — её имя.
    pub label: String,
    /// Предмет для сообщений: «работы a», «дорожки b».
    pub subject: String,
    /// Состояния до и после; `None` — якорей у вклада нет.
    pub range: Option<(String, String)>,
}

/// Дерево наложения: корень и, у составного прогона, вложенные репозитории.
struct Target<'a> {
    cwd: &'a Path,
    nested: Option<&'a [String]>,
    state: &'a Path,
}

impl Target<'_> {
    /// Репозитории дерева: корень, затем части в каноническом порядке.
    fn repos(&self) -> Vec<PathBuf> {
        std::iter::once(self.cwd.to_path_buf()).chain(canonical_nested(self.nested.unwrap_or_default()).iter().map(|repo| self.cwd.join(repo))).collect()
    }

    /// Снять состояния репозиториев своим индексом: индекс пользователя не трогается.
    fn capture(&self) -> Result<Vec<String>> {
        let capture = |(number, dir): (usize, &PathBuf)| -> Result<String> {
            if !is_worktree(dir) {
                return Err(fault(format!("Каталог {} не является рабочим деревом git", dir.display())).hint("Состояние такого каталога фиксируется хеш-манифестом, а не git").into());
            }
            let index = self.index(number);
            let call = Call { plain_paths: true, index_file: Some(&index), ..Call::default() };
            call.run(dir, &["add", "-A"])?;
            Ok(call.run(dir, &["write-tree"])?.trim().to_string())
        };
        self.repos().iter().enumerate().map(capture).collect()
    }

    fn index(&self, number: usize) -> PathBuf {
        self.state.join(format!("apply.{number}.index"))
    }

    /// Вернуть снятые состояния: объекты проверяются до записи.
    fn restore(&self, trees: &[String]) -> Result<()> {
        for (number, (dir, tree)) in self.repos().iter().zip(trees).enumerate() {
            if git_plain(dir, &["cat-file", "-e", &format!("{tree}^{{tree}}")]).is_err() {
                return Err(fault(format!("Объекты состояния {tree} недоступны в этом репозитории")).hint("Прогон мог быть снят в другом репозитории или объекты удалены уборкой git").into());
            }
            let index = self.index(number);
            let call = Call { plain_paths: true, index_file: Some(&index), ..Call::default() };
            call.run(dir, &["add", "-A"])?;
            call.run(dir, &["read-tree", "-u", "--reset", tree])?;
        }
        Ok(())
    }

    /// Наложить дифф одного репозитория. Ответ — было ли что накладывать.
    fn patch(&self, dir: &Path, from: &str, to: &str, file: &str, refusal: &str) -> Result<bool> {
        let patch = git_plain(dir, &["diff", "--binary", from, to])?;
        if patch.is_empty() {
            return Ok(false);
        }
        let file = self.state.join(file);
        fs::write(&file, &patch)?;
        let Err(error) = git_plain(dir, &["apply", "--3way", &file.to_string_lossy()]) else { return Ok(true) };
        let conflicts = conflicting_paths(&stderr_of(&error));
        let hint = match conflicts.is_empty() {
            true => "Текущее дерево изменилось несовместимо с результатом прогона".to_string(),
            false => format!("Конфликтующие пути:\n{}\nЗакоммитьте или отложите свои правки в этих файлах и повторите", conflicts.iter().map(|path| format!("  {path}")).collect::<Vec<_>>().join("\n")),
        };
        Err(fault(refusal).hint(hint).into())
    }

    /// Наложить вклад: у составного прогона — по диффу на каждый затронутый репозиторий.
    fn apply(&self, Contribution { label, subject, range }: &Contribution) -> Result<bool> {
        let Some((from, to)) = range else {
            return Err(fault(format!("У работы {label} нет якорей состояния")).hint("Прогон снят до введения якоря либо фиксация не удалась — см. events.ndjson").into());
        };
        if from == to {
            return Ok(false);
        }
        let refusal = format!("Наложение {subject} не сошлось с текущим деревом");
        let Some(nested) = self.nested else { return self.patch(self.cwd, from, to, &format!("{label}.patch"), &refusal) };
        let (from_root, from_parts) = split_composite(from, nested).map_err(fault)?;
        let (to_root, to_parts) = split_composite(to, nested).map_err(fault)?;
        let canonical = canonical_nested(nested);
        let mut applied = false;
        if from_root != to_root {
            let gitlinks: Vec<String> = git_plain(self.cwd, &["diff", "--name-only", from_root, to_root])?.split('\n').filter(|name| canonical.iter().any(|repo| repo == name)).map(str::to_string).collect();
            if !gitlinks.is_empty() {
                return Err(fault(format!("Вклад {subject} двигает запись gitlink объявленного каталога {}", gitlinks.join(", ")))
                    .hint("Запись gitlink меняет коммит внутри части, которого дорожка не делает — наложить такой патч в корень значило бы записать ссылку на несуществующий в базе корня коммит")
                    .into());
            }
            applied |= self.patch(self.cwd, from_root, to_root, &format!("{label}.root.patch"), &format!("{refusal} (репозиторий: .)"))?;
        }
        for (number, (repo, (from, to))) in canonical.iter().zip(from_parts.into_iter().zip(to_parts)).enumerate().filter(|(_, (_, (from, to)))| from != to) {
            applied |= self.patch(&self.cwd.join(repo), from, to, &format!("{label}.{number}.patch"), &format!("{refusal} (репозиторий: {repo})"))?;
        }
        Ok(applied)
    }
}

/// Наложить вклады на дерево `cwd`; `nested` — состав вложенных репозиториев составного
/// прогона. При любом отказе дерево и индексы возвращаются ровно в состояние до наложения.
/// Ответ — какие вклады легли.
pub fn apply_contributions(cwd: &Path, nested: Option<&[String]>, contributions: &[Contribution]) -> Result<Vec<bool>> {
    let state = tempfile::Builder::new().prefix("stepcast-apply-").tempdir()?;
    let target = Target { cwd, nested, state: state.path() };
    let before = target.capture()?;
    let indexes = target.repos().iter().map(|dir| GitIndex::capture(dir)).collect::<std::io::Result<Vec<_>>>()?;
    contributions.iter().map(|contribution| target.apply(contribution)).collect::<Result<Vec<_>>>().or_else(|error| {
        indexes.iter().try_for_each(GitIndex::restore)?;
        target.restore(&before)?;
        Err(error)
    })
}

/// Состав для наложения: снят составным якорем — объявленный, снят git — никакого.
/// `None` — прогон снят вне git, и накладывать нечего.
pub fn composition<'a>(manifest: &RunManifest, nested: &'a [String]) -> Option<Option<&'a [String]>> {
    match manifest.anchor_kind {
        Some(RunManifestAnchorKind::Git) => Some(None),
        Some(RunManifestAnchorKind::Composite) => Some(Some(nested)),
        _ => None,
    }
}

/// Наложить дорожку на дерево `cwd`.
pub fn apply_lane(paths: &RunPaths, cwd: &Path, lane: &str, nested: &[String], force: bool) -> Result<ApplyOutcome> {
    let manifest = read_manifest(paths)?;
    if !force
        && let Some(record) = read_lane_merge(&paths.dir, lane)?.filter(LaneMergeRecord::is_merged)
    {
        return Err(fault(format!("Дорожка «{lane}» уже сведена ({})", describe_commits(record.commits.as_ref())))
            .hint("Повторное наложение сведённой дорожки отсекается — если это осознанное решение, передайте --force")
            .into());
    }
    let status = read_status(paths)?;
    let Some(range) = lane_anchor_range(&status, lane) else { return Ok(ApplyOutcome::NothingToApply) };
    let Some(nested) = composition(&manifest, nested) else {
        return Err(fault(format!("Дорожка {lane} снята вне git: накладывать нечего")).hint("Объектов деревьев нет, поэтому дифф не вычислить.").into());
    };
    if range.0 == range.1 {
        return Ok(ApplyOutcome::NothingToApply);
    }
    let applied = apply_contributions(cwd, nested, &[Contribution { label: format!("lane-{lane}"), subject: format!("дорожки {lane}"), range: Some(range) }])?;
    Ok(if applied == [true] { ApplyOutcome::Applied { jobs: lane_isolated_jobs(&status, lane).iter().map(|job| job.id.clone()).collect() } } else { ApplyOutcome::NothingToApply })
}

/// Коммиты сведения дорожки текстом для отказа.
pub(crate) fn describe_commits(commits: Option<&indexmap::IndexMap<String, String>>) -> String {
    let listed: Vec<String> = commits.into_iter().flatten().map(|(repo, sha)| format!("{repo}: {sha}")).collect();
    if listed.is_empty() { "коммиты не записаны".to_string() } else { listed.join(", ") }
}
