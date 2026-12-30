//! `burnex diff <run-a> <run-b>` — сравнение двух прогонов по журналам: ключи
//! шагов, промпт, контекст, проверки, деревья, раскладка сессий.
//! Перенос `commands/diff.ts` и `run/diff.ts`.

use std::collections::HashMap;
use std::fs;
use std::path::Path;

use burnex_document::lock::read_lock;
use burnex_journal::{RunManifest, RunManifestAnchorKind, RunPaths, RunStatus, StepRecord, find_step_dir};
use indexmap::IndexMap;

use crate::args::Parsed;
use crate::git::{git, is_worktree};
use crate::{Call, Halt, Outcome, Output, Refusal, manifest_of, status_of};

fn kind_name(kind: RunManifestAnchorKind) -> &'static str {
    match kind {
        RunManifestAnchorKind::Git => "git",
        RunManifestAnchorKind::Manifest => "manifest",
        RunManifestAnchorKind::Composite => "composite",
    }
}

/// Различие одного источника шага.
struct SourceDiff {
    source: &'static str,
    /// Источника нет у одного из прогонов: `a`, `b` или `both`.
    missing: Option<&'static str>,
    lines: Vec<String>,
    note: Option<String>,
}

impl SourceDiff {
    fn missing(source: &'static str, left_absent: bool, right_absent: bool) -> Self {
        let missing = if left_absent && right_absent { "both" } else if left_absent { "a" } else { "b" };
        Self { source, missing: Some(missing), lines: Vec::new(), note: None }
    }

    fn lines(source: &'static str, lines: Vec<String>) -> Self {
        Self { source, missing: None, lines, note: None }
    }

    fn note(source: &'static str, note: String) -> Self {
        Self { source, missing: None, lines: Vec::new(), note: Some(note) }
    }
}

struct Loaded {
    paths: RunPaths,
    manifest: RunManifest,
    status: RunStatus,
    /// Замок читается; группа сессий каждой работы замка.
    layout: Option<HashMap<String, Option<String>>>,
}

fn load(paths: RunPaths) -> Outcome<Loaded> {
    let (manifest, status) = (manifest_of(&paths)?, status_of(&paths)?);
    let lock = read_lock(&paths.dir.join("pipeline.lock.yml").to_string_lossy());
    let layout = lock.readable.then(|| lock.jobs.into_iter().map(|job| (job.id, job.session_group)).collect());
    Ok(Loaded { paths, manifest, status, layout })
}

fn step_of<'a>(status: &'a RunStatus, job: &str, step: &str) -> Option<&'a StepRecord> {
    status.jobs.iter().find(|record| record.id == job)?.steps.iter().find(|record| record.id == step)
}

fn describe_plugins(run: &RunManifest) -> Option<String> {
    let plugins = run.plugins.as_ref()?;
    if plugins.is_empty() {
        return Some("без плагинов".to_string());
    }
    let mut names: Vec<String> = plugins
        .iter()
        .map(|plugin| format!("{}{}{}", plugin.name, plugin.version.as_ref().map(|version| format!("@{version}")).unwrap_or_default(), plugin.package.as_ref().map(|package| format!(" (пакет {package})")).unwrap_or_default()))
        .collect();
    names.sort_by_cached_key(|name| name.encode_utf16().collect::<Vec<u16>>());
    Some(names.join(", "))
}

fn describe_composition(nested: Option<&Vec<String>>) -> String {
    match nested {
        Some(nested) if !nested.is_empty() => nested.join(", "),
        _ => "(без вложенных репозиториев)".to_string(),
    }
}

/// Построчное сравнение по наибольшей общей подпоследовательности.
pub(crate) fn line_diff(before: &str, after: &str) -> Vec<String> {
    let (left, right): (Vec<&str>, Vec<&str>) = (before.split('\n').collect(), after.split('\n').collect());
    let width = right.len() + 1;
    let mut table = vec![0u32; (left.len() + 1) * width];
    for i in (0..left.len()).rev() {
        for j in (0..right.len()).rev() {
            table[i * width + j] = if left[i] == right[j] { table[(i + 1) * width + j + 1] + 1 } else { table[(i + 1) * width + j].max(table[i * width + j + 1]) };
        }
    }
    let mut lines = Vec::new();
    let (mut i, mut j) = (0, 0);
    while i < left.len() && j < right.len() {
        if left[i] == right[j] {
            i += 1;
            j += 1;
        } else if table[(i + 1) * width + j] >= table[i * width + j + 1] {
            lines.push(format!("  - {}", left[i]));
            i += 1;
        } else {
            lines.push(format!("  + {}", right[j]));
            j += 1;
        }
    }
    lines.extend(left[i..].iter().map(|line| format!("  - {line}")));
    lines.extend(right[j..].iter().map(|line| format!("  + {line}")));
    lines
}

fn read_step_file(paths: &RunPaths, job: &str, step: &str, name: &str) -> Option<String> {
    let bytes = fs::read(find_step_dir(paths, job, step)?.join(name)).ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

/// Записи хеш-манифеста: путь → «режим хеш».
fn manifest_entries(manifest: &str) -> IndexMap<&str, &str> {
    manifest.split('\n').filter(|line| !line.is_empty()).filter_map(|line| line.match_indices(' ').nth(1).map(|(at, _)| (&line[at + 1..], &line[..at]))).collect()
}

/// Сравнение деревьев двух прогонов сегодняшним способом фиксации.
struct Trees<'a> {
    cwd: &'a Path,
    /// Способ сегодняшнего дерева.
    today: &'static str,
    /// Способ, записанный прогонами.
    recorded: Option<&'static str>,
    incomparable: Option<String>,
    stores: [std::path::PathBuf; 2],
}

impl Trees<'_> {
    fn changed_paths(&self, from: &str, to: &str) -> Outcome<Vec<String>> {
        if self.today == "git" {
            // Отказ git здесь движок показывает сырой ошибкой — пусть он её и покажет.
            let output = git(self.cwd, &["diff-tree", "-r", "--name-only", "--no-commit-id", from, to]).map_err(|_| Halt::Delegate)?;
            return Ok(output.split('\n').filter(|line| !line.is_empty()).map(str::to_string).collect());
        }
        let read = |id: &str| self.stores.iter().find_map(|store| fs::read(store.join(format!("{id}.manifest"))).ok()).map(|bytes| String::from_utf8_lossy(&bytes).into_owned());
        let (Some(before), Some(after)) = (read(from), read(to)) else { return Err(Halt::Delegate) };
        let (left, right) = (manifest_entries(&before), manifest_entries(&after));
        let mut paths: Vec<String> = left.iter().filter(|(path, entry)| right.get(*path) != Some(entry)).map(|(path, _)| path.to_string()).collect();
        paths.extend(right.keys().filter(|path| !left.contains_key(*path)).map(|path| path.to_string()));
        paths.sort_by_cached_key(|path| path.encode_utf16().collect::<Vec<u16>>());
        Ok(paths)
    }

    fn compare(&self, left: &StepRecord, right: &StepRecord) -> Outcome<SourceDiff> {
        const SOURCE: &str = "дерево";
        if let Some(reason) = &self.incomparable {
            return Ok(SourceDiff::note(SOURCE, reason.clone()));
        }
        let (Some(from), Some(to)) = (&left.tree_id, &right.tree_id) else {
            // Как у движка: при обоих отсутствующих назван прогон a.
            return Ok(SourceDiff { source: SOURCE, missing: Some(if left.tree_id.is_none() { "a" } else { "b" }), lines: Vec::new(), note: None });
        };
        if from == to {
            return Ok(SourceDiff::lines(SOURCE, Vec::new()));
        }
        if self.recorded.is_none() {
            return Ok(SourceDiff::note(SOURCE, "сравнение деревьев недоступно".to_string()));
        }
        if self.today == "manifest" {
            let present = |id: &str| self.stores.iter().any(|store| store.join(format!("{id}.manifest")).exists());
            if !present(from) || !present(to) {
                return Ok(SourceDiff::note(SOURCE, "тело манифеста недоступно".to_string()));
            }
        }
        Ok(SourceDiff::lines(SOURCE, self.changed_paths(from, to)?.into_iter().map(|path| format!("  {path}")).collect()))
    }
}

fn session_layout(a: &Loaded, b: &Loaded, job: &str) -> Option<SourceDiff> {
    const SOURCE: &str = "раскладка сессий";
    let group = |run: &Loaded| run.layout.as_ref().and_then(|groups| groups.get(job)).cloned();
    let (Some(left), Some(right)) = (group(a), group(b)) else {
        return Some(SourceDiff::missing(SOURCE, group(a).is_none(), group(b).is_none()));
    };
    if left == right {
        return None;
    }
    let describe = |group: Option<String>| group.map_or_else(|| "замок группы не называет".to_string(), |group| format!("группа {group}"));
    Some(SourceDiff::lines(SOURCE, vec![format!("  - {}", describe(left)), format!("  + {}", describe(right))]))
}

fn compare_sources(a: &Loaded, b: &Loaded, trees: &Trees, job: &str, left: &StepRecord, right: &StepRecord) -> Outcome<Vec<SourceDiff>> {
    let mut sources = Vec::new();
    for (name, file) in [("промпт", "prompt.txt"), ("контекст", "context.json"), ("проверки", "expect.json")] {
        match (read_step_file(&a.paths, job, &left.id, file), read_step_file(&b.paths, job, &right.id, file)) {
            (Some(before), Some(after)) if before == after => {}
            (Some(before), Some(after)) => sources.push(SourceDiff::lines(name, line_diff(&before, &after))),
            (before, after) => sources.push(SourceDiff::missing(name, before.is_none(), after.is_none())),
        }
    }
    sources.push(trees.compare(left, right)?);
    sources.extend(session_layout(a, b, job));
    Ok(sources)
}

/// Последние шесть знаков идентификатора прогона.
fn tail(run_id: &str) -> String {
    let units: Vec<u16> = run_id.encode_utf16().collect();
    String::from_utf16_lossy(&units[units.len().saturating_sub(6)..])
}

pub(crate) fn run(args: &Parsed, call: &Call, output: &mut Output) -> Outcome<i32> {
    let (Some(first), Some(second)) = (args.positional(0), args.positional(1)) else {
        return Err(Refusal::new("Нужно указать два прогона").hint("burnex diff <run-a> <run-b>").into());
    };
    let place = call.place()?;
    let (a, b) = (place.run(Some(first))?, place.run(Some(second))?);
    // Составной якорь сегодняшнего дерева ведёт движок.
    if !place.nested_repos().is_empty() {
        return Err(Halt::Delegate);
    }
    let today = if is_worktree(call.cwd) { "git" } else { "manifest" };
    let stores = [a.dir.join("anchors/manifests"), b.dir.join("anchors/manifests")];
    let (a, b) = (load(a)?, load(b)?);

    if a.manifest.project_root != b.manifest.project_root {
        return Err(Refusal::new("Прогоны относятся к разным проектам и несравнимы").hint(format!("{}\n{}", a.manifest.project_root, b.manifest.project_root)).into());
    }

    let mut notes = Vec::new();
    if a.manifest.pipeline != b.manifest.pipeline {
        notes.push(format!("пайплайны различаются: {} и {} — сравнение по шагам приблизительно", a.manifest.pipeline, b.manifest.pipeline));
    }
    if let (Some(left), Some(right)) = (describe_plugins(&a.manifest), describe_plugins(&b.manifest))
        && left != right
    {
        notes.push(format!("состав плагинов различается: {left} и {right}"));
    }
    let recorded = a.manifest.anchor_kind.map(kind_name);
    let nested = |run: &Loaded| run.manifest.nested_repos.clone().unwrap_or_default();
    let incomparable = if a.manifest.anchor_kind != b.manifest.anchor_kind {
        Some("состояния деревьев сняты разными способами и несравнимы: сравниваются только промпт, контекст и проверки".to_string())
    } else if nested(&a) != nested(&b) {
        Some(format!("состав вложенных репозиториев различается: {} и {} — деревья несравнимы", describe_composition(a.manifest.nested_repos.as_ref()), describe_composition(b.manifest.nested_repos.as_ref())))
    } else {
        recorded.filter(|recorded| *recorded != today).map(|recorded| format!("состояния деревьев сняты способом {recorded}, а сегодняшнее дерево фиксируется способом {today} — деревья несравнимы"))
    };
    notes.extend(incomparable.clone());
    let trees = Trees { cwd: call.cwd, today, recorded, incomparable, stores };

    // Порядок вывода повторяет порядок исполнения: шаги первого прогона, затем новые шаги второго.
    let mut addresses: Vec<(&str, &str)> = Vec::new();
    for status in [&a.status, &b.status] {
        for job in &status.jobs {
            for step in &job.steps {
                if !addresses.contains(&(job.id.as_str(), step.id.as_str())) {
                    addresses.push((&job.id, &step.id));
                }
            }
        }
    }

    let mut lines: Vec<String> = notes.iter().map(|note| format!("примечание: {note}")).collect();
    let mut body = Vec::new();
    for (job, step) in addresses {
        let address = format!("{job}/{step}");
        let (left, right) = match (step_of(&a.status, job, step), step_of(&b.status, job, step)) {
            (Some(left), Some(right)) => (left, right),
            (None, _) => {
                body.push(format!("{address}: есть только в {}", tail(&b.manifest.run_id)));
                continue;
            }
            (_, None) => {
                body.push(format!("{address}: есть только в {}", tail(&a.manifest.run_id)));
                continue;
            }
        };
        if left.key == right.key {
            continue;
        }
        body.push(format!("{address}: различается"));
        for source in compare_sources(&a, &b, &trees, job, left, right)? {
            if let Some(missing) = source.missing {
                body.push(format!("  {}: отсутствует у {}", source.source, if missing == "both" { "обоих прогонов".to_string() } else { format!("прогона {missing}") }));
            } else if let Some(note) = source.note {
                body.push(format!("  {}: {note}", source.source));
            } else if !source.lines.is_empty() {
                body.push(format!("  {}:", source.source));
                body.extend(source.lines.iter().map(|line| format!("  {line}")));
            }
        }
    }
    if body.is_empty() {
        lines.push("различий нет: все шаги совпали по ключам".to_string());
    } else {
        lines.extend(body);
    }
    lines.into_iter().for_each(|line| output.out(line));
    Ok(0)
}
