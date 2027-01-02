//! Shared declarative policy, protocol, transition, decision, event, resource, and config tables
//! for `mini-daemon`, strictly conforming to AppSDK Table Taxonomy & Canonical Row Standard v1.
//!
//! Uses only the closed 10 canonical `@table:*` names and standard generic rows:
//! `TransitionRow`, `EnabledOpRow`, `FlagRow`, `RangeBucketRow`, `RetryBackoffRow`,
//! `PrefixRouteRow`, `AliasRow`, and fixed-column `PermissionRow`, `RuntimeEventRow`,
//! `ResourceLockRow`, `ConfigSchemaRow`.

pub use crate::entities::*;
pub use crate::tables_board_ticket::*;
pub use crate::tables_dispatch::*;
pub use crate::tunables_sse::*;

use crate::sidecar_proto::{PluginLifecycleStatus, UpgradeStatus};
use pipeline_runtime::operators::{
    flag_lut::{FlagRow, ANY, IS, NOT},
    fsm::{EnabledOpRow, TransitionRow},
    identity::AliasRow,
    lut::RangeBucketRow,
    parse_gate::PrefixRouteRow,
    timer::RetryBackoffRow,
};
use serde::{Deserialize, Serialize};

// ---------------------------------------------------------------------------
// 1. @table:permissions (fixed 5 columns: actor, channel, target, effect, guard)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PermissionRow {
    pub actor: &'static str,
    pub channel: &'static str,
    pub target: &'static str,
    pub effect: &'static str,
    pub guard: &'static str,
}

// @table:permissions id=mini_config.permission_matrix
pub const PERMISSION_MATRIX: &[PermissionRow] = &[
    PermissionRow { actor: "human", channel: "http", target: "api.op", effect: "allow", guard: "valid_entity_scope" },
    PermissionRow { actor: "human", channel: "http", target: "api.query", effect: "allow", guard: "readonly_view" },
    PermissionRow { actor: "human", channel: "http", target: "plugin.promote", effect: "allow", guard: "rehearsal_receipt_passed" },
    PermissionRow { actor: "human", channel: "http", target: "plugin.rollback", effect: "allow", guard: "lkg_available" },
    PermissionRow { actor: "human", channel: "cli", target: "daemon.stage", effect: "allow", guard: "semver_compat" },
    PermissionRow { actor: "ceo", channel: "tool", target: "swarm.spawn", effect: "allow", guard: "explicit_or_ceo_target" },
    PermissionRow { actor: "explicit", channel: "tool", target: "swarm.spawn", effect: "allow", guard: "project_scoped" },
    PermissionRow { actor: "explicit", channel: "tool", target: "ask.user", effect: "allow", guard: "active_ceo_node" },
    PermissionRow { actor: "worker", channel: "tool", target: "write_file", effect: "allow", guard: "workspace_sandbox" },
    PermissionRow { actor: "worker", channel: "tool", target: "exec_command", effect: "allow", guard: "host_safety_guard" },
    PermissionRow { actor: "reviewer", channel: "tool", target: "read_file", effect: "allow", guard: "readonly_sandbox" },
    PermissionRow { actor: "reviewer", channel: "tool", target: "write_file", effect: "deny", guard: "readonly_role" },
    PermissionRow { actor: "memory", channel: "tool", target: "exec_command", effect: "deny", guard: "offline_readonly_isolation" },
    PermissionRow { actor: "external", channel: "http", target: "agent.implicit", effect: "deny", guard: "external_addressable_boundary" },
];

// ---------------------------------------------------------------------------
// 2. @table:transitions (Task, Plugin, Upgrade, Bug, Ticket, Design FSMs)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskEvent {
    Enqueue,
    Dispatch,
    YieldWait,
    EscalateBlock,
    SubmitReview,
    Resume,
    Complete,
    Stop,
    Fail,
    Reopen,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskAction {
    PersistWal,
    AcquireLease,
    ReleaseLease,
    CommitCheckpoint,
    EmitSse,
    Quarantine,
}

// @table:transitions id=mini_config.task_fsm initial=Created terminal=Succeeded,Stopped,Failed
pub const TASK_TRANSITIONS: &[TransitionRow<TaskStatus, TaskEvent, TaskAction>] = &[
    TransitionRow { from: TaskStatus::Created, on: TaskEvent::Enqueue, to: TaskStatus::Queued, action: TaskAction::PersistWal },
    TransitionRow { from: TaskStatus::Created, on: TaskEvent::YieldWait, to: TaskStatus::Waiting, action: TaskAction::CommitCheckpoint },
    TransitionRow { from: TaskStatus::Created, on: TaskEvent::Resume, to: TaskStatus::Queued, action: TaskAction::PersistWal },
    TransitionRow { from: TaskStatus::Created, on: TaskEvent::EscalateBlock, to: TaskStatus::Blocked, action: TaskAction::Quarantine },
    TransitionRow { from: TaskStatus::Created, on: TaskEvent::Stop, to: TaskStatus::Stopped, action: TaskAction::ReleaseLease },
    TransitionRow { from: TaskStatus::Queued, on: TaskEvent::Dispatch, to: TaskStatus::Running, action: TaskAction::AcquireLease },
    TransitionRow { from: TaskStatus::Queued, on: TaskEvent::YieldWait, to: TaskStatus::Waiting, action: TaskAction::CommitCheckpoint },
    TransitionRow { from: TaskStatus::Queued, on: TaskEvent::Resume, to: TaskStatus::Queued, action: TaskAction::PersistWal },
    TransitionRow { from: TaskStatus::Queued, on: TaskEvent::EscalateBlock, to: TaskStatus::Blocked, action: TaskAction::Quarantine },
    TransitionRow { from: TaskStatus::Queued, on: TaskEvent::Stop, to: TaskStatus::Stopped, action: TaskAction::ReleaseLease },
    TransitionRow { from: TaskStatus::Running, on: TaskEvent::YieldWait, to: TaskStatus::Waiting, action: TaskAction::CommitCheckpoint },
    TransitionRow { from: TaskStatus::Running, on: TaskEvent::EscalateBlock, to: TaskStatus::Blocked, action: TaskAction::CommitCheckpoint },
    TransitionRow { from: TaskStatus::Running, on: TaskEvent::SubmitReview, to: TaskStatus::ReadyForReview, action: TaskAction::CommitCheckpoint },
    TransitionRow { from: TaskStatus::Running, on: TaskEvent::Resume, to: TaskStatus::Queued, action: TaskAction::CommitCheckpoint },
    TransitionRow { from: TaskStatus::Running, on: TaskEvent::Complete, to: TaskStatus::Succeeded, action: TaskAction::ReleaseLease },
    TransitionRow { from: TaskStatus::Running, on: TaskEvent::Stop, to: TaskStatus::Stopped, action: TaskAction::CommitCheckpoint },
    TransitionRow { from: TaskStatus::Running, on: TaskEvent::Fail, to: TaskStatus::Failed, action: TaskAction::Quarantine },
    TransitionRow { from: TaskStatus::Waiting, on: TaskEvent::YieldWait, to: TaskStatus::Waiting, action: TaskAction::CommitCheckpoint },
    TransitionRow { from: TaskStatus::Waiting, on: TaskEvent::EscalateBlock, to: TaskStatus::Blocked, action: TaskAction::Quarantine },
    TransitionRow { from: TaskStatus::Waiting, on: TaskEvent::Resume, to: TaskStatus::Queued, action: TaskAction::PersistWal },
    TransitionRow { from: TaskStatus::Waiting, on: TaskEvent::Stop, to: TaskStatus::Stopped, action: TaskAction::ReleaseLease },
    TransitionRow { from: TaskStatus::Blocked, on: TaskEvent::EscalateBlock, to: TaskStatus::Blocked, action: TaskAction::Quarantine },
    TransitionRow { from: TaskStatus::Blocked, on: TaskEvent::Resume, to: TaskStatus::Queued, action: TaskAction::PersistWal },
    TransitionRow { from: TaskStatus::Blocked, on: TaskEvent::Stop, to: TaskStatus::Stopped, action: TaskAction::ReleaseLease },
    TransitionRow { from: TaskStatus::ReadyForReview, on: TaskEvent::Complete, to: TaskStatus::Succeeded, action: TaskAction::ReleaseLease },
    TransitionRow { from: TaskStatus::ReadyForReview, on: TaskEvent::Resume, to: TaskStatus::Queued, action: TaskAction::PersistWal },
    TransitionRow { from: TaskStatus::ReadyForReview, on: TaskEvent::EscalateBlock, to: TaskStatus::Blocked, action: TaskAction::Quarantine },
    TransitionRow { from: TaskStatus::ReadyForReview, on: TaskEvent::Stop, to: TaskStatus::Stopped, action: TaskAction::ReleaseLease },
    TransitionRow { from: TaskStatus::Succeeded, on: TaskEvent::Reopen, to: TaskStatus::Queued, action: TaskAction::PersistWal },
    TransitionRow { from: TaskStatus::Stopped, on: TaskEvent::Reopen, to: TaskStatus::Queued, action: TaskAction::PersistWal },
    TransitionRow { from: TaskStatus::Stopped, on: TaskEvent::Resume, to: TaskStatus::Queued, action: TaskAction::PersistWal },
    TransitionRow { from: TaskStatus::Stopped, on: TaskEvent::Stop, to: TaskStatus::Stopped, action: TaskAction::ReleaseLease },
    TransitionRow { from: TaskStatus::Failed, on: TaskEvent::Reopen, to: TaskStatus::Queued, action: TaskAction::PersistWal },
];

/// Derived enabled-operation projection paired with `TASK_TRANSITIONS`.
pub const TASK_ENABLED_OPS: &[EnabledOpRow<TaskStatus, TaskEvent>] = &[
    EnabledOpRow { op: TaskEvent::Enqueue, allowed_states: &[TaskStatus::Created], disabled_reason: "TASK_NOT_CREATED" },
    EnabledOpRow { op: TaskEvent::Dispatch, allowed_states: &[TaskStatus::Queued], disabled_reason: "TASK_NOT_QUEUED" },
    EnabledOpRow { op: TaskEvent::Resume, allowed_states: &[TaskStatus::Waiting, TaskStatus::Blocked, TaskStatus::ReadyForReview], disabled_reason: "TASK_NOT_RESUMABLE" },
    EnabledOpRow { op: TaskEvent::Stop, allowed_states: &[TaskStatus::Queued, TaskStatus::Running, TaskStatus::Waiting, TaskStatus::Blocked], disabled_reason: "TASK_ALREADY_TERMINAL" },
    EnabledOpRow { op: TaskEvent::Reopen, allowed_states: &[TaskStatus::Stopped, TaskStatus::Failed], disabled_reason: "TASK_NOT_REOPENABLE" },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginEvent {
    Stage,
    StartRehearsal,
    RehearsalPassed,
    BeginDrain,
    SwapToObserving,
    MarkLkg,
    Rollback,
    Quarantine,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginAction {
    SpawnRehearsalSidecar,
    RecordReceipt,
    DrainOldSlot,
    ActivateNewSlot,
    SealLkg,
    RestoreLkg,
    IsolateFaulty,
}

// @table:transitions id=mini_config.plugin_fsm initial=Staged terminal=Lkg,RolledBack,Quarantined
pub const PLUGIN_TRANSITIONS: &[TransitionRow<PluginLifecycleStatus, PluginEvent, PluginAction>] = &[
    TransitionRow { from: PluginLifecycleStatus::Staged, on: PluginEvent::Stage, to: PluginLifecycleStatus::Staged, action: PluginAction::RecordReceipt },
    TransitionRow { from: PluginLifecycleStatus::Staged, on: PluginEvent::StartRehearsal, to: PluginLifecycleStatus::Rehearsing, action: PluginAction::SpawnRehearsalSidecar },
    TransitionRow { from: PluginLifecycleStatus::Staged, on: PluginEvent::SwapToObserving, to: PluginLifecycleStatus::Observing, action: PluginAction::ActivateNewSlot },
    TransitionRow { from: PluginLifecycleStatus::Staged, on: PluginEvent::Rollback, to: PluginLifecycleStatus::RolledBack, action: PluginAction::RestoreLkg },
    TransitionRow { from: PluginLifecycleStatus::Rehearsing, on: PluginEvent::Stage, to: PluginLifecycleStatus::Staged, action: PluginAction::RecordReceipt },
    TransitionRow { from: PluginLifecycleStatus::Rehearsing, on: PluginEvent::RehearsalPassed, to: PluginLifecycleStatus::ReadyToPromote, action: PluginAction::RecordReceipt },
    TransitionRow { from: PluginLifecycleStatus::Rehearsing, on: PluginEvent::Quarantine, to: PluginLifecycleStatus::Quarantined, action: PluginAction::IsolateFaulty },
    TransitionRow { from: PluginLifecycleStatus::ReadyToPromote, on: PluginEvent::Stage, to: PluginLifecycleStatus::Staged, action: PluginAction::RecordReceipt },
    TransitionRow { from: PluginLifecycleStatus::ReadyToPromote, on: PluginEvent::BeginDrain, to: PluginLifecycleStatus::Draining, action: PluginAction::DrainOldSlot },
    TransitionRow { from: PluginLifecycleStatus::ReadyToPromote, on: PluginEvent::SwapToObserving, to: PluginLifecycleStatus::Observing, action: PluginAction::ActivateNewSlot },
    TransitionRow { from: PluginLifecycleStatus::ReadyToPromote, on: PluginEvent::Rollback, to: PluginLifecycleStatus::RolledBack, action: PluginAction::RestoreLkg },
    TransitionRow { from: PluginLifecycleStatus::Draining, on: PluginEvent::Stage, to: PluginLifecycleStatus::Staged, action: PluginAction::RecordReceipt },
    TransitionRow { from: PluginLifecycleStatus::Draining, on: PluginEvent::SwapToObserving, to: PluginLifecycleStatus::Observing, action: PluginAction::ActivateNewSlot },
    TransitionRow { from: PluginLifecycleStatus::Draining, on: PluginEvent::Rollback, to: PluginLifecycleStatus::RolledBack, action: PluginAction::RestoreLkg },
    TransitionRow { from: PluginLifecycleStatus::Observing, on: PluginEvent::Stage, to: PluginLifecycleStatus::Staged, action: PluginAction::RecordReceipt },
    TransitionRow { from: PluginLifecycleStatus::Observing, on: PluginEvent::SwapToObserving, to: PluginLifecycleStatus::Observing, action: PluginAction::ActivateNewSlot },
    TransitionRow { from: PluginLifecycleStatus::Observing, on: PluginEvent::MarkLkg, to: PluginLifecycleStatus::Lkg, action: PluginAction::SealLkg },
    TransitionRow { from: PluginLifecycleStatus::Observing, on: PluginEvent::Rollback, to: PluginLifecycleStatus::RolledBack, action: PluginAction::RestoreLkg },
    TransitionRow { from: PluginLifecycleStatus::Lkg, on: PluginEvent::BeginDrain, to: PluginLifecycleStatus::Draining, action: PluginAction::DrainOldSlot },
    TransitionRow { from: PluginLifecycleStatus::Lkg, on: PluginEvent::SwapToObserving, to: PluginLifecycleStatus::Observing, action: PluginAction::ActivateNewSlot },
    TransitionRow { from: PluginLifecycleStatus::Lkg, on: PluginEvent::Rollback, to: PluginLifecycleStatus::RolledBack, action: PluginAction::RestoreLkg },
    TransitionRow { from: PluginLifecycleStatus::Lkg, on: PluginEvent::Stage, to: PluginLifecycleStatus::Staged, action: PluginAction::RecordReceipt },
    TransitionRow { from: PluginLifecycleStatus::RolledBack, on: PluginEvent::Stage, to: PluginLifecycleStatus::Staged, action: PluginAction::RecordReceipt },
    TransitionRow { from: PluginLifecycleStatus::RolledBack, on: PluginEvent::SwapToObserving, to: PluginLifecycleStatus::Observing, action: PluginAction::ActivateNewSlot },
    TransitionRow { from: PluginLifecycleStatus::RolledBack, on: PluginEvent::Rollback, to: PluginLifecycleStatus::RolledBack, action: PluginAction::RestoreLkg },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpgradeEvent {
    Approve,
    StartWork,
    PassRehearsal,
    Complete,
    Reject,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpgradeAction {
    PersistInbox,
    NotifyWorker,
    BindReceipt,
    FinalizeUpgrade,
    CloseRejected,
}

// @table:transitions id=mini_config.upgrade_fsm initial=PendingApproval terminal=Completed,Rejected
pub const UPGRADE_TRANSITIONS: &[TransitionRow<UpgradeStatus, UpgradeEvent, UpgradeAction>] = &[
    TransitionRow { from: UpgradeStatus::PendingApproval, on: UpgradeEvent::Approve, to: UpgradeStatus::Approved, action: UpgradeAction::PersistInbox },
    TransitionRow { from: UpgradeStatus::PendingApproval, on: UpgradeEvent::Reject, to: UpgradeStatus::Rejected, action: UpgradeAction::CloseRejected },
    TransitionRow { from: UpgradeStatus::Approved, on: UpgradeEvent::StartWork, to: UpgradeStatus::InProgress, action: UpgradeAction::NotifyWorker },
    TransitionRow { from: UpgradeStatus::InProgress, on: UpgradeEvent::PassRehearsal, to: UpgradeStatus::RehearsalPassed, action: UpgradeAction::BindReceipt },
    TransitionRow { from: UpgradeStatus::RehearsalPassed, on: UpgradeEvent::Complete, to: UpgradeStatus::Completed, action: UpgradeAction::FinalizeUpgrade },
    TransitionRow { from: UpgradeStatus::InProgress, on: UpgradeEvent::Reject, to: UpgradeStatus::Rejected, action: UpgradeAction::CloseRejected },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BugEvent {
    StartFix,
    Resolve,
    Close,
    Reopen,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LedgerAction {
    AppendLedger,
}

// @table:transitions id=mini_config.bug_fsm initial=Open terminal=Closed
pub const BUG_TRANSITIONS: &[TransitionRow<BugStatus, BugEvent, LedgerAction>] = &[
    TransitionRow { from: BugStatus::Open, on: BugEvent::StartFix, to: BugStatus::InProgress, action: LedgerAction::AppendLedger },
    TransitionRow { from: BugStatus::Open, on: BugEvent::Resolve, to: BugStatus::Resolved, action: LedgerAction::AppendLedger },
    TransitionRow { from: BugStatus::Open, on: BugEvent::Close, to: BugStatus::Closed, action: LedgerAction::AppendLedger },
    TransitionRow { from: BugStatus::InProgress, on: BugEvent::StartFix, to: BugStatus::InProgress, action: LedgerAction::AppendLedger },
    TransitionRow { from: BugStatus::InProgress, on: BugEvent::Resolve, to: BugStatus::Resolved, action: LedgerAction::AppendLedger },
    TransitionRow { from: BugStatus::InProgress, on: BugEvent::Close, to: BugStatus::Closed, action: LedgerAction::AppendLedger },
    TransitionRow { from: BugStatus::Resolved, on: BugEvent::Resolve, to: BugStatus::Resolved, action: LedgerAction::AppendLedger },
    TransitionRow { from: BugStatus::Resolved, on: BugEvent::Close, to: BugStatus::Closed, action: LedgerAction::AppendLedger },
    TransitionRow { from: BugStatus::Resolved, on: BugEvent::Reopen, to: BugStatus::Reopened, action: LedgerAction::AppendLedger },
    TransitionRow { from: BugStatus::Closed, on: BugEvent::Close, to: BugStatus::Closed, action: LedgerAction::AppendLedger },
    TransitionRow { from: BugStatus::Closed, on: BugEvent::Reopen, to: BugStatus::Reopened, action: LedgerAction::AppendLedger },
    TransitionRow { from: BugStatus::Reopened, on: BugEvent::Reopen, to: BugStatus::Reopened, action: LedgerAction::AppendLedger },
    TransitionRow { from: BugStatus::Reopened, on: BugEvent::StartFix, to: BugStatus::InProgress, action: LedgerAction::AppendLedger },
    TransitionRow { from: BugStatus::Reopened, on: BugEvent::Resolve, to: BugStatus::Resolved, action: LedgerAction::AppendLedger },
    TransitionRow { from: BugStatus::Reopened, on: BugEvent::Close, to: BugStatus::Closed, action: LedgerAction::AppendLedger },
];

// `TicketEvent` and `TICKET_TRANSITIONS` live in `tables_board_ticket.rs` and are re-exported above.

// ---------------------------------------------------------------------------
// 3. @table:decisions (FlagRow, RangeBucketRow, RetryBackoffRow ONLY)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PromotionDecision {
    AutoPromote,
    RequireHumanApproval,
    RejectMissingReceipt,
    RejectFailedChecks,
}

/// Boolean fact vector: `[has_receipt, checks_passed, is_low_risk, has_human_approval]`.
// @table:decisions id=mini_config.plugin_promotion hit=unique object=DynamicPlugin
pub const PLUGIN_PROMOTION_FLAGS: &[FlagRow<PromotionDecision, 4>] = &[
    FlagRow { when: [NOT, ANY, ANY, ANY], out: PromotionDecision::RejectMissingReceipt },
    FlagRow { when: [IS, NOT, ANY, ANY], out: PromotionDecision::RejectFailedChecks },
    FlagRow { when: [IS, IS, IS, ANY], out: PromotionDecision::AutoPromote },
    FlagRow { when: [IS, IS, NOT, IS], out: PromotionDecision::AutoPromote },
    FlagRow { when: [IS, IS, NOT, NOT], out: PromotionDecision::RequireHumanApproval },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContextPressureBand {
    Normal,
    SuggestCompact,
    UrgentCompact,
    RotateCheckpoint,
}

/// Context window utilization percent `[0, 100+)` bucketed into compaction actions.
// @table:decisions id=mini_config.context_pressure hit=unique object=Turn
pub const CONTEXT_PRESSURE_BUCKETS: &[RangeBucketRow<u8, ContextPressureBand>] = &[
    RangeBucketRow { min_incl: Some(0), max_excl: Some(50), out: ContextPressureBand::Normal },
    RangeBucketRow { min_incl: Some(50), max_excl: Some(67), out: ContextPressureBand::SuggestCompact },
    RangeBucketRow { min_incl: Some(67), max_excl: Some(80), out: ContextPressureBand::UrgentCompact },
    RangeBucketRow { min_incl: Some(80), max_excl: None, out: ContextPressureBand::RotateCheckpoint },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RetryDecisionAction {
    RetrySameBackend,
    FailoverBackend,
    QuarantineTask,
}

/// Bounded transient retry policy (max 10 attempts, zero wall-clock kill).
// @table:decisions id=mini_config.transient_retry hit=unique object=Turn
pub const TRANSIENT_RETRY_BACKOFF: &[RetryBackoffRow<RetryDecisionAction>] = &[
    RetryBackoffRow {
        min_attempt: 1,
        max_attempt: Some(3),
        action: RetryDecisionAction::RetrySameBackend,
        base_delay_ms: 500,
        multiplier_num: 2,
        multiplier_den: 1,
        max_delay_ms: 4_000,
    },
    RetryBackoffRow {
        min_attempt: 4,
        max_attempt: Some(10),
        action: RetryDecisionAction::FailoverBackend,
        base_delay_ms: 1_000,
        multiplier_num: 2,
        multiplier_den: 1,
        max_delay_ms: 15_000,
    },
    RetryBackoffRow {
        min_attempt: 11,
        max_attempt: None,
        action: RetryDecisionAction::QuarantineTask,
        base_delay_ms: 0,
        multiplier_num: 1,
        multiplier_den: 1,
        max_delay_ms: 0,
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BootTaskDisposition {
    KeepTerminal,
    QuarantinePoisonPill,
    PauseForStartupStorm,
    RequeueHealthy,
    KeepWaitingHuman,
}

/// Boolean fact vector: `[is_terminal, exceeds_poison_threshold, startup_storm, waiting_human]`.
// @table:decisions id=mini_config.boot_recovery_disposition hit=unique object=Task
pub const BOOT_RECOVERY_FLAGS: &[FlagRow<BootTaskDisposition, 4>] = &[
    FlagRow { when: [IS, ANY, ANY, ANY], out: BootTaskDisposition::KeepTerminal },
    FlagRow { when: [NOT, IS, ANY, ANY], out: BootTaskDisposition::QuarantinePoisonPill },
    FlagRow { when: [NOT, NOT, IS, ANY], out: BootTaskDisposition::PauseForStartupStorm },
    FlagRow { when: [NOT, NOT, NOT, IS], out: BootTaskDisposition::KeepWaitingHuman },
    FlagRow { when: [NOT, NOT, NOT, NOT], out: BootTaskDisposition::RequeueHealthy },
];

// ---------------------------------------------------------------------------
// 4. @table:protocols (HTTP routes, CLI commands, 21 tool-schema-v2, prefixes, aliases)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SidecarPrefixTarget {
    PluginLifecycle,
    BackendExecution,
    EdgeGateway,
    ToolExecution,
    PatrolSchedule,
}

// @table:decisions id=mini_config.sidecar_method_prefix object=SidecarMethod
pub const SIDECAR_METHOD_PREFIXES: &[PrefixRouteRow<SidecarPrefixTarget>] = &[
    PrefixRouteRow { prefix: b"plugin.", action: SidecarPrefixTarget::PluginLifecycle },
    PrefixRouteRow { prefix: b"backend.", action: SidecarPrefixTarget::BackendExecution },
    PrefixRouteRow { prefix: b"gateway.", action: SidecarPrefixTarget::EdgeGateway },
    PrefixRouteRow { prefix: b"tool.", action: SidecarPrefixTarget::ToolExecution },
    PrefixRouteRow { prefix: b"patrol.", action: SidecarPrefixTarget::PatrolSchedule },
];

// @table:decisions id=mini_config.entity_aliases object=EntityAlias
pub const ENTITY_ALIASES: &[AliasRow] = &[
    AliasRow { alias: "tasks", canonical: "task" },
    AliasRow { alias: "sessions", canonical: "session" },
    AliasRow { alias: "bugs", canonical: "bug" },
    AliasRow { alias: "features", canonical: "bug" },
    AliasRow { alias: "tickets", canonical: "ticket" },
    AliasRow { alias: "boards", canonical: "board" },
    AliasRow { alias: "designs", canonical: "design" },
    AliasRow { alias: "memories", canonical: "memory" },
];

// HTTP_ROUTE_MANIFEST moved to `tables_dispatch.rs` and re-exported above for 1-to-1 legacy parity.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CliCommandSpec {
    pub command: &'static str,
    pub subcommand: &'static str,
    pub canonical_op: &'static str,
    pub summary: &'static str,
}

// @table:protocols id=mini_config.cli_commands direction=req_in
pub const CLI_COMMAND_MANIFEST: &[CliCommandSpec] = &[
    CliCommandSpec { command: "mini-daemon", subcommand: "serve", canonical_op: "daemon.serve", summary: "Run HTTP/SSE zero-logic kernel daemon" },
    CliCommandSpec { command: "mini-daemon", subcommand: "health", canonical_op: "system.health", summary: "Query daemon health and active plugin slots" },
    CliCommandSpec { command: "mini-daemon", subcommand: "compact", canonical_op: "store.compact", summary: "Pack cold WAL archives into indexed packs" },
    CliCommandSpec { command: "mini-daemon", subcommand: "plugin-stage", canonical_op: "plugin.stage", summary: "Stage a candidate Sidecar or Wasm plugin version" },
    CliCommandSpec { command: "mini-daemon", subcommand: "plugin-promote", canonical_op: "plugin.promote", summary: "Drain old slot and promote rehearsed plugin version" },
    CliCommandSpec { command: "mini-daemon", subcommand: "plugin-rollback", canonical_op: "plugin.rollback", summary: "Immediately restore LKG plugin version" },
    CliCommandSpec { command: "mini-daemon", subcommand: "reload", canonical_op: "declarative.reload", summary: "Hot-reload ~/.humanagent/declarative/ bundle via ArcSwap" },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ToolSchemaV2Spec {
    pub name: &'static str,
    pub group: &'static str,
    pub exec_class: &'static str,
    pub plugin_route: &'static str,
    pub ends_turn: bool,
    pub summary: &'static str,
}

/// Canonical 21 `tool-schema-v2` direct primitives (zero `vdag.exec`, `edge.op`, or `tool.help`).
// @table:protocols id=mini_config.tool_schema_v2 direction=req_in
pub const TOOL_SCHEMA_V2_MANIFEST: &[ToolSchemaV2Spec] = &[
    ToolSchemaV2Spec { name: "tool.call", group: "core", exec_class: "mutating", plugin_route: "kernel.dispatch", ends_turn: false, summary: "Controlled bridge for authorized cold plugin tools" },
    ToolSchemaV2Spec { name: "read_file", group: "workspace", exec_class: "readonly", plugin_route: "kernel.fs", ends_turn: false, summary: "Read UTF-8 text file inside sandbox" },
    ToolSchemaV2Spec { name: "read_image", group: "workspace", exec_class: "readonly", plugin_route: "kernel.fs", ends_turn: false, summary: "Read local image bytes once for next model turn" },
    ToolSchemaV2Spec { name: "write_file", group: "workspace", exec_class: "mutating", plugin_route: "kernel.fs", ends_turn: false, summary: "Write workspace file atomically" },
    ToolSchemaV2Spec { name: "edit_file", group: "workspace", exec_class: "mutating", plugin_route: "kernel.fs", ends_turn: false, summary: "Replace exact text slice in workspace file" },
    ToolSchemaV2Spec { name: "exec_command", group: "workspace", exec_class: "mutating", plugin_route: "kernel.exec", ends_turn: false, summary: "Run bounded shell command under host safety guard" },
    ToolSchemaV2Spec { name: "swarm.spawn", group: "swarm", exec_class: "mutating", plugin_route: "kernel.entity", ends_turn: false, summary: "Spawn child task or worker agent" },
    ToolSchemaV2Spec { name: "swarm.send", group: "swarm", exec_class: "mutating", plugin_route: "kernel.entity", ends_turn: false, summary: "Send message or steer signal to task/agent" },
    ToolSchemaV2Spec { name: "swarm.stop", group: "swarm", exec_class: "mutating", plugin_route: "kernel.entity", ends_turn: false, summary: "Stop live task and commit closeout checkpoint" },
    ToolSchemaV2Spec { name: "ask.user", group: "approval", exec_class: "mutating", plugin_route: "kernel.hitl", ends_turn: true, summary: "Explicit passive HITL question pausing turn" },
    ToolSchemaV2Spec { name: "user.reply", group: "approval", exec_class: "mutating", plugin_route: "kernel.hitl", ends_turn: false, summary: "Deliver concise progress reply to human user" },
    ToolSchemaV2Spec { name: "user.present", group: "approval", exec_class: "mutating", plugin_route: "kernel.hitl", ends_turn: false, summary: "Present structured artifact or report to user" },
    ToolSchemaV2Spec { name: "turn.end", group: "core", exec_class: "mutating", plugin_route: "kernel.turn", ends_turn: true, summary: "Conclude current reasoning turn and persist summary" },
    ToolSchemaV2Spec { name: "fs.op", group: "workspace", exec_class: "mutating", plugin_route: "kernel.fs", ends_turn: false, summary: "Unified filesystem inspection and listing operator" },
    ToolSchemaV2Spec { name: "code.op", group: "code", exec_class: "readonly", plugin_route: "plugin.code", ends_turn: false, summary: "Code symbol search, references, and AST query" },
    ToolSchemaV2Spec { name: "exec.op", group: "workspace", exec_class: "mutating", plugin_route: "plugin-zterm", ends_turn: false, summary: "Managed or remote command execution via zterm" },
    ToolSchemaV2Spec { name: "swarm.op", group: "swarm", exec_class: "mutating", plugin_route: "kernel.entity", ends_turn: false, summary: "Swarm board and topology query/mutation" },
    ToolSchemaV2Spec { name: "task.op", group: "task", exec_class: "mutating", plugin_route: "kernel.entity", ends_turn: false, summary: "Task status, plan, and lease transition operator" },
    ToolSchemaV2Spec { name: "checkpoint.op", group: "checkpoint", exec_class: "mutating", plugin_route: "kernel.store", ends_turn: false, summary: "Save, load, and inspect task checkpoints" },
    ToolSchemaV2Spec { name: "ledger.op", group: "ledger", exec_class: "mutating", plugin_route: "kernel.store", ends_turn: false, summary: "Unified Bug and Ticket ledger operations" },
    ToolSchemaV2Spec { name: "schedule.op", group: "patrol", exec_class: "mutating", plugin_route: "plugin-patrol", ends_turn: false, summary: "Timer, patrol job, and subscription scheduling" },
];

// ---------------------------------------------------------------------------
// 5. @table:events (fixed 7 columns)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RuntimeEventRow {
    pub event: &'static str,
    pub mode: &'static str,
    pub producer: &'static str,
    pub consumer: &'static str,
    pub target_op: &'static str,
    pub coalesce: &'static str,
    pub on_failure: &'static str,
}

// @table:events id=mini_config.runtime_events
pub const RUNTIME_EVENTS: &[RuntimeEventRow] = &[
    RuntimeEventRow { event: "task.transitioned", mode: "async", producer: "mini-store", consumer: "sse-ring", target_op: "sse.publish", coalesce: "none", on_failure: "log_and_resync" },
    RuntimeEventRow { event: "turn.delta", mode: "stream", producer: "mini-skeleton", consumer: "sse-ring", target_op: "sse.publish", coalesce: "120ms", on_failure: "drop_delta" },
    RuntimeEventRow { event: "checkpoint.committed", mode: "sync", producer: "mini-store", consumer: "sse-ring", target_op: "sse.publish", coalesce: "none", on_failure: "fail_closed" },
    RuntimeEventRow { event: "plugin.swapped", mode: "sync", producer: "mini-rollback", consumer: "mini-skeleton", target_op: "slot.refresh", coalesce: "none", on_failure: "rollback_lkg" },
    RuntimeEventRow { event: "plugin.rolled_back", mode: "sync", producer: "mini-rollback", consumer: "sse-ring", target_op: "sse.publish", coalesce: "none", on_failure: "quarantine_slot" },
    RuntimeEventRow { event: "declarative.reloaded", mode: "sync", producer: "mini-skeleton", consumer: "mini-operators", target_op: "bundle.swap", coalesce: "last_wins", on_failure: "keep_previous" },
];

// ---------------------------------------------------------------------------
// 6. @table:resources (fixed 6 columns)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResourceLockRow {
    pub resource: &'static str,
    pub owner: &'static str,
    pub concurrency_rule: &'static str,
    pub acquire_at: &'static str,
    pub release_at: &'static str,
    pub recovery: &'static str,
}

// @table:resources id=mini_config.resource_locks
pub const RESOURCE_LOCKS: &[ResourceLockRow] = &[
    ResourceLockRow { resource: "wal.task_journal", owner: "mini-store", concurrency_rule: "single_writer_cas", acquire_at: "append_entry", release_at: "fsync_complete", recovery: "truncate_partial_tail" },
    ResourceLockRow { resource: "task.owner_lease", owner: "mini-store", concurrency_rule: "monotonic_owner_epoch", acquire_at: "task_dispatch", release_at: "task_yield_or_close", recovery: "boot_recovery_reconcile" },
    ResourceLockRow { resource: "plugin.active_slot", owner: "mini-rollback", concurrency_rule: "arc_swap_dual_slot", acquire_at: "promote_swap", release_at: "drain_complete", recovery: "restore_lkg_symlink" },
    ResourceLockRow { resource: "sidecar.uds_socket", owner: "plugin-common", concurrency_rule: "exclusive_version_sock", acquire_at: "sidecar_boot", release_at: "graceful_shutdown", recovery: "unlink_stale_sock" },
    ResourceLockRow { resource: "declarative.bundle", owner: "mini-skeleton", concurrency_rule: "arc_swap_lock_free", acquire_at: "reload_commit", release_at: "epoch_drop", recovery: "fallback_embedded_bundle" },
];

// ---------------------------------------------------------------------------
// 7. @table:config (fixed 6 columns)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConfigSchemaRow {
    pub key: &'static str,
    pub value_type: &'static str,
    pub source_priority: &'static str,
    pub default_val: &'static str,
    pub hot_reload: bool,
    pub sensitive: bool,
}

// @table:config id=mini_config.config_schema
pub const CONFIG_SCHEMA: &[ConfigSchemaRow] = &[
    ConfigSchemaRow { key: "MINI_DAEMON_DATA_DIR", value_type: "path", source_priority: "cli>env>default", default_val: "~/.humanagent", hot_reload: false, sensitive: false },
    ConfigSchemaRow { key: "MINI_DAEMON_BIND", value_type: "socket_addr", source_priority: "cli>env>file>default", default_val: "127.0.0.1:0", hot_reload: false, sensitive: false },
    ConfigSchemaRow { key: "MINI_DAEMON_DECLARATIVE_DIR", value_type: "path", source_priority: "cli>env>file>default", default_val: "~/.humanagent/declarative", hot_reload: true, sensitive: false },
    ConfigSchemaRow { key: "MINI_DAEMON_TUNABLES_FILE", value_type: "path", source_priority: "env>file>default", default_val: "~/.humanagent/bedrock-tunables.json", hot_reload: true, sensitive: false },
    ConfigSchemaRow { key: "MINI_DAEMON_AUTH_TOKEN", value_type: "string", source_priority: "env>file>default", default_val: "", hot_reload: true, sensitive: true },
];
