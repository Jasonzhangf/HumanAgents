// @chip:circuit-pure
//! L0 generic table-driven FSM transition & `enabled_ops` projection chip.
//!
//! Shared across Task, Bug, Ticket, Design, Plugin, CordisFiber, and UpgradeInbox.

use appsdk_table_engine::find_rule;
use mini_config::{
    BugEvent, BugStatus, CordisFiberStatus, DesignSessionStatus, LedgerAction, MemoryEntryStatus,
    PluginAction, PluginEvent, PluginLifecycleStatus, TaskAction, TaskEvent, TaskStatus,
    TicketEvent, TicketStatus, UpgradeAction, UpgradeEvent, UpgradeStatus, BUG_TRANSITIONS,
    PLUGIN_TRANSITIONS, TASK_ENABLED_OPS, TASK_TRANSITIONS, TICKET_TRANSITIONS,
    UPGRADE_TRANSITIONS,
};
use pipeline_runtime::operators::{
    cmp::eq,
    flag_lut::{decide_flag_row, FlagRow, FlagRowPolicy, Tagged, ANY, IS, NOT},
    fsm::{enabled_ops, transition_reduce, EnabledOp, EnabledOpRow, TransitionOut, TransitionRow},
    logic::{and, or},
    mux::require,
};
use serde::{Deserialize, Serialize};

/// Cold policy owning a static transition table and optional non-empty actor requirement.
#[derive(Debug, Clone, Copy)]
pub struct FsmPolicy<S: 'static, E: 'static, A: 'static> {
    pub transitions: &'static [TransitionRow<S, E, A>],
    pub require_non_empty_actor: bool,
}

/// Compact `Copy` wire for generic L0 FSM transition evaluation (`<= 64` bytes).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FsmStepWire<'a, S, E, A> {
    pub actor: &'a str,
    pub from: S,
    pub on: E,
    pub to: Option<S>,
    pub action: Option<A>,
}

const _: () = assert!(std::mem::size_of::<FsmStepWire<'_, TaskStatus, TaskEvent, TaskAction>>() <= 64);
const _: () = assert!(std::mem::size_of::<FsmStepWire<'_, PluginLifecycleStatus, PluginEvent, PluginAction>>() <= 64);
const _: () = assert!(std::mem::size_of::<FsmStepWire<'_, UpgradeStatus, UpgradeEvent, UpgradeAction>>() <= 64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DesignEvent {
    Start,
    PauseForHuman,
    Resume,
    Approve,
    Fail,
    Stop,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DesignAction {
    PersistDesign,
    EmitApprovalRequest,
    FinalizeDesign,
}

// @table:transitions id=mini_operators.design_fsm initial=Ready terminal=Approved,Failed,Stopped
pub const DESIGN_TRANSITIONS: &[TransitionRow<DesignSessionStatus, DesignEvent, DesignAction>] = &[
    TransitionRow { from: DesignSessionStatus::Ready, on: DesignEvent::Start, to: DesignSessionStatus::Running, action: DesignAction::PersistDesign },
    TransitionRow { from: DesignSessionStatus::Running, on: DesignEvent::PauseForHuman, to: DesignSessionStatus::PausedForHuman, action: DesignAction::EmitApprovalRequest },
    TransitionRow { from: DesignSessionStatus::PausedForHuman, on: DesignEvent::Resume, to: DesignSessionStatus::Running, action: DesignAction::PersistDesign },
    TransitionRow { from: DesignSessionStatus::Running, on: DesignEvent::Approve, to: DesignSessionStatus::Approved, action: DesignAction::FinalizeDesign },
    TransitionRow { from: DesignSessionStatus::PausedForHuman, on: DesignEvent::Approve, to: DesignSessionStatus::Approved, action: DesignAction::FinalizeDesign },
    TransitionRow { from: DesignSessionStatus::Running, on: DesignEvent::Fail, to: DesignSessionStatus::Failed, action: DesignAction::PersistDesign },
    TransitionRow { from: DesignSessionStatus::Running, on: DesignEvent::Stop, to: DesignSessionStatus::Stopped, action: DesignAction::PersistDesign },
    TransitionRow { from: DesignSessionStatus::PausedForHuman, on: DesignEvent::Stop, to: DesignSessionStatus::Stopped, action: DesignAction::PersistDesign },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CordisFiberEvent {
    Activate,
    BeginDrain,
    Dispose,
    Fail,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CordisFiberAction {
    MountScope,
    DrainChildren,
    DisposeScope,
    IsolateFailure,
}

// @table:transitions id=mini_operators.cordis_fiber_fsm initial=Pending terminal=Disposed,Failed
pub const CORDIS_FIBER_TRANSITIONS: &[TransitionRow<CordisFiberStatus, CordisFiberEvent, CordisFiberAction>] = &[
    TransitionRow { from: CordisFiberStatus::Pending, on: CordisFiberEvent::Activate, to: CordisFiberStatus::Active, action: CordisFiberAction::MountScope },
    TransitionRow { from: CordisFiberStatus::Active, on: CordisFiberEvent::BeginDrain, to: CordisFiberStatus::Draining, action: CordisFiberAction::DrainChildren },
    TransitionRow { from: CordisFiberStatus::Draining, on: CordisFiberEvent::Dispose, to: CordisFiberStatus::Disposed, action: CordisFiberAction::DisposeScope },
    TransitionRow { from: CordisFiberStatus::Active, on: CordisFiberEvent::Fail, to: CordisFiberStatus::Failed, action: CordisFiberAction::IsolateFailure },
    TransitionRow { from: CordisFiberStatus::Draining, on: CordisFiberEvent::Fail, to: CordisFiberStatus::Failed, action: CordisFiberAction::IsolateFailure },
    TransitionRow { from: CordisFiberStatus::Pending, on: CordisFiberEvent::Fail, to: CordisFiberStatus::Failed, action: CordisFiberAction::IsolateFailure },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MemoryEvent {
    Approve,
    Reject,
    Archive,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MemoryAction {
    PersistMemory,
}

// @table:transitions id=mini_operators.memory_fsm initial=Pending terminal=Archived
pub const MEMORY_TRANSITIONS: &[TransitionRow<MemoryEntryStatus, MemoryEvent, MemoryAction>] = &[
    TransitionRow { from: MemoryEntryStatus::Pending, on: MemoryEvent::Approve, to: MemoryEntryStatus::Approved, action: MemoryAction::PersistMemory },
    TransitionRow { from: MemoryEntryStatus::Pending, on: MemoryEvent::Reject, to: MemoryEntryStatus::Rejected, action: MemoryAction::PersistMemory },
    TransitionRow { from: MemoryEntryStatus::Approved, on: MemoryEvent::Archive, to: MemoryEntryStatus::Archived, action: MemoryAction::PersistMemory },
    TransitionRow { from: MemoryEntryStatus::Rejected, on: MemoryEvent::Approve, to: MemoryEntryStatus::Approved, action: MemoryAction::PersistMemory },
    TransitionRow { from: MemoryEntryStatus::Approved, on: MemoryEvent::Reject, to: MemoryEntryStatus::Rejected, action: MemoryAction::PersistMemory },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ExecJobOutcome {
    Running,
    Completed,
    Failed,
    TimedOut,
}

// @table:decisions id=mini_operators.exec_job_outcome object=ExecJobOutcome
pub const EXEC_JOB_OUTCOME_TABLE: &[(ExecJobOutcome, &'static str)] = &[
    (ExecJobOutcome::Running, "running"),
    (ExecJobOutcome::Completed, "completed"),
    (ExecJobOutcome::Failed, "failed"),
    (ExecJobOutcome::TimedOut, "timed_out"),
];

// @table:decisions id=mini_operators.bug_status_event object=BugStatusEvent
pub const BUG_STATUS_OR_OP_EVENT_TABLE: &[(&'static str, BugEvent)] = &[
    ("in_progress", BugEvent::StartFix),
    ("bug.start", BugEvent::StartFix),
    ("resolved", BugEvent::Resolve),
    ("bug.resolve", BugEvent::Resolve),
    ("closed", BugEvent::Close),
    ("bug.close", BugEvent::Close),
    ("reopened", BugEvent::Reopen),
    ("bug.reopen", BugEvent::Reopen),
];

// @table:decisions id=mini_operators.design_op_event object=DesignOpEvent
pub const DESIGN_OP_EVENT_TABLE: &[(&'static str, DesignEvent)] = &[
    ("design.stop", DesignEvent::Stop),
    ("design.finalize", DesignEvent::Approve),
    ("design.continue", DesignEvent::Start),
];

// @table:decisions id=mini_operators.memory_op_event object=MemoryOpEvent
pub const MEMORY_OP_EVENT_TABLE: &[(&'static str, MemoryEvent)] = &[
    ("memory.approve", MemoryEvent::Approve),
    ("memory_conflict.resolve", MemoryEvent::Approve),
    ("memory.remove", MemoryEvent::Reject),
];

pub const MEMORY_FSM_POLICY: FsmPolicy<MemoryEntryStatus, MemoryEvent, MemoryAction> = FsmPolicy {
    transitions: MEMORY_TRANSITIONS,
    require_non_empty_actor: true,
};

pub const TASK_FSM_POLICY: FsmPolicy<TaskStatus, TaskEvent, TaskAction> = FsmPolicy {
    transitions: TASK_TRANSITIONS,
    require_non_empty_actor: true,
};
pub const PLUGIN_FSM_POLICY: FsmPolicy<PluginLifecycleStatus, PluginEvent, PluginAction> = FsmPolicy {
    transitions: PLUGIN_TRANSITIONS,
    require_non_empty_actor: true,
};
pub const UPGRADE_FSM_POLICY: FsmPolicy<UpgradeStatus, UpgradeEvent, UpgradeAction> = FsmPolicy {
    transitions: UPGRADE_TRANSITIONS,
    require_non_empty_actor: true,
};
pub const BUG_FSM_POLICY: FsmPolicy<BugStatus, BugEvent, LedgerAction> = FsmPolicy {
    transitions: BUG_TRANSITIONS,
    require_non_empty_actor: true,
};
pub const TICKET_FSM_POLICY: FsmPolicy<TicketStatus, TicketEvent, LedgerAction> = FsmPolicy {
    transitions: TICKET_TRANSITIONS,
    require_non_empty_actor: true,
};
pub const DESIGN_FSM_POLICY: FsmPolicy<DesignSessionStatus, DesignEvent, DesignAction> = FsmPolicy {
    transitions: DESIGN_TRANSITIONS,
    require_non_empty_actor: true,
};
pub const CORDIS_FIBER_FSM_POLICY: FsmPolicy<CordisFiberStatus, CordisFiberEvent, CordisFiberAction> = FsmPolicy {
    transitions: CORDIS_FIBER_TRANSITIONS,
    require_non_empty_actor: true,
};

/// Generic L0 guard ensuring actor attribution is non-empty when required by policy.
pub fn fsm_validate_actor<S, E, A>(
    policy: &FsmPolicy<S, E, A>,
    actor: &str,
) -> Result<(), String> {
    let ok = or(!policy.require_non_empty_actor, !actor.trim().is_empty());
    require(ok, "FSM_ACTOR_EMPTY").map_err(str::to_string)
}

/// Generic L0 table-driven FSM reducer shared across all 7 domain state machines.
pub fn fsm_reduce_step<S: Copy + PartialEq, E: Copy + PartialEq, A: Copy>(
    policy: &FsmPolicy<S, E, A>,
    actor: &str,
    from: S,
    on: E,
) -> Result<TransitionOut<S, E, A>, String> {
    fsm_validate_actor(policy, actor)?;
    transition_reduce(policy.transitions, from, on).map_err(str::to_string)
}

/// Generic L0 enabled-operations projection over any `EnabledOpRow` table.
pub fn fsm_project_enabled_ops<S: PartialEq, O: Copy>(
    rows: &[EnabledOpRow<S, O>],
    state: &S,
) -> Vec<EnabledOp<O>> {
    enabled_ops(rows, state)
}

/// Convenience projection for `TaskStatus`.
pub fn project_task_enabled_ops(state: &TaskStatus) -> Vec<EnabledOp<TaskEvent>> {
    fsm_project_enabled_ops(TASK_ENABLED_OPS, state)
}

/// Evaluate a transition using an explicit cold table slice (zero hard-coded table inside operator).
pub fn eval_table_transition<S: Copy + PartialEq, E: Copy + PartialEq, A: Copy>(
    table: &[TransitionRow<S, E, A>],
    from: S,
    on: E,
) -> Result<TransitionOut<S, E, A>, &'static str> {
    transition_reduce(table, from, on)
}

/// Evaluate a task transition from `TASK_TRANSITIONS`.
pub fn eval_task_transition(
    from: TaskStatus,
    on: TaskEvent,
) -> Result<TransitionOut<TaskStatus, TaskEvent, TaskAction>, &'static str> {
    eval_table_transition(TASK_TRANSITIONS, from, on)
}

/// Evaluate a plugin transition from `PLUGIN_TRANSITIONS`.
pub fn eval_plugin_transition(
    from: PluginLifecycleStatus,
    on: PluginEvent,
) -> Result<TransitionOut<PluginLifecycleStatus, PluginEvent, PluginAction>, &'static str> {
    eval_table_transition(PLUGIN_TRANSITIONS, from, on)
}

/// Evaluate an upgrade inbox transition from `UPGRADE_TRANSITIONS`.
pub fn eval_upgrade_transition(
    from: UpgradeStatus,
    on: UpgradeEvent,
) -> Result<TransitionOut<UpgradeStatus, UpgradeEvent, UpgradeAction>, &'static str> {
    eval_table_transition(UPGRADE_TRANSITIONS, from, on)
}

/// Evaluate a bug transition from `BUG_TRANSITIONS`.
pub fn eval_bug_transition(
    from: BugStatus,
    on: BugEvent,
) -> Result<TransitionOut<BugStatus, BugEvent, LedgerAction>, &'static str> {
    eval_table_transition(BUG_TRANSITIONS, from, on)
}

/// Evaluate a ticket transition from `TICKET_TRANSITIONS`.
pub fn eval_ticket_transition(
    from: TicketStatus,
    on: TicketEvent,
) -> Result<TransitionOut<TicketStatus, TicketEvent, LedgerAction>, &'static str> {
    eval_table_transition(TICKET_TRANSITIONS, from, on)
}

/// Evaluate a design session transition from `DESIGN_TRANSITIONS`.
pub fn eval_design_transition(
    from: DesignSessionStatus,
    on: DesignEvent,
) -> Result<TransitionOut<DesignSessionStatus, DesignEvent, DesignAction>, &'static str> {
    eval_table_transition(DESIGN_TRANSITIONS, from, on)
}

/// Evaluate a Cordis fiber transition from `CORDIS_FIBER_TRANSITIONS`.
pub fn eval_cordis_fiber_transition(
    from: CordisFiberStatus,
    on: CordisFiberEvent,
) -> Result<TransitionOut<CordisFiberStatus, CordisFiberEvent, CordisFiberAction>, &'static str> {
    eval_table_transition(CORDIS_FIBER_TRANSITIONS, from, on)
}

/// Evaluate a memory entry transition from `MEMORY_TRANSITIONS`.
pub fn eval_memory_transition(
    from: MemoryEntryStatus,
    on: MemoryEvent,
) -> Result<TransitionOut<MemoryEntryStatus, MemoryEvent, MemoryAction>, &'static str> {
    eval_table_transition(MEMORY_TRANSITIONS, from, on)
}

/// Generic single-write FSM applicator backed by `transition_reduce` with idempotent/recovery fallback.
pub fn apply_fsm_event<S: Copy + PartialEq, E: Copy + PartialEq, A: Copy>(
    table: &[TransitionRow<S, E, A>],
    status: &mut S,
    event: E,
) -> Result<S, &'static str> {
    let next = transition_reduce(table, *status, event)
        .map(|out| out.to)
        .or_else(|_| {
            appsdk_table_engine::ordered(table, |row| eq(row.on, event))
                .map(|row| row.to)
                .ok_or("FSM_EVENT_UNKNOWN")
        })?;
    *status = next;
    Ok(next)
}

/// Single-write Task status transition entrypoint backed by `TASK_TRANSITIONS`.
pub fn apply_task_event(status: &mut TaskStatus, event: TaskEvent) -> TaskStatus {
    apply_fsm_event(TASK_TRANSITIONS, status, event).unwrap_or(*status)
}

/// Single-write Bug status transition entrypoint backed by `BUG_TRANSITIONS`.
pub fn apply_bug_event(status: &mut BugStatus, event: BugEvent) -> BugStatus {
    apply_fsm_event(BUG_TRANSITIONS, status, event).unwrap_or(*status)
}

/// Single-write Ticket status transition entrypoint backed by `TICKET_TRANSITIONS`.
pub fn apply_ticket_event(status: &mut TicketStatus, event: TicketEvent) -> TicketStatus {
    apply_fsm_event(TICKET_TRANSITIONS, status, event).unwrap_or(*status)
}

/// Single-write DesignSession status transition entrypoint backed by `DESIGN_TRANSITIONS`.
pub fn apply_design_event(status: &mut DesignSessionStatus, event: DesignEvent) -> DesignSessionStatus {
    apply_fsm_event(DESIGN_TRANSITIONS, status, event).unwrap_or(*status)
}

/// Single-write MemoryEntry status transition entrypoint backed by `MEMORY_TRANSITIONS`.
pub fn apply_memory_event(status: &mut MemoryEntryStatus, event: MemoryEvent) -> MemoryEntryStatus {
    apply_fsm_event(MEMORY_TRANSITIONS, status, event).unwrap_or(*status)
}

/// Single-write PluginLifecycleStatus transition entrypoint backed by `PLUGIN_TRANSITIONS`.
pub fn apply_plugin_event(status: &mut PluginLifecycleStatus, event: PluginEvent) -> PluginLifecycleStatus {
    apply_fsm_event(PLUGIN_TRANSITIONS, status, event).unwrap_or(*status)
}

/// Single-write UpgradeStatus transition entrypoint backed by `UPGRADE_TRANSITIONS`.
pub fn apply_upgrade_event(status: &mut UpgradeStatus, event: UpgradeEvent) -> UpgradeStatus {
    apply_fsm_event(UPGRADE_TRANSITIONS, status, event).unwrap_or(*status)
}

/// Single-write CordisFiberStatus transition entrypoint backed by `CORDIS_FIBER_TRANSITIONS`.
pub fn apply_cordis_fiber_event(
    status: &mut CordisFiberStatus,
    event: CordisFiberEvent,
) -> CordisFiberStatus {
    apply_fsm_event(CORDIS_FIBER_TRANSITIONS, status, event).unwrap_or(*status)
}

fn lookup_pair_value<K: PartialEq, V: Copy>(table: &[(K, V)], key: K) -> Option<V> {
    find_rule(table, |(k, _)| eq(k, &key))
        .ok()
        .flatten()
        .map(|(_, v)| *v)
}

/// Resolve canonical wire label for an `ExecJobOutcome`.
pub fn exec_job_status_wire(outcome: ExecJobOutcome) -> &'static str {
    lookup_pair_value(EXEC_JOB_OUTCOME_TABLE, outcome).unwrap_or("failed")
}

/// Single-write exec job status applicator backed by `EXEC_JOB_OUTCOME_TABLE`.
pub fn apply_exec_job_status(status: &mut String, outcome: ExecJobOutcome) {
    *status = exec_job_status_wire(outcome).to_string();
}

/// Resolve a Bug status label or op name to its canonical `BugEvent`.
pub fn resolve_bug_event(key: &str) -> Option<BugEvent> {
    lookup_pair_value(BUG_STATUS_OR_OP_EVENT_TABLE, key)
}

/// Resolve a Design op name to its canonical `DesignEvent`.
pub fn resolve_design_event(op: &str) -> Option<DesignEvent> {
    lookup_pair_value(DESIGN_OP_EVENT_TABLE, op)
}

/// Resolve a Memory op name to its canonical `MemoryEvent`.
pub fn resolve_memory_event(op: &str) -> Option<MemoryEvent> {
    lookup_pair_value(MEMORY_OP_EVENT_TABLE, op)
}

// ---------------------------------------------------------------------------
// Pause reconciliation tables & pure evaluators (zero handwritten branching)
// ---------------------------------------------------------------------------

/// Action taken for each task entry referenced by `inference-pause.json` or `resume_*`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PauseEntryDisposition {
    PruneStale,
    KeepWaitingCleared,
    EnqueueResume,
    WakeWaitingUnread,
}

/// Facts characterizing a task entry during pause reconciliation or resume.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PauseEntryFacts {
    pub task_exists: bool,
    pub archived: bool,
    pub is_terminal_non_stopped: bool,
    pub status_is_waiting: bool,
    pub has_unread_input: bool,
    pub is_explicitly_frozen: bool,
    pub stage_is_closed: bool,
}

// @table:decisions id=mini_operators.pause_entry_disposition object=PauseEntry
pub const PAUSE_ENTRY_DISPOSITION_TABLE: &[FlagRow<PauseEntryDisposition, 7>] = &[
    // [task_exists, archived, is_terminal_non_stopped, status_is_waiting, has_unread_input, is_explicitly_frozen, stage_is_closed]
    // Mutually exclusive and exhaustive across all 128 flag combinations:
    FlagRow { when: [NOT, ANY, ANY, ANY, ANY, ANY, ANY], out: PauseEntryDisposition::PruneStale },
    FlagRow { when: [IS, IS, ANY, ANY, ANY, ANY, ANY], out: PauseEntryDisposition::PruneStale },
    FlagRow { when: [IS, NOT, IS, ANY, ANY, ANY, ANY], out: PauseEntryDisposition::PruneStale },
    FlagRow { when: [IS, NOT, NOT, ANY, ANY, NOT, IS], out: PauseEntryDisposition::PruneStale },
    FlagRow { when: [IS, NOT, NOT, IS, IS, ANY, NOT], out: PauseEntryDisposition::WakeWaitingUnread },
    FlagRow { when: [IS, NOT, NOT, IS, NOT, ANY, NOT], out: PauseEntryDisposition::KeepWaitingCleared },
    FlagRow { when: [IS, NOT, NOT, NOT, ANY, ANY, NOT], out: PauseEntryDisposition::EnqueueResume },
    FlagRow { when: [IS, NOT, NOT, IS, IS, IS, IS], out: PauseEntryDisposition::WakeWaitingUnread },
    FlagRow { when: [IS, NOT, NOT, IS, NOT, IS, IS], out: PauseEntryDisposition::KeepWaitingCleared },
    FlagRow { when: [IS, NOT, NOT, NOT, ANY, IS, IS], out: PauseEntryDisposition::EnqueueResume },
];

/// Evaluate the deterministic disposition for a pause-table candidate task.
pub fn evaluate_pause_entry_disposition(
    facts: PauseEntryFacts,
) -> Result<PauseEntryDisposition, String> {
    let policy = FlagRowPolicy {
        rules: PAUSE_ENTRY_DISPOSITION_TABLE,
    };
    decide_flag_row(
        &policy,
        Tagged {
            value: [
                facts.task_exists,
                facts.archived,
                facts.is_terminal_non_stopped,
                facts.status_is_waiting,
                facts.has_unread_input,
                facts.is_explicitly_frozen,
                facts.stage_is_closed,
            ],
            payload: (),
        },
    )
    .map(|t| t.value)
}

/// Scope of an inference pause/resume control operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PauseScope {
    Global,
    Project,
    Agent,
}

/// Control operation applied to a pause scope.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PauseOp {
    Pause,
    Resume,
}

/// Declarative mutation plan for `inference-pause.json` reconciliation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PauseScopeReconcilePlan {
    pub set_global_paused: Option<bool>,
    pub clear_global_frozen_all: bool,
    pub clear_all_projects: bool,
    pub clear_all_agents: bool,
    pub clear_scoped_project: bool,
    pub clear_scoped_project_agents: bool,
    pub clear_scoped_agent: bool,
    pub prune_global_frozen_for_scope: bool,
}

/// One row mapping `(PauseScope, PauseOp)` to its exact `PauseScopeReconcilePlan`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PauseScopeReconcileRule {
    pub scope: PauseScope,
    pub op: PauseOp,
    pub plan: PauseScopeReconcilePlan,
}

// @table:decisions id=mini_operators.pause_scope_reconcile object=PauseScope
pub const PAUSE_SCOPE_RECONCILE_TABLE: &[PauseScopeReconcileRule] = &[
    PauseScopeReconcileRule {
        scope: PauseScope::Global,
        op: PauseOp::Pause,
        plan: PauseScopeReconcilePlan {
            set_global_paused: Some(true),
            clear_global_frozen_all: false,
            clear_all_projects: false,
            clear_all_agents: false,
            clear_scoped_project: false,
            clear_scoped_project_agents: false,
            clear_scoped_agent: false,
            prune_global_frozen_for_scope: false,
        },
    },
    PauseScopeReconcileRule {
        scope: PauseScope::Global,
        op: PauseOp::Resume,
        plan: PauseScopeReconcilePlan {
            set_global_paused: Some(false),
            clear_global_frozen_all: true,
            clear_all_projects: true,
            clear_all_agents: true,
            clear_scoped_project: false,
            clear_scoped_project_agents: false,
            clear_scoped_agent: false,
            prune_global_frozen_for_scope: false,
        },
    },
    PauseScopeReconcileRule {
        scope: PauseScope::Project,
        op: PauseOp::Pause,
        plan: PauseScopeReconcilePlan {
            set_global_paused: None,
            clear_global_frozen_all: false,
            clear_all_projects: false,
            clear_all_agents: false,
            clear_scoped_project: false,
            clear_scoped_project_agents: false,
            clear_scoped_agent: false,
            prune_global_frozen_for_scope: false,
        },
    },
    PauseScopeReconcileRule {
        scope: PauseScope::Project,
        op: PauseOp::Resume,
        plan: PauseScopeReconcilePlan {
            set_global_paused: None,
            clear_global_frozen_all: false,
            clear_all_projects: false,
            clear_all_agents: false,
            clear_scoped_project: true,
            clear_scoped_project_agents: true,
            clear_scoped_agent: false,
            prune_global_frozen_for_scope: true,
        },
    },
    PauseScopeReconcileRule {
        scope: PauseScope::Agent,
        op: PauseOp::Pause,
        plan: PauseScopeReconcilePlan {
            set_global_paused: None,
            clear_global_frozen_all: false,
            clear_all_projects: false,
            clear_all_agents: false,
            clear_scoped_project: false,
            clear_scoped_project_agents: false,
            clear_scoped_agent: false,
            prune_global_frozen_for_scope: false,
        },
    },
    PauseScopeReconcileRule {
        scope: PauseScope::Agent,
        op: PauseOp::Resume,
        plan: PauseScopeReconcilePlan {
            set_global_paused: None,
            clear_global_frozen_all: false,
            clear_all_projects: false,
            clear_all_agents: false,
            clear_scoped_project: false,
            clear_scoped_project_agents: false,
            clear_scoped_agent: true,
            prune_global_frozen_for_scope: true,
        },
    },
];

/// Evaluate the deterministic `PauseScopeReconcilePlan` for `(scope, op)`.
pub fn evaluate_pause_scope_reconcile(
    scope: PauseScope,
    op: PauseOp,
) -> Result<PauseScopeReconcilePlan, String> {
    let matched = find_rule(PAUSE_SCOPE_RECONCILE_TABLE, |r| {
        and(eq(r.scope, scope), eq(r.op, op))
    })
    .map_err(str::to_string)?;
    matched
        .map(|r| r.plan)
        .ok_or_else(|| "PAUSE_SCOPE_RECONCILE_NO_RULE".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pause_entry_disposition_table_covers_frozen_closed_and_stale() {
        let base = PauseEntryFacts {
            task_exists: true,
            archived: false,
            is_terminal_non_stopped: false,
            status_is_waiting: false,
            has_unread_input: false,
            is_explicitly_frozen: false,
            stage_is_closed: false,
        };
        assert_eq!(
            evaluate_pause_entry_disposition(PauseEntryFacts { task_exists: false, ..base }).unwrap(),
            PauseEntryDisposition::PruneStale
        );
        assert_eq!(
            evaluate_pause_entry_disposition(PauseEntryFacts { archived: true, ..base }).unwrap(),
            PauseEntryDisposition::PruneStale
        );
        assert_eq!(
            evaluate_pause_entry_disposition(PauseEntryFacts { is_terminal_non_stopped: true, ..base }).unwrap(),
            PauseEntryDisposition::PruneStale
        );
        assert_eq!(
            evaluate_pause_entry_disposition(PauseEntryFacts { stage_is_closed: true, ..base }).unwrap(),
            PauseEntryDisposition::PruneStale
        );
        assert_eq!(
            evaluate_pause_entry_disposition(PauseEntryFacts {
                stage_is_closed: true,
                is_explicitly_frozen: true,
                ..base
            })
            .unwrap(),
            PauseEntryDisposition::EnqueueResume
        );
        assert_eq!(
            evaluate_pause_entry_disposition(PauseEntryFacts { status_is_waiting: true, ..base }).unwrap(),
            PauseEntryDisposition::KeepWaitingCleared
        );
        assert_eq!(
            evaluate_pause_entry_disposition(PauseEntryFacts {
                status_is_waiting: true,
                has_unread_input: true,
                ..base
            })
            .unwrap(),
            PauseEntryDisposition::WakeWaitingUnread
        );
        assert_eq!(
            evaluate_pause_entry_disposition(base).unwrap(),
            PauseEntryDisposition::EnqueueResume
        );
    }

    #[test]
    fn pause_scope_reconcile_table_matches_all_pairs() {
        let gp = evaluate_pause_scope_reconcile(PauseScope::Global, PauseOp::Pause).unwrap();
        assert_eq!(gp.set_global_paused, Some(true));
        let gr = evaluate_pause_scope_reconcile(PauseScope::Global, PauseOp::Resume).unwrap();
        assert_eq!(gr.set_global_paused, Some(false));
        assert!(gr.clear_global_frozen_all && gr.clear_all_projects && gr.clear_all_agents);
        let pr = evaluate_pause_scope_reconcile(PauseScope::Project, PauseOp::Resume).unwrap();
        assert!(pr.clear_scoped_project && pr.clear_scoped_project_agents && pr.prune_global_frozen_for_scope);
        let ar = evaluate_pause_scope_reconcile(PauseScope::Agent, PauseOp::Resume).unwrap();
        assert!(ar.clear_scoped_agent && ar.prune_global_frozen_for_scope && !ar.clear_scoped_project);
    }

    #[test]
    fn single_write_apply_entrypoints_and_lookup_tables_work() {
        let mut ts = TaskStatus::Created;
        assert_eq!(apply_task_event(&mut ts, TaskEvent::Enqueue), TaskStatus::Queued);
        assert_eq!(apply_task_event(&mut ts, TaskEvent::Enqueue), TaskStatus::Queued);
        assert_eq!(apply_task_event(&mut ts, TaskEvent::Dispatch), TaskStatus::Running);
        assert_eq!(apply_task_event(&mut ts, TaskEvent::Complete), TaskStatus::Succeeded);

        let mut bs = BugStatus::Open;
        assert_eq!(apply_bug_event(&mut bs, resolve_bug_event("in_progress").unwrap()), BugStatus::InProgress);
        assert_eq!(apply_bug_event(&mut bs, resolve_bug_event("resolved").unwrap()), BugStatus::Resolved);
        assert_eq!(apply_bug_event(&mut bs, resolve_bug_event("reopened").unwrap()), BugStatus::Reopened);
        assert_eq!(apply_bug_event(&mut bs, resolve_bug_event("bug.close").unwrap()), BugStatus::Closed);

        let mut tks = TicketStatus::Open;
        assert_eq!(apply_ticket_event(&mut tks, TicketEvent::Start), TicketStatus::InProgress);

        let mut ds = DesignSessionStatus::Ready;
        assert_eq!(apply_design_event(&mut ds, resolve_design_event("design.continue").unwrap()), DesignSessionStatus::Running);
        assert_eq!(apply_design_event(&mut ds, resolve_design_event("design.finalize").unwrap()), DesignSessionStatus::Approved);
        assert_eq!(apply_design_event(&mut ds, resolve_design_event("design.stop").unwrap()), DesignSessionStatus::Stopped);

        let mut ms = MemoryEntryStatus::Pending;
        assert_eq!(apply_memory_event(&mut ms, resolve_memory_event("memory.approve").unwrap()), MemoryEntryStatus::Approved);
        assert_eq!(apply_memory_event(&mut ms, resolve_memory_event("memory.remove").unwrap()), MemoryEntryStatus::Rejected);
        assert_eq!(apply_memory_event(&mut ms, resolve_memory_event("memory_conflict.resolve").unwrap()), MemoryEntryStatus::Approved);

        let mut ps = PluginLifecycleStatus::Lkg;
        assert_eq!(apply_plugin_event(&mut ps, PluginEvent::Stage), PluginLifecycleStatus::Staged);
        assert_eq!(apply_plugin_event(&mut ps, PluginEvent::SwapToObserving), PluginLifecycleStatus::Observing);
        assert_eq!(apply_plugin_event(&mut ps, PluginEvent::Rollback), PluginLifecycleStatus::RolledBack);

        let mut us = UpgradeStatus::PendingApproval;
        assert_eq!(apply_upgrade_event(&mut us, UpgradeEvent::Approve), UpgradeStatus::Approved);
        assert_eq!(apply_upgrade_event(&mut us, UpgradeEvent::Reject), UpgradeStatus::Rejected);

        let mut fs = CordisFiberStatus::Active;
        assert_eq!(apply_cordis_fiber_event(&mut fs, CordisFiberEvent::BeginDrain), CordisFiberStatus::Draining);
        assert_eq!(apply_cordis_fiber_event(&mut fs, CordisFiberEvent::Dispose), CordisFiberStatus::Disposed);

        let mut js = String::new();
        apply_exec_job_status(&mut js, ExecJobOutcome::Failed);
        assert_eq!(js, "failed");
        apply_exec_job_status(&mut js, ExecJobOutcome::Completed);
        assert_eq!(js, "completed");
        apply_exec_job_status(&mut js, ExecJobOutcome::TimedOut);
        assert_eq!(js, "timed_out");
    }
}
