//! Single Authoritative Cross-Object Lifecycle Coupling Table (`Bug <-> Ticket <-> Task <-> Board`).
//!
//! Individual object FSMs (`BugFSM`, `TicketFSM`, `TaskFSM`, `BoardLane`) govern single-object
//! transitions. THIS table governs every cross-object coupling invariant so runtime guards,
//! backend auto-close, and API diagnostics share ONE zero-IO source of truth:
//! 1. `OBJECT_RELATION_TABLE` — ownership, cardinality, and unidirectional cascade direction.
//! 2. `CROSS_OBJECT_EXIT_TABLE` — exhaustive conservation rules for `task.close(preserveTicket)`,
//!    `turn.end`, `bug.close`, and `backend_dispatch` auto-close.
//!
//! Never patch individual exit/close handlers with ad-hoc `if` branches: update the table row here.

use super::approval_policy_op::{lookup_approval_policy, ApprovalRouteTarget, ApprovalTrigger};
use ha_types::ConsoleAgentRole;
use serde::Serialize;
use serde_json::{json, Value};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ObjectRelationRule {
    pub from_object: &'static str,
    pub relation: &'static str,
    pub to_object: &'static str,
    pub cardinality: &'static str,
    pub cascade_direction: &'static str,
    pub invariant: &'static str,
}

/// @table:relations module=cross_object_lifecycle
pub const OBJECT_RELATION_TABLE: &[ObjectRelationRule] = &[
    ObjectRelationRule {
        from_object: "Bug",
        relation: "spawns",
        to_object: "Ticket",
        cardinality: "1 -> 0..N",
        cascade_direction: "Ticket -> Bug (reconcile)",
        invariant: "复杂工程任务（debug/dev/work/coding）以 Bug/Feature 为审计起点；存在活跃 Ticket 时禁止直接关闭 Bug",
    },
    ObjectRelationRule {
        from_object: "Ticket",
        relation: "carried_by",
        to_object: "Task",
        cardinality: "1 -> 0..N",
        cascade_direction: "Task -> Ticket (reconcile) & Ticket -> Task (exit conservation)",
        invariant: "在办 Ticket 必须始终有明确执行权承接方；顶层持票人无在途委派时严禁静默 turn.end 或 preserveTicket 自闭",
    },
    ObjectRelationRule {
        from_object: "Task",
        relation: "projects_to",
        to_object: "BoardLane",
        cardinality: "N -> 1",
        cascade_direction: "Task -> Board (read-only)",
        invariant: "Board 仅消费 TaskFSM 纯查表投影，永不直接写状态",
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CrossObjectExitAction {
    TaskClosePreserveTicket,
    TurnEndSucceeded,
    BugCloseOrResolve,
    BackendAutoClose,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CrossObjectVerdict {
    Allow,
    Deny,
    ReturnToCreator,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PreserveTicketCloseFacts {
    pub is_self_top_level: bool,
    pub has_active_ticket: bool,
    pub has_inflight_delegations: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PreserveTicketRule {
    pub is_self_top_level: Option<bool>,
    pub has_active_ticket: Option<bool>,
    pub has_inflight_delegations: Option<bool>,
    pub verdict: CrossObjectVerdict,
    pub reason: &'static str,
}

/// @table:decisions object=CrossObjectExit module=cross_object_lifecycle
/// Exhaustive decision table for `task.close(preserveTicket=true)`.
/// Closes the exact loophole where a top-level Explicit/CEO session self-closed with
/// `preserveTicket=true` while leaving an open Ticket orphaned with zero active executors.
pub const PRESERVE_TICKET_CLOSE_TABLE: &[PreserveTicketRule] = &[
    PreserveTicketRule {
        is_self_top_level: None,
        has_active_ticket: Some(false),
        has_inflight_delegations: None,
        verdict: CrossObjectVerdict::Deny,
        reason: "[CrossObjectTable 拒绝] task.close(preserveTicket=true) 要求当前存在未结案的活跃 Ticket；当前没有任何活跃 Ticket 承接，禁止把工作静默关进黑洞。请先通过 ticket.create 建立承接票并派发后续执行，或确认全部交付后去掉 preserveTicket 正式结案。",
    },
    PreserveTicketRule {
        is_self_top_level: Some(true),
        has_active_ticket: Some(true),
        has_inflight_delegations: Some(false),
        verdict: CrossObjectVerdict::Deny,
        reason: "[CrossObjectTable 执行权守恒拒绝] 你是顶层持票主会话，名下仍有未结案 Ticket 且当前没有任何在途子任务或接棒执行者，严禁调用 task.close(preserveTicket=true) 空手停机！请直接推进：1) 若缺项目路径权限，先调用 policy.manage(action=\"add_allowed_path\", scope=\"project\", path=\"...\") 放行；2) 调用 task.create(ticketId=\"...\", ...) 派发新执行者（严禁干等已关闭的历史子任务）；3) 仅在真实外部物理阻塞时调用 ask.user 请示用户。",
    },
    PreserveTicketRule {
        is_self_top_level: Some(true),
        has_active_ticket: Some(true),
        has_inflight_delegations: Some(true),
        verdict: CrossObjectVerdict::Deny,
        reason: "[CrossObjectTable 拒绝] 顶层主会话名下仍有在途委派时，应调用 turn.end(outcome=\"succeeded\") 让出等待回调，不得调用 task.close(preserveTicket=true) 关闭自身主会话（preserveTicket=true 仅用于关闭过程子任务或历史失败尝试以重派新执行者）。",
    },
    PreserveTicketRule {
        is_self_top_level: Some(false),
        has_active_ticket: Some(true),
        has_inflight_delegations: None,
        verdict: CrossObjectVerdict::Allow,
        reason: "允许关闭子任务或过程尝试并保留业务 Ticket，以便立即重派新执行者",
    },
];

fn matches_opt(rule: Option<bool>, actual: bool) -> bool {
    rule.map_or(true, |expected| expected == actual)
}

/// Evaluates `task.close(preserveTicket=true)` strictly from `PRESERVE_TICKET_CLOSE_TABLE` (Fail-Closed).
pub fn evaluate_preserve_ticket_close_table(
    facts: PreserveTicketCloseFacts,
) -> Result<(), String> {
    let Some(rule) = PRESERVE_TICKET_CLOSE_TABLE.iter().find(|r| {
        matches_opt(r.is_self_top_level, facts.is_self_top_level)
            && matches_opt(r.has_active_ticket, facts.has_active_ticket)
            && matches_opt(r.has_inflight_delegations, facts.has_inflight_delegations)
    }) else {
        return Err(format!(
            "[CrossObjectTable Fail-Closed] 未覆盖的 preserveTicket 关闭组合：{facts:?}"
        ));
    };
    match rule.verdict {
        CrossObjectVerdict::Allow => Ok(()),
        CrossObjectVerdict::Deny | CrossObjectVerdict::ReturnToCreator => {
            Err(rule.reason.to_string())
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TurnEndConservationFacts<'a> {
    pub should_rollback: bool,
    pub is_design_agent: bool,
    pub outcome_is_succeeded: bool,
    pub is_closed: bool,
    pub has_parent_or_subagent: bool,
    pub has_agent_creator: bool,
    pub has_active_ticket: bool,
    pub active_ticket_id: Option<&'a str>,
    pub has_inflight_delegations: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TurnEndConservationRule {
    pub should_rollback: Option<bool>,
    pub is_design_agent: Option<bool>,
    pub outcome_is_succeeded: Option<bool>,
    pub is_closed: Option<bool>,
    pub has_parent_or_subagent: Option<bool>,
    pub has_agent_creator: Option<bool>,
    pub has_active_ticket: Option<bool>,
    pub has_inflight_delegations: Option<bool>,
    pub verdict: CrossObjectVerdict,
    pub reason: &'static str,
}

/// @table:decisions object=CrossObjectExit module=cross_object_lifecycle
/// Single exhaustive decision table for `turn.end` execution-authority conservation.
/// Replaces both legacy `validate_turn_end_bound_ticket_conservation` and hand-written
/// top-level `if !should_rollback && ...` checks in `close_turn.rs`.
pub const TURN_END_CONSERVATION_TABLE: &[TurnEndConservationRule] = &[
    TurnEndConservationRule {
        should_rollback: Some(true),
        is_design_agent: None,
        outcome_is_succeeded: None,
        is_closed: None,
        has_parent_or_subagent: None,
        has_agent_creator: None,
        has_active_ticket: None,
        has_inflight_delegations: None,
        verdict: CrossObjectVerdict::Allow,
        reason: "回滚分支允许退出本轮",
    },
    TurnEndConservationRule {
        should_rollback: Some(false),
        is_design_agent: Some(true),
        outcome_is_succeeded: None,
        is_closed: None,
        has_parent_or_subagent: None,
        has_agent_creator: None,
        has_active_ticket: None,
        has_inflight_delegations: None,
        verdict: CrossObjectVerdict::Allow,
        reason: "Design 会审成员通过 turn.end 交回会审编排器",
    },
    TurnEndConservationRule {
        should_rollback: Some(false),
        is_design_agent: Some(false),
        outcome_is_succeeded: None,
        is_closed: None,
        has_parent_or_subagent: Some(true),
        has_agent_creator: None,
        has_active_ticket: None,
        has_inflight_delegations: None,
        verdict: CrossObjectVerdict::Allow,
        reason: "子任务或 subagent 合法通过 turn.end 将执行权交回父任务",
    },
    TurnEndConservationRule {
        should_rollback: Some(false),
        is_design_agent: Some(false),
        outcome_is_succeeded: None,
        is_closed: None,
        has_parent_or_subagent: Some(false),
        has_agent_creator: Some(true),
        has_active_ticket: None,
        has_inflight_delegations: None,
        verdict: CrossObjectVerdict::Allow,
        reason: "受托 Agent 任务合法通过 turn.end 将执行权交回发起 Agent",
    },
    TurnEndConservationRule {
        should_rollback: Some(false),
        is_design_agent: Some(false),
        outcome_is_succeeded: None,
        is_closed: None,
        has_parent_or_subagent: Some(false),
        has_agent_creator: Some(false),
        has_active_ticket: None,
        has_inflight_delegations: Some(true),
        verdict: CrossObjectVerdict::Allow,
        reason: "顶层任务存在在途子任务或跨项目 Ticket，合法让出等待回调",
    },
    TurnEndConservationRule {
        should_rollback: Some(false),
        is_design_agent: Some(false),
        outcome_is_succeeded: Some(true),
        is_closed: None,
        has_parent_or_subagent: Some(false),
        has_agent_creator: Some(false),
        has_active_ticket: Some(true),
        has_inflight_delegations: Some(false),
        verdict: CrossObjectVerdict::Deny,
        reason: "[CrossObjectTable 守恒拒绝停机] 当前任务或主会话名下仍有未结案的活跃 Ticket，且无任何在途委派。严禁以 succeeded 静默结束本轮；请先调用 ticket.resolve / ticket.reject 结案，或调用 task.create 继续派发执行。",
    },
    TurnEndConservationRule {
        should_rollback: Some(false),
        is_design_agent: Some(false),
        outcome_is_succeeded: None,
        is_closed: Some(false),
        has_parent_or_subagent: Some(false),
        has_agent_creator: Some(false),
        has_active_ticket: None,
        has_inflight_delegations: Some(false),
        verdict: CrossObjectVerdict::Deny,
        reason: "[CrossObjectTable 执行权守恒拒绝停机] 当前任务尚未关闭（stage != closed），且没有任何在途子任务、跨项目 Ticket 或其他 Agent 接收方（执行权仍在你手中）。必须选择合法出口：1) task.create / task.handoff / ticket.create 移交执行权；2) ask.user 移交人类；3) task.close 正式关闭任务。",
    },
    TurnEndConservationRule {
        should_rollback: Some(false),
        is_design_agent: Some(false),
        outcome_is_succeeded: None,
        is_closed: Some(true),
        has_parent_or_subagent: Some(false),
        has_agent_creator: Some(false),
        has_active_ticket: None,
        has_inflight_delegations: Some(false),
        verdict: CrossObjectVerdict::Allow,
        reason: "已关闭顶层任务允许结束本轮",
    },
];

/// Evaluates `turn.end` conservation strictly from `TURN_END_CONSERVATION_TABLE` (Fail-Closed).
pub fn evaluate_turn_end_conservation_table(
    facts: TurnEndConservationFacts<'_>,
) -> Result<(), String> {
    let Some(rule) = TURN_END_CONSERVATION_TABLE.iter().find(|r| {
        matches_opt(r.should_rollback, facts.should_rollback)
            && matches_opt(r.is_design_agent, facts.is_design_agent)
            && matches_opt(r.outcome_is_succeeded, facts.outcome_is_succeeded)
            && matches_opt(r.is_closed, facts.is_closed)
            && matches_opt(r.has_parent_or_subagent, facts.has_parent_or_subagent)
            && matches_opt(r.has_agent_creator, facts.has_agent_creator)
            && matches_opt(r.has_active_ticket, facts.has_active_ticket)
            && matches_opt(r.has_inflight_delegations, facts.has_inflight_delegations)
    }) else {
        return Err(format!(
            "[CrossObjectTable Fail-Closed] 未覆盖的 turn.end 守恒组合：{facts:?}"
        ));
    };
    match rule.verdict {
        CrossObjectVerdict::Allow => Ok(()),
        CrossObjectVerdict::Deny | CrossObjectVerdict::ReturnToCreator => {
            if let Some(tid) = facts.active_ticket_id {
                Err(format!("{} (ticketId={tid})", rule.reason))
            } else {
                Err(rule.reason.to_string())
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BackendAutoCloseFacts {
    pub role: ConsoleAgentRole,
    pub has_parent_task: bool,
}

/// Table-driven decision for `backend_dispatch` auto-close vs `return_ownership_to_creator`.
/// Driven directly by `APPROVAL_AUTHORITY_TABLE` (`ApprovalTrigger::TaskCloseSelfOrChild`) so
/// read-only/background roles (`Auditor`, `Memory`, `Patrol`) never trigger `TASK_CLOSE_FORBIDDEN`.
pub fn evaluate_backend_auto_close_table(facts: BackendAutoCloseFacts) -> CrossObjectVerdict {
    if facts.has_parent_task || facts.role == ConsoleAgentRole::Implicit {
        return CrossObjectVerdict::ReturnToCreator;
    }
    let can_self_close = lookup_approval_policy(facts.role, ApprovalTrigger::TaskCloseSelfOrChild)
        .is_some_and(|r| r.route == ApprovalRouteTarget::SelfDecideNoApproval);
    if can_self_close {
        CrossObjectVerdict::Allow
    } else {
        CrossObjectVerdict::ReturnToCreator
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskOutcomeStatusBucket {
    Live,
    SucceededOrClosed,
    Failed,
    Blocked,
    Stopped,
}

impl TaskOutcomeStatusBucket {
    pub fn classify(status: ha_types::TaskStatus, is_closed: bool) -> Self {
        if is_closed {
            return match status {
                ha_types::TaskStatus::Failed => Self::Failed,
                ha_types::TaskStatus::Stopped => Self::Stopped,
                _ => Self::SucceededOrClosed,
            };
        }
        match status {
            ha_types::TaskStatus::Succeeded | ha_types::TaskStatus::ReadyForReview => {
                Self::SucceededOrClosed
            }
            ha_types::TaskStatus::Failed => Self::Failed,
            ha_types::TaskStatus::Blocked => Self::Blocked,
            ha_types::TaskStatus::Stopped => Self::Stopped,
            ha_types::TaskStatus::Created
            | ha_types::TaskStatus::Queued
            | ha_types::TaskStatus::Running
            | ha_types::TaskStatus::Waiting => Self::Live,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskOutcomeNotifyAction {
    None,
    /// Wake the delegating Explicit/CEO parent immediately via `TASK_WAKEUP_DAG`
    /// so it synthesizes the delegated outcome and accounts to the user.
    WakeParentToReport,
    /// Post a visible user-facing accounting summary into the Explicit/CEO chat feed
    /// whenever the user-facing agent stops due to finish, error, block, or stop.
    ReportDirectlyToUser,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TaskOutcomeNotifyFacts {
    pub is_user_facing_role: bool,
    pub is_delegated_child: bool,
    pub is_background_internal: bool,
    pub status_bucket: TaskOutcomeStatusBucket,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TaskOutcomeNotifyRule {
    pub is_user_facing_role: Option<bool>,
    pub is_delegated_child: Option<bool>,
    pub is_background_internal: Option<bool>,
    pub status_bucket: Option<TaskOutcomeStatusBucket>,
    pub action: TaskOutcomeNotifyAction,
    pub rationale: &'static str,
}

/// @table:decisions object=TaskOutcomeNotification module=cross_object_lifecycle
/// Single authoritative table guaranteeing every delegated or user-facing task outcome
/// (`Succeeded`, `Failed`, `Blocked`, `Stopped`) produces an explicit accounting to the user.
pub const TASK_OUTCOME_NOTIFICATION_TABLE: &[TaskOutcomeNotifyRule] = &[
    // Background internal roles (Memory, DesignMember) never spam user chat directly.
    TaskOutcomeNotifyRule {
        is_user_facing_role: None,
        is_delegated_child: None,
        is_background_internal: Some(true),
        status_bucket: None,
        action: TaskOutcomeNotifyAction::None,
        rationale: "后台内部角色（Memory / DesignMember）走独立审批与会审通道，不直接打扰用户会话",
    },
    // Live / waiting tasks are still in progress; do not trigger terminal accounting yet.
    TaskOutcomeNotifyRule {
        is_user_facing_role: None,
        is_delegated_child: None,
        is_background_internal: Some(false),
        status_bucket: Some(TaskOutcomeStatusBucket::Live),
        action: TaskOutcomeNotifyAction::None,
        rationale: "任务仍在运行或等待人类回复中，暂不触发结束交代",
    },
    // Delegated child task (`:implicit` / worker / reviewer / auditor) finishing, failing,
    // blocking, or stopping MUST immediately wake its delegating Explicit/CEO parent.
    TaskOutcomeNotifyRule {
        is_user_facing_role: Some(false),
        is_delegated_child: Some(true),
        is_background_internal: Some(false),
        status_bucket: Some(TaskOutcomeStatusBucket::SucceededOrClosed),
        action: TaskOutcomeNotifyAction::WakeParentToReport,
        rationale: "派发任务完成时立即唤醒发起方显式/CEO 汇总结果并向用户交代",
    },
    TaskOutcomeNotifyRule {
        is_user_facing_role: Some(false),
        is_delegated_child: Some(true),
        is_background_internal: Some(false),
        status_bucket: Some(TaskOutcomeStatusBucket::Failed),
        action: TaskOutcomeNotifyAction::WakeParentToReport,
        rationale: "派发任务出错失败时立即唤醒发起方显式/CEO 处置并向用户说明失败原因",
    },
    TaskOutcomeNotifyRule {
        is_user_facing_role: Some(false),
        is_delegated_child: Some(true),
        is_background_internal: Some(false),
        status_bucket: Some(TaskOutcomeStatusBucket::Blocked),
        action: TaskOutcomeNotifyAction::WakeParentToReport,
        rationale: "派发任务受阻卡住时立即唤醒发起方显式/CEO 裁决或向用户交代阻塞原因",
    },
    TaskOutcomeNotifyRule {
        is_user_facing_role: Some(false),
        is_delegated_child: Some(true),
        is_background_internal: Some(false),
        status_bucket: Some(TaskOutcomeStatusBucket::Stopped),
        action: TaskOutcomeNotifyAction::WakeParentToReport,
        rationale: "派发任务被中止时立即唤醒发起方显式/CEO 确认后续并向用户交代",
    },
    // Non-delegated non-user-facing background tasks have no user-facing delegator to wake.
    TaskOutcomeNotifyRule {
        is_user_facing_role: Some(false),
        is_delegated_child: Some(false),
        is_background_internal: Some(false),
        status_bucket: None,
        action: TaskOutcomeNotifyAction::None,
        rationale: "无显式发起方的自驱后台任务不直接向用户会话输出",
    },
    // User-facing Explicit/CEO task ending in finish/error/block/stop MUST account to the user.
    TaskOutcomeNotifyRule {
        is_user_facing_role: Some(true),
        is_delegated_child: None,
        is_background_internal: Some(false),
        status_bucket: Some(TaskOutcomeStatusBucket::SucceededOrClosed),
        action: TaskOutcomeNotifyAction::ReportDirectlyToUser,
        rationale: "显式/CEO 完成任务后必须在对话流留下清晰的用户可读结案交代",
    },
    TaskOutcomeNotifyRule {
        is_user_facing_role: Some(true),
        is_delegated_child: None,
        is_background_internal: Some(false),
        status_bucket: Some(TaskOutcomeStatusBucket::Failed),
        action: TaskOutcomeNotifyAction::ReportDirectlyToUser,
        rationale: "显式/CEO 因错误停机时必须立刻向用户总结失败原因与当前状态",
    },
    TaskOutcomeNotifyRule {
        is_user_facing_role: Some(true),
        is_delegated_child: None,
        is_background_internal: Some(false),
        status_bucket: Some(TaskOutcomeStatusBucket::Blocked),
        action: TaskOutcomeNotifyAction::ReportDirectlyToUser,
        rationale: "显式/CEO 因阻塞停机时必须立刻向用户总结卡点与所需动作",
    },
    TaskOutcomeNotifyRule {
        is_user_facing_role: Some(true),
        is_delegated_child: None,
        is_background_internal: Some(false),
        status_bucket: Some(TaskOutcomeStatusBucket::Stopped),
        action: TaskOutcomeNotifyAction::ReportDirectlyToUser,
        rationale: "显式/CEO 被停止时必须向用户说明已停止及当前进展",
    },
];

/// Evaluates the required notification action on turn exit strictly from `TASK_OUTCOME_NOTIFICATION_TABLE`.
pub fn evaluate_task_outcome_notification_table(
    facts: TaskOutcomeNotifyFacts,
) -> TaskOutcomeNotifyAction {
    TASK_OUTCOME_NOTIFICATION_TABLE
        .iter()
        .find(|r| {
            matches_opt(r.is_user_facing_role, facts.is_user_facing_role)
                && matches_opt(r.is_delegated_child, facts.is_delegated_child)
                && matches_opt(r.is_background_internal, facts.is_background_internal)
                && r.status_bucket
                    .map_or(true, |expected| expected == facts.status_bucket)
        })
        .map(|r| r.action)
        .unwrap_or(TaskOutcomeNotifyAction::None)
}

/// Exports the full Cross-Object Lifecycle Coupling Table + Mermaid ER diagram for live API audit.
pub fn export_cross_object_coupling_table_json() -> Value {
    let preserve_rows: Vec<Value> = PRESERVE_TICKET_CLOSE_TABLE
        .iter()
        .map(|r| {
            json!({
                "action": CrossObjectExitAction::TaskClosePreserveTicket,
                "isSelfTopLevel": r.is_self_top_level,
                "hasActiveTicket": r.has_active_ticket,
                "hasInflightDelegations": r.has_inflight_delegations,
                "verdict": r.verdict,
                "reason": r.reason,
            })
        })
        .collect();
    let backend_close_rows: Vec<Value> = [
        ConsoleAgentRole::Ceo,
        ConsoleAgentRole::Explicit,
        ConsoleAgentRole::Implicit,
        ConsoleAgentRole::Memory,
        ConsoleAgentRole::Patrol,
        ConsoleAgentRole::Auditor,
    ]
    .into_iter()
    .map(|role| {
        json!({
            "action": CrossObjectExitAction::BackendAutoClose,
            "role": role,
            "topLevelVerdict": evaluate_backend_auto_close_table(BackendAutoCloseFacts { role, has_parent_task: false }),
            "childTaskVerdict": evaluate_backend_auto_close_table(BackendAutoCloseFacts { role, has_parent_task: true }),
        })
    })
    .collect();
    let turn_end_rows: Vec<Value> = TURN_END_CONSERVATION_TABLE
        .iter()
        .map(|r| {
            json!({
                "action": CrossObjectExitAction::TurnEndSucceeded,
                "shouldRollback": r.should_rollback,
                "isDesignAgent": r.is_design_agent,
                "outcomeIsSucceeded": r.outcome_is_succeeded,
                "isClosed": r.is_closed,
                "hasParentOrSubagent": r.has_parent_or_subagent,
                "hasAgentCreator": r.has_agent_creator,
                "hasActiveTicket": r.has_active_ticket,
                "hasInflightDelegations": r.has_inflight_delegations,
                "verdict": r.verdict,
                "reason": r.reason,
            })
        })
        .collect();
    let outcome_notify_rows: Vec<Value> = TASK_OUTCOME_NOTIFICATION_TABLE
        .iter()
        .map(|r| {
            json!({
                "isUserFacingRole": r.is_user_facing_role,
                "isDelegatedChild": r.is_delegated_child,
                "isBackgroundInternal": r.is_background_internal,
                "statusBucket": r.status_bucket,
                "action": r.action,
                "rationale": r.rationale,
            })
        })
        .collect();
    let mermaid = "flowchart TD\n  Bug[\"Bug / Feature 档案\"] -->|\"1 -> 0..N 拆解承接\"| Ticket[\"Ticket 协作工单\"]\n  Ticket -->|\"1 -> 0..N 派发执行\"| Task[\"Task 执行实例\"]\n  Task -->|\"N -> 1 纯查表投影\"| Board[\"Board 泳道视图（只读）\"]\n  Task -->|\"单向收敛 reconcile\"| Ticket\n  Ticket -->|\"无活跃票才可结案\"| Bug\n  Ticket -->|\"退出执行权守恒\"| Task\n";
    json!({
        "ok": true,
        "relations": OBJECT_RELATION_TABLE,
        "preserveTicketCloseRules": preserve_rows,
        "turnEndConservationRules": turn_end_rows,
        "backendAutoCloseRules": backend_close_rows,
        "taskOutcomeNotificationRules": outcome_notify_rows,
        "mermaid": mermaid,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserve_ticket_close_table_covers_all_eight_boolean_combinations_fail_closed() {
        for is_self_top_level in [false, true] {
            for has_active_ticket in [false, true] {
                for has_inflight_delegations in [false, true] {
                    let facts = PreserveTicketCloseFacts {
                        is_self_top_level,
                        has_active_ticket,
                        has_inflight_delegations,
                    };
                    let res = evaluate_preserve_ticket_close_table(facts);
                    let expected_allow = !is_self_top_level && has_active_ticket;
                    assert_eq!(
                        res.is_ok(),
                        expected_allow,
                        "unexpected verdict for {facts:?}: {res:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn backend_auto_close_table_routes_auditor_memory_patrol_and_implicit_to_creator() {
        assert_eq!(
            evaluate_backend_auto_close_table(BackendAutoCloseFacts {
                role: ConsoleAgentRole::Ceo,
                has_parent_task: false,
            }),
            CrossObjectVerdict::Allow
        );
        assert_eq!(
            evaluate_backend_auto_close_table(BackendAutoCloseFacts {
                role: ConsoleAgentRole::Explicit,
                has_parent_task: false,
            }),
            CrossObjectVerdict::Allow
        );
        for non_self_close in [
            ConsoleAgentRole::Implicit,
            ConsoleAgentRole::Auditor,
            ConsoleAgentRole::Memory,
            ConsoleAgentRole::Patrol,
        ] {
            assert_eq!(
                evaluate_backend_auto_close_table(BackendAutoCloseFacts {
                    role: non_self_close,
                    has_parent_task: false,
                }),
                CrossObjectVerdict::ReturnToCreator,
                "role {non_self_close:?} must return ownership to creator instead of TASK_CLOSE_FORBIDDEN"
            );
        }
    }

    #[test]
    fn turn_end_conservation_table_covers_all_256_boolean_combinations() {
        for should_rollback in [false, true] {
            for is_design_agent in [false, true] {
                for outcome_is_succeeded in [false, true] {
                    for is_closed in [false, true] {
                        for has_parent_or_subagent in [false, true] {
                            for has_agent_creator in [false, true] {
                                for has_active_ticket in [false, true] {
                                    for has_inflight_delegations in [false, true] {
                                        let facts = TurnEndConservationFacts {
                                            should_rollback,
                                            is_design_agent,
                                            outcome_is_succeeded,
                                            is_closed,
                                            has_parent_or_subagent,
                                            has_agent_creator,
                                            has_active_ticket,
                                            active_ticket_id: has_active_ticket
                                                .then_some("tkt-test-1"),
                                            has_inflight_delegations,
                                        };
                                        let res = evaluate_turn_end_conservation_table(facts);
                                        if let Err(ref msg) = res {
                                            assert!(
                                                !msg.contains("未覆盖"),
                                                "unhandled combination: {facts:?}"
                                            );
                                        }
                                        let top_level_no_deleg = !should_rollback
                                            && !is_design_agent
                                            && !has_parent_or_subagent
                                            && !has_agent_creator
                                            && !has_inflight_delegations;
                                        let expected_deny = top_level_no_deleg
                                            && ((outcome_is_succeeded && has_active_ticket)
                                                || !is_closed);
                                        assert_eq!(
                                            res.is_err(),
                                            expected_deny,
                                            "mismatch for {facts:?}: {res:?}"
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
    fn task_outcome_notification_table_covers_every_role_and_status_combination() {
        for is_user_facing_role in [false, true] {
            for is_delegated_child in [false, true] {
                for is_background_internal in [false, true] {
                    for status_bucket in [
                        TaskOutcomeStatusBucket::Live,
                        TaskOutcomeStatusBucket::SucceededOrClosed,
                        TaskOutcomeStatusBucket::Failed,
                        TaskOutcomeStatusBucket::Blocked,
                        TaskOutcomeStatusBucket::Stopped,
                    ] {
                        let facts = TaskOutcomeNotifyFacts {
                            is_user_facing_role,
                            is_delegated_child,
                            is_background_internal,
                            status_bucket,
                        };
                        let action = evaluate_task_outcome_notification_table(facts);
                        let expected = if is_background_internal
                            || status_bucket == TaskOutcomeStatusBucket::Live
                        {
                            TaskOutcomeNotifyAction::None
                        } else if is_user_facing_role {
                            TaskOutcomeNotifyAction::ReportDirectlyToUser
                        } else if is_delegated_child {
                            TaskOutcomeNotifyAction::WakeParentToReport
                        } else {
                            TaskOutcomeNotifyAction::None
                        };
                        assert_eq!(action, expected, "mismatch for {facts:?}");
                    }
                }
            }
        }
    }
}
