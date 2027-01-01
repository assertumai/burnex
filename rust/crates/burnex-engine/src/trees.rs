//! Деревья прогона: какой каталог достаётся работе и чем он засеян. Перенос
//! `run/trees.ts` и `run/runTrees.ts`.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use anyhow::{Result, anyhow};
use burnex_document::graph::Graph;
use burnex_document::model::{Job, Pipeline};
use indexmap::IndexMap;
use serde_json::{Value, json};

use crate::anchor::{Anchor, Anchorer, Kind, is_own_worktree_root};
use crate::resume::Plan;
use crate::workspace::{OpenTree, Part, Seed, check_dir_owner, dir_owners, discard_tree_dir, open_tree_dir, reset_to_initial, taken_by_live, tree_dir_path};

const OWN_TREE: &str = "own";
const DEFAULT_TREE: &str = "main";

/// Общее именованное дерево работы: в нём одновременно идёт одна работа.
pub(crate) fn shared_tree_of(job: &Job) -> Option<&str> {
    if job.workspace.mode == "cwd" {
        return None;
    }
    job.workspace.tree.as_deref().filter(|tree| *tree != OWN_TREE)
}

fn is_cwd(job: &Job) -> bool {
    job.workspace.mode == "cwd" || job.workspace.tree.is_none()
}

fn tree_key(job: &Job) -> String {
    match (is_cwd(job), shared_tree_of(job)) {
        (true, _) => "cwd".to_string(),
        (_, Some(name)) => format!("tree:{name}"),
        _ => format!("own:{}", job.id),
    }
}

/// Дерево по умолчанию: заводится состоянием проекта, а не наследуется.
fn default_tree_of(pipeline: &Pipeline) -> Option<&str> {
    if pipeline.workspace.mode == "cwd" || pipeline.workspace.scope.as_deref() == Some("job") {
        return None;
    }
    Some(pipeline.workspace.trees.as_ref().and_then(|trees| trees.first()).map_or(DEFAULT_TREE, String::as_str))
}

/// Головы именованных деревьев: единственная работа дерева, от которой зависят все остальные.
fn tree_heads(pipeline: &Pipeline, graph: &Graph) -> IndexMap<String, String> {
    let mut members: IndexMap<&str, Vec<&Job>> = IndexMap::new();
    for job in &pipeline.jobs {
        if let Some(name) = shared_tree_of(job) {
            members.entry(name).or_default().push(job);
        }
    }
    let fallback = default_tree_of(pipeline);
    let mut heads = IndexMap::new();
    for (name, jobs) in members {
        if Some(name) == fallback {
            continue;
        }
        let candidates: Vec<&&Job> = jobs.iter().filter(|candidate| jobs.iter().all(|other| other.id == candidate.id || graph.upstream.get(&other.id).is_some_and(|above| above.contains(&candidate.id)))).collect();
        if let [head] = candidates[..] {
            heads.insert(name.to_string(), head.id.clone());
        }
    }
    heads
}

/// Работа, чьё дерево наследует эта: названная в `inherit` либо единственная зависимость.
fn chosen_source_id<'j>(graph: &'j Graph, job: &'j Job) -> Option<&'j str> {
    match job.workspace.inherit.as_deref() {
        Some("none") => None,
        Some(inherit) => Some(inherit),
        None => match graph.dependencies.get(&job.id).map(Vec::as_slice) {
            Some([only]) => Some(only),
            _ => None,
        },
    }
}

/// Каталог и последнее состояние исполненной работы.
#[derive(Clone)]
pub(crate) struct Completed {
    pub dir: PathBuf,
    pub anchor: Option<Anchor>,
}

struct Slot {
    mode: String,
    dir: PathBuf,
    /// Работа, которой каталог заведён.
    opener: Option<String>,
    seed: Option<Value>,
    failed: Option<String>,
    /// Вложенные репозитории, выложенные в каталоге собственными рабочими деревьями.
    parts: Vec<Part>,
    /// Каталог перенят у исходного прогона: снимать его не этому прогону.
    adopted_from: Option<String>,
}

/// Что возобновление делает с деревом: перенять каталог исходного прогона и привести его
/// к состоянию последнего перенесённого шага дерева.
struct Restore {
    run_id: String,
    adopt: Option<(PathBuf, Vec<Part>)>,
    /// Работа продолжает оборванную сессию: перенятый каталог остаётся таким, каким его оставил диалог.
    kept: bool,
    anchor: Option<(Anchor, Vec<String>)>,
}

/// Чем занята подготовка деревьев: общие сведения прогона.
pub(crate) struct TreeContext<'a> {
    pub pipeline: &'a Pipeline,
    pub graph: &'a Graph,
    pub cwd: &'a Path,
    pub run_dir: &'a Path,
    pub anchor_kind: Kind,
    /// Объявленный состав вложенных репозиториев.
    pub nested: &'a [String],
    /// Коммиты начала прогона: `.` у корня и относительный путь у каждой части.
    pub source_commits: &'a IndexMap<String, String>,
    /// План возобновления, если прогон возобновляет другой.
    pub resume: Option<&'a Plan>,
}

/// Каталог, выданный работе, и запись о нём для `status.json`.
pub(crate) struct Placement {
    pub dir: PathBuf,
    pub record: Value,
}

#[derive(Default)]
pub(crate) struct RunTrees {
    slots: IndexMap<String, Slot>,
    started: HashSet<String>,
    running: HashSet<String>,
    pub completed: IndexMap<String, Completed>,
    /// События о засеве, которые ещё не записаны в журнал.
    pub events: Vec<Value>,
    /// Деревья, о которых возобновление уже спрошено: каталог перенимается один раз.
    resumed: HashSet<String>,
}

/// Годится ли каталог исходного прогона для перенятия: он цел, в режиме `worktree` он и его части — вершины
/// собственных рабочих деревьев (иначе `git reset` ушёл бы в объемлющий репозиторий), в нём не работает
/// другой идущий прогон, а каталог по своему пути не достался с тех пор другому.
fn adoptable(context: &TreeContext, mode: &str, dir: &Path, parts: &[Part]) -> bool {
    let Some(source) = context.resume.map(|plan| plan.source_dir.as_path()) else { return false };
    dir.exists()
        && !taken_by_live(dir, source, context.run_dir)
        && (mode != "worktree" || is_own_worktree_root(dir) && parts.iter().all(|(part, _)| is_own_worktree_root(&dir.join(part))))
        && (dir.starts_with(source) || dir_owners(dir, source).into_iter().find(|run| run != context.run_dir).is_some_and(|run| run == source))
}

impl RunTrees {
    pub fn begin(&mut self, job: &str) {
        self.started.insert(job.to_string());
        self.running.insert(job.to_string());
    }

    pub fn end(&mut self, job: &str) {
        self.running.remove(job);
    }

    fn dir_of(&self, key: &str) -> Option<&Path> {
        self.slots.get(key).filter(|slot| slot.failed.is_none()).map(|slot| slot.dir.as_path())
    }

    /// Дерево по умолчанию заводится до первой работы: оно — состояние проекта на момент запуска.
    pub fn open_default(&mut self, context: &TreeContext) {
        let Some(name) = default_tree_of(context.pipeline) else { return };
        if let Some(member) = context.pipeline.jobs.iter().find(|job| shared_tree_of(job) == Some(name)) {
            self.open(context, member, Seed::None, None);
        }
    }

    /// Выдать работе каталог. `reseed` — дерево, которым точка входа цикла начинает новый проход.
    pub fn place(&mut self, context: &TreeContext, job: &Job, reseed: Option<(&str, &Path)>) -> Result<Placement> {
        if is_cwd(job) {
            return Ok(Placement { dir: context.cwd.to_path_buf(), record: json!({ "mode": "cwd", "path": context.cwd.to_string_lossy() }) });
        }
        let key = tree_key(job);
        if let Some((source, dir)) = reseed
            && self.dir_of(&key) != Some(dir)
        {
            self.open(context, job, Seed::Copy(dir), Some(json!({ "from": source, "by": "copy" })));
        }
        if !self.slots.contains_key(&key) {
            let shared = shared_tree_of(job);
            if shared.is_some() && shared == default_tree_of(context.pipeline) {
                self.open(context, job, Seed::None, None);
            } else {
                match self.seed_source(context, job) {
                    Some((source, Ok(dir), _)) => self.open(context, job, Seed::Copy(&dir), Some(json!({ "from": source, "by": "copy" }))),
                    Some((source, Err(anchor), reason)) => self.open(context, job, Seed::Anchor(&anchor), Some(json!({ "from": source, "by": "anchor", "reason": reason }))),
                    None => self.open(context, job, Seed::None, Some(json!({ "from": "none" }))),
                }
            }
        }
        let slot = self.slots.get(&key).ok_or_else(|| anyhow!("каталог дерева не заведён"))?;
        if let Some(failed) = &slot.failed {
            return Err(anyhow!("{failed}"));
        }
        let mut record = json!({ "mode": slot.mode, "path": slot.dir.to_string_lossy(), "tree": shared_tree_of(job).unwrap_or(OWN_TREE) });
        match (&slot.seed, slot.opener.as_deref() == Some(job.id.as_str())) {
            (Some(seed), true) => record["seed"] = seed.clone(),
            _ => record["continued"] = json!(true),
        }
        if let Some(source) = &slot.adopted_from {
            record["adopted_from"] = json!(source);
        }
        // Пишется до первого шага: уборка обязана снять учётные записи частей и после отказа.
        if !slot.parts.is_empty() {
            record["nested"] = slot.parts.iter().map(|(dir, repo)| json!({ "dir": dir, "repo": repo.to_string_lossy() })).collect();
        }
        Ok(Placement { dir: slot.dir.clone(), record })
    }

    /// Откуда засеять каталог работы: каталог источника (`Ok`) либо его якорь (`Err`), с причиной.
    fn seed_source(&self, context: &TreeContext, job: &Job) -> Option<(String, std::result::Result<PathBuf, Anchor>, String)> {
        let by_id = |id: &str| context.pipeline.jobs.iter().find(|job| job.id == id);
        let first = chosen_source_id(context.graph, job);
        let mut seen = HashSet::new();
        let mut current = first;
        while let Some(id) = current.filter(|id| seen.insert(id.to_string())) {
            let source = by_id(id);
            let completion = source.filter(|source| source.workspace.mode != "cwd").and_then(|_| self.completed.get(id));
            if let Some(completion) = completion {
                // Свой каталог работы после неё не меняется — его можно копировать; общий мог уйти дальше.
                let frozen = source.is_some_and(|source| !is_cwd(source) && shared_tree_of(source).is_none());
                if frozen && completion.dir.exists() {
                    return Some((id.to_string(), Ok(completion.dir.clone()), String::new()));
                }
                if let Some(anchor) = completion.anchor.as_ref().filter(|anchor| anchor.restorable()) {
                    let reason = if !completion.dir.exists() {
                        format!("каталога {id} нет")
                    } else if Some(id) == first {
                        format!("дерево {id} уже продолжено другими работами")
                    } else {
                        format!("источник {} не исполнялся, а дерево {id} уже продолжено другими работами", first.unwrap_or_default())
                    };
                    return Some((id.to_string(), Err(anchor.clone()), reason));
                }
            }
            current = source.and_then(|source| chosen_source_id(context.graph, source));
        }
        None
    }

    /// Работа исполнена: головы деревьев, наследующие её, получают каталог сразу — пока её дерево не ушло дальше.
    pub fn job_completed(&mut self, context: &TreeContext, job: &Job) {
        if job.workspace.mode == "cwd" {
            return;
        }
        let Some(completion) = self.completed.get(&job.id).cloned() else { return };
        let heads = tree_heads(context.pipeline, context.graph);
        for head in &context.pipeline.jobs {
            let opens = !is_cwd(head) && (shared_tree_of(head).is_none() || shared_tree_of(head).and_then(|name| heads.get(name)) == Some(&head.id));
            if head.workspace.mode == "cwd" || !opens || chosen_source_id(context.graph, head) != Some(job.id.as_str()) || self.running.contains(&head.id) {
                continue;
            }
            if self.dir_of(&tree_key(head)) == Some(completion.dir.as_path()) {
                continue;
            }
            self.open(context, head, Seed::Copy(&completion.dir), Some(json!({ "from": job.id, "by": "copy" })));
        }
    }

    /// Работа решена без исполнения: каталог, заведённый ей заранее, не нужен.
    pub fn settled_without_run(&mut self, context: &TreeContext, job: &str) {
        if self.started.contains(job) {
            return;
        }
        let keys: Vec<String> = self.slots.iter().filter(|(_, slot)| slot.opener.as_deref() == Some(job)).map(|(key, _)| key.clone()).collect();
        for key in keys {
            self.discard(context, &key);
        }
    }

    /// Конец прогона: каталоги, заведённые работам, которые так и не начались, снимаются.
    pub fn dispose_unused(&mut self, context: &TreeContext) {
        let keys: Vec<String> = self.slots.iter().filter(|(_, slot)| slot.failed.is_none() && slot.opener.as_ref().is_some_and(|opener| !self.started.contains(opener))).map(|(key, _)| key.clone()).collect();
        for key in keys {
            self.discard(context, &key);
        }
    }

    fn discard(&mut self, context: &TreeContext, key: &str) {
        let Some(slot) = self.slots.shift_remove(key) else { return };
        // Перенятый каталог принадлежит исходному прогону.
        if slot.failed.is_some() || slot.adopted_from.is_some() {
            return;
        }
        let failures = discard_tree_dir(&slot.mode, &slot.dir, &slot.parts, context.cwd, context.run_dir).unwrap_or_else(|error| vec![format!("{error:#}")]);
        for detail in failures {
            self.events.push(json!({ "kind": "bookkeeping.failed", "operation": "снятие неиспользованного каталога дерева", "detail": detail }));
        }
    }

    fn open(&mut self, context: &TreeContext, job: &Job, seed: Seed, record: Option<Value>) {
        let key = tree_key(job);
        let shared = shared_tree_of(job);
        let opener = record.as_ref().map(|_| job.id.clone());
        let restore = self.resume_of(context, &key);
        // Возобновление перенимает каталог дерева у исходного прогона: в нём и установленные зависимости, и сборка.
        if let Some((run_id, (dir, parts))) = restore.as_ref().and_then(|restore| Some((&restore.run_id, restore.adopt.as_ref().filter(|(dir, parts)| adoptable(context, &job.workspace.mode, dir, parts))?))) {
            self.slots.insert(key.clone(), Slot { mode: job.workspace.mode.clone(), dir: dir.clone(), opener, seed: None, failed: None, parts: parts.clone(), adopted_from: Some(run_id.clone()) });
            if !restore.as_ref().is_some_and(|restore| restore.kept) {
                self.restore(context, &key, restore.as_ref().and_then(|restore| restore.anchor.as_ref()));
            }
            return;
        }
        let dir = tree_dir_path(context.run_dir, job.workspace.path.as_deref(), shared, &job.id);
        // Каталог, который завёл этот же прогон, заводится заново без вопросов: новый проход цикла.
        let ours = self.slots.values().any(|slot| slot.failed.is_none() && slot.dir == dir);
        let free = if ours { Ok(()) } else { check_dir_owner(&dir, context.run_dir) };
        let opened = free.and_then(|()| open_tree_dir(&OpenTree {
            mode: &job.workspace.mode,
            dir: &dir,
            cwd: context.cwd,
            run_dir: context.run_dir,
            seed,
            nested: context.nested,
            source_commits: context.source_commits,
            anchor_kind: context.anchor_kind,
            anchors_dir: &context.run_dir.join("anchors"),
            anchor_scope: &format!("seed:{key}"),
        }));
        match opened {
            Ok(parts) => {
                if let Some(seeded) = record.as_ref().filter(|record| record["from"] != "none") {
                    let mut event = json!({ "kind": "workspace.seeded", "job": job.id, "tree": job.workspace.tree.as_deref().unwrap_or(OWN_TREE), "source": seeded["from"] });
                    for key in ["by", "reason"] {
                        if let Some(value) = seeded.get(key) {
                            event[key] = value.clone();
                        }
                    }
                    self.events.push(event);
                }
                self.slots.insert(key.clone(), Slot { mode: job.workspace.mode.clone(), dir, opener, seed: record, failed: None, parts, adopted_from: None });
                if let Some(anchor) = restore.as_ref().and_then(|restore| restore.anchor.as_ref()) {
                    self.restore(context, &key, Some(anchor));
                }
            }
            Err(error) => {
                self.slots.insert(key, Slot { mode: job.workspace.mode.clone(), dir, opener, seed: None, failed: Some(format!("{error:#}")), parts: Vec::new(), adopted_from: None });
            }
        }
    }

    /// Что возобновление знает о дереве; спрашивается один раз на дерево.
    fn resume_of(&mut self, context: &TreeContext, key: &str) -> Option<Restore> {
        let plan = context.resume?;
        if !self.resumed.insert(key.to_string()) {
            return None;
        }
        let members: Vec<&str> = context.pipeline.jobs.iter().filter(|job| tree_key(job) == key).map(|job| job.id.as_str()).collect();
        let continuing = members.iter().copied().find(|id| plan.continues(id));
        let restores: Vec<&(String, Anchor, Vec<String>)> = plan.restore_workspace.iter().filter(|(job, ..)| continuing.is_none() && members.contains(&job.as_str())).collect();
        let last = restores.last();
        // Каталог берётся из записи работы, чьё состояние возобновление продолжает, а без перенесённых
        // шагов — любой работы дерева: он перенимается тоже, но приводится к исходному состоянию целиком.
        let owner = continuing.or(last.map(|(job, ..)| job.as_str())).or_else(|| members.iter().copied().find(|id| plan.source_workspaces.contains_key(*id)));
        let adopt = owner.and_then(|id| plan.source_workspaces.get(id)).filter(|previous| previous["mode"] == context.pipeline.jobs.iter().find(|job| tree_key(job) == key).map_or("cwd", |job| &job.workspace.mode)).and_then(|previous| {
            let parts = previous["nested"].as_array().into_iter().flatten().filter_map(|part| Some((part["dir"].as_str()?.to_string(), PathBuf::from(part["repo"].as_str()?)))).collect();
            Some((PathBuf::from(previous["path"].as_str()?), parts))
        });
        if last.is_none() && adopt.is_none() {
            return None;
        }
        let anchor = last.map(|(_, anchor, _)| {
            let mut paths: Vec<String> = restores.iter().flat_map(|(_, _, paths)| paths.iter().cloned()).collect();
            paths.sort();
            paths.dedup();
            (anchor.clone(), paths)
        });
        Some(Restore { run_id: plan.source_run_id.clone(), adopt, kept: continuing.is_some(), anchor })
    }

    /// Привести каталог дерева к состоянию перед первым переисполнением: перенятый — сначала к исходному
    /// состоянию нового прогона, затем пути перенесённых шагов — по якорю последнего из них.
    /// Отказ — отказ дерева: перенесённые шаги не переисполняются, и работа пошла бы без их результатов.
    fn restore(&mut self, context: &TreeContext, key: &str, anchor: Option<&(Anchor, Vec<String>)>) {
        let Some(slot) = self.slots.get_mut(key).filter(|slot| slot.failed.is_none()) else { return };
        let nested = if slot.mode == "worktree" { context.nested } else { &[] };
        let restored = (|| -> Result<Option<Value>> {
            let anchorer = Anchorer::of(&slot.dir, &context.run_dir.join("anchors"), context.anchor_kind, &format!("resume:{key}"), context.cwd, nested)?;
            if slot.adopted_from.is_some() {
                // Состояние, снятое отпечатками, вернуть нечем: файлы перенесённых шагов остаются как есть.
                let kept = anchor.filter(|(anchor, _)| !anchor.restorable()).map_or(&[][..], |(_, paths)| paths);
                reset_to_initial(&slot.mode, &slot.dir, &slot.parts, context.cwd, context.source_commits, kept)?;
                if !kept.is_empty() {
                    return Ok(None);
                }
            }
            let Some((anchor, paths)) = anchor else { return Ok(None) };
            anchorer.restore_paths(anchor, paths)?;
            Ok(Some(json!({ "kind": "tree.restored", "anchor": anchor.id, "path": slot.dir.to_string_lossy() })))
        })();
        match restored {
            Ok(event) => self.events.extend(event),
            Err(error) => {
                // От отказа git человеку нужна причина, а не команда.
                let text = format!("{error:#}");
                let detail = text.find("fatal:").map_or(text.as_str(), |at| &text[at..]).trim();
                slot.failed = Some(format!("дерево исходного прогона не привести к состоянию перенесённых шагов: {detail}"));
            }
        }
    }
}
