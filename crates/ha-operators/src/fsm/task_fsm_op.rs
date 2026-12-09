//! Pure FSM Operator for `Task` lifecycle, recovery, and UI/runtime operation enablement.
//! Strictly separates:
//! - `enabled_task_operations(snap, ctx)`: which operations are enabled right now
//! - `evaluate_task_transition(snap, op, ctx)`: legal state-transition check & target state

use super::EnabledOp;
use ha_types::{
    ApprovalChannel, ConsoleAgentRole, SubagentRole, TaskSnapshot, TaskStage, TaskStatus,
};
use serde::{Deserialize, Serialize};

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

fn is_closed_or_terminal(snap: &TaskSnapshot) -> bool {
    snap.stage == Some(TaskStage::Closed) || snap.status.is_terminal()
}

/// Single authoritative execution-holder resolver shared by scheduler (`drain_queue`),
/// executor (`turn_loop::run_task`), and provider router (`role_routing_key_for_task`).
/// Prioritizes non-`"user"` `current_owner`, falling back to `agent_key`, then `DEFAULT_CEO_AGENT_KEY`.
pub fn effective_execution_holder(snap: &TaskSnapshot) -> &str {
    snap.current_owner
        .as_deref()
        .map(str::trim)
        .filter(|o| !o.is_empty() && *o != "user")
        .or_else(|| {
            snap.agent_key
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .unwrap_or(ha_types::DEFAULT_CEO_AGENT_KEY)
}

/// Pure isolated operation-enablement table for `Task`.
/// Single source of truth for backend `task.inspect.availableActions`, API `availableOperations`,
/// and frontend UI action buttons (`task-card.js`, `board-view.js`, `inspector-panels.js`).
pub fn enabled_task_operations(
    snap: &TaskSnapshot,
    ctx: &TaskOpContext,
) -> Vec<EnabledOp<TaskOp>> {
    let closed_or_term = is_closed_or_terminal(snap);
    let is_live = matches!(
        snap.status,
        TaskStatus::Created | TaskStatus::Queued | TaskStatus::Running
    );

    let stop = if snap.archived {
        EnabledOp::deny(TaskOp::Stop, "任务已归档")
    } else if closed_or_term {
        EnabledOp::deny(TaskOp::Stop, "任务已处于终态或已关闭")
    } else if matches!(
        snap.status,
        TaskStatus::Created
            | TaskStatus::Queued
            | TaskStatus::Running
            | TaskStatus::Waiting
            | TaskStatus::Blocked
    ) {
        EnabledOp::allow(TaskOp::Stop)
    } else {
        EnabledOp::deny(TaskOp::Stop, "当前状态不支持停止")
    };

    // Strict BUG-0025 invariant: only live non-archived, non-closed, non-terminal tasks may `resume`.
    // Stopped/Failed/Closed tasks must use `reopen` rather than `resume`.
    let resume = if snap.archived {
        EnabledOp::deny(TaskOp::Resume, "任务已归档，请先取消归档再恢复执行")
    } else if closed_or_term {
        EnabledOp::deny(
            TaskOp::Resume,
            format!(
                "任务 {} 已关闭（stage={:?}, status={:?}），已关闭任务不可 resume，请使用 re-open 入口",
                snap.task_id, snap.stage, snap.status
            ),
        )
    } else {
        EnabledOp::allow(TaskOp::Resume)
    };

    let reopen = if snap.archived {
        EnabledOp::deny(TaskOp::Reopen, "任务已归档，请先取消归档")
    } else if closed_or_term && snap.status != TaskStatus::Succeeded {
        EnabledOp::allow(TaskOp::Reopen)
    } else if snap.status == TaskStatus::Succeeded {
        EnabledOp::deny(TaskOp::Reopen, "任务已成功完成")
    } else {
        EnabledOp::deny(TaskOp::Reopen, "任务仍在活跃态，无需重开")
    };

    let steer = if snap.archived || closed_or_term {
        EnabledOp::deny(TaskOp::Steer, "已关闭或已归档任务不可转向")
    } else if matches!(
        snap.status,
        TaskStatus::Running | TaskStatus::Queued | TaskStatus::Waiting
    ) {
        EnabledOp::allow(TaskOp::Steer)
    } else {
        EnabledOp::deny(TaskOp::Steer, "仅运行中/排队/等待态支持 Steer 转向")
    };

    let close = if snap.archived || closed_or_term {
        EnabledOp::deny(TaskOp::Close, "任务已关闭或已归档")
    } else if snap.status != TaskStatus::ReadyForReview {
        EnabledOp::deny(TaskOp::Close, "仅待验收（ready_for_review）状态支持直接验收关闭")
    } else if ctx.is_agent_issued {
        EnabledOp::deny(TaskOp::Close, "由上级 Agent 派发的任务应交回派发者验收关闭")
    } else if ctx.has_live_subtasks {
        EnabledOp::deny(TaskOp::Close, "仍有运行中的子任务尚未收口")
    } else {
        EnabledOp::allow(TaskOp::Close)
    };

    let archive = if snap.archived {
        EnabledOp::deny(TaskOp::Archive, "任务已归档")
    } else if closed_or_term {
        EnabledOp::allow(TaskOp::Archive)
    } else {
        EnabledOp::deny(TaskOp::Archive, "仅已结束或已关闭任务可归档")
    };

    let unarchive = if snap.archived {
        EnabledOp::allow(TaskOp::Unarchive)
    } else {
        EnabledOp::deny(TaskOp::Unarchive, "任务未归档")
    };

    let inspect_stall = if snap.archived || closed_or_term {
        EnabledOp::deny(TaskOp::InspectStall, "任务未在运行/排队态")
    } else if ctx.waiting_on_timer {
        EnabledOp::deny(TaskOp::InspectStall, "任务正在等待定时唤醒，非卡滞")
    } else if is_live {
        EnabledOp::allow(TaskOp::InspectStall)
    } else {
        EnabledOp::deny(TaskOp::InspectStall, "仅运行中/排队态可派发卡滞检查")
    };

    let audit = if snap.archived {
        EnabledOp::deny(TaskOp::Audit, "已归档任务不可发起独立 Review")
    } else if !closed_or_term {
        EnabledOp::deny(TaskOp::Audit, "仅已结束任务可发起独立 Review")
    } else if snap.subagent_role == Some(SubagentRole::Auditor) {
        EnabledOp::deny(TaskOp::Audit, "审计子任务自身不重复发起独立 Review")
    } else {
        EnabledOp::allow(TaskOp::Audit)
    };

    let enqueue = if snap.archived {
        EnabledOp::deny(TaskOp::Enqueue, "任务已归档，禁止入队")
    } else if snap.stage == Some(TaskStage::Closed) {
        EnabledOp::deny(TaskOp::Enqueue, "任务已关闭，禁止入队")
    } else if snap.status.is_terminal() && snap.status != TaskStatus::Stopped {
        EnabledOp::deny(TaskOp::Enqueue, "终态任务禁止入队")
    } else if ctx.is_paused {
        EnabledOp::deny(TaskOp::Enqueue, "所属项目或 Agent 已暂停推理，禁止入队")
    } else if matches!(snap.status, TaskStatus::Waiting | TaskStatus::Blocked)
        && snap
            .pending_approval
            .as_ref()
            .is_some_and(|ap| ap.requires_human)
    {
        EnabledOp::deny(TaskOp::Enqueue, "任务正在等待人类确认，禁止自动入队")
    } else {
        EnabledOp::allow(TaskOp::Enqueue)
    };

    let ask_user = if snap.archived || closed_or_term {
        EnabledOp::deny(TaskOp::AskUser, "已关闭或已归档任务不可向人类提问")
    } else if let Some(role) = ctx.caller_role {
        if !matches!(
            role,
            ConsoleAgentRole::Explicit | ConsoleAgentRole::Ceo | ConsoleAgentRole::Auditor
        ) {
            EnabledOp::deny(
                TaskOp::AskUser,
                "角色边界红线：非显式 Agent（隐式/记忆 Agent）禁止调用 ask.user 直接向用户提问；请调用 ask.agent(question, options) 向派发 Ticket 的上游 Agent 提问或申请审批。",
            )
        } else if role == ConsoleAgentRole::Explicit
            && (snap.is_system_diagnostic()
                || snap.creator_id.as_deref() == Some("framework-monitor"))
        {
            EnabledOp::deny(
                TaskOp::AskUser,
                format!(
                    "内部系统诊断红线：系统巡检/守护任务禁止通过 ask.user 打扰人类，请直接自主收口或调用 ask.agent 上报 CEO（{}）。",
                    ha_types::DEFAULT_CEO_AGENT_KEY
                ),
            )
        } else {
            EnabledOp::allow(TaskOp::AskUser)
        }
    } else {
        EnabledOp::allow(TaskOp::AskUser)
    };

    let waiting_on_human = !snap.archived
        && !closed_or_term
        && matches!(snap.status, TaskStatus::Waiting | TaskStatus::Blocked)
        && snap
            .pending_approval
            .as_ref()
            .map(|ap| ap.requires_human || ap.current_approver == "human")
            .unwrap_or(snap.status == TaskStatus::Waiting);
    let accept_human_reply = if waiting_on_human {
        EnabledOp::allow(TaskOp::AcceptHumanReply)
    } else {
        EnabledOp::deny(TaskOp::AcceptHumanReply, "当前任务未在等待人类回复")
    };

    let start_execution = if snap.archived {
        EnabledOp::deny(TaskOp::StartExecution, "任务已归档，禁止启动执行")
    } else if closed_or_term {
        EnabledOp::deny(TaskOp::StartExecution, "已关闭或终态任务禁止启动执行")
    } else if ctx.is_paused {
        EnabledOp::deny(TaskOp::StartExecution, "所属项目或 Agent 已暂停推理，禁止启动执行")
    } else if matches!(
        snap.status,
        TaskStatus::Queued | TaskStatus::Created | TaskStatus::Running
    ) {
        EnabledOp::allow(TaskOp::StartExecution)
    } else {
        EnabledOp::deny(
            TaskOp::StartExecution,
            format!("任务当前处于 {:?} 状态，不可直接启动执行", snap.status),
        )
    };

    let ask_agent = if snap.archived || closed_or_term {
        EnabledOp::deny(TaskOp::AskAgent, "已关闭或已归档任务不可发起内部审批/上报")
    } else {
        EnabledOp::allow(TaskOp::AskAgent)
    };

    let internal_only_approval = snap
        .pending_approval
        .as_ref()
        .filter(|ap| !ap.requires_human && ap.current_approver != "human");
    let human_denied_internal = ctx
        .approval_channel
        .is_some_and(|ch| ch.is_human_authority())
        && internal_only_approval.is_some();

    let (approve_approval, reject_approval) = if snap.archived || closed_or_term {
        (
            EnabledOp::deny(TaskOp::ApproveApproval, "已关闭或已归档任务不可审批"),
            EnabledOp::deny(TaskOp::RejectApproval, "已关闭或已归档任务不可审批"),
        )
    } else if !matches!(snap.status, TaskStatus::Waiting | TaskStatus::Blocked) {
        (
            EnabledOp::deny(TaskOp::ApproveApproval, "当前任务未处于等待/阻塞审批态"),
            EnabledOp::deny(TaskOp::RejectApproval, "当前任务未处于等待/阻塞审批态"),
        )
    } else if human_denied_internal {
        let ap = internal_only_approval.unwrap();
        let req_label = ha_types::display_name_for_agent_key(&ap.requested_by);
        let app_label = ha_types::display_name_for_agent_key(&ap.current_approver);
        let msg = format!(
            "该申请属于 Agent 内部审批（{req_label} → {app_label}），不向用户开放审批权限，正由上游显式 Agent 自主处理。"
        );
        (
            EnabledOp::deny(TaskOp::ApproveApproval, msg.clone()),
            EnabledOp::deny(TaskOp::RejectApproval, msg),
        )
    } else {
        (
            EnabledOp::allow(TaskOp::ApproveApproval),
            EnabledOp::allow(TaskOp::RejectApproval),
        )
    };

    let escalate_approval = if snap.archived || closed_or_term {
        EnabledOp::deny(TaskOp::EscalateApproval, "已关闭或已归档任务不可升级审批")
    } else if snap.pending_approval.is_none() {
        EnabledOp::deny(
            TaskOp::EscalateApproval,
            "当前任务不存在待处理的审批请求，框架拒绝凭空补造审批",
        )
    } else {
        EnabledOp::allow(TaskOp::EscalateApproval)
    };

    vec![
        stop,
        resume,
        reopen,
        steer,
        close,
        archive,
        unarchive,
        inspect_stall,
        audit,
        enqueue,
        start_execution,
        ask_user,
        ask_agent,
        approve_approval,
        reject_approval,
        escalate_approval,
        accept_human_reply,
    ]
}

pub fn is_task_op_enabled(ops: &[EnabledOp<TaskOp>], target: TaskOp) -> bool {
    ops.iter().any(|o| o.op == target && o.enabled)
}

/// Pure state-transition evaluator strictly backed by `enabled_task_operations`.
pub fn evaluate_task_transition(
    snap: &TaskSnapshot,
    op: TaskOp,
    ctx: &TaskOpContext,
) -> Result<TaskTransitionPlan, String> {
    let ops = enabled_task_operations(snap, ctx);
    if let Some(entry) = ops.into_iter().find(|o| o.op == op) {
        if !entry.enabled {
            return Err(entry
                .reason
                .unwrap_or_else(|| format!("任务 {} 当前状态不允许执行 {:?}", snap.task_id, op)));
        }
    }
    let plan = match op {
        TaskOp::Resume => TaskTransitionPlan {
            op,
            next_status: TaskStatus::Queued,
            next_stage: Some(TaskStage::Executing),
            event_kind: "task.resumed",
        },
        TaskOp::Reopen => TaskTransitionPlan {
            op,
            next_status: TaskStatus::Queued,
            next_stage: Some(TaskStage::Executing),
            event_kind: "task.reopened",
        },
        TaskOp::Stop => TaskTransitionPlan {
            op,
            next_status: TaskStatus::Stopped,
            next_stage: Some(TaskStage::Closed),
            event_kind: "task.stopped",
        },
        TaskOp::Steer => TaskTransitionPlan {
            op,
            next_status: TaskStatus::Queued,
            next_stage: Some(TaskStage::Executing),
            event_kind: "task.steered",
        },
        TaskOp::Close => TaskTransitionPlan {
            op,
            next_status: TaskStatus::Succeeded,
            next_stage: Some(TaskStage::Closed),
            event_kind: "task.closed",
        },
        TaskOp::Archive => TaskTransitionPlan {
            op,
            next_status: snap.status,
            next_stage: snap.stage,
            event_kind: "task.archived",
        },
        TaskOp::Unarchive => TaskTransitionPlan {
            op,
            next_status: snap.status,
            next_stage: snap.stage,
            event_kind: "task.unarchived",
        },
        TaskOp::InspectStall => TaskTransitionPlan {
            op,
            next_status: snap.status,
            next_stage: snap.stage,
            event_kind: "task.stall_inspection_dispatched",
        },
        TaskOp::Audit => TaskTransitionPlan {
            op,
            next_status: snap.status,
            next_stage: snap.stage,
            event_kind: "task.audit_requested",
        },
        TaskOp::Enqueue => TaskTransitionPlan {
            op,
            next_status: TaskStatus::Queued,
            next_stage: Some(TaskStage::Executing),
            event_kind: "task.queued",
        },
        TaskOp::StartExecution => TaskTransitionPlan {
            op,
            next_status: TaskStatus::Running,
            next_stage: Some(TaskStage::Executing),
            event_kind: "task.started",
        },
        TaskOp::AskUser => TaskTransitionPlan {
            op,
            next_status: TaskStatus::Waiting,
            next_stage: Some(TaskStage::WaitingUser),
            event_kind: "task.waiting",
        },
        TaskOp::AskAgent => TaskTransitionPlan {
            op,
            next_status: TaskStatus::Blocked,
            next_stage: Some(TaskStage::BlockedEscalated),
            event_kind: "task.blocked",
        },
        TaskOp::ApproveApproval => TaskTransitionPlan {
            op,
            next_status: TaskStatus::Queued,
            next_stage: Some(TaskStage::Executing),
            event_kind: "task.approval_resolved",
        },
        TaskOp::RejectApproval => TaskTransitionPlan {
            op,
            next_status: TaskStatus::Failed,
            next_stage: Some(TaskStage::Closed),
            event_kind: "task.approval_resolved",
        },
        TaskOp::EscalateApproval => TaskTransitionPlan {
            op,
            next_status: TaskStatus::Blocked,
            next_stage: Some(TaskStage::BlockedEscalated),
            event_kind: "task.blocked",
        },
        TaskOp::AcceptHumanReply => TaskTransitionPlan {
            op,
            next_status: TaskStatus::Queued,
            next_stage: Some(TaskStage::Executing),
            event_kind: "task.approval_resolved",
        },
    };
    Ok(plan)
}

/// Single authoritative rule for which Task journal events restore `current_owner = agent_key`
/// and clear `proxy_agent` when returning to active execution (`snapshot.rs` & `task_fsm_op.rs`).
pub fn should_reset_owner_to_agent_on_event(event_kind: &str, decision: Option<&str>) -> bool {
    match event_kind {
        "task.reopened" | "task.resumed" => true,
        "task.approval_resolved" => matches!(decision, Some("approved" | "approve")),
        _ => false,
    }
}

/// Pure guard for `task.close(preserveTicket=true)`:
/// `preserveTicket=true` semantically means "close this intermediate phase task while keeping an
/// active business Ticket alive for continuation". If NO active Ticket exists, closing would drop
/// the entire delivery chain into a black hole and is strictly rejected by TaskFSM.
pub fn validate_preserve_ticket_close(
    preserve_ticket: bool,
    has_active_ticket: bool,
) -> Result<(), String> {
    if preserve_ticket && !has_active_ticket {
        return Err(
            "[TaskFSM 拒绝] task.close(preserveTicket=true) 要求当前存在未结案的活跃 Ticket；当前没有任何活跃 Ticket 承接，禁止把工作静默关进黑洞。请先通过 ticket.create 建立承接票并派发后续执行，或确认全部交付后去掉 preserveTicket 正式结案。"
                .to_string(),
        );
    }
    Ok(())
}

/// Pure guard for `task.update(stage=...)`: prevents reviving a closed/terminal task via stage edit.
/// Returns `Ok(None)` when `raw_stage == "closed"` (must use `task.close` instead), `Ok(Some(stage))`
/// when allowed, or `Err(msg)` when a closed/terminal task tries to enter `executing`/`dispatching`.
pub fn evaluate_task_stage_update(
    snap: &TaskSnapshot,
    raw_stage: &str,
) -> Result<Option<String>, String> {
    let revives = matches!(raw_stage, "executing" | "dispatching");
    if revives && is_closed_or_terminal(snap) {
        return Err(format!(
            "任务 {} 已关闭（stage={:?}, status={:?}），已关闭任务不可再置为 stage={raw_stage}，请使用 task.resume 的 re-open 入口",
            snap.task_id, snap.stage, snap.status
        ));
    }
    if raw_stage == "closed" {
        Ok(None)
    } else {
        Ok(Some(raw_stage.to_string()))
    }
}

/// Pure coupled guard for `turn.end`:
/// Prevents a top-level holder from exiting with `outcome="succeeded"` while its bound Ticket is
/// still active (`Open | Triaged | InProgress`) and there are zero in-flight delegations or parent
/// receivers (symmetric counterpart to `evaluate_ticket_resolve_guard`).
pub fn validate_turn_end_bound_ticket_conservation(
    outcome: &str,
    bound_ticket_id: Option<&str>,
    bound_ticket_is_active: bool,
    has_inflight_delegations: bool,
    is_subagent: bool,
    has_agent_creator: bool,
) -> Result<(), String> {
    if outcome == "succeeded"
        && bound_ticket_is_active
        && !has_inflight_delegations
        && !is_subagent
        && !has_agent_creator
    {
        let tid = bound_ticket_id.unwrap_or("unknown");
        return Err(format!(
            "[Ticket 守恒拒绝停机] 当前任务绑定的 Ticket `{tid}` 尚未结案，且名下已无在途子任务。严禁在未交付 Ticket 时以 succeeded 结束本轮；请先调用 ticket.resolve / ticket.reject 结案，或调用 task.create(ticketId=\"{tid}\", ...) 继续派发执行。"
        ));
    }
    Ok(())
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

        // Live waiting/blocked/running task -> resume enabled, reopen disabled, stop enabled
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
            assert!(!is_task_op_enabled(&ops, TaskOp::Reopen), "{st:?} must NOT allow Reopen");
            assert!(!is_task_op_enabled(&ops, TaskOp::Archive), "{st:?} must NOT allow Archive");
            assert!(evaluate_task_transition(&s, TaskOp::Resume, &ctx).is_ok());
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

        // Archived task -> only Unarchive enabled
        let mut arch = mk_snap(TaskStatus::Succeeded, Some(TaskStage::Closed));
        arch.archived = true;
        let ops = enabled_task_operations(&arch, &ctx);
        assert!(is_task_op_enabled(&ops, TaskOp::Unarchive));
        assert!(!is_task_op_enabled(&ops, TaskOp::Resume));
        assert!(!is_task_op_enabled(&ops, TaskOp::Archive));
    }

    #[test]
    fn task_fsm_governs_start_execution_and_approval_lifecycle_transitions() {
        let mut s = mk_snap(TaskStatus::Queued, Some(TaskStage::Executing));
        assert!(evaluate_task_transition(&s, TaskOp::StartExecution, &TaskOpContext::default()).is_ok());

        // Waiting/Blocked cannot start execution
        s.status = TaskStatus::Waiting;
        assert!(evaluate_task_transition(&s, TaskOp::StartExecution, &TaskOpContext::default()).is_err());

        // Internal Blocked approval denies Human channel Approve/Reject, allows Agent channel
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
        .is_err());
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
    }
}
