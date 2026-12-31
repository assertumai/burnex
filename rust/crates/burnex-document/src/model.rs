//! Раскрытая модель пайплайна: то, что получается после подстановок, раскрытия
//! `uses` и применения умолчаний. Дальше движок работает только с ней.
//! Имена полей в JSON те же, что у модели TypeScript (`document/model.ts`).

use std::sync::Arc;

use burnex_base::units::Num;
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::interpolate::Substitution;

pub const DEFAULT_TREE: &str = "main";
pub const OWN_TREE: &str = "own";
pub const AGGREGATOR_ID: &str = "aggregator";
pub const DEFENDER_ID: &str = "defender";
pub const AUTHOR_ID: &str = "author";
pub const DEFAULT_DEFEND_ROUNDS: f64 = 2.0;
pub const DEFAULT_DISCUSS_ROUNDS: f64 = 1.0;

fn is_false(value: &bool) -> bool {
    !*value
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Workspace {
    pub mode: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// Источник наследования дерева: работа-зависимость либо `none`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inherit: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trees: Option<Vec<String>>,
    /// Дерево работы: объявленное имя либо `own`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tree: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveFile {
    pub path: String,
    pub writeback: String,
    pub commit_on_success: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Publication {
    pub source: String,
    pub preserve_local_changes: bool,
    pub live_files: Vec<LiveFile>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Budget {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tokens: Option<Num>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cost_micro_usd: Option<Num>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wallclock_ms: Option<Num>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rate_limit_pct: Option<Num>,
    /// Действующее значение: умолчание `stop` уже применено.
    pub on_exceed: String,
    /// Значение, написанное в документе, без умолчания.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub declared_on_exceed: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum KnowledgeSelector {
    Index,
    Scope { scope: Vec<String> },
    Id { id: Vec<String> },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ContextEntry {
    Path {
        path: String,
        mode: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        required: Option<bool>,
    },
    Text {
        text: String,
    },
    ItemRefs {
        path: String,
        mode: String,
    },
    Knowledge {
        selector: KnowledgeSelector,
        #[serde(skip_serializing_if = "Option::is_none")]
        budget: Option<Num>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResolvedScript {
    pub absolute_path: String,
    pub layer: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub package: Option<String>,
    pub runner: String,
    /// Команда раннера, обёртка, путь скрипта, `args` шага.
    pub argv: Vec<String>,
    /// Короткий sha256 содержимого файла на момент раскрытия.
    pub fingerprint: String,
}

/// Почему скрипт или переиспользуемый шаг не разрешён. Не отказ раскрытия:
/// диагностику даёт `lint`, а прогон отказывает шагу названно.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "reason", rename_all = "snake_case")]
pub enum ScriptUnresolved {
    FileNotFound {
        searched: Vec<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        broken: Option<Vec<String>>,
    },
    UnknownRunner {
        runner: String,
        known: Vec<String>,
    },
    RunnerUndetermined {
        extensions: Vec<String>,
    },
    StepNotFound {
        name: String,
        searched: Vec<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        broken: Option<Vec<String>>,
    },
    /// Проверка пакета, которую назвал предикат `check`.
    CheckUnavailable {
        name: String,
        detail: String,
    },
    ResourceConflict {
        resource: String,
        name: String,
        packages: [String; 2],
    },
    #[serde(rename_all = "camelCase")]
    ManifestInvalid {
        name: String,
        manifest_path: String,
        detail: String,
    },
    /// Параметры описаны схемой, которую умеет проверить только движок на Node.
    #[serde(rename_all = "camelCase")]
    ParamsForeign {
        name: String,
        manifest_path: String,
        detail: String,
    },
    #[serde(rename_all = "camelCase")]
    NameMismatch {
        name: String,
        manifest_name: String,
        manifest_path: String,
    },
    #[serde(rename_all = "camelCase")]
    StepFileMissing {
        name: String,
        manifest_path: String,
        expected_path: String,
    },
    #[serde(rename_all = "camelCase")]
    ParamsInvalid {
        name: String,
        manifest_path: String,
        detail: String,
    },
}

/// Скрипт: разрешённый либо причина, почему не вышло.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ScriptOutcome {
    Resolved(ResolvedScript),
    Unresolved(ScriptUnresolved),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Predicate {
    ExitCode {
        value: Num,
    },
    FileExists {
        path: String,
    },
    Schema {
        path: String,
    },
    Matches {
        pattern: String,
    },
    NotMatches {
        pattern: String,
    },
    ChangedOnly {
        globs: Vec<String>,
    },
    KnowledgeValid,
    Cmd {
        command: String,
    },
    Judge {
        claim: String,
        hard: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        agent: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        model: Option<String>,
    },
    Script {
        path: String,
        #[serde(flatten)]
        outcome: ScriptOutcome,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EscalationStep {
    pub include_failure: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Attempts {
    pub max: Num,
    pub escalation: Vec<EscalationStep>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JobAttempts {
    pub max: Num,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StepCommon {
    pub id: String,
    /// Позиция шага в работе, с 1.
    pub index: usize,
    pub env: IndexMap<String, String>,
    pub context: Vec<ContextEntry>,
    pub context_inherit: bool,
    pub context_exclude: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context_max_tokens: Option<Num>,
    pub timeout_ms: Num,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub budget: Option<Budget>,
    pub expect: Vec<Predicate>,
    pub attempts: Attempts,
    /// Имена секретов шага: уникальные и отсортированные. У шага без секретов поля нет.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub secrets: Option<Vec<String>>,
    /// Шаг действует вовне рабочего дерева. Без объявления поля нет.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub external: Option<bool>,
}

/// Объявление MCP-серверов: имя → описание как в документе.
pub type McpServers = IndexMap<String, Value>;

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Permissions {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub allow: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deny: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enforce: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OnFail {
    pub analyze: String,
    pub prompt: String,
}

/// Происхождение шага `uses`: что было написано и чем разрешилось.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsesOrigin {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub layer: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub package: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub manifest_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub manifest_fingerprint: Option<String>,
    /// Сведённый `with` — после умолчаний манифеста.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub params: Option<Map<String, Value>>,
    /// Схема параметров манифеста: в замок не попадает.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub params_schema: Option<Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ImplementerRef {
    pub job: String,
    pub step: String,
}

/// Участник стратегии, уже раскрытый в агента.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Participant {
    pub id: String,
    pub agent: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    /// Профиль объявлен в `profiles` стратегии, а не в настройках.
    #[serde(default, skip_serializing_if = "is_false")]
    pub local_profile: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub profile_context: Option<Vec<ContextEntry>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub profile_context_fingerprint: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub focus: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
}

/// Откуда пришла стратегия.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct StrategyOrigin {
    /// Значение ключа шага — имя либо путь, как написано.
    #[serde(rename = "ref")]
    pub reference: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub layer: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fingerprint: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "reason", rename_all = "snake_case")]
pub enum StrategyUnresolved {
    NotFound {
        name: String,
        searched: Vec<String>,
    },
    Invalid {
        path: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        at: Option<String>,
        detail: String,
    },
    NameMismatch {
        name: String,
        declared: String,
        path: String,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum StepBody {
    #[serde(rename_all = "camelCase")]
    Agent {
        agent: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        model: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        effort: Option<String>,
        /// Псевдоним сессии: шаги с одним псевдонимом продолжают один диалог.
        session: String,
        prompt: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        prompt_source: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        output_schema_path: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        permissions: Option<Arc<Permissions>>,
        #[serde(skip_serializing_if = "Option::is_none")]
        mcp: Option<Arc<McpServers>>,
        #[serde(skip_serializing_if = "Option::is_none")]
        profile: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        profile_context: Option<Vec<ContextEntry>>,
        #[serde(skip_serializing_if = "Option::is_none")]
        profile_context_fingerprint: Option<String>,
    },
    #[serde(rename_all = "camelCase")]
    Run {
        /// Список argv либо строка для оболочки.
        command: Value,
        #[serde(skip_serializing_if = "Option::is_none")]
        skip_exit_code: Option<Num>,
        #[serde(skip_serializing_if = "Option::is_none")]
        shell: Option<Vec<String>>,
        #[serde(skip_serializing_if = "Option::is_none")]
        on_fail: Option<OnFail>,
        #[serde(skip_serializing_if = "Option::is_none")]
        output_schema_path: Option<String>,
    },
    #[serde(rename_all = "camelCase")]
    Script {
        /// Путь, объявленный в документе, — до разрешения слоями.
        path: String,
        args: Vec<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        runner: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        skip_exit_code: Option<Num>,
        #[serde(skip_serializing_if = "Option::is_none")]
        on_fail: Option<OnFail>,
        #[serde(skip_serializing_if = "Option::is_none")]
        input: Option<Value>,
        #[serde(skip_serializing_if = "Option::is_none")]
        output_schema_path: Option<String>,
        #[serde(flatten)]
        outcome: ScriptOutcome,
        #[serde(skip_serializing_if = "Option::is_none")]
        uses: Option<UsesOrigin>,
    },
    /// Шаг вида, внесённого вкладом (`decision`): имя вида и проверенные поля.
    Plugin {
        name: String,
        fields: Value,
    },
    #[serde(rename_all = "camelCase")]
    Review {
        prompt: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        prompt_source: Option<String>,
        output_schema_path: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        permissions: Option<Arc<Permissions>>,
        strategy: StrategyOrigin,
        mode: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        rounds: Option<Num>,
        reviewers: Vec<Participant>,
        #[serde(skip_serializing_if = "Option::is_none")]
        aggregator: Option<Participant>,
        #[serde(skip_serializing_if = "Option::is_none")]
        defender: Option<Participant>,
        #[serde(skip_serializing_if = "Option::is_none")]
        implementer: Option<ImplementerRef>,
        #[serde(skip_serializing_if = "Option::is_none")]
        unresolved: Option<StrategyUnresolved>,
    },
    #[serde(rename_all = "camelCase")]
    Discuss {
        prompt: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        prompt_source: Option<String>,
        output_schema_path: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        permissions: Option<Arc<Permissions>>,
        strategy: StrategyOrigin,
        rounds: Num,
        participants: Vec<Participant>,
        #[serde(skip_serializing_if = "Option::is_none")]
        author: Option<Participant>,
        #[serde(skip_serializing_if = "Option::is_none")]
        aggregator: Option<Participant>,
        #[serde(skip_serializing_if = "Option::is_none")]
        unresolved: Option<StrategyUnresolved>,
    },
}

impl StepBody {
    /// Имя вида так, как его пишет модель.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Agent { .. } => "agent",
            Self::Run { .. } => "run",
            Self::Script { .. } => "script",
            Self::Plugin { .. } => "plugin",
            Self::Review { .. } => "review",
            Self::Discuss { .. } => "discuss",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Step {
    #[serde(flatten)]
    pub common: StepCommon,
    #[serde(flatten)]
    pub body: StepBody,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JobOutput {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub schema_path: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Until {
    pub max_iterations: Num,
    pub check: Vec<Predicate>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Job {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Файл, из которого пришло определение.
    pub source: String,
    /// Зависимости: список работ либо слово `all`.
    pub needs: Value,
    pub on: String,
    #[serde(rename = "if", skip_serializing_if = "Option::is_none")]
    pub condition: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lane: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_group: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub budget_exempt: Option<bool>,
    /// Подпись работы в витрине; хранится нераскрытой.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub display: Option<Map<String, Value>>,
    pub session: String,
    pub workspace: Arc<Workspace>,
    pub env: IndexMap<String, String>,
    pub context: Vec<ContextEntry>,
    /// Какие работы выше по графу дают контекст: слово либо список.
    pub context_upstream: Arc<Value>,
    pub inputs: Vec<String>,
    pub data: Vec<String>,
    pub outputs: Vec<String>,
    pub attempts: JobAttempts,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub until: Option<Until>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output: Option<JobOutput>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub budget: Option<Budget>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub permissions: Option<Arc<Permissions>>,
    /// Объявление MCP-серверов самой работы, не унаследованное.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mcp: Option<Arc<McpServers>>,
    pub steps: Vec<Step>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScheduleTrigger {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cron: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timezone: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Triggers {
    pub schedule: Vec<ScheduleTrigger>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SecretDeclaration {
    pub name: String,
    pub provider: String,
    /// Переменная окружения, под которой значение дойдёт до шага.
    pub env: String,
    pub params: Map<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Loop {
    pub id: String,
    pub jobs: Vec<String>,
    #[serde(rename = "while", skip_serializing_if = "Option::is_none")]
    pub condition: Option<String>,
    pub max_iterations: Num,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cost_micro_usd: Option<Num>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wallclock_ms: Option<Num>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Pipeline {
    pub name: String,
    pub file: String,
    pub knowledge: crate::config::typed::Knowledge,
    pub inputs: Map<String, Value>,
    pub workspace: Arc<Workspace>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub publication: Option<Publication>,
    pub env: IndexMap<String, String>,
    pub env_files: Vec<String>,
    pub env_deny: Vec<String>,
    pub secrets: Vec<SecretDeclaration>,
    pub context: Vec<ContextEntry>,
    /// Какие работы выше по графу дают контекст: слово либо список.
    pub context_upstream: Arc<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub budget: Option<Budget>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mcp: Option<Arc<McpServers>>,
    pub concurrency: Num,
    pub fail_fast: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub triggers: Option<Triggers>,
    /// Порядок объявления сохраняется: он задаёт порядок работ.
    pub jobs: Vec<Job>,
    pub loops: Vec<Loop>,
}

/// Звено цепочки, давшее агента шага.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentOrigin {
    pub layer: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
}

/// Явная модель документа, отброшенная как чужая агенту пользователя.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DroppedModel {
    pub model: String,
    pub layer: String,
}

/// Звено цепочки, давшее модель или effort шага. Поля — по слою:
/// `tier` несёт бэкенд, уровень и слой уровня, запись пользователя — файл.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChoiceOrigin {
    pub layer: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backend: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tier: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tier_layer: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub fallback: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dropped: Option<DroppedModel>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AgentEntryReason {
    Lost { to: String, policy: crate::config::typed::AgentPolicy },
    NoAgentSteps,
    NoJob,
    NoStep,
    NotAgent,
    NotReview,
    NoReviewer,
}

/// Запись выбора пользователя, не повлиявшая ни на один шаг, и причина.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UnusedAgentEntry {
    pub key: String,
    pub kind: String,
    pub files: Vec<String>,
    pub reason: AgentEntryReason,
}

/// Где в документе какие подстановки применялись. Ключ — путь через точку.
pub type SubstitutionMap = IndexMap<String, Vec<Substitution>>;

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExpandedPipeline {
    pub pipeline: Pipeline,
    pub substitutions: SubstitutionMap,
    /// Слой модели каждого агентского шага, ключ — `<работа>/<шаг>`.
    pub model_origins: IndexMap<String, ChoiceOrigin>,
    pub effort_origins: IndexMap<String, ChoiceOrigin>,
    pub agent_origins: IndexMap<String, AgentOrigin>,
    pub unused_agent_entries: Vec<UnusedAgentEntry>,
    /// Имя, под которым пайплайн читает записи выбора пользователя.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_entry_name: Option<String>,
}

/// Файлы, из которых собрано определение прогона: пайплайн и работы.
pub fn definition_files(pipeline: &Pipeline) -> Vec<String> {
    let mut files = vec![pipeline.file.clone()];
    for job in &pipeline.jobs {
        if !files.contains(&job.source) {
            files.push(job.source.clone());
        }
    }
    files
}
