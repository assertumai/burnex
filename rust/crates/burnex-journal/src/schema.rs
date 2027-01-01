//! Типы журнала прогона. Файл сгенерирован из схем zod командой `npm run schema:rust`
//! (scripts/generate-rust-journal.mjs): руками не правится.
//!
//! Строгость та же, что у читателя TypeScript: незнакомое поле отвергается.

use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::{Number, Value};

use crate::serde_util::True;

/// Версия формата журнала, из которой получены эти типы.
pub const JOURNAL_FORMAT: i64 = 36;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AttemptRecord {
    pub attempt: i64,
    pub status: StatusValue,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    pub started_at: String,
    pub finished_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none", with = "crate::serde_util::double_option")]
    pub exit_code: Option<Option<Number>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<Usage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission_denials: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub carried_from: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AwaitingDecision {
    pub wait_id: String,
    pub job: String,
    pub step: String,
    pub outcomes: IndexMap<String, AwaitingOutcome>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    pub since: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deadline: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_expire: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AwaitingOutcome {
    pub effect: DecisionEffect,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BudgetDimension {
    #[serde(rename = "tokens")]
    Tokens,
    #[serde(rename = "cost")]
    Cost,
    #[serde(rename = "wallclock")]
    Wallclock,
    #[serde(rename = "rate_limit")]
    RateLimit,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BudgetState {
    pub tokens_used: Number,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens_limit: Option<Number>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_used_usd: Option<Number>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_limit_usd: Option<Number>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_unreported_attempts: Option<Number>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_source: Option<CostSource>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_catalog_as_of: Option<String>,
    pub wallclock_ms: Number,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wallclock_limit_ms: Option<Number>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exceeded: Option<BudgetStateExceeded>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BudgetStateExceeded {
    pub scope: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dimension: Option<BudgetDimension>,
    pub used: Number,
    pub limit: Number,
    pub at: String,
    pub job: String,
    pub step: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContextEntryReport {
    pub origin: String,
    pub kind: ContextEntryReportKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    pub mode: ContextEntryReportMode,
    pub tokens: Number,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub declared_in: Option<Vec<String>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ContextEntryReportKind {
    #[serde(rename = "path")]
    Path,
    #[serde(rename = "text")]
    Text,
    #[serde(rename = "knowledge")]
    Knowledge,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ContextEntryReportMode {
    #[serde(rename = "inline")]
    Inline,
    #[serde(rename = "reference")]
    Reference,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContextReport {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    pub entries: Vec<ContextEntryReport>,
    pub total_tokens: Number,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub downgraded: Option<Vec<String>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CostSource {
    #[serde(rename = "reported")]
    Reported,
    #[serde(rename = "catalog")]
    Catalog,
    #[serde(rename = "mixed")]
    Mixed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DecisionEffect {
    #[serde(rename = "continue")]
    Continue,
    #[serde(rename = "reject")]
    Reject,
    #[serde(rename = "restart")]
    Restart,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DecisionRecord {
    pub outcome: String,
    pub effect: DecisionEffect,
    pub by: DecisionRecordBy,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restart_from: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DecisionRecordBy {
    #[serde(rename = "user")]
    User,
    #[serde(rename = "deadline")]
    Deadline,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DecisionRequestFile {
    pub outcome: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restart_from: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvBackendDegraded {
    pub ts: String,
    pub seq: i64,
    pub backend: String,
    pub capability: String,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvBackendRefused {
    pub ts: String,
    pub seq: i64,
    pub job: String,
    pub step: String,
    pub attempt: i64,
    pub class: EvBackendRefusedClass,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status_code: Option<Number>,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resets_at: Option<Number>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EvBackendRefusedClass {
    #[serde(rename = "rate_limit")]
    RateLimit,
    #[serde(rename = "unauthenticated")]
    Unauthenticated,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvBackendUnparsed {
    pub ts: String,
    pub seq: i64,
    pub job: String,
    pub step: String,
    pub line: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvBookkeepingFailed {
    pub ts: String,
    pub seq: i64,
    pub operation: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step: Option<String>,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvBudgetCostUnpriced {
    pub ts: String,
    pub seq: i64,
    pub job: String,
    pub step: String,
    pub backend: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub judge: Option<True>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvBudgetCostUnreported {
    pub ts: String,
    pub seq: i64,
    pub job: String,
    pub step: String,
    pub attempt: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvBudgetExceeded {
    pub ts: String,
    pub seq: i64,
    pub scope: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dimension: Option<BudgetDimension>,
    pub used: Number,
    pub limit: Number,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvBudgetResumed {
    pub ts: String,
    pub seq: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step: Option<String>,
    pub actual_ms: Number,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvBudgetWaiting {
    pub ts: String,
    pub seq: i64,
    pub scope: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step: Option<String>,
    pub dimension: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub threshold: Option<Number>,
    pub resets_at: Number,
    pub wait_ms: Number,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvBudgetWarning {
    pub ts: String,
    pub seq: i64,
    pub scope: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dimension: Option<BudgetDimension>,
    pub used: Number,
    pub limit: Number,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvContextDenied {
    pub ts: String,
    pub seq: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step: Option<String>,
    pub path: String,
    pub pattern: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvContextDowngraded {
    pub ts: String,
    pub seq: i64,
    pub job: String,
    pub step: String,
    pub path: String,
    pub tokens: Number,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvContextNoteTruncated {
    pub ts: String,
    pub seq: i64,
    pub job: String,
    pub step: String,
    pub original_tokens: Number,
    pub final_tokens: Number,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvDecisionApplied {
    pub ts: String,
    pub seq: i64,
    pub wait_id: String,
    pub job: String,
    pub step: String,
    pub outcome: String,
    pub effect: DecisionEffect,
    pub by: EvDecisionAppliedBy,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restart_from: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EvDecisionAppliedBy {
    #[serde(rename = "user")]
    User,
    #[serde(rename = "deadline")]
    Deadline,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvDecisionAwaiting {
    pub ts: String,
    pub seq: i64,
    pub wait_id: String,
    pub job: String,
    pub step: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    pub outcomes: IndexMap<String, AwaitingOutcome>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deadline: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_expire: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvDecisionCarried {
    pub ts: String,
    pub seq: i64,
    pub wait_id: String,
    pub job: String,
    pub step: String,
    pub source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    pub outcome: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restart_from: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvDecisionExpired {
    pub ts: String,
    pub seq: i64,
    pub wait_id: String,
    pub job: String,
    pub step: String,
    pub outcome: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvDecisionRefused {
    pub ts: String,
    pub seq: i64,
    pub wait_id: String,
    pub job: String,
    pub step: String,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvDiscussFinished {
    pub ts: String,
    pub seq: i64,
    pub job: String,
    pub step: String,
    pub accepted: i64,
    pub withdrawn: i64,
    pub contested: i64,
    pub preference: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agreed: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvDiscussMessage {
    pub ts: String,
    pub seq: i64,
    pub job: String,
    pub step: String,
    pub participant: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread: Option<String>,
    pub round: i64,
    pub message_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub invalid: Option<True>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvDiscussParticipantFinished {
    pub ts: String,
    pub seq: i64,
    pub job: String,
    pub step: String,
    pub participant: String,
    pub phase: EvDiscussParticipantFinishedPhase,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub round: Option<i64>,
    pub status: StatusValue,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EvDiscussParticipantFinishedPhase {
    #[serde(rename = "proposals")]
    Proposals,
    #[serde(rename = "draft")]
    Draft,
    #[serde(rename = "objections")]
    Objections,
    #[serde(rename = "defense")]
    Defense,
    #[serde(rename = "aggregate")]
    Aggregate,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvDiscussParticipantStarted {
    pub ts: String,
    pub seq: i64,
    pub job: String,
    pub step: String,
    pub participant: String,
    pub phase: EvDiscussParticipantStartedPhase,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub round: Option<i64>,
    pub agent: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EvDiscussParticipantStartedPhase {
    #[serde(rename = "proposals")]
    Proposals,
    #[serde(rename = "draft")]
    Draft,
    #[serde(rename = "objections")]
    Objections,
    #[serde(rename = "defense")]
    Defense,
    #[serde(rename = "aggregate")]
    Aggregate,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvDiscussPhase {
    pub ts: String,
    pub seq: i64,
    pub job: String,
    pub step: String,
    pub phase: EvDiscussPhasePhase,
    pub boundary: EvDiscussPhaseBoundary,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EvDiscussPhaseBoundary {
    #[serde(rename = "started")]
    Started,
    #[serde(rename = "finished")]
    Finished,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EvDiscussPhasePhase {
    #[serde(rename = "proposals")]
    Proposals,
    #[serde(rename = "draft")]
    Draft,
    #[serde(rename = "objections")]
    Objections,
    #[serde(rename = "defense")]
    Defense,
    #[serde(rename = "aggregate")]
    Aggregate,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvDiscussSettled {
    pub ts: String,
    pub seq: i64,
    pub job: String,
    pub step: String,
    pub finding: String,
    pub status: EvDiscussSettledStatus,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EvDiscussSettledStatus {
    #[serde(rename = "accepted")]
    Accepted,
    #[serde(rename = "withdrawn")]
    Withdrawn,
    #[serde(rename = "contested")]
    Contested,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvEnginePinned {
    pub ts: String,
    pub seq: i64,
    pub root: String,
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind")]
pub enum Event {
    #[serde(rename = "run.started")]
    RunStarted(EvRunStarted),
    #[serde(rename = "engine.pinned")]
    EnginePinned(EvEnginePinned),
    #[serde(rename = "run.interrupted")]
    RunInterrupted(EvRunInterrupted),
    #[serde(rename = "run.finished")]
    RunFinished(EvRunFinished),
    #[serde(rename = "job.started")]
    JobStarted(EvJobStarted),
    #[serde(rename = "job.errored")]
    JobErrored(EvJobErrored),
    #[serde(rename = "job.finished")]
    JobFinished(EvJobFinished),
    #[serde(rename = "step.started")]
    StepStarted(EvStepStarted),
    #[serde(rename = "step.finished")]
    StepFinished(EvStepFinished),
    #[serde(rename = "step.stalled")]
    StepStalled(EvStepStalled),
    #[serde(rename = "review.participant.started")]
    ReviewParticipantStarted(EvReviewParticipantStarted),
    #[serde(rename = "review.participant.finished")]
    ReviewParticipantFinished(EvReviewParticipantFinished),
    #[serde(rename = "review.defender")]
    ReviewDefender(EvReviewDefender),
    #[serde(rename = "review.message")]
    ReviewMessage(EvReviewMessage),
    #[serde(rename = "review.settled")]
    ReviewSettled(EvReviewSettled),
    #[serde(rename = "review.defense.finished")]
    ReviewDefenseFinished(EvReviewDefenseFinished),
    #[serde(rename = "discuss.phase")]
    DiscussPhase(EvDiscussPhase),
    #[serde(rename = "discuss.participant.started")]
    DiscussParticipantStarted(EvDiscussParticipantStarted),
    #[serde(rename = "discuss.participant.finished")]
    DiscussParticipantFinished(EvDiscussParticipantFinished),
    #[serde(rename = "discuss.message")]
    DiscussMessage(EvDiscussMessage),
    #[serde(rename = "discuss.settled")]
    DiscussSettled(EvDiscussSettled),
    #[serde(rename = "discuss.finished")]
    DiscussFinished(EvDiscussFinished),
    #[serde(rename = "review.consensus")]
    ReviewConsensus(EvReviewConsensus),
    #[serde(rename = "review.no_consensus")]
    ReviewNoConsensus(EvReviewNoConsensus),
    #[serde(rename = "step.action")]
    StepAction(EvStepAction),
    #[serde(rename = "expect.failed")]
    ExpectFailed(EvExpectFailed),
    #[serde(rename = "env.denied")]
    EnvDenied(EvEnvDenied),
    #[serde(rename = "env.withheld")]
    EnvWithheld(EvEnvWithheld),
    #[serde(rename = "context.denied")]
    ContextDenied(EvContextDenied),
    #[serde(rename = "context.downgraded")]
    ContextDowngraded(EvContextDowngraded),
    #[serde(rename = "context.note_truncated")]
    ContextNoteTruncated(EvContextNoteTruncated),
    #[serde(rename = "budget.warning")]
    BudgetWarning(EvBudgetWarning),
    #[serde(rename = "budget.exceeded")]
    BudgetExceeded(EvBudgetExceeded),
    #[serde(rename = "budget.waiting")]
    BudgetWaiting(EvBudgetWaiting),
    #[serde(rename = "budget.resumed")]
    BudgetResumed(EvBudgetResumed),
    #[serde(rename = "backend.refused")]
    BackendRefused(EvBackendRefused),
    #[serde(rename = "budget.cost_unreported")]
    BudgetCostUnreported(EvBudgetCostUnreported),
    #[serde(rename = "budget.cost_unpriced")]
    BudgetCostUnpriced(EvBudgetCostUnpriced),
    #[serde(rename = "backend.degraded")]
    BackendDegraded(EvBackendDegraded),
    #[serde(rename = "backend.unparsed")]
    BackendUnparsed(EvBackendUnparsed),
    #[serde(rename = "permission.denied")]
    PermissionDenied(EvPermissionDenied),
    #[serde(rename = "mcp_server.unavailable")]
    McpServerUnavailable(EvMcpServerUnavailable),
    #[serde(rename = "iteration.started")]
    IterationStarted(EvIterationStarted),
    #[serde(rename = "iteration.finished")]
    IterationFinished(EvIterationFinished),
    #[serde(rename = "loop.started")]
    LoopStarted(EvLoopStarted),
    #[serde(rename = "loop.pass.started")]
    LoopPassStarted(EvLoopPassStarted),
    #[serde(rename = "loop.pass.finished")]
    LoopPassFinished(EvLoopPassFinished),
    #[serde(rename = "loop.finished")]
    LoopFinished(EvLoopFinished),
    #[serde(rename = "job.attempt.started")]
    JobAttemptStarted(EvJobAttemptStarted),
    #[serde(rename = "job.attempt.finished")]
    JobAttemptFinished(EvJobAttemptFinished),
    #[serde(rename = "step.reused")]
    StepReused(EvStepReused),
    #[serde(rename = "session.continued")]
    SessionContinued(EvSessionContinued),
    #[serde(rename = "tree.restored")]
    TreeRestored(EvTreeRestored),
    #[serde(rename = "workspace.inherited")]
    WorkspaceInherited(EvWorkspaceInherited),
    #[serde(rename = "workspace.seeded")]
    WorkspaceSeeded(EvWorkspaceSeeded),
    #[serde(rename = "run_dir.carried")]
    RunDirCarried(EvRunDirCarried),
    #[serde(rename = "bookkeeping.failed")]
    BookkeepingFailed(EvBookkeepingFailed),
    #[serde(rename = "resume.note_undelivered")]
    ResumeNoteUndelivered(EvResumeNoteUndelivered),
    #[serde(rename = "step_kind.logged")]
    StepKindLogged(EvStepKindLogged),
    #[serde(rename = "decision.awaiting")]
    DecisionAwaiting(EvDecisionAwaiting),
    #[serde(rename = "decision.applied")]
    DecisionApplied(EvDecisionApplied),
    #[serde(rename = "decision.expired")]
    DecisionExpired(EvDecisionExpired),
    #[serde(rename = "decision.refused")]
    DecisionRefused(EvDecisionRefused),
    #[serde(rename = "decision.carried")]
    DecisionCarried(EvDecisionCarried),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvEnvDenied {
    pub ts: String,
    pub seq: i64,
    pub name: String,
    pub pattern: String,
    pub scope: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvEnvWithheld {
    pub ts: String,
    pub seq: i64,
    pub name: String,
    pub secret: String,
    pub scope: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvExpectFailed {
    pub ts: String,
    pub seq: i64,
    pub job: String,
    pub step: String,
    pub attempt: i64,
    pub predicate: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvIterationFinished {
    pub ts: String,
    pub seq: i64,
    pub job: String,
    pub iteration: i64,
    pub passed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvIterationStarted {
    pub ts: String,
    pub seq: i64,
    pub job: String,
    pub iteration: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvJobAttemptFinished {
    pub ts: String,
    pub seq: i64,
    pub job: String,
    pub attempt: i64,
    pub status: StatusValue,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvJobAttemptStarted {
    pub ts: String,
    pub seq: i64,
    pub job: String,
    pub attempt: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvJobErrored {
    pub ts: String,
    pub seq: i64,
    pub job: String,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvJobFinished {
    pub ts: String,
    pub seq: i64,
    pub job: String,
    pub status: StatusValue,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvJobStarted {
    pub ts: String,
    pub seq: i64,
    pub job: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvLoopFinished {
    pub ts: String,
    pub seq: i64,
    pub r#loop: String,
    pub iterations: i64,
    pub verdict: LoopVerdict,
    pub status: StatusValue,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvLoopPassFinished {
    pub ts: String,
    pub seq: i64,
    pub r#loop: String,
    pub iteration: i64,
    pub r#continue: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvLoopPassStarted {
    pub ts: String,
    pub seq: i64,
    pub r#loop: String,
    pub iteration: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvLoopStarted {
    pub ts: String,
    pub seq: i64,
    pub r#loop: String,
    pub jobs: Vec<String>,
    pub max_iterations: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvMcpServerUnavailable {
    pub ts: String,
    pub seq: i64,
    pub job: String,
    pub step: String,
    pub attempt: i64,
    pub server: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvPermissionDenied {
    pub ts: String,
    pub seq: i64,
    pub job: String,
    pub step: String,
    pub attempt: i64,
    pub tool: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvResumeNoteUndelivered {
    pub ts: String,
    pub seq: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job: Option<String>,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvReviewConsensus {
    pub ts: String,
    pub seq: i64,
    pub job: String,
    pub step: String,
    pub proposal: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvReviewDefender {
    pub ts: String,
    pub seq: i64,
    pub job: String,
    pub step: String,
    pub mode: EvReviewDefenderMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub implementer: Option<String>,
    pub agent: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<EvReviewDefenderReason>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EvReviewDefenderMode {
    #[serde(rename = "resume")]
    Resume,
    #[serde(rename = "fork")]
    Fork,
    #[serde(rename = "fresh")]
    Fresh,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EvReviewDefenderReason {
    #[serde(rename = "no_implementer")]
    NoImplementer,
    #[serde(rename = "other_tree")]
    OtherTree,
    #[serde(rename = "no_session")]
    NoSession,
    #[serde(rename = "no_fork")]
    NoFork,
    #[serde(rename = "no_schema")]
    NoSchema,
    #[serde(rename = "reused")]
    Reused,
    #[serde(rename = "shared")]
    Shared,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvReviewDefenseFinished {
    pub ts: String,
    pub seq: i64,
    pub job: String,
    pub step: String,
    pub accepted: i64,
    pub withdrawn: i64,
    pub contested: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvReviewMessage {
    pub ts: String,
    pub seq: i64,
    pub job: String,
    pub step: String,
    pub participant: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread: Option<String>,
    pub round: i64,
    pub message_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stance: Option<EvReviewMessageStance>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proposal: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub invalid: Option<True>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EvReviewMessageStance {
    #[serde(rename = "propose")]
    Propose,
    #[serde(rename = "agree")]
    Agree,
    #[serde(rename = "disagree")]
    Disagree,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvReviewNoConsensus {
    pub ts: String,
    pub seq: i64,
    pub job: String,
    pub step: String,
    pub reason: EvReviewNoConsensusReason,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EvReviewNoConsensusReason {
    #[serde(rename = "limit")]
    Limit,
    #[serde(rename = "stalled")]
    Stalled,
    #[serde(rename = "budget")]
    Budget,
    #[serde(rename = "participants")]
    Participants,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvReviewParticipantFinished {
    pub ts: String,
    pub seq: i64,
    pub job: String,
    pub step: String,
    pub participant: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub round: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread: Option<String>,
    pub status: StatusValue,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvReviewParticipantStarted {
    pub ts: String,
    pub seq: i64,
    pub job: String,
    pub step: String,
    pub participant: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub round: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread: Option<String>,
    pub agent: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvReviewSettled {
    pub ts: String,
    pub seq: i64,
    pub job: String,
    pub step: String,
    pub finding: String,
    pub status: EvReviewSettledStatus,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EvReviewSettledStatus {
    #[serde(rename = "accepted")]
    Accepted,
    #[serde(rename = "withdrawn")]
    Withdrawn,
    #[serde(rename = "contested")]
    Contested,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvRunDirCarried {
    pub ts: String,
    pub seq: i64,
    pub path: String,
    pub source: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvRunFinished {
    pub ts: String,
    pub seq: i64,
    pub status: StatusValue,
    pub exit_code: Number,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvRunInterrupted {
    pub ts: String,
    pub seq: i64,
    pub pid: i64,
    pub exit_code: Option<Number>,
    pub signal: Option<String>,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvRunStarted {
    pub ts: String,
    pub seq: i64,
    pub pipeline: String,
    pub run_id: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvSessionContinued {
    pub ts: String,
    pub seq: i64,
    pub job: String,
    pub step: String,
    pub session: String,
    pub source: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvStepAction {
    pub ts: String,
    pub seq: i64,
    pub job: String,
    pub step: String,
    pub attempt: i64,
    pub n: i64,
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvStepFinished {
    pub ts: String,
    pub seq: i64,
    pub job: String,
    pub step: String,
    pub attempt: i64,
    pub status: StatusValue,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvStepKindLogged {
    pub ts: String,
    pub seq: i64,
    pub job: String,
    pub step: String,
    pub attempt: i64,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvStepReused {
    pub ts: String,
    pub seq: i64,
    pub job: String,
    pub step: String,
    pub source: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvStepStalled {
    pub ts: String,
    pub seq: i64,
    pub job: String,
    pub step: String,
    pub silent_ms: Number,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvStepStarted {
    pub ts: String,
    pub seq: i64,
    pub job: String,
    pub step: String,
    pub attempt: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvTreeRestored {
    pub ts: String,
    pub seq: i64,
    pub anchor: String,
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvWorkspaceInherited {
    pub ts: String,
    pub seq: i64,
    pub job: String,
    pub source: String,
    pub via: EvWorkspaceInheritedVia,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EvWorkspaceInheritedVia {
    #[serde(rename = "continue")]
    Continue,
    #[serde(rename = "seed")]
    Seed,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvWorkspaceSeeded {
    pub ts: String,
    pub seq: i64,
    pub job: String,
    pub tree: String,
    pub source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<EvWorkspaceSeededBy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EvWorkspaceSeededBy {
    #[serde(rename = "copy")]
    Copy,
    #[serde(rename = "anchor")]
    Anchor,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExpectReport {
    pub attempt: i64,
    pub results: Vec<PredicateResult>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum HaltCause {
    #[serde(rename = "expect_failed")]
    ExpectFailed,
    #[serde(rename = "timeout")]
    Timeout,
    #[serde(rename = "spawn_failed")]
    SpawnFailed,
    #[serde(rename = "until_not_met")]
    UntilNotMet,
    #[serde(rename = "loop_exhausted")]
    LoopExhausted,
    #[serde(rename = "budget_exceeded")]
    BudgetExceeded,
    #[serde(rename = "canceled")]
    Canceled,
    #[serde(rename = "backend_rate_limited")]
    BackendRateLimited,
    #[serde(rename = "backend_unauthenticated")]
    BackendUnauthenticated,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JobRecord {
    pub id: String,
    pub status: StatusValue,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cause: Option<HaltCause>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skip: Option<SkipKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lane: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<IndexMap<String, String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outputs: Option<IndexMap<String, String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub iterations: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attempts: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_check: Option<Vec<PredicateResult>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<JobRecordWorkspace>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
    pub steps: Vec<StepRecord>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JobRecordWorkspace {
    pub mode: String,
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tree: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seed: Option<JobRecordWorkspaceSeed>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inherited_from: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub continued: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub adopted_from: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nested: Option<Vec<JobRecordWorkspaceNestedItem>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JobRecordWorkspaceNestedItem {
    pub dir: String,
    pub repo: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JobRecordWorkspaceSeed {
    pub from: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<JobRecordWorkspaceSeedBy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum JobRecordWorkspaceSeedBy {
    #[serde(rename = "copy")]
    Copy,
    #[serde(rename = "anchor")]
    Anchor,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LoopRecord {
    pub id: String,
    pub jobs: Vec<String>,
    pub iterations: i64,
    pub max_iterations: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verdict: Option<LoopVerdict>,
    pub status: StatusValue,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cause: Option<HaltCause>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LoopVerdict {
    #[serde(rename = "done")]
    Done,
    #[serde(rename = "exhausted")]
    Exhausted,
    #[serde(rename = "canceled")]
    Canceled,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PredicateResult {
    pub predicate: String,
    pub passed: bool,
    pub hard: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::serde_util::present")]
    pub expected: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::serde_util::present")]
    pub actual: Option<Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunManifest {
    pub run_id: String,
    pub pipeline: String,
    pub pipeline_file: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pipeline_address: Option<String>,
    pub lock_hash: String,
    pub project_root: String,
    pub workspace: RunManifestWorkspace,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anchor_kind: Option<RunManifestAnchorKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nested_repos: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_commits: Option<IndexMap<String, String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugins: Option<Vec<RunManifestPluginsItem>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resumed_from: Option<String>,
    pub inputs: IndexMap<String, Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env_overrides: Option<IndexMap<String, String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_override: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trigger: Option<RunManifestTrigger>,
    pub git: RunManifestGit,
    pub backends: IndexMap<String, RunManifestBackendsValue>,
    pub started_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<StatusValue>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<Number>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<Number>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub engine: Option<RunManifestEngine>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub executor: Option<RunManifestExecutor>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<RunManifestOwner>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RunManifestAnchorKind {
    #[serde(rename = "git")]
    Git,
    #[serde(rename = "manifest")]
    Manifest,
    #[serde(rename = "composite")]
    Composite,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunManifestBackendsValue {
    pub command: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunManifestEngine {
    pub root: String,
    pub entry: String,
    pub pinned: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RunManifestExecutor {
    #[serde(rename = "node")]
    Node,
    #[serde(rename = "rust")]
    Rust,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunManifestGit {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dirty_hash: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunManifestOwner {
    pub instance: String,
    pub expires_at: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunManifestPluginsItem {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    pub source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub package: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunManifestTrigger {
    pub kind: String,
    pub entry: i64,
    pub cron: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timezone: Option<String>,
    pub moment: String,
    pub catchup: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunManifestWorkspace {
    pub mode: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<RunManifestWorkspaceScope>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trees: Option<Vec<String>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RunManifestWorkspaceScope {
    #[serde(rename = "run")]
    Run,
    #[serde(rename = "job")]
    Job,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunStatus {
    pub run_id: String,
    pub pipeline: String,
    pub lock_hash: String,
    pub status: StatusValue,
    pub workspace: RunStatusWorkspace,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resumed_from: Option<String>,
    pub inputs: IndexMap<String, Value>,
    pub jobs: Vec<JobRecord>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub loops: Option<Vec<LoopRecord>>,
    pub budget: BudgetState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume: Option<RunStatusResume>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wake_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub awaiting: Option<Vec<AwaitingDecision>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restart_from: Option<String>,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunStatusResume {
    pub command: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked_by: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunStatusWorkspace {
    pub mode: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<RunStatusWorkspaceScope>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trees: Option<Vec<String>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RunStatusWorkspaceScope {
    #[serde(rename = "run")]
    Run,
    #[serde(rename = "job")]
    Job,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SkipKind {
    #[serde(rename = "condition")]
    Condition,
    #[serde(rename = "halted")]
    Halted,
    #[serde(rename = "declared")]
    Declared,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum StatusValue {
    #[serde(rename = "pending")]
    Pending,
    #[serde(rename = "running")]
    Running,
    #[serde(rename = "success")]
    Success,
    #[serde(rename = "failed")]
    Failed,
    #[serde(rename = "skipped")]
    Skipped,
    #[serde(rename = "canceled")]
    Canceled,
    #[serde(rename = "budget_exceeded")]
    BudgetExceeded,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StepRecord {
    pub id: String,
    pub index: i64,
    pub kind: StepRecordKind,
    pub key: String,
    pub status: StatusValue,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cause: Option<HaltCause>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    pub attempts: Vec<AttemptRecord>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tree_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tree_before: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anchor_kind: Option<StepRecordAnchorKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anchor_missing: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inputs_fingerprint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inputs_origin: Option<StepRecordInputsOrigin>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed_inputs: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backend_init: Option<IndexMap<String, Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reused_from: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub continued_from: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub script: Option<StepRecordScript>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uses: Option<StepRecordUses>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin_step: Option<StepRecordPluginStep>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision: Option<DecisionRecord>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outputs: Option<IndexMap<String, String>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum StepRecordAnchorKind {
    #[serde(rename = "git")]
    Git,
    #[serde(rename = "manifest")]
    Manifest,
    #[serde(rename = "composite")]
    Composite,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum StepRecordInputsOrigin {
    #[serde(rename = "declared")]
    Declared,
    #[serde(rename = "observed")]
    Observed,
    #[serde(rename = "tree")]
    Tree,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum StepRecordKind {
    #[serde(rename = "agent")]
    Agent,
    #[serde(rename = "run")]
    Run,
    #[serde(rename = "script")]
    Script,
    #[serde(rename = "plugin")]
    Plugin,
    #[serde(rename = "review")]
    Review,
    #[serde(rename = "discuss")]
    Discuss,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StepRecordPluginStep {
    pub name: String,
    pub plugin: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StepRecordScript {
    pub path: String,
    pub layer: StepRecordScriptLayer,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub package: Option<String>,
    pub absolute_path: String,
    pub runner: String,
    pub argv: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum StepRecordScriptLayer {
    #[serde(rename = "project")]
    Project,
    #[serde(rename = "home")]
    Home,
    #[serde(rename = "builtin")]
    Builtin,
    #[serde(rename = "explicit")]
    Explicit,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StepRecordUses {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layer: Option<StepRecordUsesLayer>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub package: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manifest_path: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum StepRecordUsesLayer {
    #[serde(rename = "project")]
    Project,
    #[serde(rename = "home")]
    Home,
    #[serde(rename = "builtin")]
    Builtin,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Usage {
    pub backend: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    pub tokens_in: Option<Number>,
    pub tokens_out: Option<Number>,
    pub cache_read: Option<Number>,
    pub cache_write: Option<Number>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pricing: Option<UsagePricing>,
    pub wallclock_ms: Number,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rate_limits: Option<IndexMap<String, UsageRateLimitsValue>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reported_cost_usd: Option<Number>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_incomplete: Option<True>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_cost_usd: Option<Number>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_usd: Option<Number>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_source: Option<CostSource>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peak_prefix_tokens: Option<Number>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UsageAttemptReport {
    pub attempt: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job_attempt: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub participant: Option<String>,
    pub backend: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    pub billable_tokens: Number,
    pub wallclock_ms: Number,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_usd: Option<Number>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_source: Option<CostSource>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_incomplete: Option<True>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peak_prefix_tokens: Option<Number>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UsagePricing {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service_tier: Option<UsagePricingServiceTier>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_tokens: Option<Number>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_ttl: Option<UsagePricingCacheTtl>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_scope: Option<UsagePricingInputScope>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requested_service_tier: Option<UsagePricingRequestedServiceTier>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum UsagePricingCacheTtl {
    #[serde(rename = "30m")]
    V30m,
    #[serde(rename = "12h")]
    V12h,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum UsagePricingInputScope {
    #[serde(rename = "request")]
    Request,
    #[serde(rename = "turn")]
    Turn,
    #[serde(rename = "thread_or_turn")]
    ThreadOrTurn,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum UsagePricingRequestedServiceTier {
    #[serde(rename = "standard")]
    Standard,
    #[serde(rename = "fast")]
    Fast,
    #[serde(rename = "flex")]
    Flex,
    #[serde(rename = "batch")]
    Batch,
    #[serde(rename = "ultrafast")]
    Ultrafast,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum UsagePricingServiceTier {
    #[serde(rename = "standard")]
    Standard,
    #[serde(rename = "fast")]
    Fast,
    #[serde(rename = "flex")]
    Flex,
    #[serde(rename = "batch")]
    Batch,
    #[serde(rename = "ultrafast")]
    Ultrafast,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UsageRateLimitsValue {
    pub used_pct: Number,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resets_at: Option<Number>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UsageRecord {
    pub format: i64,
    pub project: UsageRecordProject,
    pub pipeline: UsageRecordPipeline,
    pub run_id: String,
    pub started_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<String>,
    pub status: StatusValue,
    pub total: UsageRecordTotal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_catalog_as_of: Option<String>,
    pub unreported: Vec<String>,
    pub cost_unreported_attempts: i64,
    pub models: IndexMap<String, UsageStoreModelSlice>,
    pub jobs: IndexMap<String, UsageStoreJobSlice>,
    /// Поля, которых эта версия не знает: запись снисходительна и сохраняет их.
    #[serde(flatten)]
    pub rest: IndexMap<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UsageRecordPipeline {
    pub name: String,
    pub file: String,
    /// Поля, которых эта версия не знает: запись снисходительна и сохраняет их.
    #[serde(flatten)]
    pub rest: IndexMap<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UsageRecordProject {
    pub key: String,
    pub path: String,
    /// Поля, которых эта версия не знает: запись снисходительна и сохраняет их.
    #[serde(flatten)]
    pub rest: IndexMap<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UsageRecordTotal {
    pub tokens_in: Number,
    pub tokens_out: Number,
    pub cache_read: Number,
    pub cache_write: Number,
    pub billable_tokens: Number,
    pub wallclock_ms: Number,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_usd: Option<Number>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_source: Option<CostSource>,
    /// Поля, которых эта версия не знает: запись снисходительна и сохраняет их.
    #[serde(flatten)]
    pub rest: IndexMap<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UsageReport {
    pub run_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub partial: Option<bool>,
    pub total: UsageReportTotal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_catalog_as_of: Option<String>,
    pub unreported: Vec<String>,
    pub jobs: IndexMap<String, UsageReportJobsValue>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UsageReportJobsValue {
    pub billable_tokens: Number,
    pub wallclock_ms: Number,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_usd: Option<Number>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_source: Option<CostSource>,
    pub steps: IndexMap<String, UsageReportJobsValueStepsValue>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UsageReportJobsValueStepsValue {
    pub billable_tokens: Number,
    pub wallclock_ms: Number,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_usd: Option<Number>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_source: Option<CostSource>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peak_prefix_tokens: Option<Number>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub participants: Option<IndexMap<String, UsageReportJobsValueStepsValueParticipantsValue>>,
    #[serde(deserialize_with = "crate::serde_util::list_or_count")]
    pub attempts: Vec<UsageAttemptReport>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UsageReportJobsValueStepsValueParticipantsValue {
    pub billable_tokens: Number,
    pub wallclock_ms: Number,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_usd: Option<Number>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_source: Option<CostSource>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UsageReportTotal {
    pub tokens_in: Number,
    pub tokens_out: Number,
    pub cache_read: Number,
    pub cache_write: Number,
    pub billable_tokens: Number,
    pub wallclock_ms: Number,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_usd: Option<Number>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_source: Option<CostSource>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UsageStoreJobSlice {
    pub billable_tokens: Number,
    pub wallclock_ms: Number,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_usd: Option<Number>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_source: Option<CostSource>,
    pub steps: IndexMap<String, UsageStoreStepSlice>,
    /// Поля, которых эта версия не знает: запись снисходительна и сохраняет их.
    #[serde(flatten)]
    pub rest: IndexMap<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UsageStoreModelSlice {
    pub billable_tokens: Number,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_usd: Option<Number>,
    /// Поля, которых эта версия не знает: запись снисходительна и сохраняет их.
    #[serde(flatten)]
    pub rest: IndexMap<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UsageStoreStepSlice {
    pub billable_tokens: Number,
    pub wallclock_ms: Number,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_usd: Option<Number>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_source: Option<CostSource>,
    /// Поля, которых эта версия не знает: запись снисходительна и сохраняет их.
    #[serde(flatten)]
    pub rest: IndexMap<String, Value>,
}
