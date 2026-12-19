//! Pure Table-Driven FSM Operator for `Task` lifecycle, recovery, and UI/runtime operation enablement.
//!
//! Strict separation:
//! 1. `classify_task_lifecycle_state(snap)` -> canonical `TaskLifecycleState` (explicitly distinguishing
//!    shared/yielded `IdleYielded` (`status == Succeeded && stage != Closed`) from formally settled
//!    `ClosedSucceeded` (`status == Succeeded && stage == Closed`)).
//! 2. `TASK_TRANSITIONS: &[TransitionRule<TaskLifecycleState, TaskOp>]` via `table_engine`.
//! 3. Execution and preview both evaluate the same transition, context guards and effect.

use super::table_engine::TransitionRule;
use super::approval_policy_op::{self, ApprovalRouteTarget, ApprovalTrigger};
use super::EnabledOp;
use ha_types::{
    ApprovalChannel, ConsoleAgentRole, SubagentRole, TaskSnapshot, TaskStage, TaskStatus,
};
use ha_config::ha_ontology;
use pipeline_runtime::ontology::{TransitionRule as OntologyTransitionRule, Transitions};
use serde::{Deserialize, Serialize};
use std::sync::OnceLock;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct TurnEndStandbyRule {
    outcome: &'static str,
    has_inflight: bool,
    requires_manager_acceptance: bool,
    status: Option<TaskStatus>,
}

// A successful turn may delegate execution without completing the Task.
// @table:decisions object=Task module=task-turn-settlement
const TURN_END_STANDBY_STATUS: &[TurnEndStandbyRule] = &[
    TurnEndStandbyRule { outcome: "succeeded", has_inflight: true, requires_manager_acceptance: false, status: Some(TaskStatus::Waiting) },
    TurnEndStandbyRule { outcome: "succeeded", has_inflight: true, requires_manager_acceptance: true, status: Some(TaskStatus::Waiting) },
    TurnEndStandbyRule { outcome: "succeeded", has_inflight: false, requires_manager_acceptance: false, status: None },
    TurnEndStandbyRule { outcome: "succeeded", has_inflight: false, requires_manager_acceptance: true, status: Some(TaskStatus::ReadyForReview) },
    TurnEndStandbyRule { outcome: "failed", has_inflight: false, requires_manager_acceptance: false, status: None },
    TurnEndStandbyRule { outcome: "failed", has_inflight: false, requires_manager_acceptance: true, status: None },
    TurnEndStandbyRule { outcome: "failed", has_inflight: true, requires_manager_acceptance: false, status: None },
    TurnEndStandbyRule { outcome: "failed", has_inflight: true, requires_manager_acceptance: true, status: None },
    TurnEndStandbyRule { outcome: "stopped", has_inflight: false, requires_manager_acceptance: false, status: None },
    TurnEndStandbyRule { outcome: "stopped", has_inflight: false, requires_manager_acceptance: true, status: None },
    TurnEndStandbyRule { outcome: "stopped", has_inflight: true, requires_manager_acceptance: false, status: None },
    TurnEndStandbyRule { outcome: "stopped", has_inflight: true, requires_manager_acceptance: true, status: None },
];

fn select_turn_end_standby_status(
    rules: &[TurnEndStandbyRule],
    outcome: &str,
    has_inflight: bool,
    requires_manager_acceptance: bool,
) -> Result<Option<TaskStatus>, String> {
    appsdk_table_engine::find_rule(rules, |row| {
        row.outcome == outcome
            && row.has_inflight == has_inflight
            && row.requires_manager_acceptance == requires_manager_acceptance
    })
    .map(|rule| rule.and_then(|row| row.status))
    .map_err(|error| error.to_string())
}

pub fn evaluate_turn_end_standby(
    outcome: &str,
    has_inflight: bool,
    requires_manager_acceptance: bool,
) -> Option<TaskStatus> {
    select_turn_end_standby_status(
        TURN_END_STANDBY_STATUS,
        outcome,
        has_inflight,
        requires_manager_acceptance,
    )
    .expect("turn-end standby decision table must have unique keys")
}

pub fn task_waits_for_approval(snap: &TaskSnapshot) -> bool {
    snap.status == TaskStatus::Blocked
        || (snap.status == TaskStatus::Waiting && snap.pending_approval.is_some())
}

#[cfg(test)]
#[test]
fn turn_end_standby_selector_rejects_ambiguous_rules() {
    let duplicated = [TURN_END_STANDBY_STATUS[0], TURN_END_STANDBY_STATUS[0]];
    assert!(select_turn_end_standby_status(&duplicated, "succeeded", true, false).is_err());
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskLifecycleState {
    Archived,
    /// Formal terminal settlement (`stage == Some(Closed) && status == Succeeded`).
    ClosedSucceeded,
    /// Shared session or turn yielded cleanly (`stage != Some(Closed) && status == Succeeded`):
    /// eligible for `Reopen` (next turn wakeup) and formal `Close`, while refusing `Resume`.
    IdleYielded,
    ClosedStopped,
    ClosedOther,
    Failed,
    Stopped,
    Created,
    Queued,
    Running,
    Waiting,
    Blocked,
    ReadyForReview,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskOp {
    Stop,
    Resume,
    Reopen,
    Steer,
    Close,
    Archive,
    Unarchive,
    InspectStall,
    Audit,
    Enqueue,
    StartExecution,
    AskUser,
    AskAgent,
    ApproveApproval,
    RejectApproval,
    EscalateApproval,
    AcceptHumanReply,
}

#[derive(Debug, Clone, Default)]
pub struct TaskOpContext {
    pub is_agent_issued: bool,
    pub has_live_subtasks: bool,
    pub waiting_on_timer: bool,
    pub waiting_on_managed_exec: bool,
    pub is_paused: bool,
    pub caller_role: Option<ConsoleAgentRole>,
    pub approval_channel: Option<ApprovalChannel>,
    /// Populated by the single zero-IO Engineering Delivery Acceptance Operator when an
    /// engineering task has not yet satisfied verified delivery acceptance (`TaskOp::Close`).
    pub engineering_delivery_blocked_reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskTransitionPlan {
    pub op: TaskOp,
    pub next_status: TaskStatus,
    pub next_stage: Option<TaskStage>,
    pub event_kind: &'static str,
}

/// An automatic wake is narrower than an explicit Enqueue. In particular
/// a ticket cannot bypass the shared-session unfinished-input requirement.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum AutomaticWake {
    Timer { awaits_reply: bool },
    Pending { shared: bool, unread: bool, awaits_reply: bool },
    Boot { has_unfinished_turn: bool },
}

type TaskEdge = TransitionRule<TaskLifecycleState, TaskOp>;

struct WakeRule {
    from: TaskLifecycleState,
    accepts: fn(AutomaticWake) -> bool,
    op: TaskOp,
    transitions: &'static [TaskEdge],
}

const fn wake_rule(from: TaskLifecycleState, accepts: fn(AutomaticWake) -> bool, op: TaskOp) -> WakeRule {
    WakeRule { from, accepts, op, transitions: TASK_TRANSITIONS }
}

const PENDING: fn(AutomaticWake) -> bool = |w| matches!(w, AutomaticWake::Pending { .. } | AutomaticWake::Timer { .. });
const BOOT: fn(AutomaticWake) -> bool = |w| matches!(w, AutomaticWake::Boot { .. });

// @table:decisions module=task-lifecycle object=AutomaticWake
const AUTOMATIC_WAKE: &[WakeRule] = &[
    wake_rule(TaskLifecycleState::Created, PENDING, TaskOp::Enqueue),
    wake_rule(TaskLifecycleState::Queued, PENDING, TaskOp::Enqueue),
    wake_rule(
        TaskLifecycleState::Queued,
        |w| matches!(w, AutomaticWake::Boot { has_unfinished_turn: true }),
        TaskOp::Enqueue,
    ),
    wake_rule(TaskLifecycleState::Running, PENDING, TaskOp::Enqueue),
    wake_rule(TaskLifecycleState::Stopped, |w| matches!(w, AutomaticWake::Pending { .. }), TaskOp::Enqueue),
    wake_rule(
        TaskLifecycleState::Waiting,
        |w| {
            matches!(
                w,
                AutomaticWake::Timer { awaits_reply: false }
                    | AutomaticWake::Pending {
                        unread: true,
                        awaits_reply: false,
                        ..
                    }
            )
        },
        TaskOp::Enqueue,
    ),
    wake_rule(TaskLifecycleState::IdleYielded, PENDING, TaskOp::Reopen),
    // This edge is private to a pending wake with evidence, never to manual Reopen.
    WakeRule {
        from: TaskLifecycleState::ClosedSucceeded,
        accepts: |w| matches!(w, AutomaticWake::Pending { unread: true, .. }),
        op: TaskOp::Reopen,
        transitions: PRIVATE_CLOSED_REOPEN_EDGES,
    },
    wake_rule(TaskLifecycleState::Running, BOOT, TaskOp::Enqueue),
];

pub(super) fn automatic_wake_plan(
    snap: &TaskSnapshot,
    wake: AutomaticWake,
    paused: bool,
) -> Result<Option<TaskTransitionPlan>, String> {
    let state = classify_task_lifecycle_state(snap);
    appsdk_table_engine::find_rule(AUTOMATIC_WAKE, |r| !paused && r.from == state && (r.accepts)(wake))?
        .map(|r| task_plan(snap, state, r.op, &TaskOpContext { is_paused: paused, ..Default::default() }, r.transitions))
        .transpose()
}

pub fn automatic_wake_op(snap: &TaskSnapshot, wake: AutomaticWake, paused: bool) -> Option<TaskOp> {
    automatic_wake_plan(snap, wake, paused).ok().flatten().map(|plan| plan.op)
}

pub const TIMER_IDLE_DEBOUNCE_SECS: u64 = 30;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TimerFireAdmissionFacts {
    pub timer_present: bool,
    pub target_inactive_or_delivered: bool,
    pub agent_paused: bool,
    pub agent_busy: bool,
    pub idle_debounce_satisfied: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimerFireAdmissionAction {
    DropInactive,
    DeferBusyOrJitter,
    FireNow,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TimerFireAdmissionRule {
    pub timer_present: Option<bool>,
    pub target_inactive_or_delivered: Option<bool>,
    pub agent_paused: Option<bool>,
    pub agent_busy: Option<bool>,
    pub idle_debounce_satisfied: Option<bool>,
    pub action: TimerFireAdmissionAction,
}

// @table:decisions module=task-lifecycle object=TimerFireAdmission
pub const TIMER_FIRE_ADMISSION_TABLE: &[TimerFireAdmissionRule] = &[
    TimerFireAdmissionRule {
        timer_present: Some(false),
        target_inactive_or_delivered: None,
        agent_paused: None,
        agent_busy: None,
        idle_debounce_satisfied: None,
        action: TimerFireAdmissionAction::DropInactive,
    },
    TimerFireAdmissionRule {
        timer_present: Some(true),
        target_inactive_or_delivered: Some(true),
        agent_paused: None,
        agent_busy: None,
        idle_debounce_satisfied: None,
        action: TimerFireAdmissionAction::DropInactive,
    },
    TimerFireAdmissionRule {
        timer_present: Some(true),
        target_inactive_or_delivered: Some(false),
        agent_paused: Some(true),
        agent_busy: None,
        idle_debounce_satisfied: None,
        action: TimerFireAdmissionAction::DeferBusyOrJitter,
    },
    TimerFireAdmissionRule {
        timer_present: Some(true),
        target_inactive_or_delivered: Some(false),
        agent_paused: Some(false),
        agent_busy: Some(true),
        idle_debounce_satisfied: None,
        action: TimerFireAdmissionAction::DeferBusyOrJitter,
    },
    TimerFireAdmissionRule {
        timer_present: Some(true),
        target_inactive_or_delivered: Some(false),
        agent_paused: Some(false),
        agent_busy: Some(false),
        idle_debounce_satisfied: Some(false),
        action: TimerFireAdmissionAction::DeferBusyOrJitter,
    },
    TimerFireAdmissionRule {
        timer_present: Some(true),
        target_inactive_or_delivered: Some(false),
        agent_paused: Some(false),
        agent_busy: Some(false),
        idle_debounce_satisfied: Some(true),
        action: TimerFireAdmissionAction::FireNow,
    },
];

pub fn evaluate_timer_fire_admission(
    facts: TimerFireAdmissionFacts,
) -> Result<TimerFireAdmissionAction, String> {
    let m = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);
    let rule = appsdk_table_engine::find_rule(TIMER_FIRE_ADMISSION_TABLE, |r| {
        m(r.timer_present, facts.timer_present)
            && m(
                r.target_inactive_or_delivered,
                facts.target_inactive_or_delivered,
            )
            && m(r.agent_paused, facts.agent_paused)
            && m(r.agent_busy, facts.agent_busy)
            && m(r.idle_debounce_satisfied, facts.idle_debounce_satisfied)
    })
    .map_err(|code| format!("TIMER_FIRE_ADMISSION_TABLE conflict ({code})"))?
    .ok_or_else(|| "TIMER_FIRE_ADMISSION_TABLE no matching row".to_string())?;
    Ok(rule.action)
}

pub fn timer_wake_plan(snap: &TaskSnapshot) -> Result<Option<TaskTransitionPlan>, String> {
    let awaits_reply = task_waits_for_approval(snap) || snap.stage == Some(TaskStage::WaitingUser);
    automatic_wake_plan(snap, AutomaticWake::Timer { awaits_reply }, false)
}

pub fn pending_wake_plan(
    snap: &TaskSnapshot,
    shared: bool,
    unread: bool,
    paused: bool,
) -> Result<Option<TaskTransitionPlan>, String> {
    let awaits_reply = task_waits_for_approval(snap) || snap.stage == Some(TaskStage::WaitingUser);
    automatic_wake_plan(snap, AutomaticWake::Pending { shared, unread, awaits_reply }, paused)
}

const ALL_TASK_OPS: &[TaskOp] = &[
    TaskOp::Stop,
    TaskOp::Resume,
    TaskOp::Reopen,
    TaskOp::Steer,
    TaskOp::Close,
    TaskOp::Archive,
    TaskOp::Unarchive,
    TaskOp::InspectStall,
    TaskOp::Audit,
    TaskOp::Enqueue,
    TaskOp::StartExecution,
    TaskOp::AskUser,
    TaskOp::AskAgent,
    TaskOp::ApproveApproval,
    TaskOp::RejectApproval,
    TaskOp::EscalateApproval,
    TaskOp::AcceptHumanReply,
];

// @table:transitions object=Task module=task-lifecycle initial=Created,ReadyForReview terminal=Archived,ClosedSucceeded,IdleYielded,ClosedStopped,ClosedOther,Failed,Stopped
const TASK_TRANSITIONS: &[TransitionRule<TaskLifecycleState, TaskOp>] = &[
    // ClosedSucceeded (formal `stage == Closed && status == Succeeded`): Archive, Audit ONLY (no Reopen, no Close)
    TransitionRule::new(TaskLifecycleState::ClosedSucceeded, TaskOp::Archive, TaskLifecycleState::Archived),
    TransitionRule::new(TaskLifecycleState::ClosedSucceeded, TaskOp::Audit, TaskLifecycleState::ClosedSucceeded),

    // IdleYielded (`stage != Closed && status == Succeeded`): Reopen (for next turn wakeup), formal Close, Archive, Audit
    TransitionRule::new(TaskLifecycleState::IdleYielded, TaskOp::Reopen, TaskLifecycleState::Queued),
    TransitionRule::new(TaskLifecycleState::IdleYielded, TaskOp::Close, TaskLifecycleState::ClosedSucceeded),
    TransitionRule::new(TaskLifecycleState::IdleYielded, TaskOp::Archive, TaskLifecycleState::Archived),
    TransitionRule::new(TaskLifecycleState::IdleYielded, TaskOp::Audit, TaskLifecycleState::IdleYielded),

    // ClosedStopped (stage == Closed && status == Stopped): Reopen, Archive, Audit (no Enqueue, no Resume)
    TransitionRule::new(TaskLifecycleState::ClosedStopped, TaskOp::Reopen, TaskLifecycleState::Queued),
    TransitionRule::new(TaskLifecycleState::ClosedStopped, TaskOp::Archive, TaskLifecycleState::Archived),
    TransitionRule::new(TaskLifecycleState::ClosedStopped, TaskOp::Audit, TaskLifecycleState::ClosedStopped),

    // ClosedOther (stage == Closed, non-Succeeded): Reopen, Archive, Audit
    TransitionRule::new(TaskLifecycleState::ClosedOther, TaskOp::Reopen, TaskLifecycleState::Queued),
    TransitionRule::new(TaskLifecycleState::ClosedOther, TaskOp::Archive, TaskLifecycleState::Archived),
    TransitionRule::new(TaskLifecycleState::ClosedOther, TaskOp::Audit, TaskLifecycleState::ClosedOther),

    // Failed (stage != Closed, status == Failed): Reopen, Close, Archive, Audit
    TransitionRule::new(TaskLifecycleState::Failed, TaskOp::Reopen, TaskLifecycleState::Queued),
    TransitionRule::new(TaskLifecycleState::Failed, TaskOp::Close, TaskLifecycleState::ClosedSucceeded),
    TransitionRule::new(TaskLifecycleState::Failed, TaskOp::Archive, TaskLifecycleState::Archived),
    TransitionRule::new(TaskLifecycleState::Failed, TaskOp::Audit, TaskLifecycleState::Failed),

    // Stopped (stage != Closed, status == Stopped): Reopen, Steer, Close, Archive, Audit, Enqueue (no Resume per BUG-0025)
    TransitionRule::new(TaskLifecycleState::Stopped, TaskOp::Reopen, TaskLifecycleState::Queued),
    TransitionRule::new(TaskLifecycleState::Stopped, TaskOp::Steer, TaskLifecycleState::Queued),
    TransitionRule::new(TaskLifecycleState::Stopped, TaskOp::Close, TaskLifecycleState::ClosedSucceeded),
    TransitionRule::new(TaskLifecycleState::Stopped, TaskOp::Archive, TaskLifecycleState::Archived),
    TransitionRule::new(TaskLifecycleState::Stopped, TaskOp::Audit, TaskLifecycleState::Stopped),
    TransitionRule::new(TaskLifecycleState::Stopped, TaskOp::Enqueue, TaskLifecycleState::Queued),

    // Created
    TransitionRule::new(TaskLifecycleState::Created, TaskOp::Stop, TaskLifecycleState::ClosedStopped),
    TransitionRule::new(TaskLifecycleState::Created, TaskOp::Resume, TaskLifecycleState::Queued),
    TransitionRule::new(TaskLifecycleState::Created, TaskOp::Steer, TaskLifecycleState::Queued),
    TransitionRule::new(TaskLifecycleState::Created, TaskOp::Close, TaskLifecycleState::ClosedSucceeded),
    TransitionRule::new(TaskLifecycleState::Created, TaskOp::InspectStall, TaskLifecycleState::Created),
    TransitionRule::new(TaskLifecycleState::Created, TaskOp::Enqueue, TaskLifecycleState::Queued),
    TransitionRule::new(TaskLifecycleState::Created, TaskOp::StartExecution, TaskLifecycleState::Running),
    TransitionRule::new(TaskLifecycleState::Created, TaskOp::AskUser, TaskLifecycleState::Waiting),
    TransitionRule::new(TaskLifecycleState::Created, TaskOp::AskAgent, TaskLifecycleState::Blocked),
    TransitionRule::new(TaskLifecycleState::Created, TaskOp::EscalateApproval, TaskLifecycleState::Blocked),

    // Queued
    TransitionRule::new(TaskLifecycleState::Queued, TaskOp::Stop, TaskLifecycleState::ClosedStopped),
    TransitionRule::new(TaskLifecycleState::Queued, TaskOp::Resume, TaskLifecycleState::Queued),
    TransitionRule::new(TaskLifecycleState::Queued, TaskOp::Steer, TaskLifecycleState::Queued),
    TransitionRule::new(TaskLifecycleState::Queued, TaskOp::Close, TaskLifecycleState::ClosedSucceeded),
    TransitionRule::new(TaskLifecycleState::Queued, TaskOp::InspectStall, TaskLifecycleState::Queued),
    TransitionRule::new(TaskLifecycleState::Queued, TaskOp::Enqueue, TaskLifecycleState::Queued),
    TransitionRule::new(TaskLifecycleState::Queued, TaskOp::StartExecution, TaskLifecycleState::Running),
    TransitionRule::new(TaskLifecycleState::Queued, TaskOp::AskUser, TaskLifecycleState::Waiting),
    TransitionRule::new(TaskLifecycleState::Queued, TaskOp::AskAgent, TaskLifecycleState::Blocked),
    TransitionRule::new(TaskLifecycleState::Queued, TaskOp::EscalateApproval, TaskLifecycleState::Blocked),

    // Running
    TransitionRule::new(TaskLifecycleState::Running, TaskOp::Stop, TaskLifecycleState::ClosedStopped),
    TransitionRule::new(TaskLifecycleState::Running, TaskOp::Resume, TaskLifecycleState::Queued),
    TransitionRule::new(TaskLifecycleState::Running, TaskOp::Steer, TaskLifecycleState::Queued),
    TransitionRule::new(TaskLifecycleState::Running, TaskOp::Close, TaskLifecycleState::ClosedSucceeded),
    TransitionRule::new(TaskLifecycleState::Running, TaskOp::InspectStall, TaskLifecycleState::Running),
    TransitionRule::new(TaskLifecycleState::Running, TaskOp::Enqueue, TaskLifecycleState::Queued),
    TransitionRule::new(TaskLifecycleState::Running, TaskOp::StartExecution, TaskLifecycleState::Running),
    TransitionRule::new(TaskLifecycleState::Running, TaskOp::AskUser, TaskLifecycleState::Waiting),
    TransitionRule::new(TaskLifecycleState::Running, TaskOp::AskAgent, TaskLifecycleState::Blocked),
    TransitionRule::new(TaskLifecycleState::Running, TaskOp::EscalateApproval, TaskLifecycleState::Blocked),

    // Waiting
    TransitionRule::new(TaskLifecycleState::Waiting, TaskOp::Stop, TaskLifecycleState::ClosedStopped),
    TransitionRule::new(TaskLifecycleState::Waiting, TaskOp::Resume, TaskLifecycleState::Queued),
    TransitionRule::new(TaskLifecycleState::Waiting, TaskOp::Steer, TaskLifecycleState::Queued),
    TransitionRule::new(TaskLifecycleState::Waiting, TaskOp::Close, TaskLifecycleState::ClosedSucceeded),
    TransitionRule::new(TaskLifecycleState::Waiting, TaskOp::Enqueue, TaskLifecycleState::Queued),
    TransitionRule::new(TaskLifecycleState::Waiting, TaskOp::AskUser, TaskLifecycleState::Waiting),
    TransitionRule::new(TaskLifecycleState::Waiting, TaskOp::AskAgent, TaskLifecycleState::Blocked),
    TransitionRule::new(TaskLifecycleState::Waiting, TaskOp::ApproveApproval, TaskLifecycleState::Queued),
    TransitionRule::new(TaskLifecycleState::Waiting, TaskOp::RejectApproval, TaskLifecycleState::ClosedOther),
    TransitionRule::new(TaskLifecycleState::Waiting, TaskOp::EscalateApproval, TaskLifecycleState::Blocked),
    TransitionRule::new(TaskLifecycleState::Waiting, TaskOp::AcceptHumanReply, TaskLifecycleState::Queued),

    // Blocked
    TransitionRule::new(TaskLifecycleState::Blocked, TaskOp::Stop, TaskLifecycleState::ClosedStopped),
    TransitionRule::new(TaskLifecycleState::Blocked, TaskOp::Resume, TaskLifecycleState::Queued),
    TransitionRule::new(TaskLifecycleState::Blocked, TaskOp::Steer, TaskLifecycleState::Queued),
    TransitionRule::new(TaskLifecycleState::Blocked, TaskOp::Close, TaskLifecycleState::ClosedSucceeded),
    TransitionRule::new(TaskLifecycleState::Blocked, TaskOp::Enqueue, TaskLifecycleState::Queued),
    TransitionRule::new(TaskLifecycleState::Blocked, TaskOp::AskUser, TaskLifecycleState::Waiting),
    TransitionRule::new(TaskLifecycleState::Blocked, TaskOp::AskAgent, TaskLifecycleState::Blocked),
    TransitionRule::new(TaskLifecycleState::Blocked, TaskOp::ApproveApproval, TaskLifecycleState::Queued),
    TransitionRule::new(TaskLifecycleState::Blocked, TaskOp::RejectApproval, TaskLifecycleState::ClosedOther),
    TransitionRule::new(TaskLifecycleState::Blocked, TaskOp::EscalateApproval, TaskLifecycleState::Blocked),
    TransitionRule::new(TaskLifecycleState::Blocked, TaskOp::AcceptHumanReply, TaskLifecycleState::Queued),

    // ReadyForReview
    TransitionRule::new(TaskLifecycleState::ReadyForReview, TaskOp::Resume, TaskLifecycleState::Queued),
    TransitionRule::new(TaskLifecycleState::ReadyForReview, TaskOp::Close, TaskLifecycleState::ClosedSucceeded),
    TransitionRule::new(TaskLifecycleState::ReadyForReview, TaskOp::Enqueue, TaskLifecycleState::Queued),
    TransitionRule::new(TaskLifecycleState::ReadyForReview, TaskOp::AskUser, TaskLifecycleState::Waiting),
    TransitionRule::new(TaskLifecycleState::ReadyForReview, TaskOp::AskAgent, TaskLifecycleState::Blocked),
    TransitionRule::new(TaskLifecycleState::ReadyForReview, TaskOp::EscalateApproval, TaskLifecycleState::Blocked),
];

const PRIVATE_CLOSED_REOPEN_EDGES: &[TaskEdge] = &[TransitionRule::new(
    TaskLifecycleState::ClosedSucceeded,
    TaskOp::Reopen,
    TaskLifecycleState::Queued,
)];

fn task_guard_allow(_: &()) -> Result<(), &'static str> {
    Ok(())
}

const fn compile_task_ontology_edges<const N: usize>(
    src: &[TaskEdge],
) -> [OntologyTransitionRule<TaskLifecycleState, TaskOp, ()>; N] {
    let mut out = [const { OntologyTransitionRule {
        from: TaskLifecycleState::Created,
        op: TaskOp::StartExecution,
        to: TaskLifecycleState::Running,
        guard: task_guard_allow,
    } }; N];
    let mut i = 0;
    while i < N {
        out[i] = OntologyTransitionRule {
            from: src[i].from,
            op: src[i].op,
            to: src[i].to,
            guard: task_guard_allow,
        };
        i += 1;
    }
    out
}

const TASK_ONTOLOGY_TRANSITIONS_BUF: [OntologyTransitionRule<TaskLifecycleState, TaskOp, ()>;
    TASK_TRANSITIONS.len()] = compile_task_ontology_edges(TASK_TRANSITIONS);
const PRIVATE_CLOSED_REOPEN_ONTOLOGY_BUF: [OntologyTransitionRule<TaskLifecycleState, TaskOp, ()>;
    PRIVATE_CLOSED_REOPEN_EDGES.len()] =
    compile_task_ontology_edges(PRIVATE_CLOSED_REOPEN_EDGES);

/// Returns the single compiled `Ontology::transitions("Task", ...)` table for `Task`.
pub fn task_transitions() -> &'static Transitions<'static, TaskLifecycleState, TaskOp, ()> {
    static TRANSITIONS: OnceLock<Transitions<'static, TaskLifecycleState, TaskOp, ()>> =
        OnceLock::new();
    TRANSITIONS.get_or_init(|| {
        ha_ontology()
            .transitions("Task", &TASK_ONTOLOGY_TRANSITIONS_BUF)
            .expect("Task transition table must bind cleanly against ha_ontology()")
    })
}

fn private_closed_reopen_transitions(
) -> &'static Transitions<'static, TaskLifecycleState, TaskOp, ()> {
    static TRANSITIONS: OnceLock<Transitions<'static, TaskLifecycleState, TaskOp, ()>> =
        OnceLock::new();
    TRANSITIONS.get_or_init(|| {
        ha_ontology()
            .transitions("Task", &PRIVATE_CLOSED_REOPEN_ONTOLOGY_BUF)
            .expect("Task private closed-reopen edge must bind cleanly against ha_ontology()")
    })
}

fn eval_task_ontology_edge(
    from: TaskLifecycleState,
    op: TaskOp,
    transitions: &[TaskEdge],
) -> Result<Option<TaskLifecycleState>, &'static str> {
    if std::ptr::eq(transitions, TASK_TRANSITIONS) {
        return match task_transitions().transition(from, op, &()) {
            Ok(to) => Ok(Some(to)),
            Err("ONTOLOGY_TRANSITION_MISSING") => Ok(None),
            Err(code) => Err(code),
        };
    }
    if std::ptr::eq(transitions, PRIVATE_CLOSED_REOPEN_EDGES) {
        return match private_closed_reopen_transitions().transition(from, op, &()) {
            Ok(to) => Ok(Some(to)),
            Err("ONTOLOGY_TRANSITION_MISSING") => Ok(None),
            Err(code) => Err(code),
        };
    }
    let dynamic_rules: Vec<OntologyTransitionRule<TaskLifecycleState, TaskOp, ()>> = transitions
        .iter()
        .map(|r| OntologyTransitionRule {
            from: r.from,
            op: r.op,
            to: r.to,
            guard: task_guard_allow,
        })
        .collect();
    let bound = ha_ontology().transitions("Task", &dynamic_rules)?;
    match bound.transition(from, op, &()) {
        Ok(to) => Ok(Some(to)),
        Err("ONTOLOGY_TRANSITION_MISSING") => Ok(None),
        Err(code) => Err(code),
    }
}

// Event reducers have fixed semantics. A transition is executable only when
// its target agrees with the event. Unarchive never changes status or stage.
const START: TaskTransitionPlan = TaskTransitionPlan {
    op: TaskOp::StartExecution,
    next_status: TaskStatus::Running,
    next_stage: Some(TaskStage::Executing),
    event_kind: "task.started",
};

impl TaskTransitionPlan {
    pub(crate) fn validate_start(&self) -> Result<(), &'static str> {
        appsdk_table_engine::find_rule(&[START], |expected| expected == self)?
            .map(|_| ()).ok_or("TASK_EVENT_TARGET_MISMATCH")
    }
}

type TaskEffect = (TaskOp, fn(&TaskEdge) -> bool, &'static str, fn(&TaskSnapshot) -> (TaskStatus, Option<TaskStage>));
const PRESERVE: fn(&TaskSnapshot) -> (TaskStatus, Option<TaskStage>) = |s| (s.status, s.stage);
const QUEUED: fn(&TaskSnapshot) -> (TaskStatus, Option<TaskStage>) =
    |_| (TaskStatus::Queued, Some(TaskStage::Executing));
const BLOCKED: fn(&TaskSnapshot) -> (TaskStatus, Option<TaskStage>) =
    |_| (TaskStatus::Blocked, Some(TaskStage::BlockedEscalated));

const TASK_EFFECTS: &[TaskEffect] = &[
    (TaskOp::Resume, |e| e.to == TaskLifecycleState::Queued, "task.resumed", QUEUED),
    (TaskOp::Reopen, |e| e.to == TaskLifecycleState::Queued, "task.reopened", QUEUED),
    (TaskOp::Stop, |e| e.to == TaskLifecycleState::ClosedStopped, "task.stopped",
        |_| (TaskStatus::Stopped, Some(TaskStage::Closed))),
    (TaskOp::Steer, |e| e.to == TaskLifecycleState::Queued, "task.steered", QUEUED),
    (TaskOp::Close, |e| e.to == TaskLifecycleState::ClosedSucceeded, "task.closed",
        |_| (TaskStatus::Succeeded, Some(TaskStage::Closed))),
    (TaskOp::Archive, |e| e.to == TaskLifecycleState::Archived, "task.archived", PRESERVE),
    (TaskOp::Unarchive, |e| e.from == TaskLifecycleState::Archived, "task.unarchived", PRESERVE),
    (TaskOp::InspectStall, |e| e.to == e.from, "task.stall_inspection_dispatched", PRESERVE),
    (TaskOp::Audit, |e| e.to == e.from, "task.audit_requested", PRESERVE),
    (TaskOp::Enqueue, |e| e.to == TaskLifecycleState::Queued, "task.queued",
        |s| (TaskStatus::Queued, Some(s.stage.unwrap_or(TaskStage::Dispatching)))),
    (START.op, |e| e.to == TaskLifecycleState::Running, START.event_kind,
        |_| (START.next_status, START.next_stage)),
    (TaskOp::AskUser, |e| e.to == TaskLifecycleState::Waiting, "task.waiting",
        |_| (TaskStatus::Waiting, Some(TaskStage::WaitingUser))),
    (TaskOp::AskAgent, |e| e.to == TaskLifecycleState::Blocked, "task.blocked", BLOCKED),
    (TaskOp::ApproveApproval, |e| e.to == TaskLifecycleState::Queued, "task.approval_resolved", QUEUED),
    (TaskOp::RejectApproval, |e| e.to == TaskLifecycleState::ClosedOther, "task.approval_resolved",
        |_| (TaskStatus::Failed, Some(TaskStage::Closed))),
    (TaskOp::EscalateApproval, |e| e.to == TaskLifecycleState::Blocked, "task.blocked", BLOCKED),
    (TaskOp::AcceptHumanReply, |e| e.to == TaskLifecycleState::Queued, "task.approval_resolved", QUEUED),
];

const LIFECYCLE: &[(fn(&TaskSnapshot) -> bool, TaskLifecycleState)] = &[
    (|s| s.archived, TaskLifecycleState::Archived),
    (|s| s.stage == Some(TaskStage::Closed) && s.status == TaskStatus::Succeeded, TaskLifecycleState::ClosedSucceeded),
    (|s| s.stage == Some(TaskStage::Closed) && s.status == TaskStatus::Stopped, TaskLifecycleState::ClosedStopped),
    (|s| s.stage == Some(TaskStage::Closed), TaskLifecycleState::ClosedOther),
    (|s| s.status == TaskStatus::Succeeded, TaskLifecycleState::IdleYielded),
    (|s| s.status == TaskStatus::Failed, TaskLifecycleState::Failed),
    (|s| s.status == TaskStatus::Stopped, TaskLifecycleState::Stopped),
    (|s| s.status == TaskStatus::Created, TaskLifecycleState::Created),
    (|s| s.status == TaskStatus::Queued, TaskLifecycleState::Queued),
    (|s| s.status == TaskStatus::Running, TaskLifecycleState::Running),
    (|s| s.status == TaskStatus::Waiting, TaskLifecycleState::Waiting),
    (|s| s.status == TaskStatus::Blocked, TaskLifecycleState::Blocked),
    (|s| s.status == TaskStatus::ReadyForReview, TaskLifecycleState::ReadyForReview),
];

pub fn classify_task_lifecycle_state(snap: &TaskSnapshot) -> TaskLifecycleState {
    appsdk_table_engine::decide(&(LIFECYCLE).iter().collect::<Vec<_>>(), appsdk_table_engine::Mode::Ordered, |__r| { let row = *__r; row.0(snap) }, |__r| Ok(*__r)).ok().and_then(|__v| __v.into_iter().next()).expect("missing task lifecycle state").1
}

fn is_closed_or_terminal(snap: &TaskSnapshot) -> bool {
    snap.stage == Some(TaskStage::Closed) || crate::shared_chips::shared_task_lifecycle_flags(snap.status).is_terminal
}

#[derive(Debug, Clone, Copy)]
struct TaskDenyReasonRow {
    states: Option<&'static [TaskLifecycleState]>,
    ops: &'static [TaskOp],
    reason: TaskDenial,
}

#[derive(Debug, Clone, Copy)]
enum TaskDenial {
    Text(&'static str),
    Resume,
    Start,
}

impl TaskDenial {
    fn render(self, snap: &TaskSnapshot) -> String {
        match self {
            Self::Text(reason) => reason.to_owned(),
            Self::Resume => format!(
                "任务 {} 已关闭（stage={:?}, status={:?}），已关闭任务不可 resume，请使用 re-open 入口",
                snap.task_id, snap.stage, snap.status
            ),
            Self::Start => format!("任务当前处于 {:?} 状态，不可直接启动执行", snap.status),
        }
    }
}

const fn deny_row(
    states: Option<&'static [TaskLifecycleState]>,
    ops: &'static [TaskOp],
    reason: &'static str,
) -> TaskDenyReasonRow {
    TaskDenyReasonRow {
        states,
        ops,
        reason: TaskDenial::Text(reason),
    }
}

const TERMINAL_OR_CLOSED_STATES: &[TaskLifecycleState] = &[
    TaskLifecycleState::ClosedSucceeded,
    TaskLifecycleState::IdleYielded,
    TaskLifecycleState::ClosedStopped,
    TaskLifecycleState::ClosedOther,
    TaskLifecycleState::Failed,
    TaskLifecycleState::Stopped,
];

const ARCHIVED_OR_TERMINAL_STATES: &[TaskLifecycleState] = &[
    TaskLifecycleState::Archived,
    TaskLifecycleState::ClosedSucceeded,
    TaskLifecycleState::IdleYielded,
    TaskLifecycleState::ClosedStopped,
    TaskLifecycleState::ClosedOther,
    TaskLifecycleState::Failed,
    TaskLifecycleState::Stopped,
];

// @table:decisions module=task-lifecycle object=TaskDenyReason
const TASK_DENY_REASON_TABLE: &[TaskDenyReasonRow] = &[
    deny_row(Some(&[TaskLifecycleState::Archived]), &[TaskOp::Stop, TaskOp::Archive], "任务已归档"),
    deny_row(Some(&[TaskLifecycleState::Archived]), &[TaskOp::Resume], "任务已归档，请先取消归档再恢复执行"),
    deny_row(Some(&[TaskLifecycleState::Archived]), &[TaskOp::Reopen], "任务已归档，请先取消归档"),
    deny_row(Some(&[TaskLifecycleState::Archived]), &[TaskOp::Audit], "已归档任务不可发起独立 Review"),
    deny_row(Some(&[TaskLifecycleState::Archived]), &[TaskOp::Enqueue], "任务已归档，禁止入队"),
    deny_row(Some(&[TaskLifecycleState::Archived]), &[TaskOp::StartExecution], "任务已归档，禁止启动执行"),
    deny_row(None, &[TaskOp::Unarchive], "任务未归档"),
    deny_row(Some(TERMINAL_OR_CLOSED_STATES), &[TaskOp::Stop], "任务已处于终态或已关闭"),
    deny_row(None, &[TaskOp::Stop], "当前状态不支持停止"),
    deny_row(Some(&[TaskLifecycleState::ClosedSucceeded]), &[TaskOp::Reopen], "任务已正式验收结案关闭（ClosedSucceeded）"),
    deny_row(None, &[TaskOp::Reopen], "任务仍在活跃态，无需重开"),
    deny_row(None, &[TaskOp::Steer], "已关闭、已归档或终态任务不可转向"),
    deny_row(Some(ARCHIVED_OR_TERMINAL_STATES), &[TaskOp::Close], "任务已关闭或已归档"),
    deny_row(None, &[TaskOp::Close], "仅运行中/待验收/礼让待命/等待/阻塞状态支持直接验收关闭"),
    deny_row(None, &[TaskOp::Archive], "仅已结束或已关闭任务可归档"),
    deny_row(None, &[TaskOp::InspectStall], "仅运行中/排队态可派发卡滞检查"),
    deny_row(None, &[TaskOp::Audit], "仅已结束任务可发起独立 Review"),
    deny_row(Some(&[TaskLifecycleState::ClosedStopped, TaskLifecycleState::ClosedOther]), &[TaskOp::Enqueue], "任务已关闭，禁止入队"),
    deny_row(Some(&[TaskLifecycleState::ClosedSucceeded, TaskLifecycleState::IdleYielded, TaskLifecycleState::Failed]), &[TaskOp::Enqueue], "终态或礼让待命任务须先 reopen 后才可入队"),
    deny_row(Some(TERMINAL_OR_CLOSED_STATES), &[TaskOp::StartExecution], "已关闭或终态任务禁止启动执行"),
    TaskDenyReasonRow { states: None, ops: &[TaskOp::StartExecution], reason: TaskDenial::Start },
    deny_row(None, &[TaskOp::AskUser], "已关闭或已归档任务不可向人类提问"),
    deny_row(None, &[TaskOp::AskAgent], "已关闭或已归档任务不可发起内部审批/上报"),
    deny_row(Some(ARCHIVED_OR_TERMINAL_STATES), &[TaskOp::ApproveApproval, TaskOp::RejectApproval], "已关闭或已归档任务不可审批"),
    deny_row(None, &[TaskOp::ApproveApproval, TaskOp::RejectApproval], "当前任务未处于等待/阻塞审批态"),
    deny_row(None, &[TaskOp::EscalateApproval], "已关闭或已归档任务不可升级审批"),
    deny_row(None, &[TaskOp::AcceptHumanReply], "当前任务未在等待人类回复"),
    TaskDenyReasonRow { states: Some(TERMINAL_OR_CLOSED_STATES), ops: &[TaskOp::Resume], reason: TaskDenial::Resume },
    deny_row(None, &[TaskOp::Resume], "任务已关闭或终态，不可 resume，请使用 re-open 入口"),
    deny_row(None, &[TaskOp::Enqueue], "当前状态禁止入队"),
];

fn task_table_deny_reason(snap: &TaskSnapshot, state: TaskLifecycleState, op: TaskOp) -> String {
    appsdk_table_engine::decide(&(TASK_DENY_REASON_TABLE).iter().collect::<Vec<_>>(), appsdk_table_engine::Mode::Ordered, |__r| { let row = *__r; {
        row.ops.contains(&op) && row.states.is_none_or(|states| states.contains(&state))
    } }, |__r| Ok(*__r)).ok().and_then(|__v| __v.into_iter().next()).expect("missing task denial reason").reason.render(snap)
}

pub fn effective_execution_holder(snap: &TaskSnapshot) -> &str {
    effective_runtime_slot(snap)
}

const SLOT_SOURCES: &[fn(&TaskSnapshot) -> Option<&str>] = &[
    |s| s.agent_key.as_deref(),
    |s| s.current_owner.as_deref(),
    |_| Some(ha_types::DEFAULT_CEO_AGENT_KEY),
];

pub fn effective_runtime_slot(snap: &TaskSnapshot) -> &str {
    let source = appsdk_table_engine::decide(&(SLOT_SOURCES).iter().collect::<Vec<_>>(), appsdk_table_engine::Mode::Ordered, |__r| { let source = *__r; {
        source(snap).map(str::trim).is_some_and(|s| !s.is_empty() && s != "user")
    } }, |__r| Ok(*__r)).ok().and_then(|__v| __v.into_iter().next()).expect("missing runtime slot source");
    source(snap).expect("selected runtime slot").trim()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecutionHolderAuthority<'a> {
    pub holder: &'a str,
    pub holder_role: ConsoleAgentRole,
    pub profile: super::approval_policy_op::RoleProfileId,
    pub requires_write_domain: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StartFailure {
    Conflict,
    Admission,
    Authority,
    Spin,
    Started,
    Requeue,
}

// @table:decisions module=task-lifecycle object=StartFailure
const START_FAILURES: &[(StartFailure, &str, bool)] = &[
    (StartFailure::Conflict, "runtime.start_conflict", false),
    (StartFailure::Admission, "runtime.start_denied", false),
    (StartFailure::Authority, "runtime.write_authority_denied", true),
    (StartFailure::Spin, "runtime.anti_spin_breaker", true),
    (StartFailure::Started, "runtime.start_commit_failed", false),
    (StartFailure::Requeue, "runtime.requeue_failed", false),
];

impl StartFailure {
    pub fn policy(self) -> (&'static str, bool) {
        let &(_, code, terminal) = appsdk_table_engine::find_rule(START_FAILURES, |row| row.0 == self).expect("unique table rule")
            .expect("missing or ambiguous task admission failure policy");
        (code, terminal)
    }
}

const WRITE_SCOPE_AUTHORITY: &[(bool, bool, Result<(), super::error_catalog::AgentErrorCode>)] = &[
    (false, false, Ok(())),
    (false, true, Ok(())),
    (true, false, Err(super::error_catalog::AgentErrorCode::WriteScopeLeaseDenied)),
    (true, true, Ok(())),
];

pub fn validate_write_scope_authority(
    holder: &str,
    subagent_role: Option<SubagentRole>,
    is_design_agent: bool,
    write_scope: &[String],
) -> Result<(ConsoleAgentRole, super::approval_policy_op::RoleProfileId), String> {
    let actor_id = crate::shared_chips::shared_actor_role_identity(holder, subagent_role, is_design_agent);
    let holder_role = if actor_id.is_ceo {
        ConsoleAgentRole::Ceo
    } else if actor_id.is_explicit {
        ConsoleAgentRole::Explicit
    } else if actor_id.is_implicit {
        ConsoleAgentRole::Implicit
    } else {
        ConsoleAgentRole::from_agent_key(holder)
    };
    let has_write_scope = !write_scope.is_empty();
    let profile = super::approval_policy_op::resolve_role_profile_id(
        holder_role,
        subagent_role,
        is_design_agent,
        has_write_scope,
    );
    let rule = super::approval_policy_op::lookup_role_scope_and_tool(profile);
    appsdk_table_engine::find_rule(WRITE_SCOPE_AUTHORITY, |row| row.0 == has_write_scope && row.1 == rule.execution_scope.allows_write_authority()).expect("unique table rule")
        .ok_or("missing or ambiguous write authority policy")?
        .2.map_err(|code| super::error_catalog::format_agent_error(
            code,
            &format!(
                "[写域一致性拒绝] 角色 {holder_role:?} (holder=`{holder}`, profile={profile:?}, subagent={subagent_role:?}) 为只读或非代码写域角色，不具备写域（writeScope={write_scope:?}）的写权限，拒绝启动执行。"
            ),
        ))?;
    Ok((holder_role, profile))
}

pub fn resolve_execution_holder_authority<'a>(
    snap: &'a TaskSnapshot,
) -> Result<ExecutionHolderAuthority<'a>, String> {
    let holder = effective_execution_holder(snap);
    let (holder_role, profile) = validate_write_scope_authority(
        holder,
        snap.subagent_role,
        snap.is_design_member(),
        &snap.write_scope,
    )?;
    Ok(ExecutionHolderAuthority {
        holder,
        holder_role,
        profile,
        requires_write_domain: !snap.write_scope.is_empty(),
    })
}

enum GuardAction {
    Allow,
    Deny(&'static str),
    DeliveryBlock,
    Diagnostic,
    Resolve(&'static str),
}

type TaskGuard = (TaskOp, fn(&TaskSnapshot, &TaskOpContext) -> bool, GuardAction);

const TASK_GUARDS: &[TaskGuard] = &[
    (TaskOp::Close, |_, c| c.engineering_delivery_blocked_reason.is_some(), GuardAction::DeliveryBlock),
    (TaskOp::Close, |_, c| matches!(c.caller_role, Some(ConsoleAgentRole::Explicit | ConsoleAgentRole::Ceo)), GuardAction::Allow),
    (TaskOp::Close, |s, c| c.is_agent_issued && !matches!(
        s.current_owner.as_deref().map(ConsoleAgentRole::from_agent_key),
        Some(ConsoleAgentRole::Explicit | ConsoleAgentRole::Ceo)
    ), GuardAction::Deny("由上级 Agent 派发的任务应交回派发者验收关闭")),
    (TaskOp::Close, |_, c| c.has_live_subtasks, GuardAction::Deny("仍有运行中的子任务尚未收口")),
    (TaskOp::InspectStall, |_, c| c.waiting_on_timer, GuardAction::Deny("任务正在等待定时唤醒，非卡滞")),
    (TaskOp::InspectStall, |_, c| c.waiting_on_managed_exec, GuardAction::Deny("任务正在等待托管命令执行结果，非卡滞")),
    (TaskOp::Audit, |s, _| s.subagent_role == Some(SubagentRole::Auditor),
        GuardAction::Deny("审计子任务自身不重复发起独立 Review")),
    (TaskOp::Enqueue, |_, c| c.is_paused, GuardAction::Deny("所属项目或 Agent 已暂停推理，禁止入队")),
    (TaskOp::Enqueue, |s, _| matches!(s.status, TaskStatus::Waiting | TaskStatus::Blocked)
        && s.pending_approval.as_ref().is_some_and(|ap| ap.requires_human),
        GuardAction::Deny("任务正在等待人类确认，禁止自动入队")),
    (TaskOp::StartExecution, |_, c| c.is_paused, GuardAction::Deny("所属项目或 Agent 已暂停推理，禁止启动执行")),
    (TaskOp::AskUser, |_, c| c.caller_role.is_some_and(|role|
        approval_policy_op::resolve_escalation_route(role, ApprovalTrigger::AskUser).0 == ApprovalRouteTarget::Forbidden),
        GuardAction::Deny("角色边界红线：非显式 Agent（隐式/记忆/审计 Agent）禁止调用 ask.user 直接向用户提问；请调用 ask.agent(question, options) 向派发 Ticket 的上游 Agent 提问或申请审批。")),
    (TaskOp::AskUser, |s, c| c.caller_role == Some(ConsoleAgentRole::Explicit)
        && (s.is_system_diagnostic() || s.creator_id.as_deref() == Some("framework-monitor")), GuardAction::Diagnostic),
    (TaskOp::ApproveApproval, has_resolution_context, GuardAction::Resolve("approve")),
    (TaskOp::RejectApproval, has_resolution_context, GuardAction::Resolve("reject")),
    (TaskOp::EscalateApproval, |s, _| s.pending_approval.is_none(),
        GuardAction::Deny("当前任务不存在待处理的审批请求，框架拒绝凭空补造审批")),
    (TaskOp::AcceptHumanReply, |s, _| s.pending_approval.as_ref().map_or(
        s.status != TaskStatus::Waiting, |ap| !ap.requires_human && ap.current_approver != "human"
    ), GuardAction::Deny("当前任务未在等待人类回复")),
];

fn has_resolution_context(s: &TaskSnapshot, c: &TaskOpContext) -> bool {
    c.approval_channel.is_some() && s.pending_approval.is_some()
}

fn task_guard(snap: &TaskSnapshot, op: TaskOp, ctx: &TaskOpContext) -> Result<(), String> {
    match appsdk_table_engine::decide(&(TASK_GUARDS).iter().collect::<Vec<_>>(), appsdk_table_engine::Mode::Ordered, |__r| { let r = *__r; r.0 == op && r.1(snap, ctx) }, |__r| Ok(*__r)).ok().and_then(|__v| __v.into_iter().next()).map(|r| &r.2) {
        None | Some(GuardAction::Allow) => Ok(()),
        Some(GuardAction::Deny(reason)) => Err((*reason).to_owned()),
        Some(GuardAction::DeliveryBlock) => Err(ctx.engineering_delivery_blocked_reason.clone().expect("delivery block")),
        Some(GuardAction::Diagnostic) => Err(format!(
            "内部系统诊断红线：系统巡检/守护任务禁止通过 ask.user 打扰人类，请直接自主收口或调用 ask.agent 上报 CEO（{}）。",
            ha_types::DEFAULT_CEO_AGENT_KEY
        )),
        Some(GuardAction::Resolve(decision)) => {
            let ap = snap.pending_approval.as_ref().expect("pending approval");
            approval_policy_op::authorize_approval_resolution(
                ctx.approval_channel.expect("approval channel"), decision, ap.requires_human,
                &ap.current_approver, &ap.requested_by, ap.blocked_capability,
            ).map(|_| ())
        }
    }
}

pub fn enabled_task_operations(snap: &TaskSnapshot, ctx: &TaskOpContext) -> Vec<EnabledOp<TaskOp>> {
    let state = classify_task_lifecycle_state(snap);
    appsdk_table_engine::decide(ALL_TASK_OPS, appsdk_table_engine::Mode::All, |_| true, |&op| Ok(match task_plan(snap, state, op, ctx, TASK_TRANSITIONS) {
        Ok(plan) => EnabledOp::allow(plan.op),
        Err(reason) => EnabledOp::deny(op, reason),
    })).expect("declared task operations")
}

pub fn is_task_op_enabled(ops: &[EnabledOp<TaskOp>], target: TaskOp) -> bool {
    matches!(appsdk_table_engine::find_rule(ops, |entry| entry.op == target), Ok(Some(entry)) if entry.enabled)
}

pub fn evaluate_task_transition(
    snap: &TaskSnapshot,
    op: TaskOp,
    ctx: &TaskOpContext,
) -> Result<TaskTransitionPlan, String> {
    task_plan(snap, classify_task_lifecycle_state(snap), op, ctx, TASK_TRANSITIONS)
}

fn task_plan(
    snap: &TaskSnapshot, state: TaskLifecycleState, op: TaskOp, ctx: &TaskOpContext,
    transitions: &[TaskEdge],
) -> Result<TaskTransitionPlan, String> {
    // Archive is an overlay. Its inverse exists exactly for the underlying
    // lifecycle states with an Archive edge, without a second list of states.
    const INVERSES: &[(TaskOp, TaskOp)] = &[(TaskOp::Unarchive, TaskOp::Archive)];
    let edge = match appsdk_table_engine::find_rule(INVERSES, |r| r.0 == op)? {
        Some(&(_, forward)) => {
            let preserved = appsdk_table_engine::decide(&(LIFECYCLE).iter().collect::<Vec<_>>(), appsdk_table_engine::Mode::Ordered, |__r| { let r = *__r; r.1 != TaskLifecycleState::Archived && r.0(snap) }, |__r| Ok(*__r)).ok().and_then(|__v| __v.into_iter().next())
                .ok_or("TASK_MISSING_LIFECYCLE")?.1;
            match eval_task_ontology_edge(preserved, forward, transitions)? {
                Some(to) if to == state => Some(TaskEdge::new(to, op, preserved)),
                _ => None,
            }
        }
        None => eval_task_ontology_edge(state, op, transitions)?
            .map(|to| TaskEdge::new(state, op, to)),
    }.ok_or_else(|| task_table_deny_reason(snap, state, op))?;
    task_guard(snap, edge.op, ctx)?;
    let &(op, _, event_kind, project) =
        appsdk_table_engine::find_rule(TASK_EFFECTS, |r| r.0 == edge.op && r.1(&edge))?
            .ok_or("TASK_EVENT_TARGET_MISMATCH")?;
    let (next_status, next_stage) = project(snap);
    Ok(TaskTransitionPlan { op, next_status, next_stage, event_kind })
}

enum StageAction { RejectRevival, Close, Set }
const STAGE_UPDATES: &[(fn(&TaskSnapshot, &str) -> bool, StageAction)] = &[
    (|s, stage| matches!(stage, "executing" | "dispatching") && is_closed_or_terminal(s), StageAction::RejectRevival),
    (|_, stage| stage == "closed", StageAction::Close),
    (|_, _| true, StageAction::Set),
];

pub fn evaluate_task_stage_update(
    snap: &TaskSnapshot,
    raw_stage: &str,
) -> Result<Option<String>, String> {
    match appsdk_table_engine::decide(&(STAGE_UPDATES).iter().collect::<Vec<_>>(), appsdk_table_engine::Mode::Ordered, |__r| { let r = *__r; r.0(snap, raw_stage) }, |__r| Ok(*__r)).ok().and_then(|__v| __v.into_iter().next()).expect("stage update policy").1 {
        StageAction::RejectRevival => Err(super::error_catalog::format_agent_error(
            super::error_catalog::AgentErrorCode::TaskTerminalMutationForbidden,
            &format!(
                "任务 {} 已关闭（stage={:?}, status={:?}），已关闭任务不可再置为 stage={raw_stage}，请使用 task.resume 的 re-open 入口",
                snap.task_id, snap.stage, snap.status
            ),
        )),
        StageAction::Close => Ok(None),
        StageAction::Set => Ok(Some(raw_stage.to_owned())),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ManagerHandoffOp {
    Accept,
    Reject,
}

impl ManagerHandoffOp {
    pub const fn decision_event_kind(self) -> &'static str {
        match self {
            Self::Accept => "task.accepted",
            Self::Reject => "task.rejected",
        }
    }

    pub const fn opposite_event_kind(self) -> &'static str {
        match self {
            Self::Accept => "task.rejected",
            Self::Reject => "task.accepted",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Accept => "accepted",
            Self::Reject => "rejected",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StopTimeoutPolicyRow {
    pub is_steer: bool,
    pub min_ms: u64,
    pub max_ms: u64,
    pub default_ms: u64,
}

// @table:decisions object=StopTimeoutPolicy module=task_fsm_op
pub const STOP_TIMEOUT_POLICY_TABLE: &[StopTimeoutPolicyRow] = &[
    StopTimeoutPolicyRow {
        is_steer: true,
        min_ms: 50,
        max_ms: 120_000,
        default_ms: 30_000,
    },
    StopTimeoutPolicyRow {
        is_steer: false,
        min_ms: 50,
        max_ms: 120_000,
        default_ms: 30_000,
    },
];

pub fn resolve_stop_timeout_ms(configured_ms: u64, is_steer: bool) -> Result<u64, String> {
    let row = appsdk_table_engine::find_rule(STOP_TIMEOUT_POLICY_TABLE, |r| r.is_steer == is_steer)
        .map_err(|code| format!("STOP_TIMEOUT_POLICY_TABLE conflict: {code}"))?
        .ok_or_else(|| format!("STOP_TIMEOUT_POLICY_TABLE missing rule for is_steer={is_steer}"))?;
    if configured_ms == 0 {
        Ok(row.default_ms)
    } else {
        Ok(configured_ms.clamp(row.min_ms, row.max_ms))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PriorManagerDecisionState {
    None,
    SameDecision,
    OppositeDecision,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ManagerHandoffDenyReason {
    NotPersistedManager,
    OppositeDecisionRecorded,
    StaleOrNotReadyForReview,
    MissingRejectionReason,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ManagerHandoffVerdict {
    /// Persist `task.accepted` via ownerEpoch CAS and release eligible dependents once.
    AcceptAndWakeDependents,
    /// Persist `task.rejected` via ownerEpoch CAS with `nextDeliveryVersion = version + 1` and enqueue for repair.
    RejectAndRequeueWithVersionBump,
    /// Idempotent replay with zero journal writes and zero duplicate wakes.
    ReplayIdempotentNoop,
    /// Crash-gap recovery replay for `task.accepted`: zero task-journal writes, wake unreleased dependents once.
    ReplayWakeDependents,
    /// Crash-gap recovery replay for `task.rejected`: enqueue task when no `task.queued`/`task.started` followed the rejection.
    ReplayRequeueRejected,
    /// Explicit refusal with zero writes.
    Deny(ManagerHandoffDenyReason),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ManagerHandoffFacts {
    pub op: ManagerHandoffOp,
    pub is_persisted_manager: bool,
    pub prior_decision: PriorManagerDecisionState,
    pub current_delivery_matches: bool,
    pub has_non_empty_reason: bool,
    pub accept_replay_has_unreleased_dependents: bool,
    pub reject_replay_needs_crash_gap_requeue: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ManagerHandoffRule {
    pub op: Option<ManagerHandoffOp>,
    pub is_persisted_manager: bool,
    pub prior_decision: Option<PriorManagerDecisionState>,
    pub current_delivery_matches: Option<bool>,
    pub has_non_empty_reason: Option<bool>,
    pub accept_replay_has_unreleased_dependents: Option<bool>,
    pub reject_replay_needs_crash_gap_requeue: Option<bool>,
    pub verdict: ManagerHandoffVerdict,
}

// @table:decisions object=ManagerHandoffDecision module=task_fsm_op
pub const MANAGER_HANDOFF_DECISION_TABLE: &[ManagerHandoffRule] = &[
    ManagerHandoffRule {
        op: None,
        is_persisted_manager: false,
        prior_decision: None,
        current_delivery_matches: None,
        has_non_empty_reason: None,
        accept_replay_has_unreleased_dependents: None,
        reject_replay_needs_crash_gap_requeue: None,
        verdict: ManagerHandoffVerdict::Deny(ManagerHandoffDenyReason::NotPersistedManager),
    },
    ManagerHandoffRule {
        op: None,
        is_persisted_manager: true,
        prior_decision: Some(PriorManagerDecisionState::OppositeDecision),
        current_delivery_matches: None,
        has_non_empty_reason: None,
        accept_replay_has_unreleased_dependents: None,
        reject_replay_needs_crash_gap_requeue: None,
        verdict: ManagerHandoffVerdict::Deny(ManagerHandoffDenyReason::OppositeDecisionRecorded),
    },
    ManagerHandoffRule {
        op: Some(ManagerHandoffOp::Accept),
        is_persisted_manager: true,
        prior_decision: Some(PriorManagerDecisionState::SameDecision),
        current_delivery_matches: None,
        has_non_empty_reason: None,
        accept_replay_has_unreleased_dependents: Some(true),
        reject_replay_needs_crash_gap_requeue: None,
        verdict: ManagerHandoffVerdict::ReplayWakeDependents,
    },
    ManagerHandoffRule {
        op: Some(ManagerHandoffOp::Accept),
        is_persisted_manager: true,
        prior_decision: Some(PriorManagerDecisionState::SameDecision),
        current_delivery_matches: None,
        has_non_empty_reason: None,
        accept_replay_has_unreleased_dependents: Some(false),
        reject_replay_needs_crash_gap_requeue: None,
        verdict: ManagerHandoffVerdict::ReplayIdempotentNoop,
    },
    ManagerHandoffRule {
        op: Some(ManagerHandoffOp::Reject),
        is_persisted_manager: true,
        prior_decision: Some(PriorManagerDecisionState::SameDecision),
        current_delivery_matches: None,
        has_non_empty_reason: None,
        accept_replay_has_unreleased_dependents: None,
        reject_replay_needs_crash_gap_requeue: Some(true),
        verdict: ManagerHandoffVerdict::ReplayRequeueRejected,
    },
    ManagerHandoffRule {
        op: Some(ManagerHandoffOp::Reject),
        is_persisted_manager: true,
        prior_decision: Some(PriorManagerDecisionState::SameDecision),
        current_delivery_matches: None,
        has_non_empty_reason: None,
        accept_replay_has_unreleased_dependents: None,
        reject_replay_needs_crash_gap_requeue: Some(false),
        verdict: ManagerHandoffVerdict::ReplayIdempotentNoop,
    },
    ManagerHandoffRule {
        op: None,
        is_persisted_manager: true,
        prior_decision: Some(PriorManagerDecisionState::None),
        current_delivery_matches: Some(false),
        has_non_empty_reason: None,
        accept_replay_has_unreleased_dependents: None,
        reject_replay_needs_crash_gap_requeue: None,
        verdict: ManagerHandoffVerdict::Deny(ManagerHandoffDenyReason::StaleOrNotReadyForReview),
    },
    ManagerHandoffRule {
        op: Some(ManagerHandoffOp::Accept),
        is_persisted_manager: true,
        prior_decision: Some(PriorManagerDecisionState::None),
        current_delivery_matches: Some(true),
        has_non_empty_reason: None,
        accept_replay_has_unreleased_dependents: None,
        reject_replay_needs_crash_gap_requeue: None,
        verdict: ManagerHandoffVerdict::AcceptAndWakeDependents,
    },
    ManagerHandoffRule {
        op: Some(ManagerHandoffOp::Reject),
        is_persisted_manager: true,
        prior_decision: Some(PriorManagerDecisionState::None),
        current_delivery_matches: Some(true),
        has_non_empty_reason: Some(false),
        accept_replay_has_unreleased_dependents: None,
        reject_replay_needs_crash_gap_requeue: None,
        verdict: ManagerHandoffVerdict::Deny(ManagerHandoffDenyReason::MissingRejectionReason),
    },
    ManagerHandoffRule {
        op: Some(ManagerHandoffOp::Reject),
        is_persisted_manager: true,
        prior_decision: Some(PriorManagerDecisionState::None),
        current_delivery_matches: Some(true),
        has_non_empty_reason: Some(true),
        accept_replay_has_unreleased_dependents: None,
        reject_replay_needs_crash_gap_requeue: None,
        verdict: ManagerHandoffVerdict::RejectAndRequeueWithVersionBump,
    },
];

fn opt_matches<T: Copy + Eq>(rule: Option<T>, actual: T) -> bool {
    rule.is_none_or(|expected| expected == actual)
}

/// Evaluates Manager `task.accept` / `task.reject` handoff facts strictly through
/// `appsdk_table_engine::find_rule` (unique mode). Rule ambiguity or missing rules fail closed
/// explicitly without falling back to a default verdict.
pub fn evaluate_manager_handoff_decision_with_rules(
    facts: ManagerHandoffFacts,
    rules: &[ManagerHandoffRule],
) -> Result<ManagerHandoffVerdict, String> {
    let row = appsdk_table_engine::find_rule(rules, |rule| {
        opt_matches(rule.op, facts.op)
            && rule.is_persisted_manager == facts.is_persisted_manager
            && opt_matches(rule.prior_decision, facts.prior_decision)
            && opt_matches(
                rule.current_delivery_matches,
                facts.current_delivery_matches,
            )
            && opt_matches(rule.has_non_empty_reason, facts.has_non_empty_reason)
            && opt_matches(
                rule.accept_replay_has_unreleased_dependents,
                facts.accept_replay_has_unreleased_dependents,
            )
            && opt_matches(
                rule.reject_replay_needs_crash_gap_requeue,
                facts.reject_replay_needs_crash_gap_requeue,
            )
    })
    .map_err(|code| format!("MANAGER_HANDOFF_DECISION_TABLE rule conflict: {code}"))?
    .ok_or_else(|| "MANAGER_HANDOFF_DECISION_TABLE has no matching rule (TABLE_NO_MATCH)".to_string())?;
    Ok(row.verdict)
}

pub fn evaluate_manager_handoff_decision(
    facts: ManagerHandoffFacts,
) -> Result<ManagerHandoffVerdict, String> {
    evaluate_manager_handoff_decision_with_rules(facts, MANAGER_HANDOFF_DECISION_TABLE)
}

pub fn format_manager_handoff_deny_message(
    reason: ManagerHandoffDenyReason,
    task_id: &str,
) -> String {
    match reason {
        ManagerHandoffDenyReason::NotPersistedManager => {
            format!("only the persisted task manager may decide task {task_id}")
        }
        ManagerHandoffDenyReason::OppositeDecisionRecorded => {
            "the submitted delivery already has the opposite Manager decision".into()
        }
        ManagerHandoffDenyReason::StaleOrNotReadyForReview => {
            "deliveryEventId or deliveryVersion is stale, or the task has no submitted delivery"
                .into()
        }
        ManagerHandoffDenyReason::MissingRejectionReason => {
            "reason is required for task.reject".into()
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PostTurnRequeueAction {
    Drop,
    ClearPendingAndDrop,
    CoalesceOrWake,
    WakeNow,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PostTurnRequeueFacts {
    pub had_pending_requeue: bool,
    pub turn_yielded_or_closed: bool,
    pub has_unconsumed_any: bool,
    pub has_unconsumed_immediate: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PostTurnRequeuePolicyRow {
    pub had_pending_requeue: bool,
    pub turn_yielded_or_closed: Option<bool>,
    pub has_unconsumed_any: Option<bool>,
    pub has_unconsumed_immediate: Option<bool>,
    pub action: PostTurnRequeueAction,
    pub rationale: &'static str,
}

// @table:decisions object=PostTurnRequeue module=fsm
pub const POST_TURN_REQUEUE_POLICY_TABLE: &[PostTurnRequeuePolicyRow] = &[
    PostTurnRequeuePolicyRow {
        had_pending_requeue: false,
        turn_yielded_or_closed: None,
        has_unconsumed_any: None,
        has_unconsumed_immediate: None,
        action: PostTurnRequeueAction::Drop,
        rationale: "无 pending_requeue 标记，正常退出",
    },
    PostTurnRequeuePolicyRow {
        had_pending_requeue: true,
        turn_yielded_or_closed: Some(true),
        has_unconsumed_any: Some(false),
        has_unconsumed_immediate: None,
        action: PostTurnRequeueAction::ClearPendingAndDrop,
        rationale: "轮次已让出槽位或关闭且所有通知与回执均已消费，清除陈旧 pending_requeue 不再重唤",
    },
    PostTurnRequeuePolicyRow {
        had_pending_requeue: true,
        turn_yielded_or_closed: Some(true),
        has_unconsumed_any: Some(true),
        has_unconsumed_immediate: Some(false),
        action: PostTurnRequeueAction::CoalesceOrWake,
        rationale: "轮次已让出或关闭且仅剩可合并后台通知时，按唤醒合并窗口处理",
    },
    PostTurnRequeuePolicyRow {
        had_pending_requeue: true,
        turn_yielded_or_closed: Some(true),
        has_unconsumed_any: Some(true),
        has_unconsumed_immediate: Some(true),
        action: PostTurnRequeueAction::WakeNow,
        rationale: "轮次已让出或关闭且存在未消费的立即输入或定向指令时，立即重入队",
    },
    PostTurnRequeuePolicyRow {
        had_pending_requeue: true,
        turn_yielded_or_closed: Some(false),
        has_unconsumed_any: None,
        has_unconsumed_immediate: None,
        action: PostTurnRequeueAction::WakeNow,
        rationale: "轮次仍在活跃运行态中断，保持立即重入队衔接",
    },
];

pub fn evaluate_post_turn_requeue_policy(
    facts: PostTurnRequeueFacts,
) -> Result<PostTurnRequeueAction, String> {
    let opt = |expected: Option<bool>, actual: bool| expected.is_none_or(|v| v == actual);
    let row = appsdk_table_engine::find_rule(POST_TURN_REQUEUE_POLICY_TABLE, |rule| {
        rule.had_pending_requeue == facts.had_pending_requeue
            && opt(rule.turn_yielded_or_closed, facts.turn_yielded_or_closed)
            && opt(rule.has_unconsumed_any, facts.has_unconsumed_any)
            && opt(rule.has_unconsumed_immediate, facts.has_unconsumed_immediate)
    })
    .map_err(|code| code.to_string())?
    .ok_or_else(|| "missing post turn requeue policy rule".to_string())?;
    Ok(row.action)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_snap(status: TaskStatus, stage: Option<TaskStage>) -> TaskSnapshot {
        let mut s: TaskSnapshot = serde_json::from_value(serde_json::json!({
            "taskId": "task-test",
            "title": "test",
            "directive": "do work",
            "ownerEpoch": 0,
            "status": status,
            "stage": stage,
            "createdAt": "2026-12-09T00:00:00Z",
            "updatedAt": "2026-12-09T00:00:00Z"
        }))
        .unwrap();
        s.status = status;
        s.stage = stage;
        s
    }

    #[test]
    fn task_plan_follows_the_selected_transition_target() {
        let snap = mk_snap(TaskStatus::Queued, Some(TaskStage::Executing));
        let ctx = TaskOpContext::default();
        let state = classify_task_lifecycle_state(&snap);
        let op = TaskOp::StartExecution;
        let mut edge = *appsdk_table_engine::find_rule(TASK_TRANSITIONS, |r| {
            r.from == state && r.op == op
        }).unwrap().unwrap();
        let original = evaluate_task_transition(&snap, op, &ctx).unwrap();
        assert_eq!(original.next_status, TaskStatus::Running);
        edge.to = TaskLifecycleState::Waiting;
        assert_eq!(task_plan(&snap, state, op, &ctx, &[edge]).unwrap_err(), "TASK_EVENT_TARGET_MISMATCH");
        assert_eq!(
            task_plan(&snap, state, op, &ctx, &[edge, edge]).unwrap_err(),
            "TABLE_RULE_AMBIGUOUS"
        );
    }

    #[test]
    fn task_targets_match_journal_after_rejection_reopen_start_and_close() {
        use std::collections::BTreeMap;
        struct Journal(ha_store::JsonlStore);
        impl Drop for Journal {
            fn drop(&mut self) {
                std::fs::remove_dir_all(self.0.root_dir()).unwrap();
            }
        }
        let dir = std::env::temp_dir().join(format!("ha-task-fsm-{}", uuid::Uuid::new_v4()));
        let journal = Journal(ha_store::JsonlStore::new(dir));
        let store = &journal.0;
        let ctx = TaskOpContext::default();
        for (id, initial, expected) in [
            ("waiting", "task.waiting", TaskLifecycleState::Waiting),
            ("blocked", "task.blocked", TaskLifecycleState::Blocked),
        ] {
            let path = store.journal_path(id);
            store.append(&path, "task.created", BTreeMap::new()).unwrap();
            let asked_by = BTreeMap::from([("askedBy".into(), "proj:explicit".into())]);
            store.append(&path, initial, asked_by).unwrap();
            let mut snap = store.rebuild_task_snapshot(id).unwrap();
            assert_eq!(classify_task_lifecycle_state(&snap), expected);
            for (op, data, target) in [
                (TaskOp::RejectApproval, BTreeMap::from([("decision".into(), "rejected".into())]), TaskLifecycleState::ClosedOther),
                (TaskOp::Reopen, BTreeMap::new(), TaskLifecycleState::Queued),
                (TaskOp::StartExecution, BTreeMap::new(), TaskLifecycleState::Running),
                (TaskOp::Close, BTreeMap::from([("outcome".into(), "succeeded".into())]), TaskLifecycleState::ClosedSucceeded),
            ] {
                let state = classify_task_lifecycle_state(&snap);
                assert!(is_task_op_enabled(&enabled_task_operations(&snap, &ctx), op));
                let plan = evaluate_task_transition(&snap, op, &ctx).unwrap();
                store.append(&path, plan.event_kind, data).unwrap();
                snap = store.rebuild_task_snapshot(id).unwrap();
                assert_eq!((plan.next_status, plan.next_stage), (snap.status, snap.stage));
                assert_eq!(classify_task_lifecycle_state(&snap), target);
                let edge = appsdk_table_engine::find_rule(TASK_TRANSITIONS, |r| {
                    r.from == state && r.op == op
                }).unwrap().unwrap();
                assert_eq!(edge.to, target, "{state:?} {op:?}");
            }
            for op in [TaskOp::Archive, TaskOp::Unarchive] {
                let plan = evaluate_task_transition(&snap, op, &ctx).unwrap();
                store.append(&path, plan.event_kind, BTreeMap::new()).unwrap();
                snap = store.rebuild_task_snapshot(id).unwrap();
                assert_eq!((plan.next_status, plan.next_stage), (snap.status, snap.stage));
            }
            assert_eq!(classify_task_lifecycle_state(&snap), TaskLifecycleState::ClosedSucceeded);
        }
    }

    #[test]
    fn task_fsm_distinguishes_idle_yielded_from_closed_succeeded_and_isolates_resume_vs_reopen() {
        let ctx = TaskOpContext::default();

        // IdleYielded (`status == Succeeded, stage != Closed`): allows Reopen & Close, denies Resume
        let yielded = mk_snap(TaskStatus::Succeeded, Some(TaskStage::Executing));
        assert_eq!(classify_task_lifecycle_state(&yielded), TaskLifecycleState::IdleYielded);
        let y_ops = enabled_task_operations(&yielded, &ctx);
        assert!(is_task_op_enabled(&y_ops, TaskOp::Reopen));
        assert!(is_task_op_enabled(&y_ops, TaskOp::Close));
        assert!(!is_task_op_enabled(&y_ops, TaskOp::Resume));

        // ClosedSucceeded (`status == Succeeded, stage == Closed`): denies BOTH Reopen and Close!
        let closed_ok = mk_snap(TaskStatus::Succeeded, Some(TaskStage::Closed));
        assert_eq!(classify_task_lifecycle_state(&closed_ok), TaskLifecycleState::ClosedSucceeded);
        let c_ops = enabled_task_operations(&closed_ok, &ctx);
        assert!(!is_task_op_enabled(&c_ops, TaskOp::Reopen));
        assert!(!is_task_op_enabled(&c_ops, TaskOp::Close));
        assert!(is_task_op_enabled(&c_ops, TaskOp::Archive));
        assert!(is_task_op_enabled(&c_ops, TaskOp::Audit));

        for st in [
            TaskStatus::Created,
            TaskStatus::Queued,
            TaskStatus::Running,
            TaskStatus::Waiting,
            TaskStatus::Blocked,
        ] {
            let s = mk_snap(st, Some(TaskStage::Executing));
            let ops = enabled_task_operations(&s, &ctx);
            assert!(is_task_op_enabled(&ops, TaskOp::Resume), "{st:?} must allow Resume");
            assert!(is_task_op_enabled(&ops, TaskOp::Stop), "{st:?} must allow Stop");
            assert!(is_task_op_enabled(&ops, TaskOp::Steer), "{st:?} must allow Steer");
            assert!(!is_task_op_enabled(&ops, TaskOp::Reopen), "{st:?} must NOT allow Reopen");
            assert!(!is_task_op_enabled(&ops, TaskOp::Archive), "{st:?} must NOT allow Archive");
            assert!(evaluate_task_transition(&s, TaskOp::Resume, &ctx).is_ok());
            assert!(evaluate_task_transition(&s, TaskOp::Archive, &ctx).is_err());
        }

        for st in [TaskStatus::Stopped, TaskStatus::Failed] {
            let s = mk_snap(st, Some(TaskStage::Executing));
            let ops = enabled_task_operations(&s, &ctx);
            assert!(!is_task_op_enabled(&ops, TaskOp::Resume), "{st:?} must deny Resume");
            assert!(is_task_op_enabled(&ops, TaskOp::Reopen), "{st:?} must allow Reopen");
            assert!(is_task_op_enabled(&ops, TaskOp::Archive), "{st:?} must allow Archive");
            let err = evaluate_task_transition(&s, TaskOp::Resume, &ctx).unwrap_err();
            assert!(err.contains("不可 resume"));
        }

        // Engineering delivery block overlays `TaskOp::Close` in `availableOperations`
        let rfr = mk_snap(TaskStatus::ReadyForReview, Some(TaskStage::ReadyForReview));
        assert!(is_task_op_enabled(&enabled_task_operations(&rfr, &ctx), TaskOp::Close));
        let unreviewed_ctx = TaskOpContext {
            caller_role: Some(ConsoleAgentRole::Explicit),
            engineering_delivery_blocked_reason: Some("缺失独立 .md ReviewReceipt".into()),
            ..Default::default()
        };
        assert!(!is_task_op_enabled(
            &enabled_task_operations(&rfr, &unreviewed_ctx),
            TaskOp::Close
        ));
        assert_eq!(
            enabled_task_operations(&rfr, &unreviewed_ctx)
                .into_iter()
                .find(|op| op.op == TaskOp::Close)
                .and_then(|op| op.reason),
            Some("缺失独立 .md ReviewReceipt".into())
        );

        let delegated = TaskOpContext {
            is_agent_issued: true,
            has_live_subtasks: true,
            ..Default::default()
        };
        assert_eq!(
            enabled_task_operations(&rfr, &delegated)
                .into_iter()
                .find(|op| op.op == TaskOp::Close)
                .and_then(|op| op.reason),
            Some("由上级 Agent 派发的任务应交回派发者验收关闭".into())
        );
        let manager = TaskOpContext {
            caller_role: Some(ConsoleAgentRole::Explicit),
            has_live_subtasks: true,
            ..Default::default()
        };
        assert!(is_task_op_enabled(
            &enabled_task_operations(&rfr, &manager),
            TaskOp::Close
        ));
    }

    #[test]
    fn pending_wake_reopens_closed_success_only_for_unread_input_and_keeps_idle_yielded() {
        let closed = mk_snap(TaskStatus::Succeeded, Some(TaskStage::Closed));
        assert_eq!(classify_task_lifecycle_state(&closed), TaskLifecycleState::ClosedSucceeded);
        assert!(pending_wake_plan(&closed, true, false, false).unwrap().is_none());

        let with_unread_input = pending_wake_plan(&closed, true, true, false)
            .unwrap()
            .expect("unread input must reopen a closed shared main session");
        assert_eq!(with_unread_input.op, TaskOp::Reopen);
        assert_eq!(with_unread_input.next_status, TaskStatus::Queued);
        assert!(pending_wake_plan(&closed, false, true, false).unwrap().is_some());

        let yielded = mk_snap(TaskStatus::Succeeded, Some(TaskStage::Executing));
        assert_eq!(classify_task_lifecycle_state(&yielded), TaskLifecycleState::IdleYielded);
        let yielded_wake = pending_wake_plan(&yielded, false, false, false)
            .unwrap()
            .expect("IdleYielded keeps its existing pending-wake reopen behavior");
        assert_eq!(yielded_wake.op, TaskOp::Reopen);
        assert_eq!(yielded_wake.next_status, TaskStatus::Queued);

        let mut waiting = mk_snap(TaskStatus::Waiting, Some(TaskStage::Executing));
        assert!(pending_wake_plan(&waiting, false, false, false).unwrap().is_none());
        let waiting_wake = pending_wake_plan(&waiting, false, true, false)
            .unwrap()
            .expect("Waiting standby with unread mid-turn input must wake via Enqueue");
        assert_eq!(waiting_wake.op, TaskOp::Enqueue);
        assert_eq!(waiting_wake.next_status, TaskStatus::Queued);

        waiting.stage = Some(TaskStage::WaitingUser);
        assert!(
            pending_wake_plan(&waiting, false, true, false).unwrap().is_none(),
            "WaitingUser must never auto-wake without explicit user reply"
        );
    }

    #[test]
    fn task_fsm_governs_start_execution_and_approval_lifecycle_transitions() {
        let mut s = mk_snap(TaskStatus::Queued, Some(TaskStage::Executing));
        assert!(evaluate_task_transition(&s, TaskOp::StartExecution, &TaskOpContext::default()).is_ok());

        s.status = TaskStatus::Waiting;
        assert!(evaluate_task_transition(&s, TaskOp::StartExecution, &TaskOpContext::default()).is_err());

        s.status = TaskStatus::Blocked;
        s.pending_approval = Some(ha_types::PendingApproval {
            approval_id: "ap-1".into(),
            kind: ha_types::ApprovalKind::Feedback,
            reason: "internal".into(),
            requested_by: "proj-a:implicit".into(),
            origin_initiator: "proj-a:explicit".into(),
            current_approver: "proj-a:explicit".into(),
            escalation_chain: vec!["proj-a:explicit".into(), "human".into()],
            requires_human: false,
            blocked_capability: None,
            created_at: "2026-12-09T00:00:00Z".into(),
        });
        assert!(evaluate_task_transition(
            &s,
            TaskOp::ApproveApproval,
            &TaskOpContext {
                approval_channel: Some(ApprovalChannel::Human),
                ..Default::default()
            }
        )
        .is_ok());
        assert!(evaluate_task_transition(
            &s,
            TaskOp::ApproveApproval,
            &TaskOpContext {
                approval_channel: Some(ApprovalChannel::Agent),
                ..Default::default()
            }
        )
        .is_ok());
        assert!(evaluate_task_transition(&s, TaskOp::EscalateApproval, &TaskOpContext::default()).is_ok());

        s.pending_approval.as_mut().unwrap().requires_human = true;
        s.pending_approval.as_mut().unwrap().current_approver = "human".into();
        assert!(evaluate_task_transition(
            &s,
            TaskOp::ApproveApproval,
            &TaskOpContext {
                approval_channel: Some(ApprovalChannel::Agent),
                ..Default::default()
            }
        )
        .is_err());
    }

    #[test]
    fn execution_holder_uses_agent_key_and_enforces_write_domain_authority_table() {
        let mut s = mk_snap(TaskStatus::Queued, Some(TaskStage::Executing));
        s.agent_key = Some("proj-a:implicit".into());
        s.current_owner = Some("proj-a:explicit".into());
        s.write_scope = vec!["src/lib.rs".into()];
        let auth = resolve_execution_holder_authority(&s).unwrap();
        assert_eq!(auth.holder, "proj-a:implicit");
        assert_eq!(auth.holder_role, ConsoleAgentRole::Implicit);
        assert!(auth.requires_write_domain);

        let mut worker = mk_snap(TaskStatus::Queued, Some(TaskStage::Executing));
        worker.agent_key = Some("proj-a:implicit".into());
        worker.subagent_role = Some(SubagentRole::Worker);
        assert!(resolve_execution_holder_authority(&worker).is_ok());
        worker.write_scope = vec!["crates/ha-runtime/src/lib.rs".into()];
        assert!(resolve_execution_holder_authority(&worker).is_ok());

        for (agent_key, sub_role) in [
            ("proj-a:explicit", None),
            ("global:ceo", None),
        ] {
            let mut writable = mk_snap(TaskStatus::Queued, Some(TaskStage::Executing));
            writable.agent_key = Some(agent_key.into());
            writable.current_owner = Some(agent_key.into());
            writable.subagent_role = sub_role;
            assert!(resolve_execution_holder_authority(&writable).is_ok());
            writable.write_scope = vec!["src/main.rs".into()];
            assert!(resolve_execution_holder_authority(&writable).is_ok());
        }

        for (agent_key, sub_role) in [
            ("proj-a:memory", None),
            ("proj-a:auditor", None),
            ("proj-a:implicit", Some(SubagentRole::Reviewer)),
            ("proj-a:implicit", Some(SubagentRole::Auditor)),
        ] {
            let mut denied = mk_snap(TaskStatus::Queued, Some(TaskStage::Executing));
            denied.agent_key = Some(agent_key.into());
            denied.current_owner = Some(agent_key.into());
            denied.subagent_role = sub_role;
            denied.write_scope = vec!["src/main.rs".into()];
            let err = resolve_execution_holder_authority(&denied).unwrap_err();
            assert!(err.contains("写域一致性拒绝"), "unexpected error: {err}");
        }
    }

    #[test]
    fn manager_handoff_decision_table_covers_every_fact_combination_uniquely() {
        for op in [ManagerHandoffOp::Accept, ManagerHandoffOp::Reject] {
            for is_persisted_manager in [false, true] {
                for prior_decision in [
                    PriorManagerDecisionState::None,
                    PriorManagerDecisionState::SameDecision,
                    PriorManagerDecisionState::OppositeDecision,
                ] {
                    for current_delivery_matches in [false, true] {
                        for has_non_empty_reason in [false, true] {
                            for accept_replay_has_unreleased_dependents in [false, true] {
                                for reject_replay_needs_crash_gap_requeue in [false, true] {
                                    let facts = ManagerHandoffFacts {
                                        op,
                                        is_persisted_manager,
                                        prior_decision,
                                        current_delivery_matches,
                                        has_non_empty_reason,
                                        accept_replay_has_unreleased_dependents,
                                        reject_replay_needs_crash_gap_requeue,
                                    };
                                    let verdict = evaluate_manager_handoff_decision(facts)
                                        .unwrap_or_else(|e| {
                                            panic!("facts {facts:?} failed table lookup: {e}")
                                        });
                                    if !is_persisted_manager {
                                        assert_eq!(
                                            verdict,
                                            ManagerHandoffVerdict::Deny(
                                                ManagerHandoffDenyReason::NotPersistedManager
                                            )
                                        );
                                    } else if prior_decision
                                        == PriorManagerDecisionState::OppositeDecision
                                    {
                                        assert_eq!(
                                            verdict,
                                            ManagerHandoffVerdict::Deny(
                                                ManagerHandoffDenyReason::OppositeDecisionRecorded
                                            )
                                        );
                                    } else if prior_decision == PriorManagerDecisionState::None
                                        && !current_delivery_matches
                                    {
                                        assert_eq!(
                                            verdict,
                                            ManagerHandoffVerdict::Deny(
                                                ManagerHandoffDenyReason::StaleOrNotReadyForReview
                                            )
                                        );
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn manager_handoff_decision_table_rejects_conflicting_rules_explicitly() {
        let mut conflicting = MANAGER_HANDOFF_DECISION_TABLE.to_vec();
        conflicting.push(ManagerHandoffRule {
            op: Some(ManagerHandoffOp::Accept),
            is_persisted_manager: true,
            prior_decision: Some(PriorManagerDecisionState::None),
            current_delivery_matches: Some(true),
            has_non_empty_reason: None,
            accept_replay_has_unreleased_dependents: None,
            reject_replay_needs_crash_gap_requeue: None,
            verdict: ManagerHandoffVerdict::ReplayIdempotentNoop,
        });
        let err = evaluate_manager_handoff_decision_with_rules(
            ManagerHandoffFacts {
                op: ManagerHandoffOp::Accept,
                is_persisted_manager: true,
                prior_decision: PriorManagerDecisionState::None,
                current_delivery_matches: true,
                has_non_empty_reason: false,
                accept_replay_has_unreleased_dependents: false,
                reject_replay_needs_crash_gap_requeue: false,
            },
            &conflicting,
        )
        .unwrap_err();
        assert!(
            err.contains("TABLE_RULE_AMBIGUOUS"),
            "conflicting Manager handoff rules must fail closed with TABLE_RULE_AMBIGUOUS: {err}"
        );
    }

    #[test]
    fn task_ontology_transitions_bind_and_reject_duplicates_and_missing_edges() {
        let dup_rules = [
            OntologyTransitionRule {
                from: TaskLifecycleState::Queued,
                op: TaskOp::StartExecution,
                to: TaskLifecycleState::Running,
                guard: task_guard_allow,
            },
            OntologyTransitionRule {
                from: TaskLifecycleState::Queued,
                op: TaskOp::StartExecution,
                to: TaskLifecycleState::Waiting,
                guard: task_guard_allow,
            },
        ];
        assert!(matches!(
            ha_ontology().transitions("Task", &dup_rules),
            Err("TABLE_RULE_AMBIGUOUS")
        ));
        assert_eq!(
            task_transitions().transition(
                TaskLifecycleState::ClosedSucceeded,
                TaskOp::Reopen,
                &()
            ),
            Err("ONTOLOGY_TRANSITION_MISSING")
        );
        assert_eq!(
            task_transitions().transition(
                TaskLifecycleState::Queued,
                TaskOp::StartExecution,
                &()
            ),
            Ok(TaskLifecycleState::Running)
        );
    }

    #[test]
    fn stop_timeout_policy_resolves_defaults_passthrough_and_clamping() {
        for is_steer in [true, false] {
            assert_eq!(resolve_stop_timeout_ms(0, is_steer).unwrap(), 30_000);
            assert_eq!(resolve_stop_timeout_ms(120, is_steer).unwrap(), 120);
            assert_eq!(resolve_stop_timeout_ms(10, is_steer).unwrap(), 50);
            assert_eq!(resolve_stop_timeout_ms(250_000, is_steer).unwrap(), 120_000);
            assert_eq!(resolve_stop_timeout_ms(45_000, is_steer).unwrap(), 45_000);
        }
    }

    #[test]
    fn post_turn_requeue_policy_covers_all_five_rows() {
        for yielded in [false, true] {
            for any in [false, true] {
                for imm in [false, true] {
                    assert_eq!(
                        evaluate_post_turn_requeue_policy(PostTurnRequeueFacts {
                            had_pending_requeue: false,
                            turn_yielded_or_closed: yielded,
                            has_unconsumed_any: any,
                            has_unconsumed_immediate: imm,
                        })
                        .unwrap(),
                        PostTurnRequeueAction::Drop
                    );
                }
            }
        }
        assert_eq!(
            evaluate_post_turn_requeue_policy(PostTurnRequeueFacts {
                had_pending_requeue: true,
                turn_yielded_or_closed: true,
                has_unconsumed_any: false,
                has_unconsumed_immediate: false,
            })
            .unwrap(),
            PostTurnRequeueAction::ClearPendingAndDrop
        );
        assert_eq!(
            evaluate_post_turn_requeue_policy(PostTurnRequeueFacts {
                had_pending_requeue: true,
                turn_yielded_or_closed: true,
                has_unconsumed_any: true,
                has_unconsumed_immediate: false,
            })
            .unwrap(),
            PostTurnRequeueAction::CoalesceOrWake
        );
        assert_eq!(
            evaluate_post_turn_requeue_policy(PostTurnRequeueFacts {
                had_pending_requeue: true,
                turn_yielded_or_closed: true,
                has_unconsumed_any: true,
                has_unconsumed_immediate: true,
            })
            .unwrap(),
            PostTurnRequeueAction::WakeNow
        );
        assert_eq!(
            evaluate_post_turn_requeue_policy(PostTurnRequeueFacts {
                had_pending_requeue: true,
                turn_yielded_or_closed: false,
                has_unconsumed_any: false,
                has_unconsumed_immediate: false,
            })
            .unwrap(),
            PostTurnRequeueAction::WakeNow
        );
    }

    #[test]
    fn timer_fire_admission_table_exhaustively_covers_idle_and_30s_debounce() {
        assert_eq!(TIMER_IDLE_DEBOUNCE_SECS, 30);
        for timer_present in [false, true] {
            for target_inactive_or_delivered in [false, true] {
                for agent_paused in [false, true] {
                    for agent_busy in [false, true] {
                        for idle_debounce_satisfied in [false, true] {
                            let got = evaluate_timer_fire_admission(TimerFireAdmissionFacts {
                                timer_present,
                                target_inactive_or_delivered,
                                agent_paused,
                                agent_busy,
                                idle_debounce_satisfied,
                            })
                            .expect("unique rule match required");
                            let expected = if !timer_present || target_inactive_or_delivered {
                                TimerFireAdmissionAction::DropInactive
                            } else if agent_paused || agent_busy || !idle_debounce_satisfied {
                                TimerFireAdmissionAction::DeferBusyOrJitter
                            } else {
                                TimerFireAdmissionAction::FireNow
                            };
                            assert_eq!(got, expected);
                        }
                    }
                }
            }
        }
    }
}
