//! Pure Table-Driven FSM Operator for `Task` lifecycle, recovery, and UI/runtime operation enablement.
//!
//! Strict separation:
//! 1. `classify_task_lifecycle_state(snap)` -> canonical `TaskLifecycleState`
//! 2. `TASK_TRANSITIONS: &[TransitionRule<TaskLifecycleState, TaskOp>]` via `table_engine`
//! 3. `enabled_task_operations(snap, ctx)`: table lookup + thin context guard overlay
//! 4. `evaluate_task_transition(snap, op, ctx)`: legal state-transition check & target `TaskTransitionPlan`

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
    ClosedSucceeded,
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
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskTransitionPlan {
    pub op: TaskOp,
    pub next_status: TaskStatus,
    pub next_stage: Option<TaskStage>,
    pub event_kind: &'static str,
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

// @table:transitions object=Task module=task-lifecycle initial=Created,ReadyForReview terminal=Archived,ClosedSucceeded,ClosedStopped,ClosedOther,Failed,Stopped
const TASK_TRANSITIONS: &[TransitionRule<TaskLifecycleState, TaskOp>] = &[
    // Archived: only Unarchive is legal
    TransitionRule::new(TaskLifecycleState::Archived, TaskOp::Unarchive, TaskLifecycleState::ClosedOther),

    // ClosedSucceeded: terminal success -> Archive, Audit
    TransitionRule::new(TaskLifecycleState::ClosedSucceeded, TaskOp::Archive, TaskLifecycleState::Archived),
    TransitionRule::new(TaskLifecycleState::ClosedSucceeded, TaskOp::Audit, TaskLifecycleState::ClosedSucceeded),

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

/// Declarative effect table mapping each `TaskOp` to `(next_status_override, next_stage_override, event_kind)`.
/// `None` preserves the snapshot's current status/stage.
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
    if snap.status == TaskStatus::Succeeded {
        return TaskLifecycleState::ClosedSucceeded;
    }
    if snap.stage == Some(TaskStage::Closed) {
        return if snap.status == TaskStatus::Stopped {
            TaskLifecycleState::ClosedStopped
        } else {
            TaskLifecycleState::ClosedOther
        };
    }
    match snap.status {
        TaskStatus::Succeeded => TaskLifecycleState::ClosedSucceeded,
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
    TaskLifecycleState::ClosedStopped,
    TaskLifecycleState::ClosedOther,
    TaskLifecycleState::Failed,
    TaskLifecycleState::Stopped,
];

const ARCHIVED_OR_TERMINAL_STATES: &[TaskLifecycleState] = &[
    TaskLifecycleState::Archived,
    TaskLifecycleState::ClosedSucceeded,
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
    deny_row(Some(&[TaskLifecycleState::ClosedSucceeded]), &[TaskOp::Reopen], "任务已成功完成"),
    deny_row(None, &[TaskOp::Reopen], "任务仍在活跃态，无需重开"),
    deny_row(None, &[TaskOp::Steer], "已关闭、已归档或终态任务不可转向"),
    deny_row(Some(ARCHIVED_OR_TERMINAL_STATES), &[TaskOp::Close], "任务已关闭或已归档"),
    deny_row(None, &[TaskOp::Close], "仅运行中/待验收/等待/阻塞状态支持直接验收关闭"),
    deny_row(None, &[TaskOp::Archive], "仅已结束或已关闭任务可归档"),
    deny_row(None, &[TaskOp::InspectStall], "仅运行中/排队态可派发卡滞检查"),
    deny_row(None, &[TaskOp::Audit], "仅已结束任务可发起独立 Review"),
    deny_row(Some(&[TaskLifecycleState::ClosedStopped, TaskLifecycleState::ClosedOther]), &[TaskOp::Enqueue], "任务已关闭，禁止入队"),
    deny_row(Some(&[TaskLifecycleState::ClosedSucceeded, TaskLifecycleState::Failed]), &[TaskOp::Enqueue], "终态任务禁止入队"),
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

/// Single authoritative execution-holder resolver shared by scheduler (`drain_queue`),
/// executor (`turn_loop::run_task`), lease acquisition (`task_acquire_lease_op`), and
/// provider router (`role_routing_key_for_task`).
/// Always prioritizes `agent_key` (the actual executing runtime) over `current_owner`
/// (which may temporarily point to `:explicit` / `global:ceo` during `ready_for_review`
/// handoff or approval escalation), falling back to non-`"user"` `current_owner`, then
/// `DEFAULT_CEO_AGENT_KEY`.
pub fn effective_execution_holder(snap: &TaskSnapshot) -> &str {
    effective_runtime_slot(snap)
}

/// Authoritative runtime scheduling slot for `drain_queue` Single-Runtime serialization.
/// Always prefers `agent_key` (the actual executing runtime) over `current_owner` (handoff/review
/// responsibility) so a running `:implicit` worker task whose `current_owner` was handed back to
/// `:explicit` NEVER steals the `:explicit` Single-Runtime lock and deadlocks queued `:explicit` tasks.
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

/// Single-source table-driven validation ensuring that any role granted an execution lease
/// on a write-scoped task (`!write_scope.is_empty()`) is explicitly authorized to hold a
/// write-domain lease in `ROLE_SCOPE_AND_TOOL_TABLE`.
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

/// Resolves the single authoritative execution lease holder for `snap` and validates
/// lease-holder vs write-domain authority against `ROLE_SCOPE_AND_TOOL_TABLE`.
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
/// Single source of truth for backend `task.inspect.availableActions`, API `availableOperations`,
/// and frontend UI action buttons (`task-card.js`, `board-view.js`, `inspector-panels.js`).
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

    // Thin context-guard & contextual-message overlay on top of the static transition table.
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
                if caller_is_manager {
                    // Explicit Agent & CEO hold unconditional close authority across all states
                    // in their scope.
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

/// Pure table-driven state-transition evaluator strictly backed by `enabled_task_operations` (Fail-Closed).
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

/// Pure guard for `task.update(stage=...)`: prevents reviving a closed/terminal task via stage edit.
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
    fn task_fsm_strictly_isolates_resume_vs_reopen_for_live_and_terminal_states() {
        let ctx = TaskOpContext::default();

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

        // Stopped/Failed -> resume DENIED (BUG-0025), reopen ENABLED, archive ENABLED
        for st in [TaskStatus::Stopped, TaskStatus::Failed] {
            let s = mk_snap(st, Some(TaskStage::Executing));
            let ops = enabled_task_operations(&s, &ctx);
            assert!(!is_task_op_enabled(&ops, TaskOp::Resume), "{st:?} must deny Resume");
            assert!(is_task_op_enabled(&ops, TaskOp::Reopen), "{st:?} must allow Reopen");
            assert!(is_task_op_enabled(&ops, TaskOp::Archive), "{st:?} must allow Archive");
            let err = evaluate_task_transition(&s, TaskOp::Resume, &ctx).unwrap_err();
            assert!(err.contains("不可 resume"));
        }

        // ReadyForReview user-issued without live subtasks -> close enabled; with live subtasks -> close denied
        let rfr = mk_snap(TaskStatus::ReadyForReview, Some(TaskStage::ReadyForReview));
        assert!(is_task_op_enabled(&enabled_task_operations(&rfr, &ctx), TaskOp::Close));
        let with_kids = TaskOpContext {
            has_live_subtasks: true,
            ..Default::default()
        };
        assert!(!is_task_op_enabled(&enabled_task_operations(&rfr, &with_kids), TaskOp::Close));

        // Explicit & CEO have unconditional Close authority across non-closed states even when
        // agent-issued or owning an orphaned subtask.
        let explicit_ctx = TaskOpContext {
            is_agent_issued: true,
            has_live_subtasks: true,
            caller_role: Some(ConsoleAgentRole::Explicit),
            ..Default::default()
        };
        for (st, sg) in [
            (TaskStatus::Created, None),
            (TaskStatus::Queued, Some(TaskStage::Executing)),
            (TaskStatus::Running, Some(TaskStage::Executing)),
            (TaskStatus::Waiting, Some(TaskStage::WaitingUser)),
            (TaskStatus::Blocked, Some(TaskStage::BlockedEscalated)),
            (TaskStatus::ReadyForReview, Some(TaskStage::ReadyForReview)),
            (TaskStatus::Stopped, Some(TaskStage::Executing)),
            (TaskStatus::Failed, Some(TaskStage::Executing)),
        ] {
            let s = mk_snap(st, sg);
            assert!(
                is_task_op_enabled(&enabled_task_operations(&s, &explicit_ctx), TaskOp::Close),
                "Explicit must be able to close task in state ({st:?}, {sg:?})"
            );
        }
        let mut orphan_for_explicit = mk_snap(TaskStatus::ReadyForReview, Some(TaskStage::ReadyForReview));
        orphan_for_explicit.current_owner = Some("proj-1:explicit".into());
        assert!(is_task_op_enabled(
            &enabled_task_operations(
                &orphan_for_explicit,
                &TaskOpContext {
                    is_agent_issued: true,
                    ..Default::default()
                },
            ),
            TaskOp::Close
        ));

        // Archived task -> only Unarchive enabled
        let mut arch = mk_snap(TaskStatus::Succeeded, Some(TaskStage::Closed));
        arch.archived = true;
        let ops = enabled_task_operations(&arch, &ctx);
        assert!(is_task_op_enabled(&ops, TaskOp::Unarchive));
        assert!(!is_task_op_enabled(&ops, TaskOp::Resume));
        assert!(!is_task_op_enabled(&ops, TaskOp::Archive));
        assert!(!is_task_op_enabled(&ops, TaskOp::Stop));
        assert!(!is_task_op_enabled(&ops, TaskOp::Steer));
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
        assert!(
            evaluate_task_transition(
                &s,
                TaskOp::ApproveApproval,
                &TaskOpContext {
                    approval_channel: Some(ApprovalChannel::Human),
                    ..Default::default()
                }
            )
            .is_ok(),
            "Human channel holds universal 1-click resolution authority on any blocked task"
        );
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
        assert!(
            evaluate_task_transition(
                &s,
                TaskOp::ApproveApproval,
                &TaskOpContext {
                    approval_channel: Some(ApprovalChannel::Agent),
                    ..Default::default()
                }
            )
            .is_err(),
            "Agent channel must never self-approve human-only pending approvals"
        );
    }

    #[test]
    fn execution_lease_uses_agent_key_and_enforces_write_domain_authority_table() {
        // 1) Implicit task handed off to Explicit (`current_owner = proj:explicit`, `agent_key = proj:implicit`)
        //    MUST still resolve execution lease holder to `proj:implicit`, NEVER `proj:explicit`.
        let mut s = mk_snap(TaskStatus::Queued, Some(TaskStage::Executing));
        s.agent_key = Some("proj-a:implicit".into());
        s.current_owner = Some("proj-a:explicit".into());
        s.write_scope = vec!["src/lib.rs".into()];
        let auth = resolve_and_validate_execution_lease(&s)
            .expect("implicit agent_key with write_scope must be authorized even if current_owner drifted to explicit");
        assert_eq!(auth.holder, "proj-a:implicit");
        assert_eq!(auth.holder_role, ConsoleAgentRole::Implicit);
        assert!(auth.requires_write_domain);

        // 2) Worker subagent under implicit with write_scope is authorized.
        let mut worker = mk_snap(TaskStatus::Queued, Some(TaskStage::Executing));
        worker.agent_key = Some("proj-a:implicit".into());
        worker.subagent_role = Some(SubagentRole::Worker);
        worker.write_scope = vec!["crates/ha-runtime/src/lib.rs".into()];
        assert!(resolve_and_validate_execution_lease(&worker).is_ok());

        // 3) Non-writing / orchestrator / read-only roles MUST be rejected fail-closed when write_scope is non-empty.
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
            let err = resolve_and_validate_execution_lease(&denied)
                .expect_err("non-writer role with write_scope must be rejected fail-closed");
            assert!(err.contains("租约写域一致性拒绝"), "unexpected error: {err}");
        }

        // 4) Explicit / CEO without write_scope are still allowed to hold normal orchestration leases.
        for agent_key in ["proj-a:explicit", "global:ceo", "proj-a:memory"] {
            let mut ok_task = mk_snap(TaskStatus::Queued, Some(TaskStage::Executing));
            ok_task.agent_key = Some(agent_key.into());
            ok_task.current_owner = Some(agent_key.into());
            ok_task.write_scope.clear();
            assert!(resolve_and_validate_execution_lease(&ok_task).is_ok());
        }
    }
}
