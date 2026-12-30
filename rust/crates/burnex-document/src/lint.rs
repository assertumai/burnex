//! Статическая проверка раскрытого пайплайна: всё, что можно сказать о нём до
//! запуска. Проверки и их тексты те же, что в `domain/lint.ts`; порядок
//! диагностик тот же — по нему их читает человек.

use std::collections::HashSet;
use std::path::Path;
use std::process::Command;
use std::sync::{Arc, LazyLock};

use burnex_base::Fault;
use burnex_base::units::{Amount, format_duration, format_money, format_tokens, js_number, js_trim, parse_duration};
use indexmap::{IndexMap, IndexSet};
use serde::Serialize;
use serde_json::{Map, Value};

use crate::ajv;
use crate::config::resolve::cabinet_dir;
use crate::config::typed::{BackendConfig, Config, describe_known_agents};
use crate::cron::{is_satisfiable, parse_cron};
use crate::expr::{parse_expression, references};
use crate::graph::{AllMarker, Graph, JobNode, Needs, ProblemKind, build_graph};
use crate::interpolate::Substitution;
use crate::model::*;
use crate::outputs::{MAX_OUTPUT_KEYS, OutputPolicy, key_rejection, needs_job_segment};
use crate::paths::{dirname, join, resolve};
use crate::schema::pattern_matches;
use crate::strategy::describe_strategy_unresolved;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Error,
    Warning,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Diagnostic {
    pub severity: Severity,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
}

impl Diagnostic {
    fn new(severity: Severity, message: impl Into<String>) -> Self {
        Self { severity, message: message.into(), file: None, at: None, hint: None }
    }

    fn error(message: impl Into<String>) -> Self {
        Self::new(Severity::Error, message)
    }

    fn warning(message: impl Into<String>) -> Self {
        Self::new(Severity::Warning, message)
    }

    fn file(mut self, file: impl Into<String>) -> Self {
        self.file = Some(file.into());
        self
    }

    fn at(mut self, at: impl Into<String>) -> Self {
        self.at = Some(at.into());
        self
    }

    fn hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = Some(hint.into());
        self
    }

    fn place(self, place: (String, String)) -> Self {
        self.file(place.0).at(place.1)
    }
}

pub fn has_errors(diagnostics: &[Diagnostic]) -> bool {
    diagnostics.iter().any(|diagnostic| diagnostic.severity == Severity::Error)
}

/// Что адаптер бэкенда умеет при включённых флагах конфигурации.
#[derive(Debug, Clone, Copy, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct Capabilities {
    structured_output: bool,
    strict_permissions: bool,
    mcp: bool,
    schema_from_text: bool,
}

/// Состав реестра, от которого зависят проверки: адаптеры бэкендов, провайдеры
/// секретов, публикуемые схемы. Выгружен из прежнего движка.
#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct Registry {
    backends: IndexMap<String, Capabilities>,
    builtin_backends: Vec<String>,
    secret_providers: IndexMap<String, Value>,
    published: Map<String, Value>,
}

static REGISTRY: LazyLock<Registry> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../schemas/lint-registry.json")).unwrap_or(Registry { backends: IndexMap::new(), builtin_backends: Vec::new(), secret_providers: IndexMap::new(), published: Map::new() })
});

/// Бэкенды, у которых есть адаптер: встроенные и те, чей поставляемый модуль
/// назван в `plugins`.
pub fn adapters(shipped_plugins: &[String]) -> Vec<String> {
    let mut names = REGISTRY.builtin_backends.clone();
    for shipped in crate::config::typed::SHIPPED.backends.iter().filter(|shipped| shipped_plugins.contains(&shipped.specifier)) {
        names.extend(shipped.backends.as_object().into_iter().flat_map(|backends| backends.keys().cloned()));
    }
    names
}

/// Схемы документа, которые публикует `burnex schema`: `pipeline` и `job`.
pub fn published_schemas() -> &'static Map<String, Value> {
    &REGISTRY.published
}

pub struct LintOptions<'a> {
    pub config: &'a Config,
    /// Каталог, от которого читаются относительные пути; без него — каталог пайплайна.
    pub cwd: Option<&'a str>,
    /// Бэкенды, у которых есть адаптер (`adapters`).
    pub adapters: &'a [String],
}

type Subs = IndexMap<String, Vec<Substitution>>;

struct Lint<'a> {
    options: &'a LintOptions<'a>,
    pipeline: &'a Pipeline,
    substitutions: &'a Subs,
    graph: Graph,
    by_id: IndexMap<&'a str, &'a Job>,
    base: String,
    out: Vec<Diagnostic>,
}

const KEBAB_CASE: &str = "^[a-z0-9]+(-[a-z0-9]+)*$";
const RESERVED_LANE: &str = "all";
const PERMISSIVE_MODES: [&str; 4] = ["auto", "acceptEdits", "dontAsk", "bypassPermissions"];
const EFFECTS: [&str; 3] = ["continue", "reject", "restart"];

fn needs_all(job: &Job) -> bool {
    job.needs.as_str() == Some("all")
}

fn list(value: &Value) -> Vec<&str> {
    value.as_array().into_iter().flatten().filter_map(Value::as_str).collect()
}

fn is_panel(step: &Step) -> bool {
    matches!(step.body, StepBody::Review { .. } | StepBody::Discuss { .. })
}

fn is_agentic(step: &Step) -> bool {
    matches!(step.body, StepBody::Agent { .. }) || is_panel(step)
}

fn sorted<'a>(names: impl IntoIterator<Item = &'a str>) -> Vec<&'a str> {
    let mut names: Vec<&str> = names.into_iter().collect();
    names.sort_unstable();
    names
}

fn or_none(text: String) -> String {
    if text.is_empty() { "нет".to_string() } else { text }
}

fn similar_jobs_hint<'a>(missing: &str, ids: impl IntoIterator<Item = &'a str>) -> String {
    let all: Vec<&str> = ids.into_iter().collect();
    let prefix = missing.split('-').next().unwrap_or_default();
    let similar = sorted(all.iter().copied().filter(|id| *id != missing && id.split('-').next() == Some(prefix)));
    if !similar.is_empty() {
        return format!("Похожие идентификаторы: {}", similar.join(", "));
    }
    format!("Объявлены: {}", or_none(sorted(all).join(", ")))
}

fn substitution_location(item: &Substitution, key: &str, pipeline_file: &str) -> (String, String) {
    match &item.origin {
        None => (item.file.clone().unwrap_or_else(|| pipeline_file.to_string()), key.to_string()),
        Some(origin) => (origin.clone(), format!("{}:{}", item.line, item.column)),
    }
}

fn data_hint(producer: &Job, other: &str) -> String {
    if producer.data.is_empty() { format!("Работа {other} не объявляет ни одного ключа данных") } else { format!("Объявлены: {}", producer.data.join(", ")) }
}

/// Шаблон имени переменной: `*` — любая последовательность, остальное буквально.
pub fn name_glob_matches(pattern: &str, name: &str) -> bool {
    let parts: Vec<&str> = pattern.split('*').collect();
    if parts.len() == 1 {
        return pattern == name;
    }
    let (first, last) = (parts[0], parts[parts.len() - 1]);
    if name.len() < first.len() + last.len() || !name.starts_with(first) || !name.ends_with(last) {
        return false;
    }
    let mut rest = &name[first.len()..name.len() - last.len()];
    for part in &parts[1..parts.len() - 1] {
        match rest.find(part) {
            Some(at) => rest = &rest[at + part.len()..],
            None => return false,
        }
    }
    true
}

fn git(dir: &str, args: &[&str]) -> Option<String> {
    let output = Command::new("git").arg("-C").arg(dir).args(args).output().ok()?;
    output.status.success().then(|| String::from_utf8_lossy(&output.stdout).into_owned())
}

fn is_git_worktree(dir: &str) -> bool {
    git(dir, &["rev-parse", "--is-inside-work-tree"]).is_some_and(|text| text.trim() == "true")
}

/// Известен ли часовой пояс системной базе.
fn is_known_time_zone(name: &str) -> bool {
    if name.eq_ignore_ascii_case("utc") || name.eq_ignore_ascii_case("gmt") {
        return true;
    }
    if name.is_empty() || name.starts_with('/') || name.contains("..") || !name.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'+' | b'-' | b'/')) {
        return false;
    }
    ["/usr/share/zoneinfo", "/var/db/timezone/zoneinfo", "/usr/lib/zoneinfo"].iter().any(|root| {
        let mut dir = Path::new(root).to_path_buf();
        for segment in name.split('/') {
            let exact = dir.join(segment);
            if exact.exists() {
                dir = exact;
                continue;
            }
            // Имена поясов сверяются без учёта регистра.
            let Some(found) = std::fs::read_dir(&dir).ok().and_then(|entries| entries.flatten().find(|entry| entry.file_name().to_string_lossy().eq_ignore_ascii_case(segment))) else { return false };
            dir = found.path();
        }
        dir.is_file()
    })
}

/// Дерево, в котором идёт работа: `cwd`, личное либо общее по имени.
pub fn tree_key(job: &Job) -> String {
    match job.workspace.tree.as_deref().filter(|_| job.workspace.mode != "cwd") {
        None => "cwd".to_string(),
        Some(OWN_TREE) => format!("own:{}", job.id),
        Some(name) => format!("tree:{name}"),
    }
}

fn shared_tree_of(job: &Job) -> Option<&str> {
    job.workspace.tree.as_deref().filter(|tree| job.workspace.mode != "cwd" && *tree != OWN_TREE)
}

fn own_tree(job: &Job) -> bool {
    job.workspace.mode != "cwd" && job.workspace.tree.as_deref() == Some(OWN_TREE)
}

fn tree_label(job: &Job) -> &str {
    job.workspace.tree.as_deref().unwrap_or("cwd")
}

fn describe_broken(broken: &Option<Vec<String>>) -> String {
    match broken.as_ref().filter(|broken| !broken.is_empty()) {
        Some(broken) => format!(". Сломанные пакеты: {}", broken.join("; ")),
        None => String::new(),
    }
}

fn describe_resource_conflict(resource: &str, name: &str, packages: &[String; 2]) -> String {
    let what = if resource == "step" { "Переиспользуемый шаг" } else { "Скрипт" };
    format!("{what} {name} приносят два пакета одного слоя — {} и {}; ни один не выбран, нижние слои не просматривались", packages[0], packages[1])
}

/// Почему скрипт не разрешился — словами для сообщения прогона и диагностики.
pub fn describe_script_unresolved(unresolved: &ScriptUnresolved, uses: Option<&UsesOrigin>) -> String {
    let manifest = |uses: &UsesOrigin| uses.manifest_path.clone().unwrap_or_else(|| "undefined".to_string());
    match unresolved {
        ScriptUnresolved::FileNotFound { searched, broken } => format!("Файл скрипта не найден ни в одном слое. Искали: {}{}", searched.join(", "), describe_broken(broken)),
        ScriptUnresolved::ResourceConflict { resource, name, packages } => describe_resource_conflict(resource, name, packages),
        ScriptUnresolved::UnknownRunner { runner, known } => match uses {
            None => format!("Неизвестный раннер {runner}. Известны: {}", known.join(", ")),
            Some(uses) => format!("Манифест шага {} ({}) называет неизвестный раннер {runner}. Известны: {}", uses.name, manifest(uses), known.join(", ")),
        },
        ScriptUnresolved::RunnerUndetermined { extensions } => match uses {
            None => format!("Раннер не определяется ни расширением, ни shebang. Известные расширения: {}", extensions.join(", ")),
            Some(uses) => format!("Шаг {}: раннер файла, объявленного манифестом {}, не определяется ни расширением, ни shebang. Известные расширения: {}", uses.name, manifest(uses), extensions.join(", ")),
        },
        ScriptUnresolved::StepNotFound { name, searched, broken } => format!("Переиспользуемый шаг {name} не найден ни в одном слое. Искали: {}{}", searched.join(", "), describe_broken(broken)),
        ScriptUnresolved::ManifestInvalid { name, manifest_path, detail } => format!("Манифест шага {name} ({manifest_path}) некорректен: {detail}"),
        ScriptUnresolved::NameMismatch { name, manifest_name, manifest_path } => format!("Манифест {manifest_path} объявляет name: {manifest_name}, а каталог шага называется {name}"),
        ScriptUnresolved::StepFileMissing { name, manifest_path, expected_path } => format!("Шаг {name}: файл {expected_path} не найден (манифест {manifest_path})"),
        ScriptUnresolved::ParamsInvalid { name, manifest_path, detail } => format!("Шаг {name}: параметры не проходят манифест {manifest_path} — {detail}"),
    }
}

/// Права, действующие на шаге: объявленные либо умолчание бэкенда; `enforce`
/// наследуется от бэкенда, когда шаг его не называет.
struct Effective {
    mode: Option<String>,
    allow: Vec<String>,
    enforce: Option<String>,
}

fn effective_permissions(declared: Option<&Permissions>, base: Option<&Value>) -> Option<Effective> {
    let word = |key: &str| base.and_then(|base| base.get(key)).and_then(Value::as_str).map(str::to_string);
    let base_enforce = word("enforce");
    match declared {
        Some(declared) => Some(Effective { mode: declared.mode.clone(), allow: declared.allow.clone().unwrap_or_default(), enforce: declared.enforce.clone().or(base_enforce) }),
        None => base.map(|base| Effective { mode: word("mode"), allow: list(base.get("allow").unwrap_or(&Value::Null)).into_iter().map(str::to_string).collect(), enforce: base_enforce }),
    }
}

/// Вызов агента внутри шага: сам агентский шаг либо участник ревью и обсуждения.
struct AgentCall<'a> {
    id: String,
    agent: &'a str,
    output_schema: bool,
    permissions: Option<&'a Arc<Permissions>>,
    mcp: Option<&'a Arc<McpServers>>,
}

fn panel_call<'a>(participant: &'a Participant, id: &str, permissions: Option<&'a Arc<Permissions>>) -> AgentCall<'a> {
    AgentCall { id: id.to_string(), agent: &participant.agent, output_schema: true, permissions, mcp: None }
}

fn agent_calls(step: &Step) -> Vec<AgentCall<'_>> {
    let call = panel_call;
    match &step.body {
        StepBody::Agent { agent, output_schema_path, permissions, mcp, .. } => vec![AgentCall { id: step.common.id.clone(), agent, output_schema: output_schema_path.is_some(), permissions: permissions.as_ref(), mcp: mcp.as_ref() }],
        StepBody::Review { reviewers, aggregator: Some(aggregator), defender, mode, permissions, .. } => {
            let mut calls: Vec<AgentCall> = reviewers.iter().map(|reviewer| call(reviewer, &reviewer.id, permissions.as_ref())).collect();
            calls.push(call(aggregator, AGGREGATOR_ID, permissions.as_ref()));
            if let Some(defender) = defender.as_ref().filter(|_| mode == "defend") {
                calls.push(call(defender, DEFENDER_ID, permissions.as_ref()));
            }
            calls
        }
        StepBody::Discuss { participants, author: Some(author), aggregator: Some(aggregator), permissions, .. } => {
            let mut calls: Vec<AgentCall> = participants.iter().map(|participant| call(participant, &participant.id, permissions.as_ref())).collect();
            calls.push(call(author, AUTHOR_ID, permissions.as_ref()));
            calls.push(call(aggregator, AGGREGATOR_ID, permissions.as_ref()));
            calls
        }
        _ => Vec::new(),
    }
}

fn judges<'a>(predicates: &'a [Predicate], default_agent: &'a str) -> impl Iterator<Item = &'a str> {
    predicates.iter().filter_map(move |predicate| match predicate {
        Predicate::Judge { agent, .. } => Some(agent.as_deref().unwrap_or(default_agent)),
        _ => None,
    })
}

/// Возможности бэкенда: флаги конфигурации, сведённые с тем, что объявляет адаптер.
struct Capable<'a> {
    backend: &'a BackendConfig,
    structured_output: bool,
    strict_permissions: bool,
    mcp: bool,
    schema_from_text: bool,
}

fn capability_hint(name: &str, configured: bool, key: &str, remove: &str) -> String {
    if !configured {
        return format!("Включите backends.{name}.{key} в конфигурации либо снимите {remove}");
    }
    format!("Адаптер бэкенда {name} этой возможности не объявляет, и флаг backends.{name}.{key} её не включает — переведите шаг на другой бэкенд либо снимите {remove}")
}

fn params_issue(schema: &Value, params: &Map<String, Value>) -> Option<String> {
    let remarks = ajv::validate(schema, &Value::Object(params.clone()));
    if remarks.is_empty() {
        return None;
    }
    Some(remarks.iter().map(|remark| format!("{} {}", if remark.path.is_empty() { "параметры" } else { &remark.path }, remark.message).trim().to_string()).collect::<Vec<_>>().join("; "))
}

impl<'a> Lint<'a> {
    fn push(&mut self, diagnostic: Diagnostic) {
        self.out.push(diagnostic);
    }

    fn upstream(&self, job: &str) -> IndexSet<String> {
        self.graph.upstream.get(job).cloned().unwrap_or_default()
    }

    fn ordered(&self, a: &str, b: &str) -> bool {
        self.graph.upstream.get(a).is_some_and(|above| above.contains(b)) || self.graph.upstream.get(b).is_some_and(|above| above.contains(a))
    }

    fn job_ids(&self) -> impl Iterator<Item = &'a str> + '_ {
        self.by_id.keys().copied()
    }

    /// Путь не проверяется: в нём отложенная подстановка, шаблон либо значение не из `project`.
    fn path_check_skipped(&self, path: &str, keys: &[String]) -> bool {
        let applied = keys.iter().filter_map(|key| self.substitutions.get(key)).flatten();
        if applied.into_iter().any(|item| item.deferred || item.namespace != "project") {
            return true;
        }
        path.contains("${") || path.contains(['*', '?', '['])
    }

    fn check_declared_path(&mut self, path: &str, base: Option<&str>, declared_at: &str, keys: Option<Vec<String>>, file: &str, kind: &str) {
        if self.path_check_skipped(path, &keys.unwrap_or_else(|| vec![declared_at.to_string()])) {
            return;
        }
        let full = base.map_or_else(|| path.to_string(), |base| resolve(base, path));
        if !Path::new(&full).exists() {
            self.push(Diagnostic::error(format!("{kind} не найден: {full}")).file(file).at(declared_at));
        }
    }

    fn check_context(&mut self, entries: &[ContextEntry], file: &str, prefix: &str, knowledge_declared: bool) {
        let base = self.base.clone();
        for (index, entry) in entries.iter().enumerate() {
            let at = format!("{prefix}.{index}");
            match entry {
                ContextEntry::Knowledge { .. } if !knowledge_declared => self.push(
                    Diagnostic::error("Запись контекста knowledge объявлена, но практика памяти не объявлена").file(file).at(at).hint("Объявите project.knowledge в .burnex/config.yml или уберите запись"),
                ),
                ContextEntry::Path { path, .. } => self.check_declared_path(path, Some(&base), &at, Some(vec![at.clone(), format!("{at}.path")]), file, "Файл контекста"),
                _ => {}
            }
        }
    }

    fn graph_problems(&mut self, problems: Vec<crate::graph::GraphProblem>) {
        let file = self.pipeline.file.clone();
        for problem in problems {
            let at = format!("jobs.{}.needs", problem.job);
            let detail = &problem.detail;
            let diagnostic = match problem.kind {
                ProblemKind::UnknownDependency => Diagnostic::error(format!("Работа {} зависит от несуществующих работ: {}", problem.job, detail.join(", "))),
                ProblemKind::Cycle => Diagnostic::error(format!("Цикл в зависимостях: {} → {}", detail.join(" → "), detail.first().cloned().unwrap_or_default())),
                ProblemKind::Unreachable => Diagnostic::error(format!("Работа {} недостижима: зависит от участника цикла ({})", problem.job, detail.join(", "))),
                ProblemKind::RedundantDependency => {
                    Diagnostic::warning(format!("Работа {} перечисляет транзитивные зависимости: {}", problem.job, detail.join(", "))).hint("Достаточно прямых зависимостей — транзитивные подразумеваются")
                }
            };
            let hint = diagnostic.hint.clone();
            let mut diagnostic = Diagnostic { hint: None, ..diagnostic }.file(file.clone()).at(at);
            diagnostic.hint = hint;
            self.push(diagnostic);
        }
    }

    fn check_published_schema(&mut self) {
        let dir = cabinet_dir(Path::new(&self.base)).join("schema");
        let targets = [("pipeline.schema.json", "pipeline"), ("job.schema.json", "job")].map(|(file, key)| (dir.join(file), key));
        for (path, key) in targets {
            if !path.exists() {
                continue;
            }
            let shown = path.to_string_lossy().into_owned();
            let read = std::fs::read_to_string(&path).map_err(|error| error.to_string()).and_then(|text| serde_json::from_str::<Value>(&text).map_err(|error| error.to_string()));
            let message = match read {
                Ok(current) if REGISTRY.published.get(key) == Some(&current) => continue,
                Ok(_) => format!("Схема проекта устарела: {shown} расходится с действующим составом плагинов"),
                Err(reason) => format!("Схема проекта нечитаема: {shown} — {reason}"),
            };
            self.push(Diagnostic::warning(message).file(shown).hint("Перегенерируйте: burnex schema"));
        }
    }

    fn provider_issue(&self, provider: &str, params: &Map<String, Value>) -> Result<Option<String>, String> {
        match REGISTRY.secret_providers.get(provider) {
            Some(schema) => Ok(params_issue(schema, params)),
            None => {
                let known = sorted(REGISTRY.secret_providers.keys().map(String::as_str));
                Err(if known.is_empty() { "Провайдеров не заведено вовсе".to_string() } else { format!("Доступны: {}", known.join(", ")) })
            }
        }
    }

    fn check_secrets(&mut self) {
        let pipeline = self.pipeline;
        if pipeline.secrets.is_empty() {
            return;
        }
        let file = pipeline.file.clone();
        let named: HashSet<&str> = pipeline.jobs.iter().flat_map(|job| &job.steps).flat_map(|step| step.common.secrets.iter().flatten()).map(String::as_str).collect();
        let mut by_env: IndexMap<&str, Vec<&str>> = IndexMap::new();
        for secret in &pipeline.secrets {
            let at = format!("secrets.{}", secret.name);
            by_env.entry(&secret.env).or_default().push(&secret.name);
            match self.provider_issue(&secret.provider, &secret.params) {
                Err(hint) => self.push(Diagnostic::error(format!("Секрет {} объявляет провайдера {}, которого нет в реестре", secret.name, secret.provider)).file(file.clone()).at(format!("{at}.provider")).hint(hint)),
                Ok(Some(issue)) => self.push(Diagnostic::error(format!("Параметры секрета {} не соответствуют схеме провайдера {}: {issue}", secret.name, secret.provider)).file(file.clone()).at(at.clone())),
                Ok(None) => {}
            }
            if !named.contains(secret.name.as_str()) {
                self.push(
                    Diagnostic::warning(format!("Секрет {} объявлен, но ни один шаг его не называет", secret.name))
                        .file(file.clone())
                        .at(at)
                        .hint("Неиспользуемый секрет не разрешается при запуске; назовите его в secrets: шага или удалите объявление"),
                );
            }
        }
        for (env, names) in &by_env {
            if names.len() > 1 {
                self.push(
                    Diagnostic::error(format!("Секреты {} объявляют одну переменную окружения {env}", names.join(" и ")))
                        .file(file.clone())
                        .at(format!("secrets.{}.env", names[1]))
                        .hint("Шагу достаётся одно значение на имя переменной — разведите env"),
                );
            }
        }
        // Последнее объявление переменной побеждает, как в Map прежнего движка.
        let owner: IndexMap<&str, &str> = pipeline.secrets.iter().map(|secret| (secret.env.as_str(), secret.name.as_str())).collect();
        let clash = |this: &mut Self, names: &IndexMap<String, String>, place: String, declared_in: &str, at: String| {
            for name in names.keys() {
                if let Some(secret) = owner.get(name.as_str()) {
                    this.push(
                        Diagnostic::error(format!("Переменная {name} в {place} совпадает с env секрета {secret}"))
                            .file(declared_in)
                            .at(format!("{at}.{name}"))
                            .hint("Две разные величины под одним именем: значение секрета накладывается последним и затёрло бы явное — переименуйте одну из них"),
                    );
                }
            }
        };
        clash(self, &pipeline.env, "env пайплайна".to_string(), &file, "env".to_string());
        for job in &pipeline.jobs {
            clash(self, &job.env, format!("env работы {}", job.id), &job.source, format!("jobs.{}.env", job.id));
            for step in &job.steps {
                clash(self, &step.common.env, format!("env шага {}/{}", job.id, step.common.id), &job.source, format!("jobs.{}.steps.{}.env", job.id, step.common.index - 1));
            }
        }
        for (at, items) in self.substitutions {
            for item in items.iter().filter(|item| item.namespace == "env") {
                if let Some(secret) = owner.get(item.path.as_str()) {
                    self.out.push(
                        Diagnostic::error(format!("Подстановка ${{{}}} раскрыла бы значение секрета {secret}", item.expression))
                            .file(item.file.clone().unwrap_or_else(|| file.clone()))
                            .at(at.clone())
                            .hint(format!("Переменная {} — env секрета {secret}: подстановкой он не раскрывается, назовите его в secrets: командного шага", item.path)),
                    );
                }
            }
        }
    }

    fn check_backend_credentials(&mut self) {
        let config = self.options.config;
        let mut used: IndexSet<&str> = IndexSet::new();
        for job in &self.pipeline.jobs {
            for step in &job.steps {
                used.extend(agent_calls(step).iter().map(|call| call.agent));
                used.extend(judges(&step.common.expect, &config.defaults.agent));
            }
            used.extend(judges(job.until.as_ref().map_or(&[][..], |until| &until.check), &config.defaults.agent));
        }
        for backend in used {
            for (variable, credential) in config.backends.get(backend).into_iter().flat_map(|backend| &backend.credentials) {
                let at = format!("backends.{backend}.credentials.{variable}");
                match self.provider_issue(&credential.provider, &credential.params) {
                    Err(hint) => self.push(Diagnostic::error(format!("Учётные данные {at} объявляют провайдера {}, которого нет в реестре", credential.provider)).file(config.global_config_file.clone()).at(format!("{at}.provider")).hint(hint)),
                    Ok(Some(issue)) => self.push(Diagnostic::error(format!("Параметры {at} не соответствуют схеме провайдера {}: {issue}", credential.provider)).file(config.global_config_file.clone()).at(at)),
                    Ok(None) => {}
                }
            }
        }
    }

    fn check_pipeline_substitutions(&mut self) {
        let mut flagged: HashSet<&str> = HashSet::new();
        for (key, items) in self.substitutions.iter().filter(|(key, _)| !key.starts_with("jobs.")) {
            for item in items.iter().filter(|item| item.namespace == "jobs") {
                let other = item.path.split('.').next().unwrap_or_default();
                if self.by_id.contains_key(other) || !flagged.insert(other) {
                    continue;
                }
                let hint = similar_jobs_hint(other, self.job_ids());
                self.out.push(Diagnostic::error(format!("Пайплайн подставляет {} — работы {other} нет в пайплайне", item.expression)).place(substitution_location(item, key, &self.pipeline.file)).hint(hint));
            }
        }
    }

    fn check_session_groups(&mut self) {
        let pipeline = self.pipeline;
        let file = &pipeline.file;
        let mut groups: IndexMap<&str, Vec<&Job>> = IndexMap::new();
        for job in &pipeline.jobs {
            if let Some(group) = &job.session_group {
                groups.entry(group).or_default().push(job);
            }
        }
        for (name, members) in groups {
            for job in members.iter().filter(|job| job.until.is_some()) {
                self.push(
                    Diagnostic::error(format!("Работа {} объявляет цикл until и состоит в группе сессий {name}", job.id))
                        .file(file)
                        .at(format!("jobs.{}.session_group", job.id))
                        .hint("Новая итерация until начинает сессии заново, а сессия группы живёт дольше работы: перенесите условие в предикат cmd шага и повторяйте шаг через attempts"),
                );
            }
            for job in members.iter().filter(|job| job.attempts.max.0 > 1.0) {
                self.push(
                    Diagnostic::error(format!("Работа {} объявляет attempts.max = {} и состоит в группе сессий {name}", job.id, js_number(job.attempts.max.0)))
                        .file(file)
                        .at(format!("jobs.{}.attempts", job.id))
                        .hint("Новая попытка работы начинает сессии заново, а сессия группы живёт дольше работы: повторяйте шаги через attempts шага или выведите работу из группы"),
                );
            }
            for (index, job) in members.iter().enumerate() {
                for other in &members[index + 1..] {
                    if !self.ordered(&job.id, &other.id) {
                        self.push(
                            Diagnostic::error(format!("Работы {} и {} состоят в группе сессий {name}, но не упорядочены зависимостями", job.id, other.id))
                                .file(file)
                                .at(format!("jobs.{}.needs", other.id))
                                .hint("Одну сессию нельзя продолжать двумя работами одновременно — свяжите их needs либо разведите по разным группам"),
                        );
                    }
                }
            }
            if members.len() < 2 {
                continue;
            }
            if pipeline.workspace.scope.as_deref() == Some("job") && pipeline.workspace.mode != "cwd" {
                for job in &members {
                    self.push(
                        Diagnostic::error(format!("Работа {} состоит в группе сессий {name} при scope: job", job.id))
                            .file(file)
                            .at(format!("jobs.{}.session_group", job.id))
                            .hint("При scope: job у каждой работы свой каталог, и диалог группы сменил бы агенту каталог посреди сессии: объявите scope: run или разведите работы по разным группам"),
                    );
                }
                continue;
            }
            let first = members[0];
            for job in &members[1..] {
                if tree_key(job) == tree_key(first) {
                    continue;
                }
                let own = if own_tree(job) { Some(*job) } else if own_tree(first) { Some(first) } else { None };
                let mode_differs = job.workspace.mode != first.workspace.mode;
                let (message, at) = if mode_differs {
                    (
                        format!("Работы группы сессий {name} объявляют разные режимы рабочего дерева: {} — {}, {} — {}", first.id, first.workspace.mode, job.id, job.workspace.mode),
                        format!("jobs.{}.workspace.mode", job.id),
                    )
                } else {
                    (
                        format!("Работы группы сессий {name} исполняются в разных деревьях: {} — {}, {} — {}", first.id, tree_label(first), job.id, tree_label(job)),
                        format!("jobs.{}.workspace.tree", own.unwrap_or(job).id),
                    )
                };
                self.push(Diagnostic::error(message).file(file).at(at).hint("Работы одного диалога обязаны видеть одно дерево: объявите им одно workspace.tree"));
            }
        }
    }

    fn check_loops(&mut self) {
        let pipeline = self.pipeline;
        let file = &pipeline.file;
        let mut loops_of: IndexMap<&str, Vec<&str>> = IndexMap::new();
        for entry in &pipeline.loops {
            let mut seen: HashSet<&str> = HashSet::new();
            for (index, id) in entry.jobs.iter().enumerate() {
                let at = format!("loops.{}.jobs.{index}", entry.id);
                if !self.by_id.contains_key(id.as_str()) {
                    let hint = similar_jobs_hint(id, self.job_ids());
                    self.push(Diagnostic::error(format!("Цикл {} называет участника {id}, которого нет в jobs", entry.id)).file(file).at(at).hint(hint));
                } else if !seen.insert(id) {
                    self.push(Diagnostic::error(format!("Работа {id} повторена в цикле {}", entry.id)).file(file).at(at).hint("Участник входит в цикл один раз"));
                } else {
                    loops_of.entry(id).or_default().push(&entry.id);
                }
            }
        }
        for (id, loops) in &loops_of {
            if loops.len() > 1 {
                self.push(
                    Diagnostic::error(format!("Работа {id} состоит в двух циклах: {}", loops.join(" и ")))
                        .file(file)
                        .at(format!("loops.{}.jobs", loops[1]))
                        .hint("Циклы не пересекаются и не вкладываются: работа состоит не больше чем в одном"),
                );
            }
        }
        for entry in &pipeline.loops {
            let members: IndexSet<&str> = entry.jobs.iter().map(String::as_str).filter(|id| self.by_id.contains_key(id)).collect();
            let mut terminal_member = false;
            for id in &members {
                let job = self.by_id[id];
                if needs_all(job) {
                    terminal_member = true;
                    self.push(
                        Diagnostic::error(format!("Участник {id} цикла {} объявляет needs: all", entry.id))
                            .file(&job.source)
                            .at(format!("jobs.{id}.needs"))
                            .hint("Вторая фаза ждёт весь основной граф, а цикл — часть основного графа"),
                    );
                }
                if let Some(group) = &job.session_group {
                    self.push(
                        Diagnostic::error(format!("Участник {id} цикла {} состоит в session_group {group}", entry.id))
                            .file(&job.source)
                            .at(format!("jobs.{id}.session_group"))
                            .hint("Каждый проход начинает сессии заново, а сессия группы живёт дольше одной работы"),
                    );
                }
            }
            for job in self.graph.main.clone() {
                if members.contains(job.as_str()) {
                    continue;
                }
                let above = self.upstream(&job);
                let Some(from) = members.iter().find(|id| above.contains(**id)) else { continue };
                let Some(to) = members.iter().find(|id| self.graph.upstream.get(**id).is_some_and(|above| above.contains(&job))) else { continue };
                self.push(
                    Diagnostic::error(format!("Работа {job} стоит на пути между участниками {from} и {to} цикла {}", entry.id))
                        .file(file)
                        .at(format!("loops.{}.jobs", entry.id))
                        .hint("Внешняя работа исполнялась бы один раз между проходами: включите её в цикл или перенесите выше или ниже цикла"),
                );
            }
            if !terminal_member {
                let entries: Vec<&str> = members.iter().copied().filter(|id| !self.graph.dependencies.get(*id).into_iter().flatten().any(|dependency| members.contains(dependency.as_str()))).collect();
                if entries.len() > 1 {
                    self.push(
                        Diagnostic::error(format!("У цикла {} больше одной точки входа: {}", entry.id, entries.join(", ")))
                            .file(file)
                            .at(format!("loops.{}.jobs", entry.id))
                            .hint("Точка входа — участник без участников среди needs; цикл с двумя началами выражается работой-развилкой перед циклом или двумя циклами"),
                    );
                }
            }
            if entry.cost_micro_usd.is_none() {
                self.push(
                    Diagnostic::warning(format!("У цикла {} нет cost", entry.id))
                        .file(file)
                        .at(format!("loops.{}", entry.id))
                        .hint(format!("Расход всех участников умножается на max_iterations ({}); потолок ловит это только на уровне прогона", js_number(entry.max_iterations.0))),
                );
            }
            if let Some(condition) = &entry.condition {
                self.check_loop_while(entry, condition, &members);
            }
        }
    }

    fn expression_failure(&mut self, fault: Fault, file: &str, at: &str) {
        let mut diagnostic = Diagnostic::error(fault.message).file(file).at(at);
        diagnostic.hint = fault.hint;
        self.push(diagnostic);
    }

    fn check_loop_while(&mut self, entry: &Loop, condition: &str, members: &IndexSet<&str>) {
        let file = self.pipeline.file.clone();
        let at = format!("loops.{}.while", entry.id);
        let expression = match parse_expression(condition, Some(&at)) {
            Ok(expression) => expression,
            Err(fault) => return self.expression_failure(fault, &file, &at),
        };
        let id = &entry.id;
        for path in references(&expression) {
            let namespace = path.first().map_or("", String::as_str);
            let second = path.get(1).map(String::as_str);
            let diagnostic = match namespace {
                "loop" => match second {
                    Some("id" | "iteration" | "max_iterations") => continue,
                    field => Diagnostic::error(format!("Условие while цикла {id} обращается к неизвестному полю loop.{}", field.unwrap_or_default())).hint("Доступны: loop.id, loop.iteration, loop.max_iterations"),
                },
                "jobs" => match second.filter(|other| members.contains(other)) {
                    None => Diagnostic::error(format!("Условие while цикла {id} обращается к работе {}, не входящей в цикл", second.unwrap_or_default()))
                        .hint(format!("Участники: {}", sorted(members.iter().copied()).join(", "))),
                    Some(other) => {
                        let job = self.by_id[other];
                        let field = path.get(2).map(String::as_str).filter(|field| matches!(*field, "output" | "data"));
                        match field.filter(|_| job.condition.is_some() || job.on != "success") {
                            None => continue,
                            Some(field) => Diagnostic::warning(format!("Условие while цикла {id} читает {field} участника {other}, который может быть пропущен")).hint(format!(
                                "В проходе, где {other} пропущен, значения нет, выражение ложно, и цикл тихо выходит с done: проверяйте jobs.{other}.status или условие, учитывающее пропуск"
                            )),
                        }
                    }
                },
                _ => Diagnostic::error(format!("Условие while цикла {id} обращается к пространству {namespace}")).hint("Доступны jobs (участники цикла) и loop: внешняя величина за проход не меняется"),
            };
            let hint = diagnostic.hint.clone();
            let mut diagnostic = Diagnostic { hint: None, ..diagnostic }.file(file.clone()).at(at.clone());
            diagnostic.hint = hint;
            self.push(diagnostic);
        }
    }

    fn check_condition(&mut self, job: &Job, lane_of: &IndexMap<&str, &str>) {
        let Some(condition) = &job.condition else { return };
        let file = self.pipeline.file.clone();
        let at = format!("jobs.{}.if", job.id);
        let lanes: HashSet<&str> = lane_of.values().copied().collect();
        let expression = match parse_expression(condition, Some(&at)) {
            Ok(expression) => expression,
            Err(fault) => return self.expression_failure(fault, &file, &at),
        };
        let upstream = self.upstream(&job.id);
        let concurrency = self.pipeline.concurrency.0;
        let id = &job.id;
        let mut found: Vec<Diagnostic> = Vec::new();
        for path in references(&expression) {
            let namespace = path.first().map_or("", String::as_str);
            let second = path.get(1).map(String::as_str);
            match namespace {
                "inputs" => {
                    if !second.is_some_and(|name| self.pipeline.inputs.contains_key(name)) {
                        found.push(
                            Diagnostic::error(format!("Условие работы {id} обращается к необъявленному входу {}", second.unwrap_or_default()))
                                .hint(format!("Объявлены: {}", or_none(sorted(self.pipeline.inputs.keys().map(String::as_str)).join(", ")))),
                        );
                    }
                }
                "run" | "env" => {}
                "jobs" => {
                    let rest = path[1..].join(".");
                    if let Some(other) = second.filter(|other| !self.by_id.contains_key(other)) {
                        found.push(Diagnostic::error(format!("Условие работы {id} обращается к несуществующей работе {other}")).hint(similar_jobs_hint(other, self.job_ids())));
                        continue;
                    }
                    if let Some(other) = second.filter(|other| !needs_all(job) && !upstream.contains(*other)) {
                        found.push(if concurrency > 1.0 {
                            Diagnostic::warning(format!("Условие работы {id} ссылается на работу {other}, не входящую в её зависимости")).hint(format!(
                                "При concurrency: {} исход {other} к этому моменту может быть ещё не известен — добавьте её в needs или используйте needs: all",
                                js_number(concurrency)
                            ))
                        } else {
                            Diagnostic::error(format!("Условие работы {id} обращается к работе {other}, которой нет выше по графу")).hint(format!("Добавьте {other} в needs или используйте needs: all"))
                        });
                    }
                    if let Some((other, producer)) = second.and_then(|other| Some((other, *self.by_id.get(other)?))).filter(|_| path.get(2).map(String::as_str) == Some("data")) {
                        let key = path.get(3);
                        if !key.is_some_and(|key| producer.data.contains(key)) {
                            found.push(
                                Diagnostic::error(format!("Условие работы {id} читает jobs.{rest} — работа {other} не объявляет ключ данных «{}»", key.map_or("?", String::as_str))).hint(data_hint(producer, other)),
                            );
                        }
                    }
                    if let Some(lane) = &job.lane {
                        match second.and_then(|other| Some((other, *lane_of.get(other)?))).filter(|(_, other_lane)| other_lane != lane) {
                            Some((other, other_lane)) => found.push(
                                Diagnostic::error(format!("Условие работы {id} (дорожка {lane}) обращается к работе {other} дорожки {other_lane}"))
                                    .hint("Дорожки независимы до сведения — обратитесь к работе своей дорожки либо снимите метку lane"),
                            ),
                            None => {
                                if let Some(foreign) = path[1..].iter().find(|segment| *segment != lane && lanes.contains(segment.as_str())) {
                                    found.push(
                                        Diagnostic::error(format!("Условие работы {id} (дорожка {lane}) обращается к jobs.{rest} — сегмент «{foreign}» совпадает с меткой чужой дорожки"))
                                            .hint("Если это дорожка — обратитесь к своей; если совпадение случайно, переименуйте дорожку"),
                                    );
                                }
                            }
                        }
                    }
                }
                _ => found.push(Diagnostic::error(format!("Неизвестное пространство {namespace} в условии работы {id}")).hint("Доступны: env, inputs, jobs, run")),
            }
        }
        for diagnostic in found {
            let hint = diagnostic.hint.clone();
            let mut diagnostic = Diagnostic { hint: None, ..diagnostic }.file(file.clone()).at(at.clone());
            diagnostic.hint = hint;
            self.push(diagnostic);
        }
    }

    /// Подстановки полей работы, кроме `display`: чужие работы, собственные данные, зависимости.
    fn check_job_substitutions(&mut self, job: &Job) {
        let prefix = format!("jobs.{}.", job.id);
        let display = format!("{prefix}display.");
        let upstream = self.upstream(&job.id);
        let mut flagged: HashSet<String> = HashSet::new();
        let id = &job.id;
        for (key, items) in self.substitutions.iter().filter(|(key, _)| key.starts_with(&prefix) && !key.starts_with(&display)) {
            for item in items.iter().filter(|item| item.namespace == "jobs") {
                let mut segments = item.path.split('.');
                let other = segments.next().unwrap_or_default();
                let place = substitution_location(item, key, &self.pipeline.file);
                if other == id && segments.next() == Some("data") {
                    if flagged.insert(format!("{id}.data")) {
                        self.out.push(
                            Diagnostic::error(format!("Работа {id} подставляет {} — собственные данные вне display", item.expression))
                                .place(place)
                                .hint("Поля, потребляемые шагом, раскрываются до первого шага работы, когда данных ещё нет; собственные данные читает только display"),
                        );
                    }
                    continue;
                }
                if other == id || flagged.contains(other) {
                    continue;
                }
                if !self.by_id.contains_key(other) {
                    flagged.insert(other.to_string());
                    let hint = similar_jobs_hint(other, self.by_id.keys().copied());
                    self.out.push(Diagnostic::error(format!("Работа {id} подставляет {} — работы {other} нет в пайплайне", item.expression)).place(place).hint(hint));
                    continue;
                }
                if needs_all(job) || upstream.contains(other) {
                    continue;
                }
                flagged.insert(other.to_string());
                self.out.push(
                    Diagnostic::error(format!("Работа {id} подставляет {} — выход работы {other}, не входящей в её зависимости", item.expression))
                        .place(place)
                        .hint(format!("Добавьте {other} в needs или используйте needs: all")),
                );
            }
        }
    }

    fn check_job_data_substitutions(&mut self, job: &Job) {
        let prefix = format!("jobs.{}.", job.id);
        let display = format!("{prefix}display.");
        let mut flagged: HashSet<String> = HashSet::new();
        for (key, items) in self.substitutions.iter().filter(|(key, _)| key.starts_with(&prefix) && !key.starts_with(&display)) {
            for item in items.iter().filter(|item| item.namespace == "jobs") {
                let mut segments = item.path.split('.');
                let (Some(other), Some("data"), Some(data_key)) = (segments.next(), segments.next(), segments.next()) else { continue };
                if other == job.id {
                    continue;
                }
                let Some(producer) = self.by_id.get(other).filter(|producer| !producer.data.iter().any(|key| key == data_key)) else { continue };
                if !flagged.insert(format!("{other}.{data_key}")) {
                    continue;
                }
                self.out.push(
                    Diagnostic::error(format!("Работа {} подставляет {} — работа {other} не объявляет ключ данных «{data_key}»", job.id, item.expression))
                        .place(substitution_location(item, key, &self.pipeline.file))
                        .hint(data_hint(producer, other)),
                );
            }
        }
    }

    fn check_display_substitutions(&mut self, job: &Job) {
        let prefix = format!("jobs.{}.display.", job.id);
        let id = &job.id;
        for (key, items) in self.substitutions.iter().filter(|(key, _)| key.starts_with(&prefix)) {
            for item in items.iter().filter(|item| item.deferred) {
                let place = substitution_location(item, key, &self.pipeline.file);
                let expression = &item.expression;
                if item.namespace != "jobs" {
                    self.out.push(
                        Diagnostic::error(format!("display работы {id} подставляет {expression} — в подписи доступно только пространство jobs.<работа>.data.<ключ>"))
                            .place(place)
                            .hint("Подпись раскрывается витриной, а не движком: пространства run и env к этому моменту принадлежат уже завершённому прогону"),
                    );
                    continue;
                }
                let mut segments = item.path.split('.');
                let (other, namespace, data_key) = (segments.next().unwrap_or_default(), segments.next(), segments.next());
                let Some(producer) = self.by_id.get(other) else {
                    let hint = similar_jobs_hint(other, self.by_id.keys().copied());
                    self.out.push(Diagnostic::error(format!("display работы {id} подставляет {expression} — работы {other} нет в пайплайне")).place(place).hint(hint));
                    continue;
                };
                if namespace != Some("data") {
                    self.out.push(
                        Diagnostic::error(format!("display работы {id} подставляет {expression} — в подписи доступны только данные работы"))
                            .place(place)
                            .hint(format!("Допустимо ${{jobs.{other}.data.<ключ>}}: их публикует сама работа командой burnex data")),
                    );
                    continue;
                }
                if !data_key.is_some_and(|data_key| producer.data.iter().any(|key| key == data_key)) {
                    self.out.push(
                        Diagnostic::error(format!("display работы {id} подставляет {expression} — работа {other} не объявляет ключ данных «{}»", data_key.unwrap_or("?")))
                            .place(place)
                            .hint(data_hint(producer, other)),
                    );
                }
            }
        }
    }

    fn check_job_outputs(&mut self, job: &Job) {
        let pipeline = self.pipeline;
        let at = format!("jobs.{}", job.id);
        let id = &job.id;
        let policy = OutputPolicy { env_deny: pipeline.env_deny.clone(), secret_envs: pipeline.secrets.iter().map(|secret| secret.env.clone()).collect() };
        let mut seen: HashSet<&str> = HashSet::new();
        for key in &job.outputs {
            if !seen.insert(key) {
                self.push(Diagnostic::error(format!("Работа {id} объявляет выход «{key}» повторно")).file(&job.source).at(format!("{at}.outputs")));
            } else if let Some(rejection) = key_rejection(id, key, &policy) {
                self.push(Diagnostic::error(format!("Работа {id} не может объявить выход «{key}»: {rejection}")).file(&job.source).at(format!("{at}.outputs")).hint("Секреты выходами не передают — для них есть secrets:"));
            }
        }
        if seen.len() > MAX_OUTPUT_KEYS {
            self.push(Diagnostic::error(format!("Работа {id} объявляет {} выходов — предел {MAX_OUTPUT_KEYS}", seen.len())).file(&job.source).at(format!("{at}.outputs")));
        }
        let direct: Vec<String> = self.graph.dependencies.get(id).cloned().unwrap_or_default();
        let mut by_segment: IndexMap<String, Vec<&str>> = IndexMap::new();
        for dependency in &direct {
            by_segment.entry(needs_job_segment(dependency)).or_default().push(dependency);
        }
        for (segment, ids) in &by_segment {
            if ids.len() > 1 {
                self.push(
                    Diagnostic::error(format!("Прямые зависимости {} работы {id} дают один сегмент NEEDS_{segment}_ — их выходы не различить", ids.join(" и ")))
                        .file(&job.source)
                        .at(format!("{at}.needs"))
                        .hint("Переименуйте одну из работ: идентификаторы различаются только дефисом, подчёркиванием или регистром"),
                );
            }
        }
        // Тексты команд, в которых может стоять ссылка на выход зависимости.
        let mut texts: Vec<(String, String)> = Vec::new();
        for step in &job.steps {
            let step_at = format!("{at}.steps.{}", step.common.index - 1);
            match &step.body {
                StepBody::Run { command, .. } => {
                    let parts = command.as_str().map_or_else(|| list(command), |text| vec![text]);
                    texts.extend(parts.into_iter().map(|part| (part.to_string(), format!("{step_at}.run"))));
                }
                StepBody::Plugin { .. } => continue,
                _ => {}
            }
            texts.extend(step.common.expect.iter().filter_map(|predicate| match predicate {
                Predicate::Cmd { command } => Some((command.clone(), format!("{step_at}.expect"))),
                _ => None,
            }));
        }
        texts.extend(job.until.iter().flat_map(|until| &until.check).filter_map(|predicate| match predicate {
            Predicate::Cmd { command } => Some((command.clone(), format!("{at}.until"))),
            _ => None,
        }));
        let prefixed_by = |name: &str, dependency: &str| name.strip_prefix(&needs_job_segment(dependency)).is_some_and(|rest| rest.starts_with('_'));
        let mut reported: HashSet<String> = HashSet::new();
        for (text, place) in texts {
            for name in needs_references(&text) {
                if !reported.insert(name.clone()) {
                    continue;
                }
                let prefixed: Vec<&str> = direct.iter().map(String::as_str).filter(|dependency| prefixed_by(&name, dependency)).collect();
                if prefixed.is_empty() {
                    let hint = match self.by_id.keys().find(|other| prefixed_by(&name, other)) {
                        None => "Выходы получают только прямые зависимости (needs)".to_string(),
                        Some(indirect) => format!("Добавьте {indirect} в needs: выходы получают только прямые зависимости"),
                    };
                    self.push(Diagnostic::error(format!("Работа {id} упоминает NEEDS_{name}, но не зависит напрямую от работы, которая его публикует")).file(&job.source).at(place.clone()).hint(hint));
                    continue;
                }
                let outputs_of = |dependency: &str| self.by_id.get(dependency).map_or(&[][..], |job| &job.outputs[..]);
                let declaring: Vec<&str> = prefixed.iter().copied().filter(|dependency| outputs_of(dependency).iter().any(|key| *key == name[needs_job_segment(dependency).len() + 1..])).collect();
                let diagnostic = match declaring.len() {
                    1 => continue,
                    0 => {
                        let producers: Vec<String> =
                            prefixed.iter().map(|dependency| format!("{dependency}: {}", if outputs_of(dependency).is_empty() { "выходов не объявлено".to_string() } else { outputs_of(dependency).join(", ") })).collect();
                        Diagnostic::error(format!("Работа {id} упоминает NEEDS_{name} — ключ не объявлен в outputs работы {}", prefixed.join(" и "))).hint(format!("Объявлено — {}", producers.join("; ")))
                    }
                    _ => Diagnostic::error(format!("Ссылка NEEDS_{name} в работе {id} неоднозначна: подходят работы {}", declaring.join(" и "))).hint("Переименуйте ключ или работу, чтобы имя читалось одним способом"),
                };
                let hint = diagnostic.hint.clone();
                let mut diagnostic = Diagnostic { hint: None, ..diagnostic }.file(&job.source).at(place.clone());
                diagnostic.hint = hint;
                self.push(diagnostic);
            }
        }
    }

    fn check_env(&mut self, env: &IndexMap<String, String>, file: &str, at: &str) {
        for name in env.keys() {
            if let Some(pattern) = self.pipeline.env_deny.iter().find(|pattern| name_glob_matches(pattern, name)) {
                self.out.push(
                    Diagnostic::error(format!("Переменная {name} объявлена в env, но попадает под запрет {pattern}"))
                        .file(file)
                        .at(format!("{at}.{name}"))
                        .hint("Запреты снизу не отменяются: переименуйте переменную или измените env_deny в конфигурации"),
                );
            }
        }
    }

    fn capable(&self, name: &str, backend: &'a BackendConfig) -> Capable<'a> {
        let adapter = REGISTRY.backends.get(name).filter(|_| self.options.adapters.iter().any(|adapter| adapter == name));
        Capable {
            backend,
            structured_output: backend.structured_output && adapter.is_none_or(|adapter| adapter.structured_output),
            strict_permissions: backend.strict_permissions && adapter.is_none_or(|adapter| adapter.strict_permissions),
            mcp: backend.mcp && adapter.is_none_or(|adapter| adapter.mcp),
            schema_from_text: adapter.is_some_and(|adapter| adapter.schema_from_text),
        }
    }

    fn check_permissions_enforce(&mut self, job: &Job, step: &Step, call: &AgentCall, capable: &Capable, at: &str) {
        if call.agent == "codex" {
            return;
        }
        let Some(effective) = effective_permissions(call.permissions.map(|permissions| &**permissions), capable.backend.permissions.as_ref()).filter(|effective| effective.enforce.as_deref() == Some("strict")) else { return };
        let (enforce_at, file) = match call.permissions.filter(|permissions| permissions.enforce.is_some()) {
            None => (format!("backends.{}.permissions.enforce", call.agent), None),
            Some(own) if job.permissions.as_ref().is_some_and(|shared| Arc::ptr_eq(own, shared)) => (format!("jobs.{}.permissions.enforce", job.id), Some(job.source.clone())),
            Some(_) => (format!("{at}.permissions.enforce"), Some(job.source.clone())),
        };
        let address = format!("{}/{}", job.id, step.common.id);
        let push = |this: &mut Self, message: String, hint: String| {
            let mut diagnostic = Diagnostic::error(message);
            diagnostic.file = file.clone();
            this.push(diagnostic.at(enforce_at.clone()).hint(hint));
        };
        if let Some(mode) = effective.mode.as_deref().filter(|mode| PERMISSIVE_MODES.contains(mode)) {
            push(
                self,
                format!("Шаг {address}: enforce: strict рядом с mode: {mode} — разрешающий режим бэкенда {}", call.agent),
                "enforce: strict требует режима, отклоняющего неназванное — уберите mode либо смените его на запрещающий".to_string(),
            );
        }
        if !capable.strict_permissions {
            push(
                self,
                format!("Шаг {address}: бэкенд {} не объявляет возможность применять enforce: strict", call.agent),
                capability_hint(call.agent, capable.backend.strict_permissions, "strict_permissions", "enforce: strict"),
            );
        }
    }

    fn check_mcp(&mut self, job: &Job, step: &Step, call: &AgentCall, capable: &Capable, at: &str) {
        let Some(mcp) = call.mcp else { return };
        let pipeline = self.pipeline;
        let (mcp_at, file) = if job.mcp.as_ref().is_some_and(|shared| Arc::ptr_eq(mcp, shared)) {
            (format!("jobs.{}.mcp", job.id), job.source.clone())
        } else if pipeline.mcp.as_ref().is_some_and(|shared| Arc::ptr_eq(mcp, shared)) {
            ("mcp".to_string(), pipeline.file.clone())
        } else {
            (format!("{at}.mcp"), job.source.clone())
        };
        let address = format!("{}/{}", job.id, step.common.id);
        if !capable.mcp && !mcp.is_empty() {
            self.push(
                Diagnostic::error(format!("Шаг {address}: бэкенд {} не объявляет возможность работать с MCP-серверами", call.agent))
                    .file(file.clone())
                    .at(mcp_at.clone())
                    .hint(capability_hint(call.agent, capable.backend.mcp, "mcp", "объявление mcp")),
            );
        }
        let Some(effective) = effective_permissions(call.permissions.map(|permissions| &**permissions), capable.backend.permissions.as_ref()).filter(|effective| effective.enforce.as_deref() == Some("strict")) else { return };
        for name in mcp.keys().filter(|name| !effective.allow.iter().any(|entry| entry.contains(name.as_str()))) {
            self.push(
                Diagnostic::warning(format!("Шаг {address}: инструменты сервера {name} будут отклонены под enforce: strict — имя не встречается ни в одной записи allow"))
                    .file(file.clone())
                    .at(mcp_at.clone())
                    .hint(format!("Назовите сервер в allow, например mcp__{name}")),
            );
        }
    }

    fn check_strategy(&mut self, job: &Job, step: &Step, at: &str) {
        let review = matches!(step.body, StepBody::Review { .. });
        let (strategy, unresolved, members, implementer, mode): (&StrategyOrigin, &Option<StrategyUnresolved>, Vec<&Participant>, Option<&ImplementerRef>, &str) = match &step.body {
            StepBody::Review { strategy, unresolved, reviewers, aggregator, defender, implementer, mode, .. } => (strategy, unresolved, reviewers.iter().chain(aggregator).chain(defender).collect(), implementer.as_ref(), mode),
            StepBody::Discuss { strategy, unresolved, participants, author, aggregator, .. } => (strategy, unresolved, participants.iter().chain(author).chain(aggregator).collect(), None, ""),
            _ => return,
        };
        let (key, what, subject, dir) = if review { ("review", "стратегия ревью", "стратегии ревью", "review-strategies") } else { ("discuss", "стратегия обсуждения", "стратегии обсуждения", "discussion-strategies") };
        let address = format!("{}/{}", job.id, step.common.id);
        if let Some(unresolved) = unresolved {
            let (file, place) = match unresolved {
                StrategyUnresolved::Invalid { path, at: inner, .. } => (path.clone(), inner.clone().unwrap_or_else(|| format!("{at}.{key}"))),
                _ => (job.source.clone(), format!("{at}.{key}")),
            };
            return self.push(Diagnostic::error(format!("Шаг {address}: {}", describe_strategy_unresolved(unresolved, what))).file(file).at(place));
        }
        let name = strategy.name.as_ref().unwrap_or(&strategy.reference);
        if strategy.layer.as_deref() == Some("home") {
            self.push(Diagnostic::warning(format!("Шаг {address} зависит от {subject} {name} домашнего слоя")).file(&job.source).at(format!("{at}.{key}")).hint(format!(
                "Стратегия найдена только в {}: на другой машине прогон её не найдёт — положите её в .burnex/{dir}/ проекта",
                strategy.path.clone().unwrap_or_else(|| format!("~/.burnex/{dir}/"))
            )));
        }
        if let Some(implementer) = implementer.filter(|_| mode != "defend") {
            self.push(
                Diagnostic::error(format!("Шаг {address} называет имплементатора {}.{}, а стратегия {name} — в режиме {mode}", implementer.job, implementer.step))
                    .file(&job.source)
                    .at(format!("{at}.implementer"))
                    .hint("implementer действует только при mode: defend стратегии: смените режим стратегии или уберите поле"),
            );
        }
        let mut reported: HashSet<&str> = HashSet::new();
        let title = if review { "Стратегия ревью" } else { "Стратегия обсуждения" };
        for participant in members.into_iter().filter(|participant| participant.local_profile) {
            let Some(profile) = participant.profile.as_deref() else { continue };
            let Some(shadowed) = self.options.config.agents.get(profile).filter(|_| !reported.contains(profile)) else { continue };
            reported.insert(profile);
            self.push(
                Diagnostic::warning(format!("{title} {name} перекрывает профиль {profile} настроек своим"))
                    .file(strategy.path.clone().unwrap_or_else(|| job.source.clone()))
                    .at(format!("profiles.{profile}"))
                    .hint(format!("Участники стратегии исполняются её профилем; профиль настроек объявлен в {}", shadowed.file)),
            );
        }
    }

    fn check_script_step(&mut self, job: &Job, step: &Step, at: &str) {
        let StepBody::Script { path, outcome: ScriptOutcome::Unresolved(unresolved), uses, .. } = &step.body else { return };
        let address = format!("{}/{}", job.id, step.common.id);
        let tables = |items: &[String]| if items.is_empty() { "(таблица раннеров пуста)".to_string() } else { items.join(", ") };
        let manifest = uses.as_ref().and_then(|uses| uses.manifest_path.clone());
        let own = |message: String, place: &str| Diagnostic::error(message).file(&job.source).at(format!("{at}.{place}"));
        // Отказ, причина которого в манифесте шага, показывает на манифест.
        let in_manifest = |message: String, key: &str| Diagnostic::error(message).file(manifest.clone().unwrap_or_else(|| job.source.clone())).at(if manifest.is_some() { key.to_string() } else { format!("{at}.uses") });
        let diagnostic = match unresolved {
            ScriptUnresolved::FileNotFound { searched, broken } => {
                if self.path_check_skipped(path, &[format!("{at}.script")]) {
                    return;
                }
                own(format!("Файл скрипта шага {address} не найден ни в одном слое"), "script").hint(format!("Искали: {}{}", searched.join(", "), describe_broken(broken)))
            }
            ScriptUnresolved::ResourceConflict { resource, name, packages } => own(format!("Шаг {address}: {}", describe_resource_conflict(resource, name, packages)), if resource == "step" { "uses" } else { "script" })
                .hint("Переименуйте ресурс в одном из пакетов, уберите один из пакетов либо положите свою копию в свободный каталог .burnex/"),
            ScriptUnresolved::UnknownRunner { runner, known } => match uses {
                None => own(format!("Шаг {address} называет неизвестный раннер {runner}"), "runner"),
                Some(uses) => in_manifest(format!("Шаг {address}: манифест шага {} называет неизвестный раннер {runner}", uses.name), "runner"),
            }
            .hint(format!("Известны: {}", tables(known))),
            ScriptUnresolved::RunnerUndetermined { extensions } => {
                let extensions = format!("Известные расширения таблицы раннеров: {}", tables(extensions));
                match uses {
                    None => own(format!("Раннер шага {address} не определяется ни расширением, ни shebang"), "script").hint(format!("{extensions}. Назовите runner явно")),
                    Some(uses) => in_manifest(format!("Шаг {address}: раннер шага {} не определяется ни расширением файла, ни shebang", uses.name), "file").hint(format!("{extensions}. Назовите runner в манифесте шага")),
                }
            }
            ScriptUnresolved::StepNotFound { name, searched, broken } => {
                own(format!("Шаг {address}: переиспользуемый шаг {name} не найден ни в одном слое"), "uses").hint(format!("Искали: {}{}", searched.join(", "), describe_broken(broken)))
            }
            ScriptUnresolved::ManifestInvalid { name, manifest_path, detail } => own(format!("Шаг {address}: манифест шага {name} некорректен"), "uses").hint(format!("{manifest_path}: {detail}")),
            ScriptUnresolved::NameMismatch { name, manifest_name, manifest_path } => own(format!("Шаг {address}: манифест объявляет name: {manifest_name}, а каталог называется {name}"), "uses").hint(manifest_path),
            ScriptUnresolved::StepFileMissing { name, manifest_path, expected_path } => own(format!("Шаг {address}: файл шага {name} не найден"), "uses").hint(format!("Ожидался {expected_path} (манифест {manifest_path})")),
            ScriptUnresolved::ParamsInvalid { name, manifest_path, detail } => own(format!("Шаг {address}: параметры не проходят манифест шага {name}"), "with").hint(format!("{manifest_path}: {detail}")),
        };
        self.push(diagnostic);
    }

    fn check_script_predicate(&mut self, path: &str, outcome: &ScriptOutcome, label: &str, file: &str, at: &str) {
        let ScriptOutcome::Unresolved(unresolved) = outcome else { return };
        let script_at = format!("{at}.script");
        let tables = |items: &[String]| if items.is_empty() { "(таблица раннеров пуста)".to_string() } else { items.join(", ") };
        let diagnostic = match unresolved {
            ScriptUnresolved::FileNotFound { searched, broken } => {
                if self.path_check_skipped(path, std::slice::from_ref(&script_at)) {
                    return;
                }
                Diagnostic::error(format!("Файл предиката script у {label} не найден ни в одном слое")).file(file).at(script_at).hint(format!("Искали: {}{}", searched.join(", "), describe_broken(broken)))
            }
            ScriptUnresolved::ResourceConflict { resource, name, packages } => Diagnostic::error(format!("Предикат script у {label}: {}", describe_resource_conflict(resource, name, packages))).file(file).at(script_at),
            ScriptUnresolved::UnknownRunner { runner, known } => Diagnostic::error(format!("Предикат script у {label} называет неизвестный раннер {runner}")).file(file).at(at).hint(format!("Известны: {}", tables(known))),
            ScriptUnresolved::RunnerUndetermined { extensions } => Diagnostic::error(format!("Раннер предиката script у {label} не определяется ни расширением, ни shebang"))
                .file(file)
                .at(script_at)
                .hint(format!("Известные расширения таблицы раннеров: {}", tables(extensions))),
            other => Diagnostic::error(format!("Предикат script у {label} не разрешился")).file(file).at(script_at).hint(describe_script_unresolved(other, None)),
        };
        self.push(diagnostic);
    }

    /// Проверки вида шага `decision`: исходы, срок и исход по его истечении.
    fn check_decision(&mut self, job: &Job, step: &Step, fields: &Value, at: &str) {
        let site = format!("{at}.decision");
        let mut found: Vec<(Severity, String, String)> = Vec::new();
        if fields.is_object() {
            let outcomes = fields.get("outcomes").and_then(Value::as_object);
            let names: Vec<&str> = outcomes.into_iter().flatten().map(|(name, _)| name.as_str()).collect();
            let effect_of = |raw: &Value| raw.as_str().map(str::to_string).or_else(|| raw.get("effect").and_then(Value::as_str).map(str::to_string));
            if names.is_empty() {
                found.push((Severity::Error, format!("Шаг decision ({site}) объявляет пустой перечень outcomes"), "Объявите хотя бы один исход".to_string()));
            }
            for (name, raw) in outcomes.into_iter().flatten() {
                if effect_of(raw).is_some_and(|effect| EFFECTS.contains(&effect.as_str())) {
                    continue;
                }
                let shown = if raw.is_string() { raw.clone() } else { raw.get("effect").cloned().unwrap_or(Value::Null) };
                found.push((Severity::Error, format!("Исход {name} шага decision ({site}) объявляет эффект {shown}, которого нет"), format!("Допустимы: {}", EFFECTS.join(", "))));
            }
            let deadline = fields.get("deadline");
            if let Some(deadline) = deadline
                && let Err(fault) = Amount::of(deadline).ok_or_else(|| Fault::new("Величина — число либо строка")).and_then(|amount| parse_duration(amount, None))
            {
                found.push((Severity::Error, format!("deadline шага decision ({site}): {}", fault.message), "Срок объявляется длительностью — 30m, 4h, 2d".to_string()));
            }
            let on_expire = fields.get("on_expire").and_then(Value::as_str);
            if let Some(on_expire) = on_expire {
                match outcomes.and_then(|outcomes| outcomes.get(on_expire)) {
                    None => found.push((Severity::Error, format!("on_expire шага decision ({site}) называет исход «{on_expire}», которого нет в outcomes"), format!("Объявлены: {}", or_none(names.join(", "))))),
                    Some(raw) if effect_of(raw).as_deref() == Some("restart") => found.push((
                        Severity::Error,
                        format!("on_expire шага decision ({site}) не вправе быть исходом с эффектом restart"),
                        "Прогон, перезапускающий себя по истечении срока, крутился бы без участия человека — выберите continue или reject".to_string(),
                    )),
                    Some(_) => {}
                }
            }
            if deadline.is_some() && fields.get("on_expire").is_none() {
                found.push((Severity::Error, format!("Шаг decision ({site}) объявляет deadline без on_expire"), "Срок без исхода не решает ничего — назовите on_expire".to_string()));
            }
        }
        for (severity, message, hint) in found {
            self.push(Diagnostic::new(severity, message).file(&job.source).at(site.clone()).hint(hint));
        }
        // Вид шага сам ждёт человека: срок и повторы движка к нему не применяются.
        let address = format!("{}/{}", job.id, step.common.id);
        if step.common.timeout_ms != self.options.config.defaults.step_timeout_ms {
            self.push(
                Diagnostic::warning(format!("Шаг {address} вида decision объявляет timeout, но он не применяется"))
                    .file(&job.source)
                    .at(format!("{at}.timeout"))
                    .hint("Вид шага сам распоряжается сроком (waits: true) — движок не гонит его исполнителя против timeout"),
            );
        }
        if step.common.attempts.max.0 > 1.0 {
            self.push(
                Diagnostic::error(format!("Шаг {address} вида decision объявляет attempts.max > 1"))
                    .file(&job.source)
                    .at(format!("{at}.attempts"))
                    .hint("Вторая попытка означала бы повторный вопрос человеку, не сказав ему, почему — уберите attempts"),
            );
        }
    }

    fn check_step(&mut self, job: &Job, step: &Step, knowledge_declared: bool) {
        let config = self.options.config;
        let common = &step.common;
        let at = format!("jobs.{}.steps.{}", job.id, common.index - 1);
        let address = format!("{}/{}", job.id, common.id);
        self.check_env(&common.env, &job.source, &format!("{at}.env"));

        let skip = match &step.body {
            StepBody::Run { skip_exit_code, .. } | StepBody::Script { skip_exit_code, .. } => *skip_exit_code,
            _ => None,
        };
        if let Some(skip) = skip {
            for predicate in &common.expect {
                if matches!(predicate, Predicate::ExitCode { value } if *value == skip) {
                    self.push(
                        Diagnostic::error(format!("Шаг {address}: expect exit_code {0} совпадает с кодом пропуска skip_exit_code {0}", js_number(skip.0)))
                            .file(&job.source)
                            .at(format!("{at}.expect"))
                            .hint("Выход этим кодом объявлен пропуском и до expect не доходит — ожидание недостижимо. Выберите другой код пропуска или уберите ожидание"),
                    );
                }
            }
        }
        if let StepBody::Run { command, shell, .. } = &step.body {
            if shell.as_ref().is_some_and(Vec::is_empty) {
                self.push(
                    Diagnostic::error(format!("Шаг {address}: shell — пустой список"))
                        .file(&job.source)
                        .at(format!("{at}.shell"))
                        .hint("Первым элементом идёт исполняемый файл оболочки, например [bash, -lc]. Уберите ключ, чтобы использовать sh -c"),
                );
            }
            if command.is_string()
                && let Some(from_model) = self.substitutions.get(&format!("{at}.run")).and_then(|items| items.iter().find(|item| item.namespace == "jobs"))
            {
                self.out.push(
                    Diagnostic::error(format!("Шаг {address} подставляет вывод работы в строковую форму run"))
                        .file(&job.source)
                        .at(format!("{at}.run"))
                        .hint(format!("Используйте форму списком argv: подстановка {} в командную строку исполняема", from_model.expression)),
                );
            }
        }
        self.check_strategy(job, step, &at);

        let panel = is_panel(step);
        for call in agent_calls(step) {
            let call_address = if panel { format!("{address}/{}", call.id) } else { address.clone() };
            let agent_at = format!("{at}.{}", if panel { step.body.kind() } else { "agent" });
            match config.backends.get(call.agent) {
                None => self.push(Diagnostic::error(format!("Неизвестный бэкенд {} у шага {call_address}", call.agent)).file(&job.source).at(agent_at).hint(describe_known_agents(&config.agents, config.backends.keys()))),
                Some(backend) if !backend.enabled => self.push(Diagnostic::error(format!("Бэкенд {} выключен в конфигурации", call.agent)).file(&job.source).at(agent_at)),
                Some(backend) => {
                    let capable = self.capable(call.agent, backend);
                    self.check_permissions_enforce(job, step, &call, &capable, &at);
                    self.check_mcp(job, step, &call, &capable, &at);
                    if call.output_schema && !capable.structured_output && !capable.schema_from_text {
                        self.push(
                            Diagnostic::error(format!("Бэкенд {} не поддерживает структурированный вывод, нужный для output_schema шага {call_address}", call.agent))
                                .file(&job.source)
                                .at(format!("{at}.output_schema"))
                                .hint(capability_hint(call.agent, backend.structured_output, "structured_output", "output_schema")),
                        );
                    }
                }
            }
        }

        let (schema, uses) = match &step.body {
            StepBody::Agent { output_schema_path, .. } | StepBody::Run { output_schema_path, .. } => (output_schema_path.as_ref(), None),
            StepBody::Script { output_schema_path, uses, .. } => (output_schema_path.as_ref(), uses.as_ref()),
            StepBody::Review { output_schema_path, .. } | StepBody::Discuss { output_schema_path, .. } => (Some(output_schema_path), None),
            StepBody::Plugin { .. } => (None, None),
        };
        if let Some(schema) = schema {
            match uses.and_then(|uses| Some((uses, uses.manifest_path.as_ref()?))) {
                None => self.check_declared_path(schema, None, &format!("{at}.output_schema"), None, &job.source, "Файл схемы"),
                Some((uses, manifest)) => {
                    if !Path::new(schema).exists() {
                        self.push(Diagnostic::error(format!("Шаг {address}: файл схемы выхода шага {} не найден: {schema}", uses.name)).file(manifest).at("output_schema"));
                    }
                }
            }
        }
        self.check_script_step(job, step, &at);
        if let StepBody::Plugin { name, fields } = &step.body
            && name == "decision"
        {
            self.check_decision(job, step, fields, &at);
        }
        self.check_context(&common.context, &job.source, &format!("{at}.context"), knowledge_declared);

        for (index, predicate) in common.expect.iter().enumerate() {
            let place = format!("{at}.expect.{index}");
            match predicate {
                Predicate::KnowledgeValid if !knowledge_declared => self.push(
                    Diagnostic::error("Предикат knowledge_valid объявлен, но практика памяти не объявлена")
                        .file(&job.source)
                        .at(format!("{place}.knowledge_valid"))
                        .hint("Объявите project.knowledge в .burnex/config.yml или уберите предикат"),
                ),
                Predicate::Schema { path } => self.check_declared_path(path, None, &format!("{place}.schema"), None, &job.source, "Файл схемы"),
                Predicate::Script { path, outcome } => self.check_script_predicate(path, outcome, &format!("шага {address}"), &job.source, &place),
                Predicate::Judge { agent, .. } => {
                    let name = agent.as_deref().unwrap_or(&config.defaults.agent);
                    let Some(backend) = config.backends.get(name) else {
                        self.push(
                            Diagnostic::error(format!("Неизвестный бэкенд судьи {name} у шага {address}"))
                                .file(&job.source)
                                .at(format!("{place}.agent"))
                                .hint(format!("Настроены: {}", sorted(config.backends.keys().map(String::as_str)).join(", "))),
                        );
                        continue;
                    };
                    let capable = self.capable(name, backend);
                    if !capable.structured_output && !capable.schema_from_text {
                        self.push(Diagnostic::error(format!("Бэкенд судьи {name} не поддерживает структурированный вывод")).file(&job.source).at(format!("{place}.agent")).hint(if backend.structured_output {
                            format!("Вердикт судьи принимается только структурой {{ pass, reason }}, а адаптер бэкенда {name} структурированного вывода не объявляет, хотя backends.{name}.structured_output включён — назначьте судье другой бэкенд")
                        } else {
                            "Вердикт судьи принимается только структурой { pass, reason } — бэкенд обязан объявлять structured_output: true".to_string()
                        }));
                    }
                    if !self.options.adapters.iter().any(|adapter| adapter == name) {
                        self.push(
                            Diagnostic::error(format!("Адаптер бэкенда судьи {name} не предоставлен ни встроенно, ни плагином"))
                                .file(&job.source)
                                .at(format!("{place}.agent"))
                                .hint(format!("Доступны: {}. Плагин объявляется ключом plugins (docs/plugins.md)", sorted(self.options.adapters.iter().map(String::as_str)).join(", "))),
                        );
                    }
                }
                _ => {}
            }
        }
        let structural = common.expect.iter().any(|predicate| !matches!(predicate, Predicate::Judge { hard: false, .. }));
        if !common.expect.is_empty() && !structural {
            self.push(Diagnostic::warning(format!("У шага {address} нет структурных предикатов")).file(&job.source).at(format!("{at}.expect")).hint("Гейт держится только на суждении агента"));
        }
        if matches!(&common.expect[..], [Predicate::ChangedOnly { .. }]) {
            self.push(
                Diagnostic::warning(format!("У шага {address} единственный предикат — changed_only"))
                    .file(&job.source)
                    .at(format!("{at}.expect"))
                    .hint("Он проверяет границы изменений, но не факт работы: шаг, не сделавший ничего, его пройдёт"),
            );
        }
    }

    fn check_limits(&mut self) {
        let pipeline = self.pipeline;
        let limits = &self.options.config.limits;
        let file = &pipeline.file;
        const TIGHTEN: &str = "Потолок снизу можно ужесточить, но не поднять";
        if pipeline.concurrency.0 > limits.concurrency.0 {
            self.push(Diagnostic::error(format!("concurrency {} превышает потолок limits.concurrency {}", js_number(pipeline.concurrency.0), js_number(limits.concurrency.0))).file(file).at("concurrency"));
        }
        let budgets = std::iter::once(("budget".to_string(), pipeline.budget.as_ref())).chain(pipeline.jobs.iter().map(|job| (format!("jobs.{}.budget", job.id), job.budget.as_ref())));
        for (at, budget) in budgets {
            let Some(budget) = budget else { continue };
            if let Some(tokens) = budget.tokens.filter(|tokens| tokens.0 > limits.tokens.0) {
                self.push(Diagnostic::error(format!("budget.tokens {} превышает потолок limits.tokens {}", format_tokens(tokens.0), format_tokens(limits.tokens.0))).file(file).at(format!("{at}.tokens")).hint(TIGHTEN));
            }
            if let Some(wallclock) = budget.wallclock_ms.filter(|wallclock| wallclock.0 > limits.wallclock_ms.0) {
                self.push(Diagnostic::error(format!("budget.wallclock {} превышает потолок limits.wallclock {}", format_duration(wallclock.0), format_duration(limits.wallclock_ms.0))).file(file).at(format!("{at}.wallclock")));
            }
        }
        for entry in &pipeline.loops {
            if let Some(cost) = entry.cost_micro_usd.filter(|cost| cost.0 > limits.cost_micro_usd.0) {
                self.push(
                    Diagnostic::error(format!("loops.{}.cost {} превышает потолок limits.cost {}", entry.id, format_money(cost.0), format_money(limits.cost_micro_usd.0)))
                        .file(file)
                        .at(format!("loops.{}.cost", entry.id))
                        .hint(TIGHTEN),
                );
            }
            if let Some(wallclock) = entry.wallclock_ms.filter(|wallclock| wallclock.0 > limits.wallclock_ms.0) {
                self.push(
                    Diagnostic::error(format!("loops.{}.wallclock {} превышает потолок limits.wallclock {}", entry.id, format_duration(wallclock.0), format_duration(limits.wallclock_ms.0)))
                        .file(file)
                        .at(format!("loops.{}.wallclock", entry.id)),
                );
            }
        }
        let job_budgets = pipeline.jobs.iter().map(|job| (format!("jobs.{}.budget", job.id), &job.source, job.budget.as_ref()));
        let step_budgets = pipeline.jobs.iter().flat_map(|job| job.steps.iter().map(move |step| (format!("jobs.{}.steps.{}.budget", job.id, step.common.index - 1), &job.source, step.common.budget.as_ref())));
        for (at, file, budget) in std::iter::once(("budget".to_string(), file, pipeline.budget.as_ref())).chain(job_budgets).chain(step_budgets) {
            if let Some(cost) = budget.and_then(|budget| budget.cost_micro_usd).filter(|cost| cost.0 > limits.cost_micro_usd.0) {
                self.push(Diagnostic::error(format!("budget.cost {} превышает потолок limits.cost {}", format_money(cost.0), format_money(limits.cost_micro_usd.0))).file(file).at(format!("{at}.cost")).hint(TIGHTEN));
            }
        }
    }

    fn check_triggers(&mut self) {
        let pipeline = self.pipeline;
        for (index, entry) in pipeline.triggers.iter().flat_map(|triggers| &triggers.schedule).enumerate() {
            let at = format!("triggers.schedule.{index}");
            let failure = match entry.cron.as_deref().filter(|cron| !js_trim(cron).is_empty()) {
                None => Some((format!("Запись расписания {index} не содержит обязательного поля cron"), "cron")),
                Some(cron) => match parse_cron(cron) {
                    Err(reason) => Some((format!("Запись расписания {index}: {reason}"), "cron")),
                    Ok(mask) => match &entry.timezone {
                        Some(timezone) if !is_known_time_zone(timezone) => Some((format!("Запись расписания {index}: неизвестный часовой пояс {timezone}"), "timezone")),
                        _ if !is_satisfiable(&mask) => Some((format!("Запись расписания {index}: расписание невыполнимо — такой день в этом месяце не наступает"), "")),
                        _ => None,
                    },
                },
            };
            if let Some((reason, field)) = failure {
                self.push(Diagnostic::error(reason).file(&pipeline.file).at(if field.is_empty() { at } else { format!("{at}.{field}") }));
            }
        }
    }

    fn tree_diagnostics(&mut self) {
        let pipeline = self.pipeline;
        let fallback = if pipeline.workspace.mode == "cwd" || pipeline.workspace.scope.as_deref() == Some("job") {
            None
        } else {
            Some(pipeline.workspace.trees.as_ref().and_then(|trees| trees.first()).map_or(DEFAULT_TREE, String::as_str))
        };
        let mut members: IndexMap<&str, Vec<&Job>> = IndexMap::new();
        for job in &pipeline.jobs {
            if let Some(name) = shared_tree_of(job) {
                members.entry(name).or_default().push(job);
            }
        }
        // Голова дерева — его работа, от которой зависят все остальные.
        let candidates = |jobs: &[&'a Job]| -> Vec<&'a Job> {
            jobs.iter().copied().filter(|candidate| jobs.iter().all(|other| other.id == candidate.id || self.graph.upstream.get(&other.id).is_some_and(|above| above.contains(&candidate.id)))).collect()
        };
        let mut heads: IndexMap<&str, &str> = IndexMap::new();
        let mut found: Vec<Diagnostic> = Vec::new();
        for (name, jobs) in &members {
            if Some(*name) == fallback {
                continue;
            }
            let heading = candidates(jobs);
            if let [only] = heading[..] {
                heads.insert(name, &only.id);
                continue;
            }
            let named: Vec<&str> = (if heading.is_empty() { jobs.clone() } else { heading }).iter().map(|job| job.id.as_str()).collect();
            found.push(
                Diagnostic::error(format!("Дерево {name} не имеет единственной головы: {}", named.join(", ")))
                    .file(&jobs[0].source)
                    .at(format!("jobs.{}.workspace.tree", jobs.get(1).unwrap_or(&jobs[0]).id))
                    .hint("Голова дерева — его работа, от которой зависят все остальные: от неё дерево отпочковывается. Свяжите работы needs либо разведите по разным деревьям"),
            );
        }
        for job in &pipeline.jobs {
            let at = format!("jobs.{}.workspace.inherit", job.id);
            let inherit = job.workspace.inherit.as_deref();
            let dependencies: &[String] = self.graph.dependencies.get(&job.id).map_or(&[], |dependencies| &dependencies[..]);
            let id = &job.id;
            let mut report = |message: String, hint: String| found.push(Diagnostic::error(message).file(&job.source).at(at.clone()).hint(hint));
            if job.workspace.mode == "cwd" {
                if inherit.is_some() {
                    report(format!("Работа {id} объявляет workspace.inherit при режиме cwd"), "В режиме cwd рабочее дерево одно на прогон — наследовать нечего".to_string());
                }
                continue;
            }
            let opens = own_tree(job) || shared_tree_of(job).is_some_and(|name| heads.get(name) == Some(&id.as_str()));
            if inherit.is_some() && !opens {
                report(
                    format!("Работа {id} объявляет workspace.inherit, а продолжает уже заведённое дерево {}", job.workspace.tree.as_deref().unwrap_or_default()),
                    "Источник выбирает только работа, которой заводится каталог: голова именованного дерева, tree: own или любая работа при scope: job. Уберите inherit".to_string(),
                );
                continue;
            }
            if let Some(source) = inherit.filter(|inherit| *inherit != "none") {
                if !self.by_id.contains_key(source) {
                    report(format!("Работа {id} наследует дерево несуществующей работы {source}"), format!("Известны: {}", sorted(self.by_id.keys().copied()).join(", ")));
                } else if !dependencies.iter().any(|dependency| dependency == source) {
                    report(
                        format!("Работа {id} наследует дерево работы {source}, не входящей в её зависимости"),
                        if dependencies.is_empty() { "У работы нет зависимостей".to_string() } else { format!("Допустимы: {}", dependencies.join(", ")) },
                    );
                }
            }
            if inherit.is_none() && opens && dependencies.len() > 1 {
                report(format!("Работа {id} зависит от нескольких работ и не объявляет workspace.inherit"), format!("Работе заводится свой каталог: выберите источник или none: {}", dependencies.join(", ")));
            }
        }
        for (name, jobs) in &members {
            for (index, job) in jobs.iter().enumerate() {
                for other in &jobs[index + 1..] {
                    if self.ordered(&job.id, &other.id) {
                        continue;
                    }
                    found.push(
                        Diagnostic::warning(format!("Работы {0} и {1} делят дерево {name}, но не связаны зависимостями: исполняются по очереди, {0} раньше {1} по порядку объявления", job.id, other.id))
                            .file(&other.source)
                            .at(format!("jobs.{}.needs", other.id))
                            .hint(format!("{} увидит в дереве правки {}. Если работам нужна изоляция, разведите их по деревьям (workspace.trees, tree: own) или объявите scope: job", other.id, job.id)),
                    );
                }
            }
        }
        self.out.extend(found);
    }

    fn run(mut self, problems: Vec<crate::graph::GraphProblem>) -> Vec<Diagnostic> {
        let pipeline = self.pipeline;
        let config = self.options.config;
        let file = &pipeline.file;
        self.graph_problems(problems);
        self.check_published_schema();
        self.check_secrets();
        self.check_backend_credentials();
        let knowledge_declared = pipeline.knowledge.provider.is_some();
        self.check_context(&pipeline.context, file, "context", knowledge_declared);
        self.check_pipeline_substitutions();
        self.check_session_groups();
        self.check_loops();

        let lane_of: IndexMap<&str, &str> = pipeline.jobs.iter().filter_map(|job| Some((job.id.as_str(), job.lane.as_deref()?))).collect();
        let lanes: HashSet<&str> = lane_of.values().copied().collect();
        for job in &pipeline.jobs {
            let at = format!("jobs.{}", job.id);
            let id = &job.id;
            self.check_context(&job.context, &job.source, &format!("{at}.context"), knowledge_declared);
            for (index, predicate) in job.until.iter().flat_map(|until| &until.check).enumerate() {
                let place = format!("{at}.until.check.{index}");
                match predicate {
                    Predicate::Script { path, outcome } => self.check_script_predicate(path, outcome, &format!("условия сходимости работы {id}"), &job.source, &place),
                    Predicate::Schema { path } => self.check_declared_path(path, None, &format!("{place}.schema"), None, &job.source, "Файл схемы"),
                    _ => {}
                }
            }
            if let Some(lane) = &job.lane {
                if pattern_matches(KEBAB_CASE, lane) != Some(true) {
                    self.push(
                        Diagnostic::error(format!("Работа {id} объявляет lane «{lane}», не являющийся слагом в kebab-case"))
                            .file(file)
                            .at(format!("{at}.lane"))
                            .hint("Слаг — строчные латинские буквы, цифры и дефис, как у идентификатора работы"),
                    );
                }
                if lane == RESERVED_LANE {
                    self.push(
                        Diagnostic::error(format!("Работа {id} объявляет lane «{RESERVED_LANE}» — имя зарезервировано"))
                            .file(file)
                            .at(format!("{at}.lane"))
                            .hint(format!("{RESERVED_LANE} значит «все дорожки» в --lanes команды burnex merge-lanes — выберите другую метку")),
                    );
                }
            }
            self.check_condition(job, &lane_of);
            self.check_job_substitutions(job);
            self.check_job_data_substitutions(job);
            self.check_job_outputs(job);
            self.check_display_substitutions(job);

            let upstream = self.upstream(id);
            let selector = list(&job.context_upstream);
            for other in selector.iter().filter(|other| !upstream.contains(**other)) {
                self.push(
                    Diagnostic::error(format!("context_upstream работы {id} называет работу {other}, которой нет выше по графу"))
                        .file(&job.source)
                        .at(format!("{at}.context_upstream"))
                        .hint(if other == id { "Работа не может взять в контекст собственный выход".to_string() } else { format!("Добавьте {other} в needs или уберите её из context_upstream") }),
                );
            }
            if let Some(lane) = &job.lane {
                const INDEPENDENT: &str = "Дорожки независимы до сведения";
                if !needs_all(job) {
                    for (other, other_lane) in list(&job.needs).into_iter().filter_map(|other| Some((other, *lane_of.get(other)?))).filter(|(_, other_lane)| other_lane != lane) {
                        self.push(
                            Diagnostic::error(format!("Работа {id} (дорожка {lane}) называет в needs работу {other} дорожки {other_lane}"))
                                .file(file)
                                .at(format!("{at}.needs"))
                                .hint(format!("{INDEPENDENT} — уберите работу из needs либо снимите метку lane")),
                        );
                    }
                }
                for (other, other_lane) in selector.iter().filter_map(|other| Some((*other, *lane_of.get(other)?))).filter(|(_, other_lane)| other_lane != lane) {
                    self.push(
                        Diagnostic::error(format!("context_upstream работы {id} (дорожка {lane}) называет работу {other} дорожки {other_lane}"))
                            .file(&job.source)
                            .at(format!("{at}.context_upstream"))
                            .hint(format!("{INDEPENDENT} — уберите работу из context_upstream либо снимите метку lane")),
                    );
                }
                let prefix = format!("{at}.");
                let display = format!("{prefix}display.");
                for (key, items) in self.substitutions.iter().filter(|(key, _)| key.starts_with(&prefix) && !key.starts_with(&display)) {
                    for item in items.iter().filter(|item| item.namespace == "jobs") {
                        let segments: Vec<&str> = item.path.split('.').collect();
                        let place = substitution_location(item, key, file);
                        if let Some((other, other_lane)) = segments.first().and_then(|other| Some((*other, *lane_of.get(other)?))).filter(|(_, other_lane)| other_lane != lane) {
                            self.out.push(
                                Diagnostic::error(format!("Работа {id} (дорожка {lane}) подставляет {} — работа {other} дорожки {other_lane}", item.expression))
                                    .place(place)
                                    .hint(format!("{INDEPENDENT} — обратитесь к работе своей дорожки либо снимите метку lane")),
                            );
                        } else if let Some(foreign) = segments.iter().find(|segment| **segment != lane && lanes.contains(**segment)) {
                            self.out.push(
                                Diagnostic::error(format!("Работа {id} (дорожка {lane}) подставляет {} — сегмент пути «{foreign}» совпадает с меткой чужой дорожки", item.expression))
                                    .place(place)
                                    .hint("Если это дорожка — обратитесь к своей; если совпадение случайно, переименуйте дорожку"),
                            );
                        }
                    }
                }
            }
            self.check_env(&job.env, &job.source, &format!("{at}.env"));
            if !job.context.is_empty() && !job.steps.iter().any(is_agentic) {
                self.push(Diagnostic::warning(format!("У работы {id} объявлен context, но нет агентских шагов")).file(&job.source).at(format!("{at}.context")).hint("Контекст читают только агентские шаги"));
            }
            for step in &job.steps {
                self.check_step(job, step, knowledge_declared);
            }
        }

        self.check_limits();
        self.check_triggers();
        if pipeline.budget.is_none() {
            self.push(Diagnostic::warning("У пайплайна нет бюджета").file(file).at("budget").hint("Повторы будут ограничены только attempts.max"));
        }
        for job in &pipeline.jobs {
            let Some(until) = job.until.as_ref().filter(|_| job.budget.is_none()) else { continue };
            let attempts: f64 = job.steps.iter().map(|step| step.common.attempts.max.0).sum();
            let job_attempts = job.attempts.max.0;
            let extra = if job_attempts > 1.0 { format!(", {} попыток работы", js_number(job_attempts)) } else { String::new() };
            self.push(Diagnostic::warning(format!("У работы {} есть цикл until, но нет собственного бюджета", job.id)).file(&job.source).at(format!("jobs.{}.budget", job.id)).hint(format!(
                "Худший случай: до {} исполнений шагов ({} итераций{extra})",
                js_number(attempts * until.max_iterations.0 * job_attempts),
                js_number(until.max_iterations.0)
            )));
        }
        for job in &pipeline.jobs {
            let exempt = job.budget_exempt == Some(true);
            let id = &job.id;
            if exempt && job.on == "success" {
                self.push(
                    Diagnostic::error(format!("Работа {id} объявляет budget_exempt при on: success"))
                        .file(file)
                        .at(format!("jobs.{id}.budget_exempt"))
                        .hint("Освобождение допустимо только для работ с on: always/failure — тех, что подключены отработать после отказа"),
                );
            }
            let calls_model = |step: &Step| is_agentic(step) || step.common.expect.iter().any(|predicate| matches!(predicate, Predicate::Judge { .. }));
            if exempt && job.budget.is_none() && job.steps.iter().any(calls_model) {
                self.push(
                    Diagnostic::error(format!("Освобождённая работа {id} зовёт модель, но не объявляет собственный budget"))
                        .file(&job.source)
                        .at(format!("jobs.{id}.budget"))
                        .hint("budget_exempt снимает потолок прогона — без своего потолка цена работы за остановкой ничем не ограничена"),
                );
            }
            if !exempt && pipeline.budget.is_some() && (job.on == "always" || job.on == "failure") {
                self.push(
                    Diagnostic::warning(format!("Работа {id} с on: {} не освобождена от потолка прогона", job.on))
                        .file(file)
                        .at(format!("jobs.{id}.budget_exempt"))
                        .hint("После остановки по бюджету эта работа не запустится, пока не объявлен budget_exempt: true"),
                );
            }
        }
        for job in pipeline.jobs.iter().filter(|job| job.workspace.path.is_some() && job.workspace.mode != "copy") {
            self.push(
                Diagnostic::error("Путь размещения рабочей копии допустим только при режиме copy")
                    .file(&job.source)
                    .at(format!("jobs.{}.workspace.path", job.id))
                    .hint(format!("Работа объявляет workspace.mode: {}", job.workspace.mode)),
            );
        }
        let nested: &[String] = config.project.nested_repos.as_deref().unwrap_or(&[]);
        if !nested.is_empty() {
            for job in pipeline.jobs.iter().filter(|job| job.workspace.mode == "copy") {
                self.push(
                    Diagnostic::error(format!("Работа {} объявляет режим copy, а вложенные репозитории объявлены составом дерева (project.nested_repos)", job.id))
                        .file(&job.source)
                        .at(format!("jobs.{}.workspace.mode", job.id))
                        .hint("Копия не содержит .git, и объявленная часть в ней была бы каталогом без репозитория. Уберите nested_repos или переведите работу в режим cwd либо worktree"),
                );
            }
            let base = self.base.clone();
            if pipeline.jobs.iter().any(|job| job.workspace.mode == "worktree") && is_git_worktree(&base) {
                for dir in nested {
                    let full = join(&[&base, dir]);
                    if !is_git_worktree(&full) {
                        continue;
                    }
                    if git(&full, &["rev-parse", "--verify", "HEAD"]).is_none() {
                        self.push(
                            Diagnostic::error(format!("Объявленный вложенный репозиторий {dir} не имеет ни одного коммита, а режим worktree заводит его дерево из HEAD"))
                                .file(file)
                                .at("project.nested_repos")
                                .hint(format!("git worktree add … HEAD невозможен в репозитории без коммита. Сделайте в {dir} первый коммит либо переведите работы в режим cwd")),
                        );
                    } else if git(&base, &["ls-files", "-s", "--", &format!("{dir}/")]).is_some_and(|text| text.lines().any(|line| !line.is_empty() && !line.starts_with("160000 "))) {
                        self.push(
                            Diagnostic::error(format!("Корневой репозиторий отслеживает файлы по пути объявленного вложенного репозитория {dir}"))
                                .file(file)
                                .at("project.nested_repos")
                                .hint("Выкладка корня в режиме worktree займёт этот каталог, и git worktree add части откажет посреди подготовки. Уберите файлы части из индекса корня либо переведите работы в режим cwd"),
                        );
                    }
                }
            }
        }
        self.tree_diagnostics();
        for job in &pipeline.jobs {
            for (index, step) in job.steps.iter().enumerate() {
                let StepBody::Review { implementer: Some(implementer), .. } = &step.body else { continue };
                let Some(other) = self.by_id.get(implementer.job.as_str()).filter(|other| tree_key(other) != tree_key(job)) else { continue };
                self.push(
                    Diagnostic::warning(format!("Шаг {}/{} называет имплементатора {}.{} из другого рабочего дерева", job.id, step.common.id, implementer.job, implementer.step))
                        .file(&job.source)
                        .at(format!("jobs.{}.steps.{index}.implementer", job.id))
                        .hint(format!(
                            "Работа {} идёт в дереве {}, а {} — в {}: форк сессии не найдёт каталога, и защитник будет свежим (other_tree). Поместите работы в одно дерево",
                            other.id,
                            tree_label(other),
                            job.id,
                            tree_label(job)
                        )),
                );
            }
        }
        if pipeline.workspace.mode == "cwd" && pipeline.concurrency.0 > 1.0 {
            self.push(
                Diagnostic::warning(format!("workspace.mode: cwd при concurrency: {}", js_number(pipeline.concurrency.0)))
                    .file(file)
                    .at("concurrency")
                    .hint("В режиме cwd работы делят одно дерево и будут мешать друг другу"),
            );
        }
        self.out
    }
}

/// Имена после `NEEDS_` в тексте команды: `$NEEDS_X`, `${NEEDS_X`.
fn needs_references(text: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut rest = text;
    while let Some(at) = rest.find('$') {
        rest = &rest[at + 1..];
        let body = rest.strip_prefix('{').unwrap_or(rest);
        let Some(name) = body.strip_prefix("NEEDS_") else { continue };
        let length = name.bytes().take_while(|byte| byte.is_ascii_alphanumeric() || *byte == b'_').count();
        if length > 0 {
            found.push(name[..length].to_string());
        }
    }
    found
}

/// Проверить раскрытый пайплайн.
pub fn lint_pipeline(expanded: &ExpandedPipeline, options: &LintOptions) -> Vec<Diagnostic> {
    let pipeline = &expanded.pipeline;
    let nodes: Vec<JobNode> = pipeline.jobs.iter().map(|job| JobNode { id: job.id.clone(), needs: if needs_all(job) { Needs::All(AllMarker::All) } else { Needs::Jobs(list(&job.needs).into_iter().map(str::to_string).collect()) } }).collect();
    let (graph, problems) = build_graph(&nodes);
    let lint = Lint {
        options,
        pipeline,
        substitutions: &expanded.substitutions,
        graph,
        by_id: pipeline.jobs.iter().map(|job| (job.id.as_str(), job)).collect(),
        base: options.cwd.map_or_else(|| dirname(&pipeline.file), str::to_string),
        out: Vec::new(),
    };
    lint.run(problems)
}
