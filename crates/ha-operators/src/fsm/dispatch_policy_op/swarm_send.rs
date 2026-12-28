// @chip:circuit-pure
use ha_types::circuit_ops::mux2_lazy;
use super::*;
use pipeline_runtime::operators::flag_lut::{FlagRow, FlagRowPolicy, ANY, IS, NOT};
use pipeline_runtime::operators::parse_gate;

pub enum SwarmRedelivery<'a> {
    Received,
    EnsureQueued,
    FinishSteer { directive: &'a str, handed_off: bool },
}

/// A task.input proves receipt only. A later lifecycle transition supersedes
/// the interrupted wakeup, so a retry must never replay an old stop or steer.
pub fn resolve_swarm_redelivery<'a>(
    events: &'a [ha_types::JournalEntry],
    id: &str,
    status: TaskStatus,
) -> Result<SwarmRedelivery<'a>, String> {
    let index = events
        .iter()
        .rposition(|e| {
            e.kind == "task.input"
                && e.data.get("deliveryEventId").and_then(|v| v.as_str()) == Some(id)
        })
        .ok_or_else(|| format!("未找到已接收事件 {id} 的任务输入记录"))?;
    let after = &events[index + 1..];
    let superseded = after.iter().any(|e| {
        matches!(
            e.kind.as_str(),
            "task.queued" | "task.started" | "task.closed" | "task.finished" | "task.stopped"
        )
    });
    let Some(()) = (!superseded).then_some(()) else {
        return Ok(SwarmRedelivery::Received);
    };
    let steer = events[..index].iter().rev().any(|e| {
        e.kind == "task.updated"
            && e.data.get("steerDeliveryEventId").and_then(|v| v.as_str()) == Some(id)
    });
    mux2_lazy(
        steer,
        || {
            let directive = events[index]
                .data
                .get("text")
                .and_then(|v| v.as_str())
                .ok_or_else(|| format!("转向事件 {id} 缺少原始输入"))?;
            Ok(SwarmRedelivery::FinishSteer {
                directive,
                handed_off: after.iter().any(|e| e.kind == "task.handoff"),
            })
        },
        || {
            Ok(mux2_lazy(
                status == TaskStatus::Created,
                || SwarmRedelivery::EnsureQueued,
                || SwarmRedelivery::Received,
            ))
        },
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SwarmSendTaskAction {
    /// Target is running/waiting and `deliveryMode != "queue"`: steer immediately.
    SteerRunning,
    /// Target is running and `deliveryMode == "queue"`: append input & mark `pending_requeue`.
    QueueBehindActiveTurn,
    /// Target is `Created` or `Queued`: append optional input and ensure enqueued.
    AppendAndEnsureQueued,
    /// Target is `IdleYielded` (`status == Succeeded && stage != Some(Closed)`): reopen & enqueue.
    ReopenIdleYielded,
    /// Target is `Stopped` / `Failed` / `ClosedStopped` and caller holds manager authority: reopen & enqueue.
    ReopenTerminalByManager,
    /// Target is paused/blocked live state and `wake == true`: resume via `TaskOp::Resume`.
    ResumeLive,
    /// `wake == false` on a non-closed live/paused task: append input without waking.
    RecordInputOnly,
}

/// Reject direct cross-project access to an internal task role before inspecting its lifecycle.
/// Cross-project callers can address only the target project's Explicit entry point.
pub fn validate_swarm_send_task_scope(
    caller_holder: &str,
    caller_is_subagent: bool,
    target: &TaskSnapshot,
) -> Result<(), String> {
    let caller = parse_canonical_agent_key(caller_holder)
        .map_err(|e| format_agent_error(AgentErrorCode::InvalidInput, &e.to_string()))?;
    let agent = target
        .agent_key
        .as_deref()
        .or(target.current_owner.as_deref())
        .ok_or_else(|| format_agent_error(AgentErrorCode::InvalidInput, "任务缺少接收方"))?;
    let receiver = parse_canonical_agent_key(agent)
        .map_err(|e| format_agent_error(AgentErrorCode::InvalidInput, &e.to_string()))?;
    let cross_project = caller.project_id != receiver.project_id
        || target
            .project_id
            .as_deref()
            .is_some_and(|p| canonical_project_id(p) != caller.project_id);
    let route = crate::fsm::evaluate_comm_send_route(crate::fsm::CommSendRouteFacts {
        is_cross_project: cross_project,
        caller_role: caller.role,
        target_role: receiver.role,
        auto_fix: false,
        caller_is_subagent,
        caller_project_is_global: caller.is_global,
    });
    let ceo_denied = route.disposition
        == crate::fsm::CommSendTargetDisposition::DenyNonExplicitToCeo;
    let Some(()) = (!ceo_denied).then_some(()) else {
        return Err(format_agent_error(
            AgentErrorCode::CrossProjectAccessDenied,
            &format!(
                "CEO 升级边界红线：内部子 Agent / 隐式 Agent 禁止跨过本项目显式 Agent（{}:explicit）直接访问 global:ceo（任务 {}）。",
                caller.project_id, target.task_id
            ),
        ));
    };
    let denied = route.disposition
        == crate::fsm::CommSendTargetDisposition::DenyCrossProjectImplicit;
    let Some(()) = (!denied).then_some(()) else {
        return Err(format_agent_error(
            AgentErrorCode::CrossProjectAccessDenied,
            &format!(
                "跨项目协作必须由目标项目 Explicit 接收，拒绝直接访问任务 {}。",
                target.task_id
            ),
        ));
    };
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExplicitLeafSteerVerdict {
    Allow,
    DenyCrossLevelLeafSteer,
}

// @table:decisions id=swarm_send.explicit_leaf_steer_boundary object=ExplicitLeafSteerBoundary hit=unique
pub const EXPLICIT_LEAF_STEER_BOUNDARY_TABLE: &[FlagRow<ExplicitLeafSteerVerdict, 4>] = &[
    FlagRow { when: [IS, NOT, IS, NOT], out: ExplicitLeafSteerVerdict::DenyCrossLevelLeafSteer },
    FlagRow { when: [NOT, ANY, ANY, ANY], out: ExplicitLeafSteerVerdict::Allow },
    FlagRow { when: [IS, IS, ANY, ANY], out: ExplicitLeafSteerVerdict::Allow },
    FlagRow { when: [IS, NOT, NOT, ANY], out: ExplicitLeafSteerVerdict::Allow },
    FlagRow { when: [IS, NOT, IS, IS], out: ExplicitLeafSteerVerdict::Allow },
];

pub fn evaluate_explicit_leaf_steer_boundary(
    caller_is_explicit: bool,
    caller_is_subagent: bool,
    target_is_subagent: bool,
    caller_directly_owns_target: bool,
) -> ExplicitLeafSteerVerdict {
    FlagRowPolicy { rules: EXPLICIT_LEAF_STEER_BOUNDARY_TABLE }
        .decide([
            caller_is_explicit,
            caller_is_subagent,
            target_is_subagent,
            caller_directly_owns_target,
        ])
        .expect("exhaustive unique ExplicitLeafSteerBoundary table")
}

/// Pure pre-write admission check for `swarm.send(taskId=...)` (shared with Direction B's
/// `dispatch/escalation_comm.rs`).
///
/// Guarantees ZERO `task.input` write side effects when a send/wake request is illegal:
/// - Rejects closed/terminal targets when caller lacks manager/parent/creator authority.
/// - Rejects `ClosedSucceeded` (`stage == Some(Closed) && status == Succeeded`) even for managers
///   while allowing `IdleYielded` (`status == Succeeded && stage != Some(Closed)`).
/// - Rejects steering/queueing a running task when message text is empty.
/// - Rejects mutating `task.input` directly onto a task actively awaiting human/agent approval
///   in `"queue"` mode so `pending_approval` is never silently wiped.
pub fn evaluate_swarm_send_task_admission(
    caller_holder: &str,
    caller_task_id: &str,
    caller_is_subagent: bool,
    target_snap: &TaskSnapshot,
    delivery_mode: Option<&str>,
    has_non_empty_message: bool,
    wake: bool,
) -> Result<SwarmSendTaskAction, String> {
    validate_swarm_send_task_scope(caller_holder, caller_is_subagent, target_snap)?;
    let caller_role = ConsoleAgentRole::from_agent_key(caller_holder);
    let directly_owns_target = target_snap.parent_task_id.as_deref() == Some(caller_task_id)
        || target_snap.creator_id.as_deref() == Some(caller_holder);
    let leaf_verdict = evaluate_explicit_leaf_steer_boundary(
        caller_role == ConsoleAgentRole::Explicit,
        caller_is_subagent,
        target_snap.subagent_role.is_some(),
        directly_owns_target,
    );
    let Some(()) = (leaf_verdict == ExplicitLeafSteerVerdict::Allow).then_some(()) else {
        let direct_parent_hint = target_snap
            .parent_task_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|pid| format!("其直属协调者任务（taskId={pid}）"))
            .unwrap_or_else(|| "其直属协调者（implicit）".to_string());
        return Err(format_agent_error(
            AgentErrorCode::CrossProjectAccessDenied,
            &format!(
                "分层监督边界红线：Explicit 禁止越级直接 steer/干预非其直接创建的叶 Worker 子任务（{}）。请改向{}发送指令。",
                target_snap.task_id, direct_parent_hint
            ),
        ));
    };
    let caller_can_force = lookup_role_scope_and_tool(resolve_role_profile_id(
        caller_role,
        None,
        false,
        false,
    ))
    .can_force_reopen_or_resume;
    let is_manager = caller_can_force || directly_owns_target;

    let Some(()) = (!(target_snap.archived && !is_manager)).then_some(()) else {
        return Err(format_agent_error(
            AgentErrorCode::TaskTerminalMutationForbidden,
            &format!(
                "任务 {} 已归档，当前角色无权向已归档任务写入指令或唤醒。",
                target_snap.task_id
            ),
        ));
    };

    let is_closed_stage = target_snap.stage == Some(TaskStage::Closed);
    let is_idle_yielded = !target_snap.archived
        && !is_closed_stage
        && target_snap.status == TaskStatus::Succeeded;

    let Some(()) = (!(is_closed_stage && target_snap.status == TaskStatus::Succeeded)).then_some(())
    else {
        return Err(format_agent_error(
            AgentErrorCode::TaskTerminalMutationForbidden,
            &format!(
                "任务 {} 已正式验收结案（ClosedSucceeded），禁止追加输入或重开。",
                target_snap.task_id
            ),
        ));
    };

    let terminal_status = is_closed_stage
        || matches!(target_snap.status, TaskStatus::Failed | TaskStatus::Stopped);
    let Some(()) = (!(terminal_status && !is_manager)).then_some(()) else {
        return Err(format_agent_error(
            AgentErrorCode::TaskTerminalMutationForbidden,
            &format!(
                "已关闭或终态任务不可由非负责人恢复或改写：{}",
                target_snap.task_id
            ),
        ));
    };

    let mode_norm = delivery_mode.map(|s| s.trim().to_ascii_lowercase());
    let active_other_target = matches!(
        target_snap.status,
        TaskStatus::Running | TaskStatus::Waiting
    ) && target_snap.task_id != caller_task_id;
    let Some(()) = (!active_other_target).then_some(()) else {
        let Some(()) = has_non_empty_message.then_some(()) else {
            return Err(format_agent_error(
                AgentErrorCode::InvalidInput,
                "swarm.send 向运行中/等待中 taskId 发送转向或排队指令时必须提供非空 message。",
            ));
        };
        let Some(()) = (mode_norm.as_deref() == Some("queue")).then_some(()) else {
            return Ok(SwarmSendTaskAction::SteerRunning);
        };
        let queue_would_wipe_approval = target_snap.status == TaskStatus::Waiting
            && target_snap.pending_approval.is_some();
        let Some(()) = (!queue_would_wipe_approval).then_some(()) else {
            return Err(format_agent_error(
                AgentErrorCode::InvalidInput,
                &format!(
                    "任务 {} 当前正在等待明确审批/提问回复，禁止以 queue 模式直接覆写 task.input 清空待决问题。",
                    target_snap.task_id
                ),
            ));
        };
        return Ok(SwarmSendTaskAction::QueueBehindActiveTurn);
    };

    let appendable = matches!(
        target_snap.status,
        TaskStatus::Created | TaskStatus::Queued
    ) && !is_closed_stage
        && !target_snap.archived;
    let Some(()) = (!appendable).then_some(()) else {
        return Ok(SwarmSendTaskAction::AppendAndEnsureQueued);
    };

    let Some(()) = wake.then_some(()) else {
        let Some(()) = (!(is_closed_stage || target_snap.archived)).then_some(()) else {
            return Err(format_agent_error(
                AgentErrorCode::TaskTerminalMutationForbidden,
                &format!(
                    "已关闭或已归档任务 {} 在 wake=false 时禁止写入未消费 task.input。",
                    target_snap.task_id
                ),
            ));
        };
        return Ok(SwarmSendTaskAction::RecordInputOnly);
    };

    let Some(()) = (!is_idle_yielded).then_some(()) else {
        return Ok(SwarmSendTaskAction::ReopenIdleYielded);
    };
    let Some(()) = (!terminal_status).then_some(()) else {
        return Ok(SwarmSendTaskAction::ReopenTerminalByManager);
    };
    Ok(SwarmSendTaskAction::ResumeLive)
}

/// Builds a deterministic structural delivery event identity (zero prose text / zero prose hashing)
/// for collaboration deliveries, ticket settlement callbacks (`event_seq_or_id = ticket_event.seq`),
/// child returns, and inbox relays. Aligned 1-to-1 with Direction B producers.
pub fn build_collab_delivery_event_id(
    channel: &str,
    sender: &str,
    source_id: &str,
    event_seq_or_id: &str,
) -> String {
    let ch = channel.trim();
    let snd = mux2_lazy(sender.trim().is_empty(), || "-", || sender.trim());
    let src = mux2_lazy(source_id.trim().is_empty(), || "-", || source_id.trim());
    let eid = mux2_lazy(event_seq_or_id.trim().is_empty(), || "0", || event_seq_or_id.trim());
    format!("ev:{ch}:{snd}:{src}:{eid}")
}

/// Resolves a stable, content-independent delivery event identity for asynchronous collaboration
/// and lifecycle wakeup events (zero `directive` text hashing, zero history-window dependence):
/// - Because Tickets (`TicketOp::Reopen`) and Tasks (`TaskOp::Reopen`) legally support multiple
///   independent settlement/handoff rounds on the same `(source_task_id, target_id)`, `(source_task_id, target_id)`
///   is NOT a lifetime singleton and MUST NOT be synthesized into a deduplication key.
/// - Deduplication relies strictly on producer-supplied per-emission event identity (`explicit_delivery_id`,
///   such as `build_collab_delivery_event_id("ticket_wakeup", actor, ticket_id, &seq.to_string())`).
pub fn resolve_collab_delivery_event_id(
    explicit_delivery_id: Option<&str>,
    _input_source: &str,
    _dispatch_purpose: Option<&DispatchPurpose>,
) -> Option<String> {
    let id = parse_gate::first_non_empty(&[explicit_delivery_id.as_deref()])?;
    mux2_lazy(
        id.starts_with("ev:") || id.starts_with("event:"),
        || Some(id.to_string()),
        || Some(format!("event:{id}")),
    )
}
