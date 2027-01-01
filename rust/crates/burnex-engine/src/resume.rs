//! Возобновление прогона: какие шаги прошлого прогона переносятся в новый,
//! какие исполняются заново и к какому состоянию возвращается дерево.
//!
//! Шаг агента, оборванный отменой, продолжает свой диалог, если дерево его работы с тех пор не тронуто.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

use indexmap::IndexMap;

use anyhow::{Context, Result};
use burnex_document::config::typed::Config;
use burnex_document::graph::{execution_order, loop_entry_points};
use burnex_document::lock::{job_lock_hash, parse_lock, same_job, serialize_lock};
use burnex_document::model::{ExpandedPipeline, Job, Step, StepBody};
use burnex_journal::short_run_id;
use serde_json::{Value, json};

use crate::anchor::{Anchor, Anchorer, Kind};
use crate::graph_of;

/// Прогон, который возобновляют.
pub struct Source {
    pub run_id: String,
    pub dir: PathBuf,
    pub manifest: Value,
    pub status: Value,
}

impl Source {
    pub fn read(dir: &Path) -> Result<Self> {
        let read = |name: &str| -> Result<Value> {
            let file = dir.join(name);
            serde_json::from_str(&fs::read_to_string(&file).with_context(|| format!("не прочитан {}", file.display()))?).with_context(|| format!("не разобран {}", file.display()))
        };
        let manifest = read("run.json")?;
        Ok(Self { run_id: manifest["run_id"].as_str().unwrap_or_default().to_string(), dir: dir.to_path_buf(), status: read("status.json")?, manifest })
    }

    /// Вёл ли прогон исполнитель на Rust: чужой прогон он не возобновляет.
    pub fn led_by_rust(&self) -> bool {
        self.manifest["executor"].as_str() == Some("rust")
    }
}

/// Отказ возобновления, который читает человек: сообщение и подсказка.
#[derive(Debug)]
pub struct Refusal {
    pub message: String,
    pub hint: Option<String>,
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Refusal {}

fn refuse<T>(message: String, hint: String) -> Result<T> {
    Err(Refusal { message, hint: Some(hint) }.into())
}

pub(crate) enum Decision {
    /// Шаг переносится: его запись из прошлого прогона.
    Reuse(Value),
    /// Шаг агента, оборванный отменой, продолжает свою сессию: его запись из прошлого прогона.
    Continue(Value),
    Rerun(String),
    Skip(String),
}

pub(crate) struct StepPlan {
    pub job: String,
    pub step: String,
    pub decision: Decision,
}

/// План возобновления.
pub struct Plan {
    pub(crate) source_run_id: String,
    /// Каталог исходного прогона: из него переносятся выходы шагов, данные работ и файлы шагов.
    pub(crate) source_dir: PathBuf,
    /// Выходы работ, перенесённых целиком.
    pub(crate) outputs: HashMap<String, Value>,
    pub(crate) steps: Vec<StepPlan>,
    /// К какому состоянию и какие пути дерева вернуть перед прогоном.
    pub(crate) restore: Option<(Anchor, Vec<String>)>,
    /// То же для работ в отдельных деревьях, в порядке исполнения: работа, якорь её последнего перенесённого шага и пути.
    pub(crate) restore_workspace: Vec<(String, Anchor, Vec<String>)>,
    /// Записи рабочих каталогов работ исходного прогона: каталог дерева возобновление перенимает.
    pub(crate) source_workspaces: IndexMap<String, Value>,
    ignored_edits: Vec<String>,
    from_scratch: bool,
    /// Прошлый прогон оборвался на шаге: заметка об этом ждёт шага агента.
    pub(crate) failure_note: Option<String>,
    /// Работа, чей шаг агента получит заметку: первая с переисполняемым шагом агента.
    pub(crate) failure_note_job: Option<String>,
    /// Файлы, прочитанные шагом в прошлом прогоне: по ним, а не по всему дереву, считается отпечаток его входов.
    observed: HashMap<String, Vec<String>>,
    /// Циклы, перенесённые целиком, и число проходов, которым они закончились в прошлом прогоне.
    pub(crate) reused_loops: HashMap<String, u32>,
}

impl Plan {
    pub(crate) fn observed(&self, job: &str, step: &str) -> Option<&[String]> {
        self.observed.get(&format!("{job}/{step}")).map(Vec::as_slice)
    }

    pub(crate) fn decision(&self, job: &str, step: &str) -> Option<&Decision> {
        self.steps.iter().find(|plan| plan.job == job && plan.step == step).map(|plan| &plan.decision)
    }

    /// Продолжает ли работа оборванную сессию: её дерево остаётся таким, каким его оставил диалог.
    pub(crate) fn continues(&self, job: &str) -> bool {
        self.steps.iter().any(|plan| plan.job == job && matches!(plan.decision, Decision::Continue(_)))
    }

    /// План строками, как его печатает команда.
    pub fn describe(&self) -> Vec<String> {
        let short = short_run_id(&self.source_run_id);
        let width = self.steps.iter().map(|plan| plan.job.chars().count() + 1 + plan.step.chars().count()).max().unwrap_or(0);
        let mut jobs: Vec<&String> = Vec::new();
        for plan in &self.steps {
            if !jobs.contains(&&plan.job) {
                jobs.push(&plan.job);
            }
        }
        let mut lines = Vec::new();
        for job in jobs {
            let steps: Vec<&StepPlan> = self.steps.iter().filter(|plan| &plan.job == job).collect();
            let first_rerun = steps.iter().find_map(|plan| match &plan.decision {
                Decision::Rerun(reason) => Some((&plan.step, reason)),
                _ => None,
            });
            lines.push(if steps.iter().all(|plan| matches!(plan.decision, Decision::Reuse(_))) {
                format!("{job}  переиспользуется из {short}")
            } else if steps.iter().all(|plan| matches!(plan.decision, Decision::Skip(_))) {
                format!("{job}  пропускается условием, как в прогоне {short}")
            } else if let Some(plan) = steps.iter().find(|plan| matches!(plan.decision, Decision::Continue(_))) {
                format!("{job}  продолжает сессию с шага {} — прогон {short}", plan.step)
            } else if steps.iter().all(|plan| matches!(plan.decision, Decision::Rerun(_))) {
                format!("{job}  переисполняется — {}", first_rerun.map(|(_, reason)| reason.as_str()).unwrap_or_default())
            } else {
                let (step, reason) = first_rerun.map(|(step, reason)| (step.as_str(), reason.as_str())).unwrap_or_default();
                format!("{job}  переисполняется частично, с шага {step} — {reason}")
            });
            for plan in steps {
                let address = format!("{}/{}", plan.job, plan.step);
                let address = format!("{address}{}", " ".repeat(width.saturating_sub(address.chars().count())));
                lines.push(match &plan.decision {
                    Decision::Reuse(_) => format!("  {address}  переиспользуется из {short}"),
                    Decision::Continue(_) => format!("  {address}  продолжает сессию оборванного прогона {short}"),
                    Decision::Skip(reason) => format!("  {address}  пропускается — {reason}"),
                    Decision::Rerun(reason) => format!("  {address}  переисполняется — {reason}"),
                });
            }
        }
        if !self.ignored_edits.is_empty() {
            lines.push(format!("--from игнорирует чужие правки выше точки: {}", list(&self.ignored_edits)));
        }
        if self.from_scratch {
            lines.push("переиспользовать нечего: пайплайн исполняется с начала".to_string());
        }
        lines
    }
}

/// Чего возобновление на Rust ещё не умеет в этом пайплайне, если такое есть.
pub fn unsupported(expanded: &ExpandedPipeline, _config: &Config) -> Option<String> {
    crate::unsupported(expanded, _config)
}

/// Шаг `review` режима `defend` переисполняется, а его имплементатор перенесён из исходного
/// прогона: защитником движок берёт форк сессии имплементатора; исполнитель форк не ведёт.
/// Бэкенд без форка даёт свежего защитника — такой прогон возобновляется.
fn forked_defender(expanded: &ExpandedPipeline, plan: &Plan) -> Option<String> {
    let decision = |job: &str, step: &str| plan.steps.iter().find(|entry| entry.job == job && entry.step == step).map(|entry| &entry.decision);
    expanded.pipeline.jobs.iter().find_map(|job| {
        job.steps.iter().find_map(|step| {
            let StepBody::Review { mode, implementer: Some(implementer), .. } = &step.body else { return None };
            let author = expanded.pipeline.jobs.iter().find(|other| other.id == implementer.job)?.steps.iter().find(|candidate| candidate.common.id == implementer.step)?;
            let forks = matches!(&author.body, StepBody::Agent { agent, .. } if matches!(agent.as_str(), "claude" | "codex"));
            let reruns = matches!(decision(&job.id, &step.common.id), Some(Decision::Rerun(_)));
            let reused = matches!(decision(&implementer.job, &implementer.step), Some(Decision::Reuse(_)));
            (mode == "defend" && forks && reruns && reused).then(|| format!("защитник режима defend — форк сессии имплементатора {}.{} из исходного прогона (работа {}, шаг {})", implementer.job, implementer.step, job.id, step.common.id))
        })
    })
}

/// Заметка о том, на чём оборвался прошлый прогон: её получит первый переисполняемый шаг агента.
/// Работа, продолжающая оборванную сессию, не упала: ей достаётся запись о прерывании.
fn previous_failure(source: &Source, continuing: &HashSet<String>) -> Option<String> {
    let job = source.status["jobs"].as_array()?.iter().find(|job| matches!(job["status"].as_str(), Some("failed" | "canceled")) && !job["id"].as_str().is_some_and(|id| continuing.contains(id)))?;
    let step = steps_of(job).iter().find(|step| !matches!(step["status"].as_str(), Some("success" | "skipped")))?;
    let (job_id, step_id) = (job["id"].as_str().unwrap_or_default(), step["id"].as_str().unwrap_or_default());
    let cause = step["cause"].as_str().map_or_else(String::new, |cause| format!(" ({cause})"));
    let mut lines = vec!["# Прошлый прогон не дошёл до конца".to_string(), String::new(), format!("Работа `{job_id}`, шаг `{step_id}`: {}{cause}.", step["status"].as_str().unwrap_or_default())];
    if let Some(reason) = step["reason"].as_str() {
        lines.extend([String::new(), format!("Причина: {reason}")]);
    }
    // Проверки последней попытки: отчёт шага — одна запись либо их перечень.
    let report = crate::review::find_step_dir(&source.dir.join("jobs").join(job_id), step_id).and_then(|dir| fs::read(dir.join("expect.json")).ok()).and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok());
    let last = report.as_ref().map(|report| report.as_array().and_then(|reports| reports.last()).unwrap_or(report));
    let failed: Vec<&Value> = last.and_then(|report| report["results"].as_array()).into_iter().flatten().filter(|result| result["passed"] == false && result["hard"] == true).collect();
    if !failed.is_empty() {
        lines.extend([String::new(), "## Непройденные проверки".to_string(), String::new()]);
        for result in failed {
            let detail = result["detail"].as_str().map_or_else(
                || match result.get("expected") {
                    None => "не пройдена".to_string(),
                    Some(expected) => format!("ожидалось {expected}, получено {}", result.get("actual").map_or_else(|| "undefined".to_string(), Value::to_string)),
                },
                str::to_string,
            );
            lines.push(format!("- `{}`: {detail}", result["predicate"].as_str().unwrap_or_default()));
        }
    }
    lines.extend([String::new(), "Почини причину, а не симптом. Протокол попыток прошлого прогона сюда не переносится намеренно.".to_string()]);
    Some(lines.join("\n"))
}

fn list(paths: &[String]) -> String {
    if paths.len() <= 3 { paths.join(", ") } else { format!("{} и ещё {}", paths[..3].join(", "), paths.len() - 3) }
}

/// Покрывает ли вход путь: сам файл либо каталог над ним, у прочитанного вне дерева — тот же файл другой копии.
fn covers(entry: &str, path: &str) -> bool {
    if entry.starts_with('/') {
        return entry.strip_suffix(path).is_some_and(|head| head.ends_with('/'));
    }
    let entry = entry.strip_suffix('/').unwrap_or(entry);
    path == entry || path.strip_prefix(entry).is_some_and(|rest| rest.starts_with('/'))
}

fn anchor_of(step: &Value, key: &str) -> Option<Anchor> {
    Some(Anchor { kind: Kind::parse(step["anchor_kind"].as_str()), id: step[key].as_str()?.to_string() })
}

fn steps_of(record: &Value) -> &[Value] {
    record["steps"].as_array().map_or(&[], Vec::as_slice)
}

/// Состояние, которым закончился прошлый прогон: последний якорь работы, закончившей позже всех.
fn final_anchor(status: &Value) -> Option<Anchor> {
    let mut jobs: Vec<&Value> = status["jobs"].as_array()?.iter().collect();
    jobs.sort_by_key(|job| job["finished_at"].as_str().unwrap_or_default());
    let last = |in_cwd: bool| jobs.iter().rev().filter(|job| !in_cwd || job["workspace"]["mode"].as_str().is_none_or(|mode| mode == "cwd")).find_map(|job| steps_of(job).iter().rev().find_map(|step| anchor_of(step, "tree_id")));
    // С каталогом запуска сравнимо состояние работы, которая в нём и шла; без таких — любой.
    last(true).or_else(|| last(false))
}

/// Точка `--from`: работа целиком либо её шаг.
struct From {
    job: String,
    step: Option<String>,
}

impl From {
    fn parse(text: &str, expanded: &ExpandedPipeline) -> Result<Self> {
        let from = match text.split_once('/') {
            Some((job, step)) => Self { job: job.to_string(), step: Some(step.to_string()) },
            None => Self { job: text.to_string(), step: None },
        };
        let jobs = &expanded.pipeline.jobs;
        let Some(target) = jobs.iter().find(|job| job.id == from.job) else {
            return refuse(format!("Работа {} в пайплайне не объявлена", from.job), format!("Доступны: {}", jobs.iter().map(|job| job.id.as_str()).collect::<Vec<_>>().join(", ")));
        };
        if let Some(step) = from.step.as_ref().filter(|step| !target.steps.iter().any(|item| &item.common.id == *step)) {
            return refuse(format!("Работа {} не объявляет шаг {step}", from.job), format!("Шаги работы: {}", target.steps.iter().map(|item| item.common.id.as_str()).collect::<Vec<_>>().join(", ")));
        }
        // Цикл — единица повтора: точка внутри него описывала бы проход, которого в новом прогоне нет.
        if let Some(def) = expanded.pipeline.loops.iter().find(|def| def.jobs.contains(&from.job))
            && let Some(entry) = loop_entry_points(&graph_of(&expanded.pipeline), &def.jobs).into_iter().next()
            && (entry != from.job || from.step.is_some())
        {
            return refuse(format!("Работа {} состоит в цикле {} — возобновление с участника цикла или его шага невозможно", from.job, def.id), format!("Цикл переисполняется с первого прохода. Укажите --from {entry}"));
        }
        if from.step.is_some() {
            if target.session == "shared" {
                return refuse(
                    format!("Работа {} объявляет session: shared — возобновление с отдельного шага невозможно", target.id),
                    format!("Результат шага зависит от диалога, которого при частичном повторе нет. Укажите --from {}", target.id),
                );
            }
            if target.attempts.max.0 > 1.0 {
                return refuse(
                    format!("Работа {} объявляет attempts.max > 1 — возобновление с отдельного шага невозможно", target.id),
                    format!("Шаги попытки опираются на дерево, собранное предыдущими шагами той же попытки. Укажите --from {}", target.id),
                );
            }
        }
        Ok(from)
    }

    fn describe(&self) -> String {
        match &self.step {
            Some(step) => format!("{}/{step}", self.job),
            None => self.job.clone(),
        }
    }
}

/// Что известно о дереве на момент возобновления.
struct Tree<'a> {
    /// Каталог запуска: относительно него названы изменённые пути.
    cwd: &'a Path,
    anchorer: &'a Anchorer,
    /// Пути, изменённые после прошлого прогона; `None` — установить не удалось, изменённым считается всё.
    changed: Option<Vec<String>>,
    /// Почему состояния прошлого прогона с сегодняшним не сравнить вовсе: состав вложенных репозиториев другой.
    incomparable: Option<String>,
    /// Дерево перед первой итерацией или первым проходом: по адресу шага работы с повторами.
    bases: HashMap<String, String>,
}

/// Дерево, с которого шаг начал свою правку, у работ с `until` и участников циклов. Запись шага в
/// `status.json` — последней итерации последнего прохода, и её `tree_before` уже несёт правки прежних:
/// без этого основания возобновление возвращало бы только последнюю итерацию.
fn loop_bases(expanded: &ExpandedPipeline, source: &Source) -> HashMap<String, String> {
    let pipeline = &expanded.pipeline;
    let paths = burnex_journal::RunPaths { dir: source.dir.clone() };
    let before = |job: &str, step: &str, at: [Option<u32>; 3]| -> Option<String> {
        let record: Value = serde_json::from_slice(&fs::read(burnex_journal::find_step_dir_at(&paths, job, step, at)?.join("step.json")).ok()?).ok()?;
        record["tree_before"].as_str().map(str::to_string)
    };
    let mut bases = HashMap::new();
    let records = source.status["jobs"].as_array().map_or(&[][..], Vec::as_slice);
    let repeated = |record: &Value| record["iterations"].as_u64().unwrap_or(1) > 1;
    for record in records.iter().filter(|record| repeated(record)) {
        let job = record["id"].as_str().unwrap_or_default();
        for id in steps_of(record).iter().filter_map(|step| step["id"].as_str()) {
            if let Some(base) = before(job, id, [None, None, Some(1)]) {
                bases.insert(format!("{job}/{id}"), base);
            }
        }
    }
    // Основание первого прохода цикла раньше первой итерации любого прохода.
    let graph = graph_of(pipeline);
    for def in &pipeline.loops {
        if !source.status["loops"].as_array().into_iter().flatten().any(|record| record["id"].as_str() == Some(&def.id) && repeated(record)) {
            continue;
        }
        let entry = loop_entry_points(&graph, &def.jobs).into_iter().next().and_then(|id| pipeline.jobs.iter().find(|job| job.id == id));
        let Some(base) = entry.and_then(|entry| before(&entry.id, &entry.steps.first()?.common.id, [Some(1), Some(1), Some(1)])) else { continue };
        for record in records.iter().filter(|record| def.jobs.iter().any(|job| record["id"].as_str() == Some(job))) {
            for id in steps_of(record).iter().filter_map(|step| step["id"].as_str()) {
                bases.insert(format!("{}/{id}", record["id"].as_str().unwrap_or_default()), base.clone());
            }
        }
    }
    bases
}

impl Tree<'_> {
    /// Пути, которые произвёл шаг прошлого прогона.
    fn produced(&self, address: &str, step: &Value) -> Option<Vec<String>> {
        if self.incomparable.is_some() {
            return None;
        }
        let (mut before, after) = (anchor_of(step, "tree_before")?, anchor_of(step, "tree_id")?);
        if let Some(base) = self.bases.get(address) {
            before.id.clone_from(base);
        }
        self.anchorer.changed_paths(&before, &after).ok()
    }

    /// Чужие правки, задевшие входы шага: причина пересчёта и сами пути.
    /// Входы — те, что объявила работа, иначе файлы, которые шаг прочёл в прошлый раз, иначе всё дерево.
    fn touched(&self, job: &Job, observed: Option<&Vec<String>>, produced_after: &HashSet<String>) -> Option<(String, Vec<String>)> {
        let Some(changed) = &self.changed else { return Some((self.incomparable.clone().unwrap_or_else(|| "состояние дерева установить не удалось — считаем изменённым".to_string()), Vec::new())) };
        let attributable: Vec<String> = changed.iter().filter(|path| !produced_after.contains(*path)).cloned().collect();
        if attributable.is_empty() {
            return None;
        }
        let Some(scope) = Some(&job.inputs).filter(|inputs| !inputs.is_empty()).or(observed) else {
            return Some((format!("дерево изменилось ({})", list(&attributable)), attributable));
        };
        let hit: Vec<String> = attributable.into_iter().filter(|path| scope.iter().any(|entry| covers(entry, path))).collect();
        (!hit.is_empty()).then(|| (format!("изменились входы шага ({})", list(&hit)), hit))
    }

    /// Файлы, прочитанные шагом в прошлый раз, путями дерева.
    ///
    /// Бэкенды называют файлы абсолютными путями, а сравнение деревьев отдаёт относительные: без приведения
    /// правка прочитанного файла осталась бы незамеченной. Путь вне каталога работы и каталога запуска остаётся
    /// абсолютным. Чтение всего дерева и образец поиска, который путём не является, области не сужают: `None`.
    fn observed_scope(&self, record: Option<&Value>, step: &Value) -> Option<Vec<String>> {
        let own = record.and_then(|record| record["workspace"]["path"].as_str()).map(PathBuf::from);
        let roots: Vec<PathBuf> = own.into_iter().chain([self.cwd.to_path_buf()]).flat_map(|root| [root.canonicalize().ok(), Some(root)]).flatten().collect();
        let changed = self.changed.as_deref().unwrap_or_default();
        let mut scope = Vec::new();
        for entry in step["observed_inputs"].as_array()?.iter().filter_map(Value::as_str) {
            let inside = roots.iter().find_map(|root| Path::new(entry).strip_prefix(root).ok());
            if Path::new(entry).is_absolute() && inside.is_none() {
                scope.push(entry.to_string());
                continue;
            }
            let mut parts: Vec<&str> = Vec::new();
            for part in inside.unwrap_or(Path::new(entry)).components() {
                match part {
                    std::path::Component::Normal(name) => parts.push(name.to_str()?),
                    std::path::Component::ParentDir => drop(parts.pop()?),
                    _ => {}
                }
            }
            let path = parts.join("/");
            let is_path = !path.is_empty() && (inside.is_some() || self.cwd.join(&path).exists() || changed.contains(&path));
            if !is_path {
                return None;
            }
            scope.push(path);
        }
        Some(scope)
    }

    /// Результаты шага, тронутые после прошлого прогона.
    fn clobbered(&self, address: &str, step: &Value) -> Vec<String> {
        let (Some(changed), Some(produced)) = (&self.changed, self.produced(address, step)) else { return Vec::new() };
        changed.iter().filter(|path| produced.contains(path)).cloned().collect()
    }
}

/// Построить план возобновления прогона `source` на раскрытом сегодня пайплайне.
pub fn plan(expanded: &ExpandedPipeline, config: &Config, source: &Source, cwd: &Path, from: Option<&str>, engine_root: &str) -> Result<Plan> {
    let pipeline = &expanded.pipeline;
    let from = from.map(|text| From::parse(text, expanded)).transpose()?;
    let state = std::env::temp_dir().join(format!("burnex-plan-{}", std::process::id()));
    // Вне git состояния прошлого прогона читаются из его хранилища манифестов.
    let nested = config.project.nested_repos.as_deref().unwrap_or(&[]);
    let anchorer = Anchorer::of(cwd, &state, Kind::detect(cwd, nested), "plan", cwd, nested)?.reading(&source.dir.join("anchors"));
    // Состав вложенных репозиториев — форма состояния дерева: якоря другого состава с сегодняшними несравнимы.
    let before: Vec<String> = source.manifest["nested_repos"].as_array().into_iter().flatten().filter_map(|item| item.as_str().map(str::to_string)).collect();
    let composition = |repos: &[String]| if repos.is_empty() { "(без вложенных репозиториев)".to_string() } else { repos.join(", ") };
    let incomparable = (nested != before.as_slice()).then(|| format!("состав вложенных репозиториев не совпадает: сегодня — {}, в прошлом прогоне — {}", composition(nested), composition(&before)));
    // Файлы определения пайплайна правкой дерева не считаются: их изменение ловит ключ шага.
    let definitions: HashSet<String> = std::iter::once(&pipeline.file).chain(pipeline.jobs.iter().map(|job| &job.source)).filter_map(|file| Path::new(file).strip_prefix(cwd).ok().map(|path| path.to_string_lossy().into_owned())).collect();
    let changed = final_anchor(&source.status).filter(|_| incomparable.is_none()).and_then(|before| anchorer.changed_paths(&before, &anchorer.capture().ok()?).ok()).map(|paths| paths.into_iter().filter(|path| !definitions.contains(path)).collect());
    let tree = Tree { cwd, anchorer: &anchorer, changed, incomparable, bases: loop_bases(expanded, source) };
    let built = build(expanded, config, source, &tree, from.as_ref(), engine_root);
    drop(anchorer);
    let _ = fs::remove_dir_all(&state);
    if let Some(what) = forked_defender(expanded, &built) {
        return Err(Refusal { message: format!("Исполнитель на Rust пока не умеет: {what}"), hint: Some("Запустите пайплайн заново командой burnex run".to_string()) }.into());
    }
    Ok(built)
}

fn build(expanded: &ExpandedPipeline, config: &Config, source: &Source, tree: &Tree, from: Option<&From>, engine_root: &str) -> Plan {
    let pipeline = &expanded.pipeline;
    let order: Vec<&Job> = execution_order(&graph_of(pipeline)).iter().filter_map(|id| pipeline.jobs.iter().find(|job| &job.id == id)).collect();
    let records = source.status["jobs"].as_array().map_or(&[][..], Vec::as_slice);
    let record_of = |job: &Job| records.iter().find(|record| record["id"].as_str() == Some(&job.id));

    // Для каждого шага прошлого прогона — пути, произведённые им и шагами после него:
    // такая правка дерева — след самого прогона, а не человека.
    let mut produced_from: HashMap<String, HashSet<String>> = HashMap::new();
    let mut suffix: HashSet<String> = HashSet::new();
    let past: Vec<(String, &Value)> = order.iter().filter_map(|job| record_of(job).map(|record| (job, record))).flat_map(|(job, record)| steps_of(record).iter().map(|step| (format!("{}/{}", job.id, step["id"].as_str().unwrap_or_default()), step))).collect();
    for (address, step) in past.iter().rev() {
        suffix.extend(tree.produced(address, step).unwrap_or_default());
        produced_from.insert(address.clone(), suffix.clone());
    }

    let source_lock = fs::read_to_string(source.dir.join("pipeline.lock.yml")).unwrap_or_default();
    let source_conditions: HashMap<String, Option<String>> = parse_lock(&source_lock).jobs.into_iter().map(|job| (job.id, job.condition)).collect();
    let inputs_before = source.status["inputs"].as_object();
    let same_inputs = pipeline.inputs.keys().chain(inputs_before.into_iter().flat_map(|inputs| inputs.keys())).all(|key| pipeline.inputs.get(key) == inputs_before.and_then(|inputs| inputs.get(key)));

    let graph = graph_of(pipeline);
    let mut steps: Vec<StepPlan> = Vec::new();
    // Выходы работ, перенесённых целиком, в порядке исполнения: они входят в ключ шагов ниже по графу.
    let mut outputs: HashMap<String, Value> = HashMap::new();
    let mut upstream: Vec<(&str, Value)> = Vec::new();
    let mut ignored: HashSet<String> = HashSet::new();
    let mut produced: HashSet<String> = HashSet::new();
    // Пути, произведённые перенесёнными шагами, и последний перенесённый шаг — по работам.
    let mut produced_by_job: IndexMap<&str, HashSet<String>> = IndexMap::new();
    let mut last_reused_by_job: HashMap<&str, &Value> = HashMap::new();
    let mut last_reused: Option<&Value> = None;
    let mut observed: HashMap<String, Vec<String>> = HashMap::new();
    let mut poisoned: Option<String> = None;
    let mut reached_from = false;
    for job in &order {
        let record = record_of(job);
        let skipped_before = record.is_some_and(|record| record["status"].as_str() == Some("skipped") && record["skip"].as_str() == Some("condition") && steps_of(record).is_empty());
        // Участник цикла мог исполняться в ранних проходах, и дерево зависит от всего его определения;
        // работу вне цикла пропустило только её условие.
        let looped = pipeline.loops.iter().any(|def| def.jobs.contains(&job.id));
        let same_skip = || if looped { same_job(&source_lock, &serialize_lock(pipeline), &job.id) } else { job.condition.is_some() && source_conditions.get(&job.id) == Some(&job.condition) };
        if skipped_before && poisoned.is_none() && same_inputs && from.is_none_or(|from| from.job != job.id) && same_skip() {
            let reason = job.condition.as_deref().map_or_else(|| "пропущена в последнем проходе цикла, как в прошлом прогоне".to_string(), |condition| format!("пропущена условием, как в прошлом прогоне ({condition})"));
            steps.extend(job.steps.iter().map(|step| StepPlan { job: job.id.clone(), step: step.common.id.clone(), decision: Decision::Skip(reason.clone()) }));
            continue;
        }
        let output = record.and_then(|record| record["output"].as_str()).and_then(|path| serde_json::from_str::<Value>(&fs::read_to_string(path).ok()?).ok());
        // Работа публиковала выход, а его файла нет: перенесённые шаги выход не восстановят.
        let output_unrecoverable = job.output.is_some() && record.is_some_and(|record| record["output"].is_string()) && output.is_none();
        // Тот же состав, что видит исполнитель: работы выше по графу, по порядку имён.
        let mut above: Vec<Value> = upstream.iter().filter(|(owner, _)| graph.upstream.get(&job.id).is_some_and(|names| names.contains(*owner))).map(|(owner, value)| json!({ "job": owner, "value": value })).collect();
        above.sort_by(|left, right| left["job"].as_str().cmp(&right["job"].as_str()));
        let above = Value::Array(above);
        let first = steps.len();
        for step in &job.steps {
            let previous = record.and_then(|record| steps_of(record).iter().find(|item| item["id"].as_str() == Some(&step.common.id)));
            let address = format!("{}/{}", job.id, step.common.id);
            let read = previous.and_then(|previous| tree.observed_scope(record, previous));
            // Отпечатку нужны пути дерева: файл вне него шаг мог прочесть, но состоянием дерева он не считается.
            let in_tree: Vec<String> = read.iter().flatten().filter(|path| !path.starts_with('/')).cloned().collect();
            if !in_tree.is_empty() {
                observed.insert(address.clone(), in_tree);
            }
            let is_from_point = from.is_some_and(|from| from.job == job.id && from.step.as_ref().is_none_or(|id| id == &step.common.id));
            reached_from |= is_from_point;
            let question = Question { job, step, previous, observed: read.as_ref(), poisoned: poisoned.as_deref(), from, is_above: from.is_some() && !reached_from, is_from_point, produced_after: produced_from.get(&address), engine_root, config, upstream: &above, output_unrecoverable };
            let (reason, edits) = question.invalidation(expanded, tree);
            ignored.extend(edits);
            let decision = match (reason, previous) {
                (None, Some(previous)) if previous["status"].as_str() == Some("success") => {
                    let own = tree.produced(&address, previous).unwrap_or_default();
                    produced_by_job.entry(&job.id).or_default().extend(own.iter().cloned());
                    produced.extend(own);
                    last_reused_by_job.insert(&job.id, previous);
                    // Каталогу запуска годится только якорь работы, которая в нём и шла: якорь отдельного
                    // дерева описывает чужую копию.
                    if job.workspace.mode == "cwd" {
                        last_reused = Some(previous);
                    }
                    Decision::Reuse(previous.clone())
                }
                // Отмена — единственная причина пересчёта: диалог шага ещё можно продолжить.
                (None, Some(previous)) if question.continues(record, tree, source) => Decision::Continue(previous.clone()),
                (None, Some(_)) => Decision::Rerun("в прошлом прогоне шаг завершился: canceled".to_string()),
                (reason, _) => Decision::Rerun(reason.unwrap_or_default()),
            };
            if !matches!(decision, Decision::Reuse(_)) && poisoned.is_none() {
                poisoned = Some(format!("{} {address}", if matches!(decision, Decision::Continue(_)) { "продолжается" } else { "пересчитан" }));
            }
            steps.push(StepPlan { job: job.id.clone(), step: step.common.id.clone(), decision });
        }
        // Выход работы переносится, только если перенесена вся работа.
        if let Some(value) = output.filter(|_| steps[first..].iter().all(|plan| matches!(plan.decision, Decision::Reuse(_)))) {
            outputs.insert(job.id.clone(), value.clone());
            upstream.push((&job.id, value));
        }
    }

    // Работа с общей сессией или с повторами — единица повтора целиком.
    for job in &pipeline.jobs {
        if job.session != "shared" && job.attempts.max.0 <= 1.0 {
            continue;
        }
        let own: Vec<&Decision> = steps.iter().filter(|plan| plan.job == job.id).map(|plan| &plan.decision).collect();
        // Продолженный диалог несёт и перенесённые шаги перед собой: такая работа остаётся как есть.
        let whole = match own.iter().position(|decision| matches!(decision, Decision::Continue(_))) {
            Some(at) => own[..at].iter().all(|decision| matches!(decision, Decision::Reuse(_))),
            None => !own.iter().any(|decision| matches!(decision, Decision::Rerun(_))),
        };
        if whole {
            continue;
        }
        let reason = if job.session == "shared" {
            "работа объявляет session: shared — единицей повтора является работа целиком"
        } else {
            "работа объявляет attempts.max > 1 — шаги попытки опираются на дерево предыдущих шагов этой же попытки, единицей повтора является работа целиком"
        };
        for plan in steps.iter_mut().filter(|plan| plan.job == job.id && !matches!(plan.decision, Decision::Rerun(_))) {
            plan.decision = Decision::Rerun(reason.to_string());
        }
    }

    // Цикл — единица повтора целиком: он переносится, только если сошёлся и все его шаги переносятся.
    let mut reused_loops: HashMap<String, u32> = HashMap::new();
    for def in &pipeline.loops {
        if !steps.iter().any(|plan| def.jobs.contains(&plan.job)) {
            continue;
        }
        let record = source.status["loops"].as_array().and_then(|loops| loops.iter().find(|item| item["id"].as_str() == Some(&def.id)));
        let reusable = steps.iter().filter(|plan| def.jobs.contains(&plan.job)).all(|plan| matches!(plan.decision, Decision::Reuse(_) | Decision::Skip(_)));
        let cause = match record {
            Some(record) if record["verdict"] == "done" && reusable => {
                reused_loops.insert(def.id.clone(), record["iterations"].as_u64().and_then(|count| u32::try_from(count).ok()).unwrap_or(1));
                continue;
            }
            None => format!("в исходном прогоне цикла {} не было", def.id),
            Some(record) if record["verdict"] != "done" => format!("цикл {} в исходном прогоне завершился: {}", def.id, record["verdict"].as_str().or(record["status"].as_str()).unwrap_or_default()),
            Some(_) => format!("в цикле {} есть шаг, который переисполняется", def.id),
        };
        let reason = format!("{cause} — единицей повтора является цикл целиком, он начинается с первого прохода");
        for plan in steps.iter_mut().filter(|plan| def.jobs.contains(&plan.job) && !matches!(plan.decision, Decision::Rerun(_))) {
            plan.decision = Decision::Rerun(reason.clone());
        }
    }

    let any_reuse = steps.iter().any(|plan| matches!(plan.decision, Decision::Reuse(_) | Decision::Continue(_)));
    // Дерево продолжаемой работы не откатывается: оно — то, что оставил диалог, и якорь перенесённого
    // шага стёр бы написанное оборванной попыткой.
    let continuing: HashSet<String> = steps.iter().filter(|plan| matches!(plan.decision, Decision::Continue(_))).map(|plan| plan.job.clone()).collect();
    let kept: HashSet<String> = produced_by_job.iter().filter(|(job, _)| continuing.contains(**job)).flat_map(|(_, paths)| paths.iter().cloned()).collect();
    let restorable_path = |path: &String| !ignored.contains(path) && !kept.contains(path);
    // Каталогу запуска — только произведённое работами, которые в нём и шли: остальное лежит в своих деревьях.
    let in_cwd = |id: &str| pipeline.jobs.iter().find(|job| job.id == id).is_none_or(|job| job.workspace.mode == "cwd");
    let mut restorable: Vec<String> = produced.into_iter().filter(|path| restorable_path(path) && produced_by_job.iter().any(|(job, paths)| paths.contains(path) && in_cwd(job))).collect();
    restorable.sort();
    let mut restore_workspace: Vec<(String, Anchor, Vec<String>)> = Vec::new();
    for job in order.iter().filter(|job| any_reuse && job.workspace.mode != "cwd") {
        if !steps.iter().any(|plan| plan.job == job.id && matches!(plan.decision, Decision::Reuse(_))) {
            continue;
        }
        let Some(anchor) = last_reused_by_job.get(job.id.as_str()).and_then(|step| anchor_of(step, "tree_id")) else { continue };
        let mut paths: Vec<String> = produced_by_job.get(job.id.as_str()).into_iter().flatten().filter(|path| restorable_path(path)).cloned().collect();
        paths.sort();
        if !paths.is_empty() {
            restore_workspace.push((job.id.clone(), anchor, paths));
        }
    }
    let source_workspaces = records.iter().filter_map(|record| Some((record["id"].as_str()?.to_string(), record.get("workspace")?.clone()))).collect();
    let restore = last_reused.and_then(|step| anchor_of(step, "tree_id")).filter(|_| any_reuse && !restorable.is_empty()).map(|anchor| (anchor, restorable));
    let mut ignored_edits: Vec<String> = ignored.into_iter().collect();
    ignored_edits.sort();
    let agentic = |plan: &StepPlan| pipeline.jobs.iter().filter(|job| job.id == plan.job).flat_map(|job| &job.steps).any(|step| step.common.id == plan.step && matches!(step.body, StepBody::Agent { .. }));
    let failure_note_job = steps.iter().find(|plan| matches!(plan.decision, Decision::Rerun(_)) && agentic(plan) && !continuing.contains(&plan.job)).map(|plan| plan.job.clone());
    Plan { source_run_id: source.run_id.clone(), source_dir: source.dir.clone(), outputs, steps, restore, restore_workspace, source_workspaces, ignored_edits, from_scratch: !any_reuse, failure_note: previous_failure(source, &continuing), failure_note_job, observed, reused_loops }
}

/// Вопрос о шаге: переносится ли его прошлый результат.
struct Question<'a> {
    job: &'a Job,
    step: &'a Step,
    previous: Option<&'a Value>,
    /// Что шаг прочёл в прошлый раз.
    observed: Option<&'a Vec<String>>,
    poisoned: Option<&'a str>,
    from: Option<&'a From>,
    /// Шаг выше точки `--from`: чужие правки дерева его не задевают.
    is_above: bool,
    is_from_point: bool,
    produced_after: Option<&'a HashSet<String>>,
    engine_root: &'a str,
    config: &'a Config,
    /// Выходы работ выше по графу, перенесённых целиком: часть ключа шага.
    upstream: &'a Value,
    output_unrecoverable: bool,
}

impl Question<'_> {
    /// Годен ли оборванный шаг к продолжению своей сессии. Работа с общей сессией, без `until`; `--from` на шаг
    /// или выше — просьба о чистом разговоре; последнюю попытку оборвала сама отмена; каталог работы цел
    /// и стоит на том же состоянии, на котором диалог оборвался.
    fn continues(&self, record: Option<&Value>, tree: &Tree, source: &Source) -> bool {
        let (StepBody::Agent { agent, .. }, Some(previous)) = (&self.step.body, self.previous) else { return false };
        let wanted = self.from.is_none() || self.is_above;
        let shared = self.job.session == "shared" && self.job.until.is_none();
        let interrupted = previous["session"].is_string() && previous["attempts"].as_array().and_then(|attempts| attempts.last()).is_some_and(|attempt| attempt["status"] == "canceled");
        if !(wanted && shared && interrupted && self.config.backends.get(agent).is_some_and(|backend| backend.sessions)) {
            return false;
        }
        let Some(dir) = record.and_then(|record| record["workspace"]["path"].as_str()).map(Path::new).filter(|dir| dir.exists()) else { return false };
        let state = std::env::temp_dir().join(format!("burnex-adopt-{}", std::process::id()));
        let nested = self.config.project.nested_repos.as_deref().unwrap_or(&[]);
        let current = Anchorer::of(dir, &state, Kind::parse(previous["anchor_kind"].as_str()), "adopt", tree.cwd, nested).and_then(|anchorer| anchorer.reading(&source.dir.join("anchors")).capture());
        drop(fs::remove_dir_all(&state));
        current.is_ok_and(|anchor| previous["tree_id"].as_str() == Some(&anchor.id))
    }

    /// Причина пересчёта шага, если она есть, и чужие правки, которые `--from` оставляет без внимания.
    fn invalidation(&self, expanded: &ExpandedPipeline, tree: &Tree) -> (Option<String>, Vec<String>) {
        let reason = |text: String| (Some(text), Vec::new());
        let Some(previous) = self.previous else { return reason("в прошлом прогоне шага не было".to_string()) };
        let status = previous["status"].as_str().unwrap_or_default();
        if status != "success" && status != "canceled" {
            return reason(format!("в прошлом прогоне шаг завершился: {status}"));
        }
        if !previous["anchor_missing"].is_null() {
            return reason("нет якоря состояния дерева — переиспользовать нечего".to_string());
        }
        if self.output_unrecoverable {
            return reason("выход работы не восстановить: артефакт исходного прогона недоступен".to_string());
        }
        if let Some(poisoned) = self.poisoned {
            return reason(poisoned.to_string());
        }
        if let (false, true, Some(from)) = (self.is_above, self.is_from_point, self.from) {
            return reason(format!("указано --from {}", from.describe()));
        }
        // Команда бэкенда входит в ключ шага агента: смена программы — другой шаг.
        let key = burnex_document::lock::step_key_with(&job_lock_hash(&expanded.pipeline, self.job, self.engine_root), &self.job.id, self.step, previous["inputs_fingerprint"].as_str(), &|agent| self.config.backends.get(agent).map(|backend| backend.command.clone()), self.upstream, self.engine_root);
        let key_changed = previous["key"].as_str() != Some(&key);
        let nothing = HashSet::new();
        let touched = tree.touched(self.job, self.observed, self.produced_after.unwrap_or(&nothing));
        let clobbered = tree.clobbered(&format!("{}/{}", self.job.id, self.step.common.id), previous);
        if self.is_above {
            if key_changed {
                return reason("изменилось определение шага, промпт или бэкенд".to_string());
            }
            let mut edits: Vec<String> = touched.map(|(_, paths)| paths).unwrap_or_default();
            edits.extend(clobbered);
            return (None, edits);
        }
        if let Some((text, _)) = touched {
            return reason(text);
        }
        if !clobbered.is_empty() {
            return reason(format!("результат шага тронут после завершения прогона ({})", list(&clobbered)));
        }
        (key_changed.then(|| "изменилось определение шага, промпт или бэкенд".to_string()), Vec::new())
    }
}
