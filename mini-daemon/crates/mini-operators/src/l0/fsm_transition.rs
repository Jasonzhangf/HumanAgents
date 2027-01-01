// @chip:circuit-pure
//! L0 generic table-driven FSM transition & `enabled_ops` projection chip.
//!
//! Shared across Task, Bug, Ticket, Design, Plugin, CordisFiber, and UpgradeInbox.

use mini_config::{
    BugEvent, BugStatus, CordisFiberStatus, DesignSessionStatus, LedgerAction, PluginAction,
    PluginEvent, PluginLifecycleStatus, TaskAction, TaskEvent, TaskStatus, TicketEvent,
    TicketStatus, UpgradeAction, UpgradeEvent, UpgradeStatus, BUG_TRANSITIONS, PLUGIN_TRANSITIONS,
    TASK_ENABLED_OPS, TASK_TRANSITIONS, TICKET_TRANSITIONS, UPGRADE_TRANSITIONS,
};
use pipeline_runtime::operators::{
    fsm::{enabled_ops, transition_reduce, EnabledOp, EnabledOpRow, TransitionOut, TransitionRow},
    logic::or,
    mux::require,
};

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
