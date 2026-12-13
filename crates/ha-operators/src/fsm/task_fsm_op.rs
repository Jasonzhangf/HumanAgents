//! Pure Table-Driven FSM Operator for `Task` lifecycle, recovery, and UI/runtime operation enablement.
//!
//! Strict separation:
//! 1. `classify_task_lifecycle_state(snap)` -> canonical `TaskLifecycleState` (explicitly distinguishing
//!    shared/yielded `IdleYielded` (`status == Succeeded && stage != Closed`) from formally settled
//!    `ClosedSucceeded` (`status == Succeeded && stage == Closed`)).
//! 2. `TASK_TRANSITIONS: &[TransitionRule<TaskLifecycleState, TaskOp>]` via `table_engine`.
//! 3. `enabled_task_operations(snap, ctx)`: table lookup + thin context guard overlay (including
//!    unified `engineering_delivery_blocked_reason` from `adjudicate_engineering_delivery_acceptance`).
//! 4. `evaluate_task_transition(snap, op, ctx)`: legal state-transition check & target `TaskTransitionPlan`.

use super::table_engine::{table_enabled_operations, TransitionRule};
use super::EnabledOp;
use ha_types::{
    ApprovalChannel, ConsoleAgentRole, SubagentRole, TaskSnapshot, TaskStage, TaskStatus,
};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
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
    Pending { shared: bool, unread: bool },
    Boot { linked: bool, has_lease: bool },
}

#[derive(Clone, Copy)]
enum WakeGuard {
    Pending,
    SharedOrUnread,
    Boot,
    Lease,
    Linked,
}

// @table:decisions module=task-lifecycle object=AutomaticWake
const AUTOMATIC_WAKE: &[(TaskLifecycleState, WakeGuard, TaskOp)] = &[
    (TaskLifecycleState::Created, WakeGuard::Pending, TaskOp::Enqueue),
    (TaskLifecycleState::Queued, WakeGuard::Pending, TaskOp::Enqueue),
    (TaskLifecycleState::Running, WakeGuard::Pending, TaskOp::Enqueue),
    (TaskLifecycleState::Stopped, WakeGuard::Pending, TaskOp::Enqueue),
    (TaskLifecycleState::IdleYielded, WakeGuard::Pending, TaskOp::Reopen),
    (TaskLifecycleState::ClosedSucceeded, WakeGuard::SharedOrUnread, TaskOp::Reopen),
    (TaskLifecycleState::Created, WakeGuard::Lease, TaskOp::Enqueue),
    (TaskLifecycleState::Queued, WakeGuard::Boot, TaskOp::Enqueue),
    (TaskLifecycleState::Running, WakeGuard::Boot, TaskOp::Enqueue),
    (TaskLifecycleState::Stopped, WakeGuard::Linked, TaskOp::Enqueue),
];

pub fn automatic_wake_op(snap: &TaskSnapshot, wake: AutomaticWake, paused: bool) -> Option<TaskOp> {
    if paused {
        return None;
    }
    let state = classify_task_lifecycle_state(snap);
    AUTOMATIC_WAKE.iter().find_map(|&(from, guard, op)| {
        let allowed = match (guard, wake) {
            (WakeGuard::Pending, AutomaticWake::Pending { .. })
            | (WakeGuard::Boot, AutomaticWake::Boot { .. }) => true,
            (WakeGuard::SharedOrUnread, AutomaticWake::Pending { shared, unread }) => shared || unread,
            (WakeGuard::Lease, AutomaticWake::Boot { has_lease, .. }) => has_lease,
            (WakeGuard::Linked, AutomaticWake::Boot { linked, .. }) => linked,
            _ => false,
        };
        (from == state && allowed).then_some(op)
    })
}

/// ClosedSucceeded stays closed for manual Reopen. Only the guard holding
/// evidence of a pending wake may request this scoped transition.
pub fn pending_wake_plan(
    snap: &TaskSnapshot,
    shared: bool,
    unread: bool,
    paused: bool,
) -> Result<Option<TaskTransitionPlan>, String> {
    let Some(op) = automatic_wake_op(snap, AutomaticWake::Pending { shared, unread }, paused) else {
        return Ok(None);
    };
    // AUTOMATIC_WAKE owns the scoped reopen edge. It is never a manual
    // operation. Both use the same event and target from TASK_OP_EFFECTS.
    match op {
        TaskOp::Reopen => task_effect(snap, op),
        _ => evaluate_task_transition(snap, op, &TaskOpContext::default()),
    }.map(Some)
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
    // Archived: only Unarchive is legal
    TransitionRule::new(TaskLifecycleState::Archived, TaskOp::Unarchive, TaskLifecycleState::ClosedOther),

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
    TransitionRule::new(TaskLifecycleState::Waiting, TaskOp::RejectApproval, TaskLifecycleState::Failed),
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
    TransitionRule::new(TaskLifecycleState::Blocked, TaskOp::RejectApproval, TaskLifecycleState::Failed),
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

const TASK_OP_EFFECTS: &[(TaskOp, Option<TaskStatus>, Option<TaskStage>, &'static str)] = &[
    (TaskOp::Resume, Some(TaskStatus::Queued), Some(TaskStage::Executing), "task.resumed"),
    (TaskOp::Reopen, Some(TaskStatus::Queued), Some(TaskStage::Executing), "task.reopened"),
    (TaskOp::Stop, Some(TaskStatus::Stopped), Some(TaskStage::Closed), "task.stopped"),
    (TaskOp::Steer, Some(TaskStatus::Queued), Some(TaskStage::Executing), "task.steered"),
    (TaskOp::Close, Some(TaskStatus::Succeeded), Some(TaskStage::Closed), "task.closed"),
    (TaskOp::Archive, None, None, "task.archived"),
    (TaskOp::Unarchive, None, None, "task.unarchived"),
    (TaskOp::InspectStall, None, None, "task.stall_inspection_dispatched"),
    (TaskOp::Audit, None, None, "task.audit_requested"),
    (TaskOp::Enqueue, Some(TaskStatus::Queued), Some(TaskStage::Executing), "task.queued"),
    (TaskOp::StartExecution, Some(TaskStatus::Running), Some(TaskStage::Executing), "task.started"),
    (TaskOp::AskUser, Some(TaskStatus::Waiting), Some(TaskStage::WaitingUser), "task.waiting"),
    (TaskOp::AskAgent, Some(TaskStatus::Blocked), Some(TaskStage::BlockedEscalated), "task.blocked"),
    (TaskOp::ApproveApproval, Some(TaskStatus::Queued), Some(TaskStage::Executing), "task.approval_resolved"),
    (TaskOp::RejectApproval, Some(TaskStatus::Failed), Some(TaskStage::Closed), "task.approval_resolved"),
    (TaskOp::EscalateApproval, Some(TaskStatus::Blocked), Some(TaskStage::BlockedEscalated), "task.blocked"),
    (TaskOp::AcceptHumanReply, Some(TaskStatus::Queued), Some(TaskStage::Executing), "task.approval_resolved"),
];

pub fn classify_task_lifecycle_state(snap: &TaskSnapshot) -> TaskLifecycleState {
    if snap.archived {
        return TaskLifecycleState::Archived;
    }
    if snap.stage == Some(TaskStage::Closed) {
        return match snap.status {
            TaskStatus::Succeeded => TaskLifecycleState::ClosedSucceeded,
            TaskStatus::Stopped => TaskLifecycleState::ClosedStopped,
            _ => TaskLifecycleState::ClosedOther,
        };
    }
    match snap.status {
        TaskStatus::Succeeded => TaskLifecycleState::IdleYielded,
        TaskStatus::Failed => TaskLifecycleState::Failed,
        TaskStatus::Stopped => TaskLifecycleState::Stopped,
        TaskStatus::Created => TaskLifecycleState::Created,
        TaskStatus::Queued => TaskLifecycleState::Queued,
        TaskStatus::Running => TaskLifecycleState::Running,
        TaskStatus::Waiting => TaskLifecycleState::Waiting,
        TaskStatus::Blocked => TaskLifecycleState::Blocked,
        TaskStatus::ReadyForReview => TaskLifecycleState::ReadyForReview,
    }
}

fn is_closed_or_terminal(snap: &TaskSnapshot) -> bool {
    snap.stage == Some(TaskStage::Closed) || snap.status.is_terminal()
}

#[derive(Debug, Clone, Copy)]
struct TaskDenyReasonRow {
    states: Option<&'static [TaskLifecycleState]>,
    ops: &'static [TaskOp],
    reason: &'static str,
}

const fn deny_row(
    states: Option<&'static [TaskLifecycleState]>,
    ops: &'static [TaskOp],
    reason: &'static str,
) -> TaskDenyReasonRow {
    TaskDenyReasonRow {
        states,
        ops,
        reason,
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
    deny_row(None, &[TaskOp::StartExecution], "任务当前状态不可直接启动执行"),
    deny_row(None, &[TaskOp::AskUser], "已关闭或已归档任务不可向人类提问"),
    deny_row(None, &[TaskOp::AskAgent], "已关闭或已归档任务不可发起内部审批/上报"),
    deny_row(Some(ARCHIVED_OR_TERMINAL_STATES), &[TaskOp::ApproveApproval, TaskOp::RejectApproval], "已关闭或已归档任务不可审批"),
    deny_row(None, &[TaskOp::ApproveApproval, TaskOp::RejectApproval], "当前任务未处于等待/阻塞审批态"),
    deny_row(None, &[TaskOp::EscalateApproval], "已关闭或已归档任务不可升级审批"),
    deny_row(None, &[TaskOp::AcceptHumanReply], "当前任务未在等待人类回复"),
    deny_row(None, &[TaskOp::Resume], "任务已关闭或终态，不可 resume，请使用 re-open 入口"),
    deny_row(None, &[TaskOp::Enqueue], "当前状态禁止入队"),
];

fn task_table_deny_reason(state: TaskLifecycleState, op: TaskOp) -> &'static str {
    TASK_DENY_REASON_TABLE
        .iter()
        .find(|row| {
            row.ops.contains(&op)
                && row
                    .states
                    .map(|allowed| allowed.contains(&state))
                    .unwrap_or(true)
        })
        .map(|row| row.reason)
        .unwrap_or("当前状态不允许执行该操作")
}

pub fn effective_execution_holder(snap: &TaskSnapshot) -> &str {
    effective_runtime_slot(snap)
}

pub fn effective_runtime_slot(snap: &TaskSnapshot) -> &str {
    snap.agent_key
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != "user")
        .or_else(|| {
            snap.current_owner
                .as_deref()
                .map(str::trim)
                .filter(|o| !o.is_empty() && *o != "user")
        })
        .unwrap_or(ha_types::DEFAULT_CEO_AGENT_KEY)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeaseAuthorization<'a> {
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
    Lease,
    Started,
    Requeue,
}

// @table:decisions module=task-lifecycle object=StartFailure
const START_FAILURES: &[(StartFailure, &str, bool)] = &[
    (StartFailure::Conflict, "runtime.lease_conflict", false),
    (StartFailure::Admission, "runtime.start_denied", false),
    (StartFailure::Authority, "runtime.lease_write_authority_denied", true),
    (StartFailure::Spin, "runtime.anti_spin_breaker", true),
    (StartFailure::Lease, "runtime.lease_commit_failed", false),
    (StartFailure::Started, "runtime.start_commit_failed", false),
    (StartFailure::Requeue, "runtime.requeue_failed", false),
];

impl StartFailure {
    pub fn policy(self) -> (&'static str, bool) {
        let &(_, code, terminal) = START_FAILURES.iter().find(|row| row.0 == self)
            .expect("missing task admission failure policy");
        (code, terminal)
    }
}

pub fn validate_lease_write_authority(
    holder: &str,
    subagent_role: Option<SubagentRole>,
    is_design_agent: bool,
    write_scope: &[String],
) -> Result<(ConsoleAgentRole, super::approval_policy_op::RoleProfileId), String> {
    let holder_role = ConsoleAgentRole::from_agent_key(holder);
    let has_write_scope = !write_scope.is_empty();
    let profile = super::approval_policy_op::resolve_role_profile_id(
        holder_role,
        subagent_role,
        is_design_agent,
        has_write_scope,
    );
    let rule = super::approval_policy_op::lookup_role_scope_and_tool(profile);
    if has_write_scope && !rule.can_hold_write_scope_lease {
        return Err(super::error_catalog::format_agent_error(
            super::error_catalog::AgentErrorCode::WriteScopeLeaseDenied,
            &format!(
                "[租约写域一致性拒绝] 角色 {holder_role:?} (holder=`{holder}`, profile={profile:?}, subagent={subagent_role:?}) 不具备写域（writeScope={write_scope:?}）的写权限，拒绝授予执行租约。"
            ),
        ));
    }
    Ok((holder_role, profile))
}

pub fn resolve_and_validate_execution_lease<'a>(
    snap: &'a TaskSnapshot,
) -> Result<LeaseAuthorization<'a>, String> {
    let holder = effective_execution_holder(snap);
    let (holder_role, profile) = validate_lease_write_authority(
        holder,
        snap.subagent_role,
        snap.is_design_member(),
        &snap.write_scope,
    )?;
    Ok(LeaseAuthorization {
        holder,
        holder_role,
        profile,
        requires_write_domain: !snap.write_scope.is_empty(),
    })
}

/// Pure isolated operation-enablement table for `Task`, driven by `table_engine` + context guards.
pub fn enabled_task_operations(
    snap: &TaskSnapshot,
    ctx: &TaskOpContext,
) -> Vec<EnabledOp<TaskOp>> {
    let state = classify_task_lifecycle_state(snap);
    let mut ops = table_enabled_operations(
        state,
        ALL_TASK_OPS,
        TASK_TRANSITIONS,
        task_table_deny_reason,
    );

    for entry in &mut ops {
        match entry.op {
            TaskOp::Resume if !entry.enabled && !snap.archived && is_closed_or_terminal(snap) => {
                entry.reason = Some(format!(
                    "任务 {} 已关闭（stage={:?}, status={:?}），已关闭任务不可 resume，请使用 re-open 入口",
                    snap.task_id, snap.stage, snap.status
                ));
            }
            TaskOp::Close if entry.enabled => {
                let owner_is_manager = snap.current_owner.as_deref().is_some_and(|o| {
                    matches!(
                        ConsoleAgentRole::from_agent_key(o),
                        ConsoleAgentRole::Explicit | ConsoleAgentRole::Ceo
                    )
                });
                let caller_is_manager = matches!(
                    ctx.caller_role,
                    Some(ConsoleAgentRole::Explicit | ConsoleAgentRole::Ceo)
                );
                if let Some(ref delivery_block) = ctx.engineering_delivery_blocked_reason {
                    *entry = EnabledOp::deny(TaskOp::Close, delivery_block.clone());
                } else if caller_is_manager {
                    // Explicit Agent & CEO hold close authority across states once acceptance is satisfied.
                } else if ctx.is_agent_issued && !owner_is_manager {
                    *entry = EnabledOp::deny(
                        TaskOp::Close,
                        "由上级 Agent 派发的任务应交回派发者验收关闭",
                    );
                } else if ctx.has_live_subtasks {
                    *entry = EnabledOp::deny(TaskOp::Close, "仍有运行中的子任务尚未收口");
                }
            }
            TaskOp::InspectStall if entry.enabled && ctx.waiting_on_timer => {
                *entry = EnabledOp::deny(TaskOp::InspectStall, "任务正在等待定时唤醒，非卡滞");
            }
            TaskOp::Audit if entry.enabled && snap.subagent_role == Some(SubagentRole::Auditor) => {
                *entry = EnabledOp::deny(TaskOp::Audit, "审计子任务自身不重复发起独立 Review");
            }
            TaskOp::Enqueue if entry.enabled => {
                if ctx.is_paused {
                    *entry = EnabledOp::deny(
                        TaskOp::Enqueue,
                        "所属项目或 Agent 已暂停推理，禁止入队",
                    );
                } else if matches!(snap.status, TaskStatus::Waiting | TaskStatus::Blocked)
                    && snap
                        .pending_approval
                        .as_ref()
                        .is_some_and(|ap| ap.requires_human)
                {
                    *entry = EnabledOp::deny(
                        TaskOp::Enqueue,
                        "任务正在等待人类确认，禁止自动入队",
                    );
                }
            }
            TaskOp::StartExecution => {
                if entry.enabled && ctx.is_paused {
                    *entry = EnabledOp::deny(
                        TaskOp::StartExecution,
                        "所属项目或 Agent 已暂停推理，禁止启动执行",
                    );
                } else if !entry.enabled && !snap.archived && !is_closed_or_terminal(snap) {
                    entry.reason = Some(format!(
                        "任务当前处于 {:?} 状态，不可直接启动执行",
                        snap.status
                    ));
                }
            }
            TaskOp::AskUser if entry.enabled => {
                if let Some(role) = ctx.caller_role {
                    let (route, _) = super::approval_policy_op::resolve_escalation_route(
                        role,
                        super::approval_policy_op::ApprovalTrigger::AskUser,
                    );
                    if route == super::approval_policy_op::ApprovalRouteTarget::Forbidden {
                        *entry = EnabledOp::deny(
                            TaskOp::AskUser,
                            "角色边界红线：非显式 Agent（隐式/记忆/审计 Agent）禁止调用 ask.user 直接向用户提问；请调用 ask.agent(question, options) 向派发 Ticket 的上游 Agent 提问或申请审批。",
                        );
                    } else if role == ConsoleAgentRole::Explicit
                        && (snap.is_system_diagnostic()
                            || snap.creator_id.as_deref() == Some("framework-monitor"))
                    {
                        *entry = EnabledOp::deny(
                            TaskOp::AskUser,
                            format!(
                                "内部系统诊断红线：系统巡检/守护任务禁止通过 ask.user 打扰人类，请直接自主收口或调用 ask.agent 上报 CEO（{}）。",
                                ha_types::DEFAULT_CEO_AGENT_KEY
                            ),
                        );
                    }
                }
            }
            TaskOp::ApproveApproval | TaskOp::RejectApproval if entry.enabled => {
                if let (Some(ch), Some(ap)) = (ctx.approval_channel, snap.pending_approval.as_ref())
                {
                    let decision = if entry.op == TaskOp::RejectApproval {
                        "reject"
                    } else {
                        "approve"
                    };
                    if let Err(reason) = super::approval_policy_op::authorize_approval_resolution(
                        ch,
                        decision,
                        ap.requires_human,
                        &ap.current_approver,
                        &ap.requested_by,
                        ap.blocked_capability,
                    ) {
                        *entry = EnabledOp::deny(entry.op, reason);
                    }
                }
            }
            TaskOp::EscalateApproval if entry.enabled && snap.pending_approval.is_none() => {
                *entry = EnabledOp::deny(
                    TaskOp::EscalateApproval,
                    "当前任务不存在待处理的审批请求，框架拒绝凭空补造审批",
                );
            }
            TaskOp::AcceptHumanReply if entry.enabled => {
                let waiting_on_human = snap
                    .pending_approval
                    .as_ref()
                    .map(|ap| ap.requires_human || ap.current_approver == "human")
                    .unwrap_or(snap.status == TaskStatus::Waiting);
                if !waiting_on_human {
                    *entry = EnabledOp::deny(TaskOp::AcceptHumanReply, "当前任务未在等待人类回复");
                }
            }
            _ => {}
        }
    }

    ops
}

pub fn is_task_op_enabled(ops: &[EnabledOp<TaskOp>], target: TaskOp) -> bool {
    ops.iter().any(|o| o.op == target && o.enabled)
}

pub fn evaluate_task_transition(
    snap: &TaskSnapshot,
    op: TaskOp,
    ctx: &TaskOpContext,
) -> Result<TaskTransitionPlan, String> {
    let ops = enabled_task_operations(snap, ctx);
    let entry = ops
        .into_iter()
        .find(|o| o.op == op)
        .ok_or_else(|| format!("任务 {} 的操作 {:?} 未在使能表中注册，拒绝执行", snap.task_id, op))?;
    if !entry.enabled {
        return Err(entry
            .reason
            .unwrap_or_else(|| format!("任务 {} 当前状态不允许执行 {:?}", snap.task_id, op)));
    }
    task_effect(snap, op)
}

fn task_effect(snap: &TaskSnapshot, op: TaskOp) -> Result<TaskTransitionPlan, String> {
    let &(_, next_status, next_stage, event_kind) = TASK_OP_EFFECTS
        .iter()
        .find(|(row_op, _, _, _)| *row_op == op)
        .ok_or_else(|| format!("任务 {} 未配置操作 {:?} 的迁移表项", snap.task_id, op))?;
    Ok(TaskTransitionPlan {
        op,
        next_status: next_status.unwrap_or(snap.status),
        next_stage: next_stage.or(snap.stage),
        event_kind,
    })
}

pub fn evaluate_task_stage_update(
    snap: &TaskSnapshot,
    raw_stage: &str,
) -> Result<Option<String>, String> {
    let revives = matches!(raw_stage, "executing" | "dispatching");
    if revives && is_closed_or_terminal(snap) {
        return Err(super::error_catalog::format_agent_error(
            super::error_catalog::AgentErrorCode::TaskTerminalMutationForbidden,
            &format!(
                "任务 {} 已关闭（stage={:?}, status={:?}），已关闭任务不可再置为 stage={raw_stage}，请使用 task.resume 的 re-open 入口",
                snap.task_id, snap.stage, snap.status
            ),
        ));
    }
    if raw_stage == "closed" {
        Ok(None)
    } else {
        Ok(Some(raw_stage.to_string()))
    }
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
    fn execution_lease_uses_agent_key_and_enforces_write_domain_authority_table() {
        let mut s = mk_snap(TaskStatus::Queued, Some(TaskStage::Executing));
        s.agent_key = Some("proj-a:implicit".into());
        s.current_owner = Some("proj-a:explicit".into());
        s.write_scope = vec!["src/lib.rs".into()];
        let auth = resolve_and_validate_execution_lease(&s).unwrap();
        assert_eq!(auth.holder, "proj-a:implicit");
        assert_eq!(auth.holder_role, ConsoleAgentRole::Implicit);
        assert!(auth.requires_write_domain);

        let mut worker = mk_snap(TaskStatus::Queued, Some(TaskStage::Executing));
        worker.agent_key = Some("proj-a:implicit".into());
        worker.subagent_role = Some(SubagentRole::Worker);
        worker.write_scope = vec!["crates/ha-runtime/src/lib.rs".into()];
        assert!(resolve_and_validate_execution_lease(&worker).is_ok());

        for (agent_key, sub_role) in [
            ("proj-a:explicit", None),
            ("global:ceo", None),
            ("proj-a:memory", None),
            ("proj-a:auditor", None),
            ("proj-a:implicit", Some(SubagentRole::Planner)),
            ("proj-a:implicit", Some(SubagentRole::Reviewer)),
            ("proj-a:implicit", Some(SubagentRole::Auditor)),
        ] {
            let mut denied = mk_snap(TaskStatus::Queued, Some(TaskStage::Executing));
            denied.agent_key = Some(agent_key.into());
            denied.current_owner = Some(agent_key.into());
            denied.subagent_role = sub_role;
            denied.write_scope = vec!["src/main.rs".into()];
            let err = resolve_and_validate_execution_lease(&denied).unwrap_err();
            assert!(err.contains("租约写域一致性拒绝"), "unexpected error: {err}");
        }
    }
}
