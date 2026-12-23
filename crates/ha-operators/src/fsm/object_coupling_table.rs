//! Single Authoritative Cross-Object Lifecycle Coupling Table (`Bug <-> Ticket <-> Task <-> Board`).
//!
//! Individual object FSMs (`BugFSM`, `TicketFSM`, `TaskFSM`, `BoardLane`) govern single-object
//! transitions. THIS table governs every cross-object coupling invariant so runtime guards,
//! backend auto-close, and API diagnostics share ONE zero-IO source of truth:
//! 1. `OBJECT_RELATION_TABLE` — ownership, cardinality, and unidirectional cascade direction.
//! 2. `CROSS_OBJECT_EXIT_TABLE` — exhaustive conservation rules for `task.close`,
//!    `turn.end`, `bug.close`, and `backend_dispatch` auto-close.
//!
//! Never patch individual exit/close handlers with ad-hoc `if` branches: update the table row here.

use super::approval_policy_op::{
    lookup_approval_policy, lookup_role_policy, ApprovalRouteTarget, ApprovalTrigger,
};
use ha_types::{CloseStopReason, ConsoleAgentRole, DeliveryOutcome};
#[cfg(test)]
use pipeline_runtime::ontology::Ownership;
use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CommSendTargetDisposition {
    DenyNonExplicitToCeo,
    DenyCrossProjectImplicit,
    RouteToTargetExplicit,
    RouteToTargetImplicit,
    DeliverDirect,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CommSendRouteRule {
    pub is_cross_project: Option<bool>,
    pub target_is_ceo: Option<bool>,
    pub caller_can_submit_to_ceo: Option<bool>,
    pub target_external_inbound_allowed: Option<bool>,
    pub target_is_control_plane: Option<bool>,
    pub auto_fix: Option<bool>,
    pub disposition: CommSendTargetDisposition,
    pub coalesce_single_runtime: bool,
    pub error_code: Option<super::error_catalog::AgentErrorCode>,
}

/// @table:decisions module=cross_object_lifecycle object=CommSendRoute
pub const COMM_SEND_ROUTE_TABLE: &[CommSendRouteRule] = &[
    CommSendRouteRule {
        is_cross_project: Some(true),
        target_is_ceo: Some(true),
        caller_can_submit_to_ceo: Some(false),
        target_external_inbound_allowed: None,
        target_is_control_plane: None,
        auto_fix: None,
        disposition: CommSendTargetDisposition::DenyNonExplicitToCeo,
        coalesce_single_runtime: false,
        error_code: Some(super::error_catalog::AgentErrorCode::CrossProjectAccessDenied),
    },
    CommSendRouteRule {
        is_cross_project: Some(true),
        target_is_ceo: None,
        caller_can_submit_to_ceo: None,
        target_external_inbound_allowed: Some(false),
        target_is_control_plane: None,
        auto_fix: None,
        disposition: CommSendTargetDisposition::DenyCrossProjectImplicit,
        coalesce_single_runtime: false,
        error_code: Some(super::error_catalog::AgentErrorCode::CrossProjectAccessDenied),
    },
    CommSendRouteRule {
        is_cross_project: Some(true),
        target_is_ceo: None,
        caller_can_submit_to_ceo: None,
        target_external_inbound_allowed: Some(true),
        target_is_control_plane: None,
        auto_fix: None,
        disposition: CommSendTargetDisposition::RouteToTargetExplicit,
        coalesce_single_runtime: true,
        error_code: None,
    },
    // Control-plane targets (Explicit / CEO) ALWAYS coalesce into their single runtime +
    // deduplicated Priority Inbox form item (even when legacy `autoFix=true` is passed),
    // preventing unanchored background `:implicit` task storms bypassing `Bug -> Ticket -> Task`.
    CommSendRouteRule {
        is_cross_project: Some(false),
        target_is_ceo: None,
        caller_can_submit_to_ceo: None,
        target_external_inbound_allowed: None,
        target_is_control_plane: Some(true),
        auto_fix: None,
        disposition: CommSendTargetDisposition::DeliverDirect,
        coalesce_single_runtime: true,
        error_code: None,
    },
    CommSendRouteRule {
        is_cross_project: None,
        target_is_ceo: None,
        caller_can_submit_to_ceo: None,
        target_external_inbound_allowed: None,
        target_is_control_plane: None,
        auto_fix: None,
        disposition: CommSendTargetDisposition::DeliverDirect,
        coalesce_single_runtime: false,
        error_code: None,
    },
];

pub fn evaluate_comm_send_route(
    is_cross_project: bool,
    target_role: ConsoleAgentRole,
    auto_fix: bool,
) -> &'static CommSendRouteRule {
    evaluate_comm_send_route_with_caller(
        is_cross_project,
        ConsoleAgentRole::Explicit,
        target_role,
        auto_fix,
    )
}

pub fn evaluate_comm_send_route_with_caller(
    is_cross_project: bool,
    caller_role: ConsoleAgentRole,
    target_role: ConsoleAgentRole,
    auto_fix: bool,
) -> &'static CommSendRouteRule {
    let target_policy = lookup_role_policy(target_role, None, false);
    let target_is_ceo = target_role == ConsoleAgentRole::Ceo;
    let caller_can_submit_to_ceo =
        super::approval_policy_op::lookup_scope_visibility(caller_role).can_submit_to_ceo;
    appsdk_table_engine::decide(&(COMM_SEND_ROUTE_TABLE).iter().collect::<Vec<_>>(), appsdk_table_engine::Mode::Ordered, |__r| { let r = *__r; {
            r.is_cross_project
                .is_none_or(|v| v == is_cross_project)
                && r.target_is_ceo.is_none_or(|v| v == target_is_ceo)
                && r.caller_can_submit_to_ceo
                    .is_none_or(|v| v == caller_can_submit_to_ceo)
                && r.target_external_inbound_allowed
                    .is_none_or(|v| v == target_policy.external_inbound_allowed)
                && r.target_is_control_plane
                    .is_none_or(|v| v == target_policy.is_control_plane_slot)
                && r.auto_fix.is_none_or(|v| v == auto_fix)
        } }, |__r| Ok(*__r)).ok().and_then(|__v| __v.into_iter().next())
        .expect("COMM_SEND_ROUTE_TABLE has fallback rule")
}

pub use ha_config::{ha_ontology, HA_OBJECT_RULES, HA_RELATION_RULES};

/// Read-only projection row for `GET /api/system/coupling-table` backward compatibility.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ObjectRelationRule {
    pub id: &'static str,
    pub from_object: &'static str,
    pub relation: &'static str,
    pub to_object: &'static str,
    pub cardinality: &'static str,
    pub cascade_direction: &'static str,
    pub invariant: &'static str,
}

/// @table:relations object=ObjectRelation module=cross_object_lifecycle
pub const OBJECT_RELATION_TABLE: &[ObjectRelationRule] = &[
    ObjectRelationRule {
        id: "bug_spawns_ticket",
        from_object: "Bug",
        relation: "spawns",
        to_object: "Ticket",
        cardinality: "0..* -> 0..*",
        cascade_direction: "Ticket -> Bug (reconcile)",
        invariant: "Bug/Feature 仅负责业务档案（允许仅登记无 Ticket，或同项目免 Ticket 直接由 Task 承接）；存在活跃 Ticket 时禁止直接关闭 Bug",
    },
    ObjectRelationRule {
        id: "task_tracks_bug",
        from_object: "Task",
        relation: "tracks_archive",
        to_object: "Bug",
        cardinality: "0..* -> 0..*",
        cascade_direction: "Task -> Bug (verified delivery evidence)",
        invariant: "无票工程任务直接通过 task.created 持久化 bugIds 关联业务档案，不依赖合成 Ticket 或最近 N 条日志扫描",
    },
    ObjectRelationRule {
        id: "ticket_carried_by_task",
        from_object: "Ticket",
        relation: "carried_by",
        to_object: "Task",
        cardinality: "0..1 active / 0..* history",
        cascade_direction: "Task -> Ticket (reconcile) & Ticket -> Task (exit conservation)",
        invariant: "Ticket 仅表达独立协作承诺（允许尚未分配执行 Task 0..*，最多 0..1 当前活跃专职执行 Task）；无主入站票严禁静默丢单",
    },
    ObjectRelationRule {
        id: "task_mints_review_receipt",
        from_object: "Task",
        relation: "mints_evidence",
        to_object: "ReviewReceipt",
        cardinality: "1 -> 0..*",
        cascade_direction: "Reviewer Task -> Parent Task / Ticket (immutable evidence)",
        invariant: "同项目独立审查直接使用独立 Reviewer Task + 不可变 ReviewReceipt + .md 报告，不创建内部 Review Ticket",
    },
    ObjectRelationRule {
        id: "task_projects_to_board_lane",
        from_object: "Task",
        relation: "projects_to",
        to_object: "BoardLane",
        cardinality: "N -> 1",
        cascade_direction: "Task -> Board (read-only)",
        invariant: "Board 仅做派生投影，永不直接写状态",
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CrossObjectExitAction {
    TaskCloseSucceeded,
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

fn matches_opt(rule: Option<bool>, actual: bool) -> bool {
    rule.is_none_or(|expected| expected == actual)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TurnEndConservationFacts {
    pub should_rollback: bool,
    pub is_design_agent: bool,
    pub is_closed: bool,
    pub has_parent_or_subagent: bool,
    pub has_agent_creator: bool,
    pub has_inflight_delegations: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TurnEndConservationRule {
    pub should_rollback: Option<bool>,
    pub is_design_agent: Option<bool>,
    pub is_closed: Option<bool>,
    pub has_parent_or_subagent: Option<bool>,
    pub has_agent_creator: Option<bool>,
    pub has_inflight_delegations: Option<bool>,
    pub verdict: CrossObjectVerdict,
    pub error_code: Option<super::error_catalog::AgentErrorCode>,
    pub reason: &'static str,
}

/// @table:decisions object=CrossObjectExit module=cross_object_lifecycle
/// A turn yields execution to a receiver. Task and ticket disposition have
/// separate admission rules at their own write entry points.
pub const TURN_END_CONSERVATION_TABLE: &[TurnEndConservationRule] = &[
    TurnEndConservationRule {
        should_rollback: Some(true),
        is_design_agent: None,
        is_closed: None,
        has_parent_or_subagent: None,
        has_agent_creator: None,
        has_inflight_delegations: None,
        verdict: CrossObjectVerdict::Allow,
        error_code: None,
        reason: "回滚分支允许退出本轮",
    },
    TurnEndConservationRule {
        should_rollback: Some(false),
        is_design_agent: Some(true),
        is_closed: None,
        has_parent_or_subagent: None,
        has_agent_creator: None,
        has_inflight_delegations: None,
        verdict: CrossObjectVerdict::Allow,
        error_code: None,
        reason: "Design 会审成员将执行权交回会审编排器",
    },
    TurnEndConservationRule {
        should_rollback: Some(false),
        is_design_agent: Some(false),
        is_closed: None,
        has_parent_or_subagent: Some(true),
        has_agent_creator: None,
        has_inflight_delegations: None,
        verdict: CrossObjectVerdict::Allow,
        error_code: None,
        reason: "子任务将执行权交回父任务",
    },
    TurnEndConservationRule {
        should_rollback: Some(false),
        is_design_agent: Some(false),
        is_closed: None,
        has_parent_or_subagent: Some(false),
        has_agent_creator: Some(true),
        has_inflight_delegations: None,
        verdict: CrossObjectVerdict::Allow,
        error_code: None,
        reason: "受托任务将执行权交回发起 Agent",
    },
    TurnEndConservationRule {
        should_rollback: Some(false),
        is_design_agent: Some(false),
        is_closed: None,
        has_parent_or_subagent: Some(false),
        has_agent_creator: Some(false),
        has_inflight_delegations: Some(true),
        verdict: CrossObjectVerdict::Allow,
        error_code: None,
        reason: "顶层任务已有在途委派，可以等待回调",
    },
    TurnEndConservationRule {
        should_rollback: Some(false),
        is_design_agent: Some(false),
        is_closed: Some(false),
        has_parent_or_subagent: Some(false),
        has_agent_creator: Some(false),
        has_inflight_delegations: Some(false),
        verdict: CrossObjectVerdict::Allow,
        error_code: None,
        reason: "顶层任务本轮执行完毕，礼让待命释放运行时",
    },
    TurnEndConservationRule {
        should_rollback: Some(false),
        is_design_agent: Some(false),
        is_closed: Some(true),
        has_parent_or_subagent: Some(false),
        has_agent_creator: Some(false),
        has_inflight_delegations: Some(false),
        verdict: CrossObjectVerdict::Allow,
        error_code: None,
        reason: "已关闭顶层任务允许结束本轮",
    },
];

pub fn evaluate_turn_end_conservation_table(
    facts: TurnEndConservationFacts,
) -> Result<(), String> {
    let Some(rule) = appsdk_table_engine::decide(&(TURN_END_CONSERVATION_TABLE).iter().collect::<Vec<_>>(), appsdk_table_engine::Mode::Ordered, |__r| { let r = *__r; {
        matches_opt(r.should_rollback, facts.should_rollback)
            && matches_opt(r.is_design_agent, facts.is_design_agent)
            && matches_opt(r.is_closed, facts.is_closed)
            && matches_opt(r.has_parent_or_subagent, facts.has_parent_or_subagent)
            && matches_opt(r.has_agent_creator, facts.has_agent_creator)
            && matches_opt(r.has_inflight_delegations, facts.has_inflight_delegations)
    } }, |__r| Ok(*__r)).ok().and_then(|__v| __v.into_iter().next()) else {
        return Err(format!(
            "[CrossObjectTable Fail-Closed] 未覆盖的 turn.end 守恒组合：{facts:?}"
        ));
    };
    match rule.verdict {
        CrossObjectVerdict::Allow => Ok(()),
        CrossObjectVerdict::Deny | CrossObjectVerdict::ReturnToCreator => {
            Err(super::error_catalog::format_agent_error(
                rule.error_code.expect("turn-end denial declares its error code"),
                rule.reason,
            ))
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TaskCloseTicketConservationFacts<'a> {
    pub outcome_is_succeeded: bool,
    pub is_self_shared_main_session: bool,
    pub has_unsettled_unlinked_inbound_ticket: bool,
    pub active_ticket_id: Option<&'a str>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskCloseTicketConservationRule {
    pub outcome_is_succeeded: Option<bool>,
    pub is_self_shared_main_session: Option<bool>,
    pub has_unsettled_unlinked_inbound_ticket: Option<bool>,
    pub verdict: CrossObjectVerdict,
    pub error_code: Option<super::error_catalog::AgentErrorCode>,
    pub reason: &'static str,
}

/// @table:decisions object=TaskCloseTicketConservation module=cross_object_lifecycle
/// Exhaustive decision table preventing a shared Explicit/CEO Main Session from closing itself
/// (`task.close(outcome="succeeded")`) while still holding an unclosed inbound Ticket with no
/// dedicated `:implicit` execution task linked (`linked_task_id == None`), which would orphan
/// the inbound Ticket without ever delivering a callback to the issuer.
pub const TASK_CLOSE_TICKET_CONSERVATION_TABLE: &[TaskCloseTicketConservationRule] = &[
    TaskCloseTicketConservationRule {
        outcome_is_succeeded: Some(false),
        is_self_shared_main_session: None,
        has_unsettled_unlinked_inbound_ticket: None,
        verdict: CrossObjectVerdict::Allow,
        error_code: None,
        reason: "非 succeeded（如 stopped/failed 止损清理）始终放行关闭任务实例",
    },
    TaskCloseTicketConservationRule {
        outcome_is_succeeded: Some(true),
        is_self_shared_main_session: Some(false),
        has_unsettled_unlinked_inbound_ticket: None,
        verdict: CrossObjectVerdict::Allow,
        error_code: None,
        reason: "专职执行任务或子任务的关闭由 reconcile 与父链验收统一处理",
    },
    TaskCloseTicketConservationRule {
        outcome_is_succeeded: Some(true),
        is_self_shared_main_session: Some(true),
        has_unsettled_unlinked_inbound_ticket: Some(false),
        verdict: CrossObjectVerdict::Allow,
        error_code: None,
        reason: "主会话名下无未结案无主入站 Ticket（已结案或已委派专职执行任务），允许关闭",
    },
    TaskCloseTicketConservationRule {
        outcome_is_succeeded: Some(true),
        is_self_shared_main_session: Some(true),
        has_unsettled_unlinked_inbound_ticket: Some(true),
        verdict: CrossObjectVerdict::Deny,
        error_code: Some(super::error_catalog::AgentErrorCode::ActiveTicketBlocksTurnEnd),
        reason: "[CrossObjectTable 入站工单守恒拒绝结案] 当前主会话绑定的入站 Ticket 尚未结案且无专职执行任务承接，禁止直接 task.close(succeeded) 丢弃工单回执；请先调用 ticket.resolve / ticket.reject 结案回传发起方，或调用 task.create 派发执行任务后再收口。",
    },
];

pub fn evaluate_task_close_ticket_conservation_table(
    facts: TaskCloseTicketConservationFacts<'_>,
) -> Result<(), String> {
    let Some(rule) = appsdk_table_engine::decide(&(TASK_CLOSE_TICKET_CONSERVATION_TABLE).iter().collect::<Vec<_>>(), appsdk_table_engine::Mode::Ordered, |__r| { let r = *__r; {
        matches_opt(r.outcome_is_succeeded, facts.outcome_is_succeeded)
            && matches_opt(
                r.is_self_shared_main_session,
                facts.is_self_shared_main_session,
            )
            && matches_opt(
                r.has_unsettled_unlinked_inbound_ticket,
                facts.has_unsettled_unlinked_inbound_ticket,
            )
    } }, |__r| Ok(*__r)).ok().and_then(|__v| __v.into_iter().next()) else {
        return Err(format!(
            "[CrossObjectTable Fail-Closed] 未覆盖的 task.close 工单守恒组合：{facts:?}"
        ));
    };
    match rule.verdict {
        CrossObjectVerdict::Allow => Ok(()),
        CrossObjectVerdict::Deny | CrossObjectVerdict::ReturnToCreator => {
            let code = rule.error_code.unwrap_or(
                super::error_catalog::AgentErrorCode::ActiveTicketBlocksTurnEnd,
            );
            let detail = if let Some(tid) = facts.active_ticket_id {
                format!("{} (ticketId={tid})", rule.reason)
            } else {
                rule.reason.to_string()
            };
            Err(super::error_catalog::format_agent_error(code, &detail))
        }
    }
}

/// Effect of an admitted turn.end. A live delegation owns the next step even
/// when the role normally closes itself. A shared session yields in place.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnEndEffect {
    Rollback,
    Wait,
    Close,
    Idle,
    Return,
}

impl TurnEndEffect {
    pub fn resolve(rollback: bool, inflight: bool, self_closes: bool, shared: bool) -> Self {
        type TurnEndGuard = fn(bool, bool, bool, bool) -> bool;
        const EFFECTS: &[(TurnEndGuard, TurnEndEffect)] = &[
            (|rollback, _, _, _| rollback, TurnEndEffect::Rollback),
            (|_, inflight, _, _| inflight, TurnEndEffect::Wait),
            (|_, _, self_closes, _| self_closes, TurnEndEffect::Close),
            (|_, _, _, shared| shared, TurnEndEffect::Idle),
            (|_, _, _, _| true, TurnEndEffect::Return),
        ];
        appsdk_table_engine::decide(&(EFFECTS).iter().collect::<Vec<_>>(), appsdk_table_engine::Mode::Ordered, |__r| { let (guard, _) = *__r; guard(rollback, inflight, self_closes, shared) }, |__r| Ok(*__r)).ok().and_then(|__v| __v.into_iter().next())
            .expect("complete turn-end policy").1
    }
}

/// A plain reply still needs an exit contract. A completed external run can
/// additionally request automatic closure under the holder's authority.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputContract {
    PlainText,
    CompletedRun,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputEffect {
    RecordOnly,
    WaitForDelegations { display: bool },
    DisplayShared,
    WaitForTimer,
    CloseAsHolder,
    CloseAsCoordinator,
    ReturnToCreator,
    RequireExit { worker: bool },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OutputFacts {
    pub disposition: OutputDisposition,
    pub authority: BackendAutoCloseFacts,
    pub is_design_agent: bool,
    pub shared: bool,
    pub has_agent_creator: bool,
    pub has_pending_timer: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputDisposition {
    Preserve,
    FinishDelegated,
    CheckAuthority,
}

pub fn output_disposition(
    snap: &ha_types::TaskSnapshot,
    holder: &str,
    inflight: bool,
) -> OutputDisposition {
    use ha_types::{TaskStage, TaskStatus};
    use OutputDisposition::*;
    let changed = snap.current_owner.as_deref().map(str::trim)
        .is_some_and(|owner| !owner.is_empty() && owner != holder);
    type DispositionGuard = fn(&ha_types::TaskSnapshot, bool, bool) -> bool;
    const DISPOSITION: &[(DispositionGuard, OutputDisposition)] = &[
        (|s, _, _| s.stage == Some(TaskStage::Closed) || s.status.is_terminal(), Preserve),
        (|s, _, _| matches!(s.status, TaskStatus::Waiting | TaskStatus::Blocked | TaskStatus::ReadyForReview), Preserve),
        (|_, changed, _| changed, Preserve),
        (|_, _, inflight| inflight, FinishDelegated),
        (|_, _, _| true, CheckAuthority),
    ];
    appsdk_table_engine::decide(&(DISPOSITION).iter().collect::<Vec<_>>(), appsdk_table_engine::Mode::Ordered, |__r| { let (guard, _) = *__r; guard(snap, changed, inflight) }, |__r| Ok(*__r)).ok().and_then(|__v| __v.into_iter().next()).expect("complete output disposition").1
}

impl OutputFacts {
    pub fn from_task(
        snap: &ha_types::TaskSnapshot,
        holder: &str,
        shared: bool,
        inflight: bool,
        has_pending_timer: bool,
    ) -> Self {
        Self {
            disposition: output_disposition(snap, holder, inflight),
            authority: BackendAutoCloseFacts {
                role: ConsoleAgentRole::from_agent_key(holder),
                has_parent_task: snap.parent_task_id.is_some() || snap.subagent_role.is_some(),
            },
            is_design_agent: snap.is_design_member(),
            shared,
            has_agent_creator: snap.creator_id.as_deref().map(str::trim)
                .is_some_and(|c| !c.is_empty() && c != holder && c != "user"),
            has_pending_timer,
        }
    }

    pub fn resolve(self, contract: OutputContract) -> OutputEffect {
        use OutputDisposition::*;
        use OutputEffect::*;
        struct Facts {
            task: OutputFacts,
            plain: bool,
            display: bool,
            self_closes: bool,
        }
        // A stale reply cannot release a lease. A live delegation precedes close grants.
        type OutputEffectGuard = fn(&Facts) -> bool;
        const EFFECTS: &[(OutputEffectGuard, OutputEffect)] = &[
            (|f| f.task.disposition == Preserve, RecordOnly),
            (|f| f.task.disposition == FinishDelegated && f.display, WaitForDelegations { display: true }),
            (|f| f.task.disposition == FinishDelegated, WaitForDelegations { display: false }),
            (|f| f.task.is_design_agent, CloseAsCoordinator),
            (|f| f.plain && f.task.authority.role == ConsoleAgentRole::Implicit
                && !f.task.has_pending_timer, RequireExit { worker: true }),
            (|f| f.plain && (!f.task.has_agent_creator || f.display)
                && !f.task.has_pending_timer, RequireExit { worker: false }),
            (|f| f.task.has_pending_timer && !f.display, WaitForTimer),
            (|f| f.plain && f.display, DisplayShared),
            (|f| f.self_closes, CloseAsCoordinator),
            (|f| !f.plain && evaluate_backend_auto_close_table(f.task.authority) == CrossObjectVerdict::Allow, CloseAsHolder),
            (|_| true, ReturnToCreator),
        ];
        let policy = lookup_role_policy(self.authority.role, None, self.is_design_agent);
        let facts = Facts {
            task: self, plain: contract == OutputContract::PlainText,
            display: self.shared && policy.can_emit_user_chat,
            self_closes: policy.self_closes_on_turn_end,
        };
        appsdk_table_engine::decide(&(EFFECTS).iter().collect::<Vec<_>>(), appsdk_table_engine::Mode::Ordered, |__r| { let (guard, _) = *__r; guard(&facts) }, |__r| Ok(*__r)).ok().and_then(|__v| __v.into_iter().next()).expect("complete model output policy").1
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
    let can_self_close = lookup_approval_policy(facts.role, ApprovalTrigger::TaskCloseSelfOrChild)
        .is_some_and(|r| r.route == ApprovalRouteTarget::SelfDecideNoApproval);
    use CrossObjectVerdict::{Allow, ReturnToCreator};
    type BackendCloseGuard = fn(BackendAutoCloseFacts, bool) -> bool;
    const CLOSE: &[(BackendCloseGuard, CrossObjectVerdict)] = &[
        (|f, _| f.has_parent_task, ReturnToCreator),
        (|f, _| f.role == ConsoleAgentRole::Implicit, ReturnToCreator),
        (|_, granted| granted, Allow),
        (|_, _| true, ReturnToCreator),
    ];
    appsdk_table_engine::decide(&(CLOSE).iter().collect::<Vec<_>>(), appsdk_table_engine::Mode::Ordered, |__r| { let (guard, _) = *__r; guard(facts, can_self_close) }, |__r| Ok(*__r)).ok().and_then(|__v| __v.into_iter().next()).expect("complete backend close policy").1
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CommSendCreatorMode {
    Sender,
    TargetProjectExplicit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct CommSendParentPolicy {
    pub role: ConsoleAgentRole,
    pub attach_sender_as_parent: bool,
    pub creator_mode: CommSendCreatorMode,
}

/// @table:decisions object=CommSendParentPolicy module=cross_object_lifecycle
/// Exhaustive role policy governing whether `comm.send(autoFix/wake)` attaches the sender as
/// `parent_task_id` or detaches and assigns `creator_id` to the target project's Explicit agent
/// (ephemeral background roles close on `turn.end` and must never orphan execution children).
pub const COMM_SEND_PARENT_POLICY_TABLE: &[CommSendParentPolicy] = &[
    CommSendParentPolicy { role: ConsoleAgentRole::Ceo, attach_sender_as_parent: true, creator_mode: CommSendCreatorMode::Sender },
    CommSendParentPolicy { role: ConsoleAgentRole::Explicit, attach_sender_as_parent: true, creator_mode: CommSendCreatorMode::Sender },
    CommSendParentPolicy { role: ConsoleAgentRole::Implicit, attach_sender_as_parent: true, creator_mode: CommSendCreatorMode::Sender },
    CommSendParentPolicy { role: ConsoleAgentRole::Memory, attach_sender_as_parent: false, creator_mode: CommSendCreatorMode::TargetProjectExplicit },
    CommSendParentPolicy { role: ConsoleAgentRole::Patrol, attach_sender_as_parent: false, creator_mode: CommSendCreatorMode::TargetProjectExplicit },
    CommSendParentPolicy { role: ConsoleAgentRole::Auditor, attach_sender_as_parent: false, creator_mode: CommSendCreatorMode::TargetProjectExplicit },
    CommSendParentPolicy { role: ConsoleAgentRole::TechMaster, attach_sender_as_parent: false, creator_mode: CommSendCreatorMode::TargetProjectExplicit },
];

pub fn evaluate_comm_send_parent_policy(sender_role: ConsoleAgentRole) -> CommSendParentPolicy {
    *appsdk_table_engine::find_rule(COMM_SEND_PARENT_POLICY_TABLE, |r| r.role == sender_role).expect("unique table rule")
        .expect("one parent policy per role")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewWakeupRouteAction {
    EnqueueTaskDirectly,
    WakeTargetOwnerRuntime,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct ReviewWakeupRouteRule {
    pub holder_matches_owner: bool,
    pub action: ReviewWakeupRouteAction,
}

/// @table:decisions object=ReviewWakeupRouting module=cross_object_lifecycle
/// Prevents waking an `:implicit` child task with an `:explicit` acceptance prompt when
/// `effective_execution_holder(task) != target_owner` (which would re-enter `:implicit` and
/// loop on `TASK_CLOSE_FORBIDDEN`).
pub const REVIEW_WAKEUP_ROUTING_TABLE: &[ReviewWakeupRouteRule] = &[
    ReviewWakeupRouteRule {
        holder_matches_owner: true,
        action: ReviewWakeupRouteAction::EnqueueTaskDirectly,
    },
    ReviewWakeupRouteRule {
        holder_matches_owner: false,
        action: ReviewWakeupRouteAction::WakeTargetOwnerRuntime,
    },
];

pub fn evaluate_review_wakeup_route(
    task_runtime_holder: &str,
    target_owner: &str,
) -> ReviewWakeupRouteAction {
    let holder_matches_owner = task_runtime_holder.trim() == target_owner.trim();
    appsdk_table_engine::find_rule(REVIEW_WAKEUP_ROUTING_TABLE, |r| r.holder_matches_owner == holder_matches_owner).expect("unique table rule")
        .expect("complete review wakeup routes").action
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
        use ha_types::TaskStatus as S;
        const BUCKETS: &[(Option<S>, Option<bool>, TaskOutcomeStatusBucket)] = &[
            (Some(S::Failed), None, TaskOutcomeStatusBucket::Failed),
            (Some(S::Stopped), None, TaskOutcomeStatusBucket::Stopped),
            (None, Some(true), TaskOutcomeStatusBucket::SucceededOrClosed),
            (Some(S::Succeeded), None, TaskOutcomeStatusBucket::SucceededOrClosed),
            (Some(S::ReadyForReview), None, TaskOutcomeStatusBucket::SucceededOrClosed),
            (Some(S::Blocked), None, TaskOutcomeStatusBucket::Blocked),
            (None, Some(false), TaskOutcomeStatusBucket::Live),
        ];
        appsdk_table_engine::decide(&(BUCKETS).iter().collect::<Vec<_>>(), appsdk_table_engine::Mode::Ordered, |__r| { let r = *__r; r.0.is_none_or(|s| s == status) && matches_opt(r.1, is_closed) }, |__r| Ok(*__r)).ok().and_then(|__v| __v.into_iter().next())
            .expect("complete outcome buckets").2
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskOutcomeNotifyAction {
    None,
    /// Wake the responsible parent or original session via `S4_TASK_WAKEUP` for a decision,
    /// failure, Reviewer receipt, or standalone result that has no automatic successor.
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
    pub requires_manager_acceptance: bool,
    pub is_reviewer: bool,
    pub has_automatic_successor: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TaskOutcomeNotifyRule {
    pub is_user_facing_role: Option<bool>,
    pub is_delegated_child: Option<bool>,
    pub is_background_internal: Option<bool>,
    pub status_bucket: Option<TaskOutcomeStatusBucket>,
    pub requires_manager_acceptance: Option<bool>,
    pub is_reviewer: Option<bool>,
    pub has_automatic_successor: Option<bool>,
    pub action: TaskOutcomeNotifyAction,
    pub rationale: &'static str,
}

/// @table:decisions object=TaskOutcomeNotification module=cross_object_lifecycle
/// Selects which task outcomes require a reasoning wake. A submitted result with an automatic
/// successor is consumed by the DAG. Manager acceptance, Reviewer receipts, failures, and
/// standalone returns wake their current owner.
pub const TASK_OUTCOME_NOTIFICATION_TABLE: &[TaskOutcomeNotifyRule] = &[
    TaskOutcomeNotifyRule {
        is_user_facing_role: None, is_delegated_child: None, is_background_internal: Some(true),
        status_bucket: None, requires_manager_acceptance: None, is_reviewer: None,
        has_automatic_successor: None, action: TaskOutcomeNotifyAction::None,
        rationale: "后台内部角色走独立审批与会审通道，不直接唤醒用户会话",
    },
    TaskOutcomeNotifyRule {
        is_user_facing_role: None, is_delegated_child: None, is_background_internal: Some(false),
        status_bucket: Some(TaskOutcomeStatusBucket::Live), requires_manager_acceptance: None,
        is_reviewer: None, has_automatic_successor: None, action: TaskOutcomeNotifyAction::None,
        rationale: "任务仍在运行或等待输入，不触发结束交代",
    },
    TaskOutcomeNotifyRule {
        is_user_facing_role: None, is_delegated_child: Some(true),
        is_background_internal: Some(false),
        status_bucket: Some(TaskOutcomeStatusBucket::SucceededOrClosed),
        requires_manager_acceptance: None, is_reviewer: Some(true), has_automatic_successor: None,
        action: TaskOutcomeNotifyAction::WakeParentToReport,
        rationale: "Reviewer 回执是验收输入，完成后唤醒验收责任人",
    },
    TaskOutcomeNotifyRule {
        is_user_facing_role: None, is_delegated_child: Some(true),
        is_background_internal: Some(false),
        status_bucket: Some(TaskOutcomeStatusBucket::SucceededOrClosed),
        requires_manager_acceptance: Some(true), is_reviewer: None, has_automatic_successor: None,
        action: TaskOutcomeNotifyAction::WakeParentToReport,
        rationale: "Manager 明确选择验收的提交必须唤醒验收责任人",
    },
    TaskOutcomeNotifyRule {
        is_user_facing_role: None, is_delegated_child: Some(true),
        is_background_internal: Some(false),
        status_bucket: Some(TaskOutcomeStatusBucket::SucceededOrClosed),
        requires_manager_acceptance: Some(false), is_reviewer: Some(false),
        has_automatic_successor: Some(true), action: TaskOutcomeNotifyAction::None,
        rationale: "存在可自动运行的后继时由 DAG 消费中间结果，不额外唤醒 Manager",
    },
    TaskOutcomeNotifyRule {
        is_user_facing_role: None, is_delegated_child: Some(true),
        is_background_internal: Some(false),
        status_bucket: Some(TaskOutcomeStatusBucket::SucceededOrClosed),
        requires_manager_acceptance: Some(false), is_reviewer: Some(false),
        has_automatic_successor: Some(false), action: TaskOutcomeNotifyAction::WakeParentToReport,
        rationale: "没有自动后继的独立交付必须交回原派发者（无论角色身份）",
    },
    TaskOutcomeNotifyRule {
        is_user_facing_role: None, is_delegated_child: Some(true),
        is_background_internal: Some(false), status_bucket: Some(TaskOutcomeStatusBucket::Failed),
        requires_manager_acceptance: None, is_reviewer: None, has_automatic_successor: None,
        action: TaskOutcomeNotifyAction::WakeParentToReport,
        rationale: "失败必须唤醒原派发者处置并保留恢复责任（无论角色身份）",
    },
    TaskOutcomeNotifyRule {
        is_user_facing_role: None, is_delegated_child: Some(true),
        is_background_internal: Some(false), status_bucket: Some(TaskOutcomeStatusBucket::Blocked),
        requires_manager_acceptance: None, is_reviewer: None, has_automatic_successor: None,
        action: TaskOutcomeNotifyAction::WakeParentToReport,
        rationale: "受阻结果必须唤醒原派发者处理（无论角色身份）",
    },
    TaskOutcomeNotifyRule {
        is_user_facing_role: None, is_delegated_child: Some(true),
        is_background_internal: Some(false), status_bucket: Some(TaskOutcomeStatusBucket::Stopped),
        requires_manager_acceptance: None, is_reviewer: None, has_automatic_successor: None,
        action: TaskOutcomeNotifyAction::WakeParentToReport,
        rationale: "停止结果必须唤醒原派发者并保留恢复责任（无论角色身份）",
    },
    TaskOutcomeNotifyRule {
        is_user_facing_role: Some(false), is_delegated_child: Some(false),
        is_background_internal: Some(false), status_bucket: Some(TaskOutcomeStatusBucket::Failed),
        requires_manager_acceptance: None, is_reviewer: None, has_automatic_successor: None,
        action: TaskOutcomeNotifyAction::WakeParentToReport,
        rationale: "非委派后台任务执行失败必须升级通知项目交互 Agent（:explicit）处理并向用户交代",
    },
    TaskOutcomeNotifyRule {
        is_user_facing_role: Some(false), is_delegated_child: Some(false),
        is_background_internal: Some(false), status_bucket: Some(TaskOutcomeStatusBucket::Blocked),
        requires_manager_acceptance: None, is_reviewer: None, has_automatic_successor: None,
        action: TaskOutcomeNotifyAction::WakeParentToReport,
        rationale: "非委派后台任务受阻必须升级通知项目交互 Agent（:explicit）处理并向用户交代",
    },
    TaskOutcomeNotifyRule {
        is_user_facing_role: Some(false), is_delegated_child: Some(false),
        is_background_internal: Some(false),
        status_bucket: Some(TaskOutcomeStatusBucket::SucceededOrClosed),
        requires_manager_acceptance: None, is_reviewer: None, has_automatic_successor: None,
        action: TaskOutcomeNotifyAction::None,
        rationale: "无显式发起方的后台任务正常完成不直接唤醒用户会话",
    },
    TaskOutcomeNotifyRule {
        is_user_facing_role: Some(false), is_delegated_child: Some(false),
        is_background_internal: Some(false), status_bucket: Some(TaskOutcomeStatusBucket::Stopped),
        requires_manager_acceptance: None, is_reviewer: None, has_automatic_successor: None,
        action: TaskOutcomeNotifyAction::None,
        rationale: "无显式发起方的后台任务手动停止不直接唤醒用户会话",
    },
    TaskOutcomeNotifyRule {
        is_user_facing_role: Some(true), is_delegated_child: Some(false),
        is_background_internal: Some(false),
        status_bucket: Some(TaskOutcomeStatusBucket::SucceededOrClosed),
        requires_manager_acceptance: None, is_reviewer: None, has_automatic_successor: None,
        action: TaskOutcomeNotifyAction::ReportDirectlyToUser,
        rationale: "顶层用户面角色完成后向用户交代结果",
    },
    TaskOutcomeNotifyRule {
        is_user_facing_role: Some(true), is_delegated_child: Some(false),
        is_background_internal: Some(false), status_bucket: Some(TaskOutcomeStatusBucket::Failed),
        requires_manager_acceptance: None, is_reviewer: None, has_automatic_successor: None,
        action: TaskOutcomeNotifyAction::ReportDirectlyToUser,
        rationale: "顶层用户面角色失败后向用户交代原因",
    },
    TaskOutcomeNotifyRule {
        is_user_facing_role: Some(true), is_delegated_child: Some(false),
        is_background_internal: Some(false), status_bucket: Some(TaskOutcomeStatusBucket::Blocked),
        requires_manager_acceptance: None, is_reviewer: None, has_automatic_successor: None,
        action: TaskOutcomeNotifyAction::ReportDirectlyToUser,
        rationale: "顶层用户面角色受阻后向用户交代所需动作",
    },
    TaskOutcomeNotifyRule {
        is_user_facing_role: Some(true), is_delegated_child: Some(false),
        is_background_internal: Some(false), status_bucket: Some(TaskOutcomeStatusBucket::Stopped),
        requires_manager_acceptance: None, is_reviewer: None, has_automatic_successor: None,
        action: TaskOutcomeNotifyAction::ReportDirectlyToUser,
        rationale: "顶层用户面角色停止后向用户交代当前结果",
    },
];

/// Evaluates the required notification action on turn exit strictly from `TASK_OUTCOME_NOTIFICATION_TABLE`.
pub fn evaluate_task_outcome_notification_table(
    facts: TaskOutcomeNotifyFacts,
) -> TaskOutcomeNotifyAction {
    appsdk_table_engine::decide(&(TASK_OUTCOME_NOTIFICATION_TABLE).iter().collect::<Vec<_>>(), appsdk_table_engine::Mode::Ordered, |__r| { let r = *__r; {
            matches_opt(r.is_user_facing_role, facts.is_user_facing_role)
                && matches_opt(r.is_delegated_child, facts.is_delegated_child)
                && matches_opt(r.is_background_internal, facts.is_background_internal)
                && r.status_bucket
                    .is_none_or(|expected| expected == facts.status_bucket)
                && matches_opt(r.requires_manager_acceptance, facts.requires_manager_acceptance)
                && matches_opt(r.is_reviewer, facts.is_reviewer)
                && matches_opt(r.has_automatic_successor, facts.has_automatic_successor)
        } }, |__r| Ok(*__r)).ok().and_then(|__v| __v.into_iter().next())
        .map(|r| r.action)
        .unwrap_or(TaskOutcomeNotifyAction::None)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OutcomeDeliveryJournalKindRule {
    pub bucket: TaskOutcomeStatusBucket,
    pub journal_kind: Option<&'static str>,
}

// @table:decisions object=OutcomeDeliveryJournalKind module=cross_object_lifecycle
pub const OUTCOME_DELIVERY_JOURNAL_KIND_TABLE: &[OutcomeDeliveryJournalKindRule] = &[
    OutcomeDeliveryJournalKindRule {
        bucket: TaskOutcomeStatusBucket::Failed,
        journal_kind: Some("task.failed"),
    },
    OutcomeDeliveryJournalKindRule {
        bucket: TaskOutcomeStatusBucket::Blocked,
        journal_kind: Some("task.blocked"),
    },
    OutcomeDeliveryJournalKindRule {
        bucket: TaskOutcomeStatusBucket::Stopped,
        journal_kind: Some("task.stopped"),
    },
    OutcomeDeliveryJournalKindRule {
        bucket: TaskOutcomeStatusBucket::SucceededOrClosed,
        journal_kind: None,
    },
    OutcomeDeliveryJournalKindRule {
        bucket: TaskOutcomeStatusBucket::Live,
        journal_kind: None,
    },
];

pub fn resolve_outcome_delivery_journal_kind(
    bucket: TaskOutcomeStatusBucket,
) -> Option<&'static str> {
    appsdk_table_engine::find_rule(OUTCOME_DELIVERY_JOURNAL_KIND_TABLE, |r| {
        r.bucket == bucket
    })
    .ok()
    .flatten()
    .and_then(|r| r.journal_kind)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AnomalyEscalationFallback {
    UseCreator,
    EscalateProjectExplicit,
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AnomalyEscalationFallbackRule {
    pub has_valid_creator: Option<bool>,
    pub is_anomaly_bucket: Option<bool>,
    pub holder_is_target_explicit: Option<bool>,
    pub fallback: AnomalyEscalationFallback,
}

// @table:decisions object=AnomalyEscalationFallback module=cross_object_lifecycle
pub const ANOMALY_ESCALATION_FALLBACK_TABLE: &[AnomalyEscalationFallbackRule] = &[
    AnomalyEscalationFallbackRule {
        has_valid_creator: Some(true),
        is_anomaly_bucket: None,
        holder_is_target_explicit: None,
        fallback: AnomalyEscalationFallback::UseCreator,
    },
    AnomalyEscalationFallbackRule {
        has_valid_creator: Some(false),
        is_anomaly_bucket: Some(true),
        holder_is_target_explicit: Some(false),
        fallback: AnomalyEscalationFallback::EscalateProjectExplicit,
    },
    AnomalyEscalationFallbackRule {
        has_valid_creator: None,
        is_anomaly_bucket: None,
        holder_is_target_explicit: None,
        fallback: AnomalyEscalationFallback::None,
    },
];

pub fn resolve_anomaly_escalation_fallback(
    has_valid_creator: bool,
    is_anomaly_bucket: bool,
    holder_is_target_explicit: bool,
) -> AnomalyEscalationFallback {
    appsdk_table_engine::decide(
        &ANOMALY_ESCALATION_FALLBACK_TABLE.iter().collect::<Vec<_>>(),
        appsdk_table_engine::Mode::Ordered,
        |__r| {
            let r = *__r;
            matches_opt(r.has_valid_creator, has_valid_creator)
                && matches_opt(r.is_anomaly_bucket, is_anomaly_bucket)
                && matches_opt(r.holder_is_target_explicit, holder_is_target_explicit)
        },
        |__r| Ok(*__r),
    )
    .ok()
    .and_then(|v| v.into_iter().next())
    .map(|r| r.fallback)
    .unwrap_or(AnomalyEscalationFallback::None)
}

/// Exports the full Cross-Object Lifecycle Coupling Table + Mermaid ER diagram for live API audit.
// ---------------------------------------------------------------------------
// Table 6: Background Silent Memory Curation Gate (`MEMORY_CURATION_TRIGGER_TABLE`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryCurationVerdict {
    AllowBackgroundSilent,
    Skip,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemoryCurationTriggerFacts {
    pub outcome_is_succeeded: bool,
    pub stage_is_closed: bool,
    pub is_top_level_user_task: bool,
    pub skips_memory_curation: bool,
    pub has_substantive_delivery: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryCurationTriggerRule {
    #[serde(skip)]
    guard: [Option<bool>; 5],
    pub condition: &'static str,
    pub verdict: MemoryCurationVerdict,
    pub visible_in_explicit_session: bool,
    pub rationale: &'static str,
}

/// @table:decisions object=MemoryCurationTrigger module=cross_object_lifecycle
/// Single-source gate: Memory Agent ONLY scans in the background AFTER a top-level task
/// genuinely completes (`succeeded` + `closed`) with substantive delivery, and NEVER appears
/// inside the Explicit Agent's user-facing session.
pub const MEMORY_CURATION_TRIGGER_TABLE: &[MemoryCurationTriggerRule] = &[
    MemoryCurationTriggerRule {
        guard: [Some(true), Some(true), Some(true), Some(true), Some(false)],
        condition: "succeeded && closed && top_level_user_task && substantive_delivery && !skip",
        verdict: MemoryCurationVerdict::AllowBackgroundSilent,
        visible_in_explicit_session: false,
        rationale: "仅任务真正完成结案且有实质交付时在后台静默触发记忆扫描，显式会话零体现",
    },
    MemoryCurationTriggerRule {
        guard: [None; 5],
        condition: "failed || stopped || blocked || waiting || !closed || subagent || pure_chat",
        verdict: MemoryCurationVerdict::Skip,
        visible_in_explicit_session: false,
        rationale: "未完成、失败、停止、纯对话或子任务严禁触发记忆 Agent",
    },
];

pub fn evaluate_memory_curation_trigger(
    facts: MemoryCurationTriggerFacts,
) -> MemoryCurationVerdict {
    let fields = [facts.outcome_is_succeeded, facts.stage_is_closed, facts.is_top_level_user_task,
        facts.has_substantive_delivery, facts.skips_memory_curation];
    appsdk_table_engine::decide(&(MEMORY_CURATION_TRIGGER_TABLE).iter().collect::<Vec<_>>(), appsdk_table_engine::Mode::Ordered, |__r| { let r = *__r; r.guard.into_iter().zip(fields)
        .all(|(required, actual)| matches_opt(required, actual)) }, |__r| Ok(*__r)).ok().and_then(|__v| __v.into_iter().next()).expect("memory trigger").verdict
}

// ---------------------------------------------------------------------------
// Table 7: Explicit Agent P0 User Priority Preemption (`EXPLICIT_PRIORITY_TABLE`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExplicitPriorityRule {
    pub is_control_plane: bool,
    pub is_direct_user_input: bool,
    pub priority_bonus: usize,
    pub tier: &'static str,
    pub rationale: &'static str,
}

/// @table:decisions object=ExplicitPriority module=cross_object_lifecycle
/// User input to Explicit/CEO ALWAYS holds P0 priority above all background callbacks/patrols.
pub const EXPLICIT_PRIORITY_TABLE: &[ExplicitPriorityRule] = &[
    ExplicitPriorityRule {
        is_control_plane: true,
        is_direct_user_input: true,
        priority_bonus: 500_000,
        tier: "P0_USER_FOREGROUND",
        rationale: "用户直接发给显式 Agent/CEO 的消息永远是绝对最高优先级，立即可抢占后台回调队列",
    },
    ExplicitPriorityRule {
        is_control_plane: true,
        is_direct_user_input: false,
        priority_bonus: 100_000,
        tier: "P1_CONTROL_CALLBACK",
        rationale: "后台 Ticket 回调、审批裁决与巡检唤醒低于用户直接输入，严禁阻塞前台对话",
    },
    ExplicitPriorityRule {
        is_control_plane: false,
        is_direct_user_input: false,
        priority_bonus: 0,
        tier: "P2_WORKER_EXECUTION",
        rationale: "隐式编排与子任务在后台并发槽位执行",
    },
];


// ---------------------------------------------------------------------------
// Table 8: Bug-Ticket Conservation Law (`BUG_TICKET_CONSERVATION_TABLE`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BugTicketConservationFacts {
    pub has_unresolved_linked_bug: bool,
    pub resolves_bug_with_delivery: bool,
    pub has_other_active_ticket_for_bug: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BugTicketConservationRule {
    pub has_unresolved_linked_bug: bool,
    pub resolves_bug_with_delivery: Option<bool>,
    pub has_other_active_ticket_for_bug: Option<bool>,
    pub verdict: CrossObjectVerdict,
    pub error_code: Option<super::error_catalog::AgentErrorCode>,
    pub reason: &'static str,
}

/// @table:decisions object=BugTicketConservation module=cross_object_lifecycle
/// Hard conservation law: while a Bug remains unresolved, at least one active Ticket must remain
/// open (assigned to Implicit / downstream execution). Closing the LAST open Ticket of an
/// unresolved Bug without genuinely resolving the Bug is Fail-Closed rejected.
pub const BUG_TICKET_CONSERVATION_TABLE: &[BugTicketConservationRule] = &[
    BugTicketConservationRule {
        has_unresolved_linked_bug: false,
        resolves_bug_with_delivery: None,
        has_other_active_ticket_for_bug: None,
        verdict: CrossObjectVerdict::Allow,
        error_code: None,
        reason: "无未解决关联 Bug，允许关闭 Ticket",
    },
    BugTicketConservationRule {
        has_unresolved_linked_bug: true,
        resolves_bug_with_delivery: Some(true),
        has_other_active_ticket_for_bug: None,
        verdict: CrossObjectVerdict::Allow,
        error_code: None,
        reason: "本次关闭已完成真实交付并同步解决关联 Bug，允许关闭 Ticket",
    },
    BugTicketConservationRule {
        has_unresolved_linked_bug: true,
        resolves_bug_with_delivery: Some(false),
        has_other_active_ticket_for_bug: Some(true),
        verdict: CrossObjectVerdict::Allow,
        error_code: None,
        reason: "关联 Bug 下已存在其他未关闭的后续活跃 Ticket 承接下一步拆解，允许关闭当前阶段 Ticket",
    },
    BugTicketConservationRule {
        has_unresolved_linked_bug: true,
        resolves_bug_with_delivery: Some(false),
        has_other_active_ticket_for_bug: Some(false),
        verdict: CrossObjectVerdict::Deny,
        error_code: Some(super::error_catalog::AgentErrorCode::BugTicketConservationBlocksTurnEnd),
        reason: "Bug-Ticket 守恒违约：关联 Bug 尚未解决，且该 Bug 下没有其他进行中的后续 Ticket。严禁仅汇报进度就关闭最后一个 Ticket；请先新开下一步拆解 Ticket 并派给隐式 Agent，或完成真实修复验收后再关闭。",
    },
];

pub fn evaluate_bug_ticket_conservation(
    facts: BugTicketConservationFacts,
) -> Result<(), String> {
    let rule = appsdk_table_engine::find_rule(BUG_TICKET_CONSERVATION_TABLE, |r| {
        r.has_unresolved_linked_bug == facts.has_unresolved_linked_bug
            && matches_opt(r.resolves_bug_with_delivery, facts.resolves_bug_with_delivery)
            && matches_opt(r.has_other_active_ticket_for_bug, facts.has_other_active_ticket_for_bug)
    }).expect("unique table rule").ok_or_else(|| format!("Bug/Ticket conservation requires a unique rule: {facts:?}"))?;
    match rule.verdict {
        CrossObjectVerdict::Allow => Ok(()),
        _ => Err(super::error_catalog::format_agent_error(
            rule.error_code.expect("denial declares its error code"), rule.reason,
        )),
    }
}

// ---------------------------------------------------------------------------
// Table 9: Explicit Session Chat Purity (`SESSION_CHAT_VISIBILITY_TABLE`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionChatSource {
    ExplicitUserFacingConclusion,
    MemoryAgentConclusion,
    InternalTicketOrSubtaskConclusion,
    InternalTicketDispatchNotice,
    InternalCrossProjectDispatchNotice,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionChatVisibilityRule {
    pub source: SessionChatSource,
    pub verdict: CrossObjectVerdict,
    pub reason: &'static str,
}

/// @table:decisions object=SessionChatVisibility module=cross_object_lifecycle
/// Single authoritative table governing what is allowed to enter the human-facing Explicit/CEO
/// Session chat. Internal Ticket mechanics, Memory Agent background audits, and sub-agent
/// lifecycles NEVER pollute the user's Session conversation.
pub const SESSION_CHAT_VISIBILITY_TABLE: &[SessionChatVisibilityRule] = &[
    SessionChatVisibilityRule {
        source: SessionChatSource::ExplicitUserFacingConclusion,
        verdict: CrossObjectVerdict::Allow,
        reason: "显式 Agent / CEO 直接面向用户的结论允许写入会话",
    },
    SessionChatVisibilityRule {
        source: SessionChatSource::MemoryAgentConclusion,
        verdict: CrossObjectVerdict::Deny,
        reason: "记忆 Agent 为纯后台静默审计，严禁写入显式会话",
    },
    SessionChatVisibilityRule {
        source: SessionChatSource::InternalTicketOrSubtaskConclusion,
        verdict: CrossObjectVerdict::Deny,
        reason: "内部 Ticket / 隐式执行 / 子任务结案与停止事件严禁直接倾倒进显式会话，由显式 Agent 提取语义后向用户汇报",
    },
    SessionChatVisibilityRule {
        source: SessionChatSource::InternalTicketDispatchNotice,
        verdict: CrossObjectVerdict::Deny,
        reason: "内部 Ticket 派发通知走 comm.send 与 Ticket 看板，严禁混入显式会话",
    },
    SessionChatVisibilityRule {
        source: SessionChatSource::InternalCrossProjectDispatchNotice,
        verdict: CrossObjectVerdict::Deny,
        reason: "跨项目内部挂单走内部通信与任务面板，严禁直接写入用户会话",
    },
];

pub fn evaluate_session_chat_visibility(source: SessionChatSource) -> CrossObjectVerdict {
    appsdk_table_engine::find_rule(SESSION_CHAT_VISIBILITY_TABLE, |r| r.source == source).expect("unique table rule")
        .map(|r| r.verdict)
        .unwrap_or(CrossObjectVerdict::Deny)
}

pub fn classify_task_conclusion_chat_source(
    role: ConsoleAgentRole,
    has_subagent_role: bool,
    has_live_parent: bool,
    is_internal_ticket_task: bool,
) -> SessionChatSource {
    use SessionChatSource::*;
    type ChatSourceGuard = fn(ConsoleAgentRole, bool, bool, bool) -> bool;
    const SOURCES: &[(ChatSourceGuard, SessionChatSource)] = &[
        (|role, _, _, _| role == ConsoleAgentRole::Memory, MemoryAgentConclusion),
        (|role, child, parent, internal| child || parent || internal
            || !crate::stats_op::is_user_facing_role(role), InternalTicketOrSubtaskConclusion),
        (|_, _, _, _| true, ExplicitUserFacingConclusion),
    ];
    appsdk_table_engine::decide(&(SOURCES).iter().collect::<Vec<_>>(), appsdk_table_engine::Mode::Ordered, |__r| { let (guard, _) = *__r; guard(role, has_subagent_role, has_live_parent, is_internal_ticket_task) }, |__r| Ok(*__r)).ok().and_then(|__v| __v.into_iter().next())
        .expect("complete chat sources").1
}
#[cfg(test)]
mod tests {
    use super::*;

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
    fn turn_end_conservation_allows_top_level_standby_yield() {
        for mask in 0..64 {
            let facts = TurnEndConservationFacts {
                should_rollback: mask & 1 != 0,
                is_design_agent: mask & 2 != 0,
                has_parent_or_subagent: mask & 4 != 0,
                has_agent_creator: mask & 8 != 0,
                has_inflight_delegations: mask & 16 != 0,
                is_closed: mask & 32 != 0,
            };
            let result = evaluate_turn_end_conservation_table(facts);
            assert!(result.is_ok(), "turn.end conservation must allow {facts:?}: {result:?}");
        }
    }

    #[test]
    fn task_outcome_notification_table_covers_every_role_and_status_combination() {
        for is_user_facing_role in [false, true] {
            for is_delegated_child in [false, true] {
                for is_background_internal in [false, true] {
                    for status_bucket in [TaskOutcomeStatusBucket::Live,
                        TaskOutcomeStatusBucket::SucceededOrClosed,
                        TaskOutcomeStatusBucket::Failed,
                        TaskOutcomeStatusBucket::Blocked,
                        TaskOutcomeStatusBucket::Stopped]
                    {
                        for requires_manager_acceptance in [false, true] {
                            for is_reviewer in [false, true] {
                                for has_automatic_successor in [false, true] {
                                    let facts = TaskOutcomeNotifyFacts {
                                        is_user_facing_role,
                                        is_delegated_child,
                                        is_background_internal,
                                        status_bucket,
                                        requires_manager_acceptance,
                                        is_reviewer,
                                        has_automatic_successor,
                                    };
                                    let action = evaluate_task_outcome_notification_table(facts);
                                    let expected = if is_background_internal
                                        || status_bucket == TaskOutcomeStatusBucket::Live
                                    {
                                        TaskOutcomeNotifyAction::None
                                    } else if is_delegated_child {
                                        if status_bucket != TaskOutcomeStatusBucket::SucceededOrClosed
                                            || is_reviewer
                                            || requires_manager_acceptance
                                            || !has_automatic_successor
                                        {
                                            TaskOutcomeNotifyAction::WakeParentToReport
                                        } else {
                                            TaskOutcomeNotifyAction::None
                                        }
                                    } else if is_user_facing_role {
                                        TaskOutcomeNotifyAction::ReportDirectlyToUser
                                    } else if matches!(
                                        status_bucket,
                                        TaskOutcomeStatusBucket::Failed
                                            | TaskOutcomeStatusBucket::Blocked
                                    ) {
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
        }
    }

    #[test]
    fn task_close_ticket_conservation_table_covers_all_8_boolean_combinations() {
        for outcome_is_succeeded in [false, true] {
            for is_self_shared_main_session in [false, true] {
                for has_unsettled_unlinked_inbound_ticket in [false, true] {
                    let facts = TaskCloseTicketConservationFacts {
                        outcome_is_succeeded,
                        is_self_shared_main_session,
                        has_unsettled_unlinked_inbound_ticket,
                        active_ticket_id: has_unsettled_unlinked_inbound_ticket
                            .then_some("tkt-inbound-1"),
                    };
                    let res = evaluate_task_close_ticket_conservation_table(facts);
                    let expected_deny = outcome_is_succeeded
                        && is_self_shared_main_session
                        && has_unsettled_unlinked_inbound_ticket;
                    assert_eq!(res.is_err(), expected_deny, "mismatch for {facts:?}: {res:?}");
                    if expected_deny {
                        let err = res.unwrap_err();
                        assert!(err.contains("HA-ERR-GATE-004") && err.contains("tkt-inbound-1"));
                    }
                }
            }
        }
    }

    #[test]
    fn all_deny_rows_declare_error_code_in_table() {
        for r in TASK_CLOSE_TICKET_CONSERVATION_TABLE {
            if matches!(r.verdict, CrossObjectVerdict::Deny | CrossObjectVerdict::ReturnToCreator) {
                assert!(r.error_code.is_some(), "TASK_CLOSE_TICKET_CONSERVATION_TABLE deny row missing error_code");
            }
        }
        for r in TURN_END_CONSERVATION_TABLE {
            if matches!(r.verdict, CrossObjectVerdict::Deny | CrossObjectVerdict::ReturnToCreator) {
                assert!(r.error_code.is_some(), "TURN_END_CONSERVATION_TABLE deny row missing error_code");
            }
        }
        for r in BUG_TICKET_CONSERVATION_TABLE {
            if matches!(r.verdict, CrossObjectVerdict::Deny | CrossObjectVerdict::ReturnToCreator) {
                assert!(r.error_code.is_some(), "BUG_TICKET_CONSERVATION_TABLE deny row missing error_code");
            }
        }
    }

    #[test]
    fn comm_send_route_table_covers_cross_project_and_auto_fix_deterministically() {
        let deny = evaluate_comm_send_route(true, ConsoleAgentRole::Implicit, false);
        assert_eq!(deny.disposition, CommSendTargetDisposition::DenyCrossProjectImplicit);
        assert_eq!(deny.error_code, Some(crate::fsm::AgentErrorCode::CrossProjectAccessDenied));

        let cross_exp = evaluate_comm_send_route(true, ConsoleAgentRole::Explicit, false);
        assert_eq!(cross_exp.disposition, CommSendTargetDisposition::RouteToTargetExplicit);
        assert!(cross_exp.coalesce_single_runtime);

        let auto_fix = evaluate_comm_send_route(false, ConsoleAgentRole::Explicit, true);
        assert_eq!(auto_fix.disposition, CommSendTargetDisposition::DeliverDirect);
        assert!(auto_fix.coalesce_single_runtime);

        let local_exp = evaluate_comm_send_route(false, ConsoleAgentRole::Explicit, false);
        assert_eq!(local_exp.disposition, CommSendTargetDisposition::DeliverDirect);
        assert!(local_exp.coalesce_single_runtime);

        let local_imp = evaluate_comm_send_route(false, ConsoleAgentRole::Implicit, false);
        assert_eq!(local_imp.disposition, CommSendTargetDisposition::DeliverDirect);
        assert!(!local_imp.coalesce_single_runtime);
    }

    #[test]
    fn task_input_source_table_distinguishes_human_and_internal_wakeups() {
        let timer = classify_task_input_source(Some("timer"), false, false).unwrap();
        assert!(!timer.is_human_origin);
        assert!(!timer.mirror_to_chat);
        assert_eq!(timer.ui_tag_label, "定时器到期唤醒");

        let managed_exec = classify_task_input_source(Some("managed_exec"), false, false).unwrap();
        assert!(!managed_exec.is_human_origin);
        assert!(!managed_exec.mirror_to_chat);
        assert!(!managed_exec.coalesce_notification);
        assert_eq!(managed_exec.ui_tag_label, "托管命令结果回投");

        let steer = classify_task_input_source(Some("steer"), false, false).unwrap();
        assert!(steer.is_human_origin);
        assert!(steer.mirror_to_chat);
        assert_eq!(steer.ui_tag_label, "用户 Steer 转向");

        let legacy_steer = classify_task_input_source(None, true, false).unwrap();
        assert_eq!(legacy_steer.source, "steer");
        assert!(legacy_steer.is_human_origin);

        let legacy_untagged = classify_task_input_source(None, false, false).unwrap();
        assert_eq!(legacy_untagged.source, "legacy_untagged");
        assert!(!legacy_untagged.is_human_origin);
        let duplicate = [*timer, *timer, *steer];
        assert_eq!(input_source_from(&duplicate, Some("timer"), true, false), Err("TABLE_RULE_AMBIGUOUS"));
        assert_eq!(input_source_from(&duplicate, None, true, false), Ok(steer));
    }

    #[test]
    fn ticket_parent_inheritance_table_clears_terminal_or_foreign_parent() {
        assert_eq!(
            evaluate_ticket_parent_inheritance(TicketParentInheritFacts {
                has_inherited_parent: true,
                parent_is_active: false,
                parent_same_target_project: true,
                is_cross_project: false,
                can_forward_cross_project_parent: false,
            }),
            TicketParentInheritAction::ClearToRoot
        );
        assert_eq!(
            evaluate_ticket_parent_inheritance(TicketParentInheritFacts {
                has_inherited_parent: true,
                parent_is_active: true,
                parent_same_target_project: false,
                is_cross_project: false,
                can_forward_cross_project_parent: false,
            }),
            TicketParentInheritAction::ClearToRoot
        );
        assert_eq!(
            evaluate_ticket_parent_inheritance(TicketParentInheritFacts {
                has_inherited_parent: true,
                parent_is_active: true,
                parent_same_target_project: true,
                is_cross_project: false,
                can_forward_cross_project_parent: false,
            }),
            TicketParentInheritAction::Inherit
        );
        assert_eq!(
            evaluate_ticket_parent_inheritance(TicketParentInheritFacts {
                has_inherited_parent: true,
                parent_is_active: true,
                parent_same_target_project: true,
                is_cross_project: true,
                can_forward_cross_project_parent: true,
            }),
            TicketParentInheritAction::ClearToRoot
        );
        assert_eq!(
            evaluate_ticket_parent_inheritance(TicketParentInheritFacts {
                has_inherited_parent: true,
                parent_is_active: true,
                parent_same_target_project: false,
                is_cross_project: true,
                can_forward_cross_project_parent: false,
            }),
            TicketParentInheritAction::ClearToRoot
        );
    }

    #[test]
    fn task_ticket_reuse_table_rejects_closed_or_mismatched_candidates() {
        assert_eq!(
            evaluate_task_ticket_reuse(TaskTicketReuseFacts {
                candidate_is_closed: true,
                authorized_restart: false,
                kind_mismatch: false,
                parent_mismatch: false,
            }),
            TaskTicketReuseAction::SpawnFreshTask
        );
        assert_eq!(
            evaluate_task_ticket_reuse(TaskTicketReuseFacts {
                candidate_is_closed: false,
                authorized_restart: false,
                kind_mismatch: true,
                parent_mismatch: false,
            }),
            TaskTicketReuseAction::SpawnFreshTask
        );
        assert_eq!(
            evaluate_task_ticket_reuse(TaskTicketReuseFacts {
                candidate_is_closed: false,
                authorized_restart: false,
                kind_mismatch: false,
                parent_mismatch: true,
            }),
            TaskTicketReuseAction::SpawnFreshTask
        );
        assert_eq!(
            evaluate_task_ticket_reuse(TaskTicketReuseFacts {
                candidate_is_closed: false,
                authorized_restart: false,
                kind_mismatch: false,
                parent_mismatch: false,
            }),
            TaskTicketReuseAction::ReuseExisting
        );
        // The existing failure is a stopped/closed session receiving new owner input.
        // Exhaust all fact combinations so the restart exception cannot bypass lineage guards.
        for candidate_is_closed in [false, true] {
            for authorized_restart in [false, true] {
                for kind_mismatch in [false, true] {
                    for parent_mismatch in [false, true] {
                        let actual = evaluate_task_ticket_reuse(TaskTicketReuseFacts {
                            candidate_is_closed, authorized_restart, kind_mismatch, parent_mismatch,
                        });
                        assert_eq!(actual == TaskTicketReuseAction::ReuseExisting,
                            (!candidate_is_closed || authorized_restart)
                                && !kind_mismatch && !parent_mismatch);
                    }
                }
            }
        }
    }
    #[test]
    fn control_plane_preemption_table_covers_all_16_boolean_combinations() {
        for is_control_plane in [false, true] {
            for incoming_is_human_origin in [false, true] {
                for has_active_human_turn in [false, true] {
                    for has_active_background_turn in [false, true] {
                        let facts = ControlPlanePreemptionFacts {
                            is_control_plane,
                            incoming_is_human_origin,
                            has_active_human_turn,
                            has_active_background_turn,
                        };
                        let act = evaluate_control_plane_preemption(facts);
                        if !has_active_human_turn && !has_active_background_turn {
                            assert_eq!(act, ControlPlanePreemptionAction::AdmitImmediately);
                        } else if is_control_plane
                            && incoming_is_human_origin
                            && !has_active_human_turn
                            && has_active_background_turn
                        {
                            assert_eq!(act, ControlPlanePreemptionAction::PreemptActiveBackground);
                        } else {
                            assert_eq!(act, ControlPlanePreemptionAction::SerializeWait);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn ha_ontology_covers_all_config_objects_relations_and_validates_ownership() {
        let ontology = ha_ontology();
        for cfg_obj in ha_config::ONTOLOGY_OBJECTS_TABLE {
            let rule = ontology
                .object(cfg_obj.object)
                .unwrap_or_else(|e| panic!("missing `{}` in HA_OBJECT_RULES: {e}", cfg_obj.object));
            assert_eq!(rule.id_field, cfg_obj.id_field, "id_field mismatch for {}", cfg_obj.object);
            assert_eq!(rule.authority_store, cfg_obj.authority_store, "authority_store mismatch for {}", cfg_obj.object);
            assert_eq!(rule.derived_views, cfg_obj.derived_views, "derived_views mismatch for {}", cfg_obj.object);
            assert_eq!(rule.owner, cfg_obj.owner, "owner mismatch for {}", cfg_obj.object);
            assert_eq!(rule.stateful, cfg_obj.stateful, "stateful mismatch for {}", cfg_obj.object);
        }
        assert!(ontology.object("Board").is_ok(), "Board must be present in HA_OBJECT_RULES");
        assert_eq!(HA_OBJECT_RULES.len(), ha_config::ONTOLOGY_OBJECTS_TABLE.len() + 1);

        for cfg_rel in ha_config::ONTOLOGY_RELATIONS_TABLE {
            let rel = ontology
                .relation(cfg_rel.from, cfg_rel.relation, cfg_rel.to)
                .unwrap_or_else(|e| {
                    panic!(
                        "missing relation ({}, {}, {}) in HA_RELATION_RULES: {e}",
                        cfg_rel.from, cfg_rel.relation, cfg_rel.to
                    )
                });
            assert_eq!(rel.rule.cardinality, cfg_rel.cardinality);
            assert_eq!(rel.rule.direction, cfg_rel.direction);
        }


        // Verify Ownership::load and Relation::check semantics directly
        let ticket_owns_task = Ownership::load(HA_OBJECT_RULES, HA_RELATION_RULES, "Ticket", "Task")
            .expect("Ticket owns Task");
        assert_eq!(ticket_owns_task.parent().id_field, "ticketId");
        assert_eq!(ticket_owns_task.child().id_field, "taskId");

        let task_exec_turn = ontology.relation("Task", "executes", "Turn").unwrap();
        assert_eq!(task_exec_turn.check("downward", 0), Err("ONTOLOGY_CARDINALITY_MISMATCH"));
        assert!(task_exec_turn.check("downward", 1).is_ok());
        assert_eq!(task_exec_turn.check("upward", 1), Err("ONTOLOGY_DIRECTION_MISMATCH"));

        let task_approval = ontology.relation("Task", "owns", "Approval").unwrap();
        assert!(task_approval.check("downward", 0).is_ok());
        assert!(task_approval.check("downward", 1).is_ok());
        assert_eq!(task_approval.check("downward", 2), Err("ONTOLOGY_CARDINALITY_MISMATCH"));

        // Non-owns relation or upward direction must fail Ownership::load
        assert_eq!(
            Ownership::load(HA_OBJECT_RULES, HA_RELATION_RULES, "Task", "executes").unwrap_err(),
            "ONTOLOGY_RELATION_MISSING"
        );
        for proj_rel in OBJECT_RELATION_TABLE {
            let target = if proj_rel.to_object == "BoardLane" {
                "Board"
            } else {
                proj_rel.to_object
            };
            assert!(
                ontology.relation(proj_rel.from_object, proj_rel.relation, target).is_ok(),
                "coupling projection ({}, {}, {}) missing from ha_ontology()",
                proj_rel.from_object,
                proj_rel.relation,
                target
            );
        }
    }
}

// ---------------------------------------------------------------------------
// Table 13: Canonical Task Input Source Classification (`TASK_INPUT_SOURCE_TABLE`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskInputSourceSpec {
    pub source: &'static str,
    /// Present immediately at the next inference, even within an active turn.
    pub live_delivery: bool,
    pub is_human_origin: bool,
    pub mirror_to_chat: bool,
    /// Whether non-urgent notifications coalesce within the active notification window.
    pub coalesce_notification: bool,
    pub model_tag_zh: &'static str,
    pub ui_tag_label: &'static str,
}

/// An instruction addressed to a task, even if it quotes a mailbox message verbatim.
pub const SWARM_DIRECTED_INPUT: &str = "swarm_directed";
pub const SWARM_BOARD_INPUT: &str = "swarm_board";

/// @table:decisions object=TaskInput kind=source_classification module=fsm
/// Single source of truth classifying every `task.input` entry by explicit `source`.
/// Prevents internal wakeups (timers, watchdogs, comm_send, approvals) from masquerading
/// as human input in LLM prompt assembly or UI timelines, and guarantees human-origin
/// inputs are mirrored to cross-platform `chat.message` history.
pub const TASK_INPUT_SOURCE_TABLE: &[TaskInputSourceSpec] = &[
    TaskInputSourceSpec {
        source: "user",
        live_delivery: false,
        is_human_origin: true,
        mirror_to_chat: true,
        coalesce_notification: false,
        model_tag_zh: "最新回复/输入",
        ui_tag_label: "用户输入 / 补充",
    },
    TaskInputSourceSpec {
        source: "human",
        live_delivery: false,
        is_human_origin: true,
        mirror_to_chat: true,
        coalesce_notification: false,
        model_tag_zh: "最新回复/输入",
        ui_tag_label: "用户输入 / 补充",
    },
    TaskInputSourceSpec {
        source: "steer",
        live_delivery: false,
        is_human_origin: true,
        mirror_to_chat: true,
        coalesce_notification: false,
        model_tag_zh: "用户 Steer 转向",
        ui_tag_label: "用户 Steer 转向",
    },
    TaskInputSourceSpec {
        source: "amend",
        live_delivery: false,
        is_human_origin: true,
        mirror_to_chat: true,
        coalesce_notification: false,
        model_tag_zh: "用户目标补充/变更",
        ui_tag_label: "需求补充 / 变更",
    },
    TaskInputSourceSpec {
        source: "answer",
        live_delivery: false,
        is_human_origin: true,
        mirror_to_chat: true,
        coalesce_notification: false,
        model_tag_zh: "用户选择 / 回答",
        ui_tag_label: "用户选择 / 回答",
    },
    TaskInputSourceSpec {
        source: "chat_reuse",
        live_delivery: false,
        is_human_origin: true,
        mirror_to_chat: false,
        coalesce_notification: false,
        model_tag_zh: "最新回复/输入",
        ui_tag_label: "用户输入 / 补充",
    },
    TaskInputSourceSpec {
        source: "timer",
        live_delivery: false,
        is_human_origin: false,
        mirror_to_chat: false,
        coalesce_notification: false,
        model_tag_zh: "系统定时唤醒",
        ui_tag_label: "定时器到期唤醒",
    },
    TaskInputSourceSpec {
        source: "managed_exec",
        live_delivery: false,
        is_human_origin: false,
        mirror_to_chat: false,
        coalesce_notification: false,
        model_tag_zh: "托管命令执行结果",
        ui_tag_label: "托管命令结果回投",
    },
    TaskInputSourceSpec {
        source: "comm_send",
        live_delivery: false,
        is_human_origin: false,
        mirror_to_chat: false,
        coalesce_notification: true,
        model_tag_zh: "Agent 协作消息",
        ui_tag_label: "Agent 协作消息",
    },
    TaskInputSourceSpec {
        source: "task_outcome",
        live_delivery: true,
        is_human_origin: false,
        mirror_to_chat: false,
        coalesce_notification: true,
        model_tag_zh: "子任务结果通知",
        ui_tag_label: "子任务结果通知",
    },
    TaskInputSourceSpec {
        source: SWARM_BOARD_INPUT,
        live_delivery: true,
        is_human_origin: false,
        mirror_to_chat: false,
        coalesce_notification: true,
        model_tag_zh: "Swarm Board 通知",
        ui_tag_label: "Swarm Board 通知",
    },
    TaskInputSourceSpec {
        source: SWARM_DIRECTED_INPUT,
        live_delivery: true,
        is_human_origin: false,
        mirror_to_chat: false,
        coalesce_notification: false,
        model_tag_zh: "Agent 定向任务指令",
        ui_tag_label: "Agent 定向任务指令",
    },
    TaskInputSourceSpec {
        source: "approval_approved",
        live_delivery: false,
        is_human_origin: false,
        mirror_to_chat: false,
        coalesce_notification: false,
        model_tag_zh: "审批放行通知",
        ui_tag_label: "审批放行通知",
    },
    TaskInputSourceSpec {
        source: "approval_rejected",
        live_delivery: false,
        is_human_origin: false,
        mirror_to_chat: false,
        coalesce_notification: false,
        model_tag_zh: "审批拒绝通知",
        ui_tag_label: "审批拒绝通知",
    },
    TaskInputSourceSpec {
        source: "framework_watchdog",
        live_delivery: false,
        is_human_origin: false,
        mirror_to_chat: false,
        coalesce_notification: false,
        model_tag_zh: "系统守护唤醒",
        ui_tag_label: "系统守护唤醒",
    },
    TaskInputSourceSpec {
        source: "framework-monitor",
        live_delivery: false,
        is_human_origin: false,
        mirror_to_chat: false,
        coalesce_notification: false,
        model_tag_zh: "系统守护唤醒",
        ui_tag_label: "系统守护唤醒",
    },
    TaskInputSourceSpec {
        source: "framework_review_wakeup",
        live_delivery: false,
        is_human_origin: false,
        mirror_to_chat: false,
        coalesce_notification: true,
        model_tag_zh: "Review 唤醒",
        ui_tag_label: "Review 唤醒",
    },
    TaskInputSourceSpec {
        source: "ticket_wakeup",
        live_delivery: false,
        is_human_origin: false,
        mirror_to_chat: false,
        coalesce_notification: true,
        model_tag_zh: "持票唤醒",
        ui_tag_label: "持票唤醒",
    },
    TaskInputSourceSpec {
        source: "self_repair_submit",
        live_delivery: true,
        is_human_origin: false,
        mirror_to_chat: false,
        coalesce_notification: false,
        model_tag_zh: "契约补交续推",
        ui_tag_label: "契约补交续推",
    },
    TaskInputSourceSpec {
        source: "checkpoint_branch_reset",
        live_delivery: false,
        is_human_origin: false,
        mirror_to_chat: false,
        coalesce_notification: false,
        model_tag_zh: "存档点分支切换续推",
        ui_tag_label: "存档点分支切换续推",
    },
    TaskInputSourceSpec {
        source: "legacy_untagged",
        live_delivery: false,
        is_human_origin: false,
        mirror_to_chat: false,
        coalesce_notification: true,
        model_tag_zh: "追加输入 / 唤醒",
        ui_tag_label: "任务输入 / 唤醒",
    },
];

pub fn classify_task_input_source(
    source: Option<&str>,
    is_steer: bool,
    is_answer: bool,
) -> Result<&'static TaskInputSourceSpec, ha_types::KernelError> {
    input_source_from(TASK_INPUT_SOURCE_TABLE, source, is_steer, is_answer)
        .map_err(|code| ha_types::KernelError::Invalid(code.into()))
}

fn input_source_from<'a>(
    rows: &'a [TaskInputSourceSpec], source: Option<&str>, is_steer: bool, is_answer: bool,
) -> Result<&'a TaskInputSourceSpec, &'static str> {
    const LEGACY: &[(Option<bool>, Option<bool>, &str)] = &[
        (Some(true), None, "steer"),
        (Some(false), Some(true), "answer"),
        (Some(false), Some(false), "legacy_untagged"),
    ];
    use appsdk_table_engine::find_rule;
    if let Some(spec) = find_rule(rows, |row| Some(row.source) == source.map(str::trim))? {
        return Ok(spec);
    }
    let key = find_rule(LEGACY, |r| matches_opt(r.0, is_steer) && matches_opt(r.1, is_answer))?
        .ok_or("TABLE_NO_MATCH")?.2;
    find_rule(rows, |row| row.source == key)?.ok_or("TABLE_NO_MATCH")
}

// ---------------------------------------------------------------------------
// Table 14: Ticket Parent Inheritance Guard (`TICKET_PARENT_INHERITANCE_TABLE`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TicketParentInheritFacts {
    pub has_inherited_parent: bool,
    pub parent_is_active: bool,
    pub parent_same_target_project: bool,
    pub is_cross_project: bool,
    pub can_forward_cross_project_parent: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TicketParentInheritAction {
    Inherit,
    ClearToRoot,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TicketParentInheritRule {
    #[serde(skip)]
    guard: [Option<bool>; 4],
    pub condition: &'static str,
    pub action: TicketParentInheritAction,
    pub rationale: &'static str,
}

/// @table:decisions object=Ticket kind=parent_inheritance module=fsm
/// Prevents `ticket.create` from inheriting a terminal (`Resolved`/`Rejected`), foreign-project,
/// or cross-project `parentTicketId` from the caller's host task: cross-project / upward tickets
/// are ALWAYS independent root tickets ("哪里来哪里去").
pub const TICKET_PARENT_INHERITANCE_TABLE: &[TicketParentInheritRule] = &[
    TicketParentInheritRule {
        guard: [Some(true); 4],
        condition: "has_parent && parent_is_active && same_target_project && !is_cross_project",
        action: TicketParentInheritAction::Inherit,
        rationale: "仅当同一项目内复用活跃父 Ticket 时才继承，跨项目或向上上报一律作为发起方独立根票创建",
    },
    TicketParentInheritRule {
        guard: [None; 4],
        condition: "!has_parent || !parent_is_active || !same_target_project || is_cross_project",
        action: TicketParentInheritAction::ClearToRoot,
        rationale: "跨项目协作、向上发起独立 Ticket、已结案父票或异项目父票一律清空 parentTicketId",
    },
];

pub fn evaluate_ticket_parent_inheritance(
    facts: TicketParentInheritFacts,
) -> TicketParentInheritAction {
    let fields = [
        facts.has_inherited_parent,
        facts.parent_is_active,
        facts.parent_same_target_project,
        !facts.is_cross_project,
    ];
    appsdk_table_engine::decide(&(TICKET_PARENT_INHERITANCE_TABLE).iter().collect::<Vec<_>>(), appsdk_table_engine::Mode::Ordered, |__r| { let r = *__r; {
        r.guard
            .into_iter()
            .zip(fields)
            .all(|(required, actual)| matches_opt(required, actual))
    } }, |__r| Ok(*__r)).ok().and_then(|__v| __v.into_iter().next())
    .expect("parent inheritance")
    .action
}

// ---------------------------------------------------------------------------
// Table 15: Task Reuse Guard on `ticketId` (`TASK_TICKET_REUSE_TABLE`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TaskTicketReuseFacts {
    pub candidate_is_closed: bool,
    pub authorized_restart: bool,
    pub kind_mismatch: bool,
    pub parent_mismatch: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskTicketReuseAction {
    ReuseExisting,
    SpawnFreshTask,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskTicketReuseRule {
    #[serde(skip)]
    guard: [Option<bool>; 2],
    pub condition: &'static str,
    pub blocked_closed: bool,
    pub mismatch: bool,
    pub action: TaskTicketReuseAction,
    pub rationale: &'static str,
}

/// @table:decisions object=Task kind=ticket_reuse module=fsm
/// A closed session requires explicit restart authority on its unresolved Ticket.
/// Formal successful settlement and late child delivery never supply that authority.
pub const TASK_TICKET_REUSE_TABLE: &[TaskTicketReuseRule] = &[
    TaskTicketReuseRule {
        guard: [Some(false); 2],
        condition: "!blocked_closed && !mismatch",
        blocked_closed: false,
        mismatch: false,
        action: TaskTicketReuseAction::ReuseExisting,
        rationale: "兼容的未关闭会话或原负责人显式重启的未决票停止会话可复用",
    },
    TaskTicketReuseRule {
        guard: [None; 2],
        condition: "blocked_closed || mismatch",
        blocked_closed: true,
        mismatch: true,
        action: TaskTicketReuseAction::SpawnFreshTask,
        rationale: "已关闭（Closed）任务或 taskKind/父链失配的旧实例严禁复用，必须新建干净执行任务",
    },
];

pub fn evaluate_task_ticket_reuse(facts: TaskTicketReuseFacts) -> TaskTicketReuseAction {
    let fields = [facts.candidate_is_closed && !facts.authorized_restart,
        facts.kind_mismatch || facts.parent_mismatch];
    appsdk_table_engine::decide(&(TASK_TICKET_REUSE_TABLE).iter().collect::<Vec<_>>(), appsdk_table_engine::Mode::Ordered, |__r| { let r = *__r; r.guard.into_iter().zip(fields)
        .all(|(required, actual)| matches_opt(required, actual)) }, |__r| Ok(*__r)).ok().and_then(|__v| __v.into_iter().next()).expect("ticket reuse").action
}

// ---------------------------------------------------------------------------
// Table 16: Control-Plane Zero-Queue Human Preemption (`CONTROL_PLANE_PREEMPTION_TABLE`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ControlPlanePreemptionFacts {
    pub is_control_plane: bool,
    pub incoming_is_human_origin: bool,
    pub has_active_human_turn: bool,
    pub has_active_background_turn: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ControlPlanePreemptionAction {
    AdmitImmediately,
    PreemptActiveBackground,
    SerializeWait,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ControlPlanePreemptionRule {
    pub is_control_plane: Option<bool>,
    pub incoming_is_human_origin: Option<bool>,
    pub has_active_human_turn: Option<bool>,
    pub has_active_background_turn: Option<bool>,
    pub action: ControlPlanePreemptionAction,
    pub rationale: &'static str,
}

/// @table:decisions object=ControlPlanePreemption module=cross_object_lifecycle
/// Single-source zero-queue scheduling & intake policy for Explicit/CEO control-plane slots:
/// - Idle slot -> admit immediately.
/// - Human-origin input arriving while control-plane slot ONLY runs background callbacks
///   (`ticket_wakeup`, `framework_watchdog`, `comm_send`, `WakeupRelay`) -> immediately preempt
///   (abort & requeue) the background turn so human-facing Explicit/CEO NEVER waits in queue.
/// - Active human turn or incoming background callback -> serialize behind active turn.
pub const CONTROL_PLANE_PREEMPTION_TABLE: &[ControlPlanePreemptionRule] = &[
    ControlPlanePreemptionRule {
        is_control_plane: None,
        incoming_is_human_origin: None,
        has_active_human_turn: Some(false),
        has_active_background_turn: Some(false),
        action: ControlPlanePreemptionAction::AdmitImmediately,
        rationale: "槽位空闲，零排队立即准入执行",
    },
    ControlPlanePreemptionRule {
        is_control_plane: Some(true),
        incoming_is_human_origin: Some(true),
        has_active_human_turn: Some(false),
        has_active_background_turn: Some(true),
        action: ControlPlanePreemptionAction::PreemptActiveBackground,
        rationale: "显式/CEO 收到人类直接输入时，立即抢占并重排正在跑的后台回调轮次，严禁人类请求排队",
    },
    ControlPlanePreemptionRule {
        is_control_plane: None,
        incoming_is_human_origin: None,
        has_active_human_turn: None,
        has_active_background_turn: None,
        action: ControlPlanePreemptionAction::SerializeWait,
        rationale: "已有同级人类轮次运行中或当前为后台回调，按单运行时法则串行等待",
    },
];

pub fn evaluate_control_plane_preemption(
    facts: ControlPlanePreemptionFacts,
) -> ControlPlanePreemptionAction {
    appsdk_table_engine::decide(&(CONTROL_PLANE_PREEMPTION_TABLE).iter().collect::<Vec<_>>(), appsdk_table_engine::Mode::Ordered, |__r| { let r = *__r; {
            matches_opt(r.is_control_plane, facts.is_control_plane)
                && matches_opt(r.incoming_is_human_origin, facts.incoming_is_human_origin)
                && matches_opt(r.has_active_human_turn, facts.has_active_human_turn)
                && matches_opt(
                    r.has_active_background_turn,
                    facts.has_active_background_turn,
                )
        } }, |__r| Ok(*__r)).ok().and_then(|__v| __v.into_iter().next())
        .expect("complete control-plane preemption policy").action
}

// ---------------------------------------------------------------------------
// Table 10: User-Facing Top-Level `task.close` Delivery Gate
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UserFacingTaskCloseDeliveryFacts {
    pub is_user_facing_top_level: bool,
    pub outcome_is_succeeded: bool,
    pub has_user_reply: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum UserFacingTaskCloseDeliveryVerdict {
    Allow,
    RejectMissingUserReply,
    RejectUserReplyOnNonUserFacingTask,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UserFacingTaskCloseDeliveryRule {
    pub is_user_facing_top_level: Option<bool>,
    pub outcome_is_succeeded: Option<bool>,
    pub has_user_reply: Option<bool>,
    pub verdict: UserFacingTaskCloseDeliveryVerdict,
    pub rationale: &'static str,
}

/// @table:decisions module=cross_object_lifecycle object=UserFacingTaskCloseDelivery
pub const USER_FACING_TASK_CLOSE_DELIVERY_TABLE: &[UserFacingTaskCloseDeliveryRule] = &[
    UserFacingTaskCloseDeliveryRule {
        is_user_facing_top_level: Some(true),
        outcome_is_succeeded: None,
        has_user_reply: Some(true),
        verdict: UserFacingTaskCloseDeliveryVerdict::Allow,
        rationale: "显式 Agent / CEO 已提供面向用户的完整 userReply，允许关闭顶层任务",
    },
    UserFacingTaskCloseDeliveryRule {
        is_user_facing_top_level: Some(true),
        outcome_is_succeeded: None,
        has_user_reply: Some(false),
        verdict: UserFacingTaskCloseDeliveryVerdict::RejectMissingUserReply,
        rationale: "顶层任务无论 succeeded、stopped 或 failed 均必须提供面向人类的 userReply，严禁静默关闭",
    },
    UserFacingTaskCloseDeliveryRule {
        is_user_facing_top_level: Some(false),
        outcome_is_succeeded: None,
        has_user_reply: Some(false),
        verdict: UserFacingTaskCloseDeliveryVerdict::Allow,
        rationale: "内部子任务、委派收口或跨项目内部 Ticket 回传无需 userReply",
    },
    UserFacingTaskCloseDeliveryRule {
        is_user_facing_top_level: Some(false),
        outcome_is_succeeded: None,
        has_user_reply: Some(true),
        verdict: UserFacingTaskCloseDeliveryVerdict::RejectUserReplyOnNonUserFacingTask,
        rationale: "禁止向非用户顶层任务传入 userReply，避免面向用户的交付正文被写入内部 checkpoint 而用户不可见",
    },
];

pub fn evaluate_user_facing_task_close_delivery(
    facts: UserFacingTaskCloseDeliveryFacts,
) -> UserFacingTaskCloseDeliveryVerdict {
    appsdk_table_engine::find_rule(USER_FACING_TASK_CLOSE_DELIVERY_TABLE, |r| {
        matches_opt(r.is_user_facing_top_level, facts.is_user_facing_top_level)
            && matches_opt(r.outcome_is_succeeded, facts.outcome_is_succeeded)
            && matches_opt(r.has_user_reply, facts.has_user_reply)
    }).expect("unique table rule")
    .expect("USER_FACING_TASK_CLOSE_DELIVERY_TABLE is complete and disjoint")
    .verdict
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CloseOutcomeKind {
    Succeeded,
    Stopped,
    Failed,
}

impl CloseOutcomeKind {
    pub fn from_outcome_str(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "stopped" => Self::Stopped,
            "failed" => Self::Failed,
            _ => Self::Succeeded,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Succeeded => "succeeded",
            Self::Stopped => "stopped",
            Self::Failed => "failed",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UserFacingCloseContractFacts {
    pub is_user_facing_top_level: bool,
    pub outcome: CloseOutcomeKind,
    pub stop_reason: Option<CloseStopReason>,
    pub has_next_step: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum UserFacingCloseContractVerdict {
    Allow { ui_outcome: &'static str },
    RejectMissingStopReason,
    RejectMissingNextStep,
    RejectStopReasonOutcomeMismatch,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UserFacingCloseContractRule {
    pub is_user_facing_top_level: Option<bool>,
    pub outcome: Option<CloseOutcomeKind>,
    pub stop_reason_present: Option<bool>,
    pub stop_reason: Option<CloseStopReason>,
    pub has_next_step: Option<bool>,
    pub verdict: UserFacingCloseContractVerdict,
    pub rationale: &'static str,
}

/// @table:decisions module=cross_object_lifecycle object=UserFacingCloseContract
pub const USER_FACING_CLOSE_CONTRACT_TABLE: &[UserFacingCloseContractRule] = &[
    // Non-user-facing tasks: no stopReason/nextStep requirement.
    UserFacingCloseContractRule {
        is_user_facing_top_level: Some(false),
        outcome: Some(CloseOutcomeKind::Succeeded),
        stop_reason_present: None,
        stop_reason: None,
        has_next_step: None,
        verdict: UserFacingCloseContractVerdict::Allow { ui_outcome: "succeeded" },
        rationale: "内部任务成功关闭保留 succeeded",
    },
    UserFacingCloseContractRule {
        is_user_facing_top_level: Some(false),
        outcome: Some(CloseOutcomeKind::Stopped),
        stop_reason_present: None,
        stop_reason: None,
        has_next_step: None,
        verdict: UserFacingCloseContractVerdict::Allow { ui_outcome: "stopped" },
        rationale: "内部任务停止关闭保留 stopped",
    },
    UserFacingCloseContractRule {
        is_user_facing_top_level: Some(false),
        outcome: Some(CloseOutcomeKind::Failed),
        stop_reason_present: None,
        stop_reason: None,
        has_next_step: None,
        verdict: UserFacingCloseContractVerdict::Allow { ui_outcome: "failed" },
        rationale: "内部任务失败关闭保留 failed",
    },
    // Top-level user-facing tasks: missing stopReason or nextStep rejected before matching pairs.
    UserFacingCloseContractRule {
        is_user_facing_top_level: Some(true),
        outcome: None,
        stop_reason_present: Some(false),
        stop_reason: None,
        has_next_step: None,
        verdict: UserFacingCloseContractVerdict::RejectMissingStopReason,
        rationale: "顶层任务关闭必须显式说明 stopReason",
    },
    UserFacingCloseContractRule {
        is_user_facing_top_level: Some(true),
        outcome: None,
        stop_reason_present: Some(true),
        stop_reason: None,
        has_next_step: Some(false),
        verdict: UserFacingCloseContractVerdict::RejectMissingNextStep,
        rationale: "顶层任务关闭必须显式说明 nextStep",
    },
    // Valid (outcome, stopReason) pairs when top-level + stopReason present + nextStep present.
    UserFacingCloseContractRule {
        is_user_facing_top_level: Some(true),
        outcome: Some(CloseOutcomeKind::Succeeded),
        stop_reason_present: Some(true),
        stop_reason: Some(CloseStopReason::Completed),
        has_next_step: Some(true),
        verdict: UserFacingCloseContractVerdict::Allow { ui_outcome: "succeeded" },
        rationale: "顶层任务已完成并验证",
    },
    UserFacingCloseContractRule {
        is_user_facing_top_level: Some(true),
        outcome: Some(CloseOutcomeKind::Stopped),
        stop_reason_present: Some(true),
        stop_reason: Some(CloseStopReason::Blocked),
        has_next_step: Some(true),
        verdict: UserFacingCloseContractVerdict::Allow { ui_outcome: "blocked" },
        rationale: "顶层任务受阻停止，UI 渲染 blocked 卡片",
    },
    UserFacingCloseContractRule {
        is_user_facing_top_level: Some(true),
        outcome: Some(CloseOutcomeKind::Stopped),
        stop_reason_present: Some(true),
        stop_reason: Some(CloseStopReason::Cancelled),
        has_next_step: Some(true),
        verdict: UserFacingCloseContractVerdict::Allow { ui_outcome: "stopped" },
        rationale: "顶层任务取消停止，UI 渲染 stopped 卡片",
    },
    UserFacingCloseContractRule {
        is_user_facing_top_level: Some(true),
        outcome: Some(CloseOutcomeKind::Failed),
        stop_reason_present: Some(true),
        stop_reason: Some(CloseStopReason::Failed),
        has_next_step: Some(true),
        verdict: UserFacingCloseContractVerdict::Allow { ui_outcome: "failed" },
        rationale: "顶层任务失败结束，UI 渲染 failed 卡片",
    },
    UserFacingCloseContractRule {
        is_user_facing_top_level: Some(true),
        outcome: Some(CloseOutcomeKind::Failed),
        stop_reason_present: Some(true),
        stop_reason: Some(CloseStopReason::Blocked),
        has_next_step: Some(true),
        verdict: UserFacingCloseContractVerdict::Allow { ui_outcome: "blocked" },
        rationale: "顶层任务因受阻失败结束，UI 渲染 blocked 卡片",
    },
    // Exhaustive mismatched (outcome, stopReason) pairs for top-level tasks.
    UserFacingCloseContractRule {
        is_user_facing_top_level: Some(true),
        outcome: Some(CloseOutcomeKind::Succeeded),
        stop_reason_present: Some(true),
        stop_reason: Some(CloseStopReason::Blocked),
        has_next_step: Some(true),
        verdict: UserFacingCloseContractVerdict::RejectStopReasonOutcomeMismatch,
        rationale: "succeeded 不可搭配 blocked",
    },
    UserFacingCloseContractRule {
        is_user_facing_top_level: Some(true),
        outcome: Some(CloseOutcomeKind::Succeeded),
        stop_reason_present: Some(true),
        stop_reason: Some(CloseStopReason::Failed),
        has_next_step: Some(true),
        verdict: UserFacingCloseContractVerdict::RejectStopReasonOutcomeMismatch,
        rationale: "succeeded 不可搭配 failed",
    },
    UserFacingCloseContractRule {
        is_user_facing_top_level: Some(true),
        outcome: Some(CloseOutcomeKind::Succeeded),
        stop_reason_present: Some(true),
        stop_reason: Some(CloseStopReason::Cancelled),
        has_next_step: Some(true),
        verdict: UserFacingCloseContractVerdict::RejectStopReasonOutcomeMismatch,
        rationale: "succeeded 不可搭配 cancelled",
    },
    UserFacingCloseContractRule {
        is_user_facing_top_level: Some(true),
        outcome: Some(CloseOutcomeKind::Stopped),
        stop_reason_present: Some(true),
        stop_reason: Some(CloseStopReason::Completed),
        has_next_step: Some(true),
        verdict: UserFacingCloseContractVerdict::RejectStopReasonOutcomeMismatch,
        rationale: "stopped 不可搭配 completed",
    },
    UserFacingCloseContractRule {
        is_user_facing_top_level: Some(true),
        outcome: Some(CloseOutcomeKind::Stopped),
        stop_reason_present: Some(true),
        stop_reason: Some(CloseStopReason::Failed),
        has_next_step: Some(true),
        verdict: UserFacingCloseContractVerdict::RejectStopReasonOutcomeMismatch,
        rationale: "stopped 不可搭配 failed",
    },
    UserFacingCloseContractRule {
        is_user_facing_top_level: Some(true),
        outcome: Some(CloseOutcomeKind::Failed),
        stop_reason_present: Some(true),
        stop_reason: Some(CloseStopReason::Completed),
        has_next_step: Some(true),
        verdict: UserFacingCloseContractVerdict::RejectStopReasonOutcomeMismatch,
        rationale: "failed 不可搭配 completed",
    },
    UserFacingCloseContractRule {
        is_user_facing_top_level: Some(true),
        outcome: Some(CloseOutcomeKind::Failed),
        stop_reason_present: Some(true),
        stop_reason: Some(CloseStopReason::Cancelled),
        has_next_step: Some(true),
        verdict: UserFacingCloseContractVerdict::RejectStopReasonOutcomeMismatch,
        rationale: "failed 不可搭配 cancelled",
    },
];

pub fn evaluate_user_facing_close_contract(
    facts: UserFacingCloseContractFacts,
) -> UserFacingCloseContractVerdict {
    appsdk_table_engine::find_rule(USER_FACING_CLOSE_CONTRACT_TABLE, |r| {
        matches_opt(r.is_user_facing_top_level, facts.is_user_facing_top_level)
            && r.outcome.is_none_or(|o| o == facts.outcome)
            && matches_opt(r.stop_reason_present, facts.stop_reason.is_some())
            && r.stop_reason.is_none_or(|sr| facts.stop_reason == Some(sr))
            && matches_opt(r.has_next_step, facts.has_next_step)
    })
    .expect("unique table rule")
    .expect("USER_FACING_CLOSE_CONTRACT_TABLE is complete and disjoint")
    .verdict
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TopLevelCloseDeliveryOutcomeFacts {
    pub is_user_facing_top_level: bool,
    pub outcome_is_succeeded: bool,
    pub delivery_outcome: Option<DeliveryOutcome>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TopLevelCloseDeliveryOutcomeVerdict {
    Allow,
    DenyNonTerminalDeliveryOutcome,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TopLevelCloseDeliveryOutcomeRule {
    pub is_user_facing_top_level: Option<bool>,
    pub outcome_is_succeeded: Option<bool>,
    pub deny_delivery_outcome: Option<DeliveryOutcome>,
    pub is_non_terminal_delivery: Option<bool>,
    pub verdict: TopLevelCloseDeliveryOutcomeVerdict,
    pub rationale: &'static str,
}

/// @table:decisions module=cross_object_lifecycle object=TopLevelCloseDeliveryOutcome
pub const TOP_LEVEL_CLOSE_DELIVERY_OUTCOME_TABLE: &[TopLevelCloseDeliveryOutcomeRule] = &[
    TopLevelCloseDeliveryOutcomeRule {
        is_user_facing_top_level: Some(true),
        outcome_is_succeeded: Some(true),
        deny_delivery_outcome: Some(DeliveryOutcome::ExecutedPendingReview),
        is_non_terminal_delivery: Some(true),
        verdict: TopLevelCloseDeliveryOutcomeVerdict::DenyNonTerminalDeliveryOutcome,
        rationale: "顶层任务 executed_pending_review 不可按 succeeded 正式结案",
    },
    TopLevelCloseDeliveryOutcomeRule {
        is_user_facing_top_level: Some(true),
        outcome_is_succeeded: Some(true),
        deny_delivery_outcome: Some(DeliveryOutcome::HandedOff),
        is_non_terminal_delivery: Some(true),
        verdict: TopLevelCloseDeliveryOutcomeVerdict::DenyNonTerminalDeliveryOutcome,
        rationale: "顶层任务 handed_off 不可按 succeeded 正式结案",
    },
    TopLevelCloseDeliveryOutcomeRule {
        is_user_facing_top_level: Some(true),
        outcome_is_succeeded: Some(true),
        deny_delivery_outcome: Some(DeliveryOutcome::Rejected),
        is_non_terminal_delivery: Some(true),
        verdict: TopLevelCloseDeliveryOutcomeVerdict::DenyNonTerminalDeliveryOutcome,
        rationale: "顶层任务 rejected 不可按 succeeded 正式结案",
    },
    TopLevelCloseDeliveryOutcomeRule {
        is_user_facing_top_level: Some(true),
        outcome_is_succeeded: Some(true),
        deny_delivery_outcome: None,
        is_non_terminal_delivery: Some(false),
        verdict: TopLevelCloseDeliveryOutcomeVerdict::Allow,
        rationale: "顶层任务无未终态交付标签或已达可结案交付结果",
    },
    TopLevelCloseDeliveryOutcomeRule {
        is_user_facing_top_level: Some(true),
        outcome_is_succeeded: Some(false),
        deny_delivery_outcome: None,
        is_non_terminal_delivery: None,
        verdict: TopLevelCloseDeliveryOutcomeVerdict::Allow,
        rationale: "顶层任务 stopped/failed 允许如实记录任何 deliveryOutcome",
    },
    TopLevelCloseDeliveryOutcomeRule {
        is_user_facing_top_level: Some(false),
        outcome_is_succeeded: None,
        deny_delivery_outcome: None,
        is_non_terminal_delivery: None,
        verdict: TopLevelCloseDeliveryOutcomeVerdict::Allow,
        rationale: "内部任务由 evaluate_close_conservation 与独立验收算子裁决",
    },
];

pub fn evaluate_top_level_close_delivery_outcome(
    facts: TopLevelCloseDeliveryOutcomeFacts,
) -> TopLevelCloseDeliveryOutcomeVerdict {
    let is_non_terminal = matches!(
        facts.delivery_outcome,
        Some(
            DeliveryOutcome::ExecutedPendingReview
                | DeliveryOutcome::HandedOff
                | DeliveryOutcome::Rejected
        )
    );
    appsdk_table_engine::find_rule(TOP_LEVEL_CLOSE_DELIVERY_OUTCOME_TABLE, |r| {
        matches_opt(r.is_user_facing_top_level, facts.is_user_facing_top_level)
            && matches_opt(r.outcome_is_succeeded, facts.outcome_is_succeeded)
            && r.deny_delivery_outcome
                .is_none_or(|d| facts.delivery_outcome == Some(d))
            && matches_opt(r.is_non_terminal_delivery, is_non_terminal)
    })
    .expect("unique table rule")
    .expect("TOP_LEVEL_CLOSE_DELIVERY_OUTCOME_TABLE is complete and disjoint")
    .verdict
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UserFacingTurnEndIdleDeliveryFacts {
    pub is_user_facing_top_level: bool,
    pub effect_is_idle: bool,
    pub is_already_closed: bool,
    pub has_explicit_user_summary: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum UserFacingTurnEndIdleDeliveryVerdict {
    Allow,
    RejectSilentIdleYield,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UserFacingTurnEndIdleDeliveryRule {
    pub is_user_facing_top_level: Option<bool>,
    pub effect_is_idle: Option<bool>,
    pub is_already_closed: Option<bool>,
    pub has_explicit_user_summary: Option<bool>,
    pub verdict: UserFacingTurnEndIdleDeliveryVerdict,
    pub rationale: &'static str,
}

/// @table:decisions module=cross_object_lifecycle object=UserFacingTurnEndIdleDelivery
pub const USER_FACING_TURN_END_IDLE_DELIVERY_TABLE: &[UserFacingTurnEndIdleDeliveryRule] = &[
    UserFacingTurnEndIdleDeliveryRule {
        is_user_facing_top_level: Some(true),
        effect_is_idle: Some(true),
        is_already_closed: Some(false),
        has_explicit_user_summary: Some(false),
        verdict: UserFacingTurnEndIdleDeliveryVerdict::RejectSilentIdleYield,
        rationale: "顶层任务无在途委派且未关闭时，严禁不传 userSummary 静默 turn.end(Idle)",
    },
    UserFacingTurnEndIdleDeliveryRule {
        is_user_facing_top_level: Some(true),
        effect_is_idle: Some(true),
        is_already_closed: Some(false),
        has_explicit_user_summary: Some(true),
        verdict: UserFacingTurnEndIdleDeliveryVerdict::Allow,
        rationale: "顶层任务显式传入 userSummary 后允许阶段性待命",
    },
    UserFacingTurnEndIdleDeliveryRule {
        is_user_facing_top_level: Some(true),
        effect_is_idle: Some(true),
        is_already_closed: Some(true),
        has_explicit_user_summary: None,
        verdict: UserFacingTurnEndIdleDeliveryVerdict::Allow,
        rationale: "已关闭顶层任务允许结束收尾轮次",
    },
    UserFacingTurnEndIdleDeliveryRule {
        is_user_facing_top_level: Some(true),
        effect_is_idle: Some(false),
        is_already_closed: None,
        has_explicit_user_summary: None,
        verdict: UserFacingTurnEndIdleDeliveryVerdict::Allow,
        rationale: "存在在途异步委派（Wait）或回滚/交回时允许无 userSummary 退出",
    },
    UserFacingTurnEndIdleDeliveryRule {
        is_user_facing_top_level: Some(false),
        effect_is_idle: None,
        is_already_closed: None,
        has_explicit_user_summary: None,
        verdict: UserFacingTurnEndIdleDeliveryVerdict::Allow,
        rationale: "内部任务通过 summary 交回上游，无需 userSummary",
    },
];

pub fn evaluate_user_facing_turn_end_idle_delivery(
    facts: UserFacingTurnEndIdleDeliveryFacts,
) -> UserFacingTurnEndIdleDeliveryVerdict {
    appsdk_table_engine::find_rule(USER_FACING_TURN_END_IDLE_DELIVERY_TABLE, |r| {
        matches_opt(r.is_user_facing_top_level, facts.is_user_facing_top_level)
            && matches_opt(r.effect_is_idle, facts.effect_is_idle)
            && matches_opt(r.is_already_closed, facts.is_already_closed)
            && matches_opt(r.has_explicit_user_summary, facts.has_explicit_user_summary)
    })
    .expect("unique table rule")
    .expect("USER_FACING_TURN_END_IDLE_DELIVERY_TABLE is complete and disjoint")
    .verdict
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotificationWakeDecision {
    WakeNow,
    CoalesceUntil { delay_ms: u64 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum NotificationCoalesceVerdict {
    WakeNow,
    CoalesceRemainingWindow,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NotificationCoalesceRule {
    pub coalesce_enabled: Option<bool>,
    pub window_active: Option<bool>,
    pub within_window: Option<bool>,
    pub has_other_live_children: Option<bool>,
    pub verdict: NotificationCoalesceVerdict,
}

/// @table:decisions object=NotificationWake kind=coalesce_policy module=fsm
pub const NOTIFICATION_COALESCE_TABLE: &[NotificationCoalesceRule] = &[
    NotificationCoalesceRule {
        coalesce_enabled: Some(false),
        window_active: None,
        within_window: None,
        has_other_live_children: None,
        verdict: NotificationCoalesceVerdict::WakeNow,
    },
    NotificationCoalesceRule {
        coalesce_enabled: Some(true),
        window_active: Some(false),
        within_window: None,
        has_other_live_children: None,
        verdict: NotificationCoalesceVerdict::WakeNow,
    },
    NotificationCoalesceRule {
        coalesce_enabled: Some(true),
        window_active: Some(true),
        within_window: Some(false),
        has_other_live_children: None,
        verdict: NotificationCoalesceVerdict::WakeNow,
    },
    NotificationCoalesceRule {
        coalesce_enabled: Some(true),
        window_active: Some(true),
        within_window: Some(true),
        has_other_live_children: Some(false),
        verdict: NotificationCoalesceVerdict::WakeNow,
    },
    NotificationCoalesceRule {
        coalesce_enabled: Some(true),
        window_active: Some(true),
        within_window: Some(true),
        has_other_live_children: Some(true),
        verdict: NotificationCoalesceVerdict::CoalesceRemainingWindow,
    },
];

pub fn evaluate_notification_wakeup_coalesce(
    coalesce_enabled: bool,
    window_ms: u64,
    elapsed_since_last_wake_ms: Option<u64>,
    has_other_live_children: bool,
) -> NotificationWakeDecision {
    let window_active = window_ms > 0;
    let within_window = window_active
        && elapsed_since_last_wake_ms.is_some_and(|elapsed| elapsed < window_ms);
    let rule = appsdk_table_engine::find_rule(NOTIFICATION_COALESCE_TABLE, |r| {
        matches_opt(r.coalesce_enabled, coalesce_enabled)
            && matches_opt(r.window_active, window_active)
            && matches_opt(r.within_window, within_window)
            && matches_opt(r.has_other_live_children, has_other_live_children)
    }).expect("unique table rule")
    .expect("NOTIFICATION_COALESCE_TABLE is complete and disjoint");
    match rule.verdict {
        NotificationCoalesceVerdict::WakeNow => NotificationWakeDecision::WakeNow,
        NotificationCoalesceVerdict::CoalesceRemainingWindow => {
            let elapsed = elapsed_since_last_wake_ms.unwrap_or(0);
            NotificationWakeDecision::CoalesceUntil {
                delay_ms: window_ms.saturating_sub(elapsed).max(1),
            }
        }
    }
}

#[cfg(test)]
mod notification_coalesce_table_tests {
    use super::*;

    #[test]
    fn notification_coalesce_table_covers_all_cases() {
        assert_eq!(
            evaluate_notification_wakeup_coalesce(false, 60_000, Some(100), true),
            NotificationWakeDecision::WakeNow
        );
        assert_eq!(
            evaluate_notification_wakeup_coalesce(true, 0, Some(100), true),
            NotificationWakeDecision::WakeNow
        );
        assert_eq!(
            evaluate_notification_wakeup_coalesce(true, 60_000, None, true),
            NotificationWakeDecision::WakeNow
        );
        assert_eq!(
            evaluate_notification_wakeup_coalesce(true, 60_000, Some(60_000), true),
            NotificationWakeDecision::WakeNow
        );
        assert_eq!(
            evaluate_notification_wakeup_coalesce(true, 60_000, Some(15_000), false),
            NotificationWakeDecision::WakeNow
        );
        assert_eq!(
            evaluate_notification_wakeup_coalesce(true, 60_000, Some(15_000), true),
            NotificationWakeDecision::CoalesceUntil { delay_ms: 45_000 }
        );
        for coalesce_enabled in [false, true] {
            for window_active in [false, true] {
                for within_window in [false, true] {
                    for has_other_live_children in [false, true] {
                        let matched = appsdk_table_engine::find_rule(
                            NOTIFICATION_COALESCE_TABLE,
                            |r| {
                                matches_opt(r.coalesce_enabled, coalesce_enabled)
                                    && matches_opt(r.window_active, window_active)
                                    && matches_opt(r.within_window, within_window)
                                    && matches_opt(
                                        r.has_other_live_children,
                                        has_other_live_children,
                                    )
                            },
                        )
                        .expect("disjoint rule");
                        assert!(
                            matched.is_some(),
                            "missing rule for ({coalesce_enabled}, {window_active}, {within_window}, {has_other_live_children})"
                        );
                    }
                }
            }
        }
        let outcome = classify_task_input_source(Some("task_outcome"), false, false).unwrap();
        assert!(outcome.live_delivery);
        assert!(outcome.coalesce_notification);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskConclusionChatDedupeAction {
    SkipDuplicate,
    Emit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TaskConclusionChatDedupeFacts {
    pub same_checkpoint_id: bool,
    pub same_owner_epoch: bool,
    pub same_trimmed_body: bool,
    pub has_distinct_checkpoint_ids: bool,
    pub legacy_both_unversioned_same_task_conclusion: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskConclusionChatDedupeRule {
    pub same_checkpoint_id: Option<bool>,
    pub same_owner_epoch: Option<bool>,
    pub same_trimmed_body: Option<bool>,
    pub has_distinct_checkpoint_ids: Option<bool>,
    pub legacy_both_unversioned_same_task_conclusion: Option<bool>,
    pub action: TaskConclusionChatDedupeAction,
}

/// @table:decisions object=TaskConclusionChatDedupe module=cross_object_lifecycle
/// Deduplicates conclusion chat writes per `(conclusionCheckpointId, trimmedBody, conclusionOwnerEpoch)`
/// so reopened shared main sessions within the same owner epoch still emit conclusions that carry
/// a distinct checkpoint ID and a new body, while same-checkpoint / identical-body / uncheckpointed
/// same-epoch duplicates are skipped.
pub const TASK_CONCLUSION_CHAT_DEDUPE_TABLE: &[TaskConclusionChatDedupeRule] = &[
    TaskConclusionChatDedupeRule {
        same_checkpoint_id: Some(true),
        same_owner_epoch: None,
        same_trimmed_body: None,
        has_distinct_checkpoint_ids: None,
        legacy_both_unversioned_same_task_conclusion: None,
        action: TaskConclusionChatDedupeAction::SkipDuplicate,
    },
    TaskConclusionChatDedupeRule {
        same_checkpoint_id: Some(false),
        same_owner_epoch: None,
        same_trimmed_body: Some(true),
        has_distinct_checkpoint_ids: None,
        legacy_both_unversioned_same_task_conclusion: None,
        action: TaskConclusionChatDedupeAction::SkipDuplicate,
    },
    TaskConclusionChatDedupeRule {
        same_checkpoint_id: Some(false),
        same_owner_epoch: None,
        same_trimmed_body: Some(false),
        has_distinct_checkpoint_ids: Some(true),
        legacy_both_unversioned_same_task_conclusion: None,
        action: TaskConclusionChatDedupeAction::Emit,
    },
    TaskConclusionChatDedupeRule {
        same_checkpoint_id: Some(false),
        same_owner_epoch: Some(true),
        same_trimmed_body: Some(false),
        has_distinct_checkpoint_ids: Some(false),
        legacy_both_unversioned_same_task_conclusion: None,
        action: TaskConclusionChatDedupeAction::SkipDuplicate,
    },
    TaskConclusionChatDedupeRule {
        same_checkpoint_id: Some(false),
        same_owner_epoch: Some(false),
        same_trimmed_body: Some(false),
        has_distinct_checkpoint_ids: Some(false),
        legacy_both_unversioned_same_task_conclusion: Some(true),
        action: TaskConclusionChatDedupeAction::SkipDuplicate,
    },
    TaskConclusionChatDedupeRule {
        same_checkpoint_id: Some(false),
        same_owner_epoch: Some(false),
        same_trimmed_body: Some(false),
        has_distinct_checkpoint_ids: Some(false),
        legacy_both_unversioned_same_task_conclusion: Some(false),
        action: TaskConclusionChatDedupeAction::Emit,
    },
];

pub fn evaluate_task_conclusion_chat_dedupe(
    facts: TaskConclusionChatDedupeFacts,
) -> TaskConclusionChatDedupeAction {
    let m = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);
    appsdk_table_engine::find_rule(TASK_CONCLUSION_CHAT_DEDUPE_TABLE, |r| {
        m(r.same_checkpoint_id, facts.same_checkpoint_id)
            && m(r.same_owner_epoch, facts.same_owner_epoch)
            && m(r.same_trimmed_body, facts.same_trimmed_body)
            && m(
                r.has_distinct_checkpoint_ids,
                facts.has_distinct_checkpoint_ids,
            )
            && m(
                r.legacy_both_unversioned_same_task_conclusion,
                facts.legacy_both_unversioned_same_task_conclusion,
            )
    })
    .expect("TASK_CONCLUSION_CHAT_DEDUPE_TABLE rules must be disjoint")
    .expect("TASK_CONCLUSION_CHAT_DEDUPE_TABLE must be exhaustive")
    .action
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct ReviewWakeupCommitFacts {
    pub route_action: ReviewWakeupRouteAction,
    pub delivery_succeeded: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewWakeupCommitDecision {
    pub mark_woken_and_record_journal: bool,
    pub needs_drain_queue: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewWakeupCommitPolicyRule {
    pub route_action: Option<ReviewWakeupRouteAction>,
    pub delivery_succeeded: bool,
    pub decision: ReviewWakeupCommitDecision,
}

/// @table:decisions object=ReviewWakeupCommitPolicy module=cross_object_lifecycle
/// Ensures `patrol_woken_parents` and `task.review_wakeup` are ONLY recorded when delivery actually
/// succeeded, and mandates `drain_queue()` when `WakeTargetOwnerRuntime` queued work.
pub const REVIEW_WAKEUP_COMMIT_POLICY_TABLE: &[ReviewWakeupCommitPolicyRule] = &[
    ReviewWakeupCommitPolicyRule {
        route_action: Some(ReviewWakeupRouteAction::EnqueueTaskDirectly),
        delivery_succeeded: true,
        decision: ReviewWakeupCommitDecision {
            mark_woken_and_record_journal: true,
            needs_drain_queue: false,
        },
    },
    ReviewWakeupCommitPolicyRule {
        route_action: Some(ReviewWakeupRouteAction::WakeTargetOwnerRuntime),
        delivery_succeeded: true,
        decision: ReviewWakeupCommitDecision {
            mark_woken_and_record_journal: true,
            needs_drain_queue: true,
        },
    },
    ReviewWakeupCommitPolicyRule {
        route_action: None,
        delivery_succeeded: false,
        decision: ReviewWakeupCommitDecision {
            mark_woken_and_record_journal: false,
            needs_drain_queue: false,
        },
    },
];

pub fn evaluate_review_wakeup_commit_policy(
    facts: ReviewWakeupCommitFacts,
) -> ReviewWakeupCommitDecision {
    appsdk_table_engine::find_rule(REVIEW_WAKEUP_COMMIT_POLICY_TABLE, |r| {
        r.delivery_succeeded == facts.delivery_succeeded
            && r.route_action.is_none_or(|a| a == facts.route_action)
    })
    .expect("REVIEW_WAKEUP_COMMIT_POLICY_TABLE rules must be disjoint")
    .expect("REVIEW_WAKEUP_COMMIT_POLICY_TABLE must be exhaustive")
    .decision
}

#[cfg(test)]
mod task_conclusion_dedupe_and_commit_table_tests {
    use super::*;

    #[test]
    fn task_conclusion_dedupe_allows_new_epoch_and_checkpoint_and_skips_duplicates() {
        for same_checkpoint_id in [false, true] {
            for same_owner_epoch in [false, true] {
                for same_trimmed_body in [false, true] {
                    for has_distinct_checkpoint_ids in [false, true] {
                        for legacy_both_unversioned_same_task_conclusion in [false, true] {
                            let actual =
                                evaluate_task_conclusion_chat_dedupe(TaskConclusionChatDedupeFacts {
                                    same_checkpoint_id,
                                    same_owner_epoch,
                                    same_trimmed_body,
                                    has_distinct_checkpoint_ids,
                                    legacy_both_unversioned_same_task_conclusion,
                                });
                            let expected = if same_checkpoint_id || same_trimmed_body {
                                TaskConclusionChatDedupeAction::SkipDuplicate
                            } else if has_distinct_checkpoint_ids {
                                TaskConclusionChatDedupeAction::Emit
                            } else if same_owner_epoch
                                || legacy_both_unversioned_same_task_conclusion
                            {
                                TaskConclusionChatDedupeAction::SkipDuplicate
                            } else {
                                TaskConclusionChatDedupeAction::Emit
                            };
                            assert_eq!(
                                actual, expected,
                                "mismatch for ({same_checkpoint_id}, {same_owner_epoch}, {same_trimmed_body}, {has_distinct_checkpoint_ids}, {legacy_both_unversioned_same_task_conclusion})"
                            );
                        }
                    }
                }
            }
        }
        // Reopened same-epoch conclusion with distinct checkpoint IDs and new body MUST emit.
        assert_eq!(
            evaluate_task_conclusion_chat_dedupe(TaskConclusionChatDedupeFacts {
                same_checkpoint_id: false,
                same_owner_epoch: true,
                same_trimmed_body: false,
                has_distinct_checkpoint_ids: true,
                legacy_both_unversioned_same_task_conclusion: false,
            }),
            TaskConclusionChatDedupeAction::Emit
        );
        // Uncheckpointed same-epoch duplicate MUST skip.
        assert_eq!(
            evaluate_task_conclusion_chat_dedupe(TaskConclusionChatDedupeFacts {
                same_checkpoint_id: false,
                same_owner_epoch: true,
                same_trimmed_body: false,
                has_distinct_checkpoint_ids: false,
                legacy_both_unversioned_same_task_conclusion: false,
            }),
            TaskConclusionChatDedupeAction::SkipDuplicate
        );
    }

    #[test]
    fn review_wakeup_commit_policy_covers_all_routes_and_outcomes() {
        assert_eq!(
            evaluate_review_wakeup_commit_policy(ReviewWakeupCommitFacts {
                route_action: ReviewWakeupRouteAction::EnqueueTaskDirectly,
                delivery_succeeded: true,
            }),
            ReviewWakeupCommitDecision {
                mark_woken_and_record_journal: true,
                needs_drain_queue: false,
            }
        );
        assert_eq!(
            evaluate_review_wakeup_commit_policy(ReviewWakeupCommitFacts {
                route_action: ReviewWakeupRouteAction::WakeTargetOwnerRuntime,
                delivery_succeeded: true,
            }),
            ReviewWakeupCommitDecision {
                mark_woken_and_record_journal: true,
                needs_drain_queue: true,
            }
        );
        for route_action in [
            ReviewWakeupRouteAction::EnqueueTaskDirectly,
            ReviewWakeupRouteAction::WakeTargetOwnerRuntime,
        ] {
            assert_eq!(
                evaluate_review_wakeup_commit_policy(ReviewWakeupCommitFacts {
                    route_action,
                    delivery_succeeded: false,
                }),
                ReviewWakeupCommitDecision {
                    mark_woken_and_record_journal: false,
                    needs_drain_queue: false,
                }
            );
        }
    }

    #[test]
    fn user_facing_task_close_delivery_table_covers_all_8_combinations() {
        for is_user_facing_top_level in [false, true] {
            for outcome_is_succeeded in [false, true] {
                for has_user_reply in [false, true] {
                    let verdict = evaluate_user_facing_task_close_delivery(
                        UserFacingTaskCloseDeliveryFacts {
                            is_user_facing_top_level,
                            outcome_is_succeeded,
                            has_user_reply,
                        },
                    );
                    let expected = if is_user_facing_top_level && !has_user_reply {
                        UserFacingTaskCloseDeliveryVerdict::RejectMissingUserReply
                    } else if !is_user_facing_top_level && has_user_reply {
                        UserFacingTaskCloseDeliveryVerdict::RejectUserReplyOnNonUserFacingTask
                    } else {
                        UserFacingTaskCloseDeliveryVerdict::Allow
                    };
                    assert_eq!(
                        verdict, expected,
                        "mismatch for ({is_user_facing_top_level}, {outcome_is_succeeded}, {has_user_reply})"
                    );
                }
            }
        }
    }

    #[test]
    fn user_facing_close_contract_table_covers_all_combinations() {
        for is_user_facing_top_level in [false, true] {
            for outcome in [
                CloseOutcomeKind::Succeeded,
                CloseOutcomeKind::Stopped,
                CloseOutcomeKind::Failed,
            ] {
                for stop_reason in [
                    None,
                    Some(CloseStopReason::Completed),
                    Some(CloseStopReason::Blocked),
                    Some(CloseStopReason::Failed),
                    Some(CloseStopReason::Cancelled),
                ] {
                    for has_next_step in [false, true] {
                        let got = evaluate_user_facing_close_contract(
                            UserFacingCloseContractFacts {
                                is_user_facing_top_level,
                                outcome,
                                stop_reason,
                                has_next_step,
                            },
                        );
                        let expected = if !is_user_facing_top_level {
                            UserFacingCloseContractVerdict::Allow {
                                ui_outcome: outcome.as_str(),
                            }
                        } else if stop_reason.is_none() {
                            UserFacingCloseContractVerdict::RejectMissingStopReason
                        } else if !has_next_step {
                            UserFacingCloseContractVerdict::RejectMissingNextStep
                        } else {
                            match (outcome, stop_reason.unwrap()) {
                                (CloseOutcomeKind::Succeeded, CloseStopReason::Completed) => {
                                    UserFacingCloseContractVerdict::Allow {
                                        ui_outcome: "succeeded",
                                    }
                                }
                                (CloseOutcomeKind::Stopped, CloseStopReason::Blocked)
                                | (CloseOutcomeKind::Failed, CloseStopReason::Blocked) => {
                                    UserFacingCloseContractVerdict::Allow {
                                        ui_outcome: "blocked",
                                    }
                                }
                                (CloseOutcomeKind::Stopped, CloseStopReason::Cancelled) => {
                                    UserFacingCloseContractVerdict::Allow {
                                        ui_outcome: "stopped",
                                    }
                                }
                                (CloseOutcomeKind::Failed, CloseStopReason::Failed) => {
                                    UserFacingCloseContractVerdict::Allow {
                                        ui_outcome: "failed",
                                    }
                                }
                                _ => {
                                    UserFacingCloseContractVerdict::RejectStopReasonOutcomeMismatch
                                }
                            }
                        };
                        assert_eq!(
                            got, expected,
                            "mismatch for ({is_user_facing_top_level}, {outcome:?}, {stop_reason:?}, {has_next_step})"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn top_level_close_delivery_outcome_table_covers_all_combinations() {
        let outcomes = [
            None,
            Some(DeliveryOutcome::InvestigatedOnly),
            Some(DeliveryOutcome::PlanProposed),
            Some(DeliveryOutcome::ExecutedPendingReview),
            Some(DeliveryOutcome::VerifiedDelivered),
            Some(DeliveryOutcome::Rejected),
            Some(DeliveryOutcome::HandedOff),
        ];
        for is_user_facing_top_level in [false, true] {
            for outcome_is_succeeded in [false, true] {
                for delivery_outcome in outcomes {
                    let got = evaluate_top_level_close_delivery_outcome(
                        TopLevelCloseDeliveryOutcomeFacts {
                            is_user_facing_top_level,
                            outcome_is_succeeded,
                            delivery_outcome,
                        },
                    );
                    let expected = if is_user_facing_top_level
                        && outcome_is_succeeded
                        && matches!(
                            delivery_outcome,
                            Some(
                                DeliveryOutcome::ExecutedPendingReview
                                    | DeliveryOutcome::HandedOff
                                    | DeliveryOutcome::Rejected
                            )
                        ) {
                        TopLevelCloseDeliveryOutcomeVerdict::DenyNonTerminalDeliveryOutcome
                    } else {
                        TopLevelCloseDeliveryOutcomeVerdict::Allow
                    };
                    assert_eq!(
                        got, expected,
                        "mismatch for ({is_user_facing_top_level}, {outcome_is_succeeded}, {delivery_outcome:?})"
                    );
                }
            }
        }
    }

    #[test]
    fn user_facing_turn_end_idle_delivery_table_covers_all_16_combinations() {
        for is_user_facing_top_level in [false, true] {
            for effect_is_idle in [false, true] {
                for is_already_closed in [false, true] {
                    for has_explicit_user_summary in [false, true] {
                        let got = evaluate_user_facing_turn_end_idle_delivery(
                            UserFacingTurnEndIdleDeliveryFacts {
                                is_user_facing_top_level,
                                effect_is_idle,
                                is_already_closed,
                                has_explicit_user_summary,
                            },
                        );
                        let expected = if is_user_facing_top_level
                            && effect_is_idle
                            && !is_already_closed
                            && !has_explicit_user_summary
                        {
                            UserFacingTurnEndIdleDeliveryVerdict::RejectSilentIdleYield
                        } else {
                            UserFacingTurnEndIdleDeliveryVerdict::Allow
                        };
                        assert_eq!(
                            got, expected,
                            "mismatch for ({is_user_facing_top_level}, {effect_is_idle}, {is_already_closed}, {has_explicit_user_summary})"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn user_facing_task_close_delivery_rejects_missing_user_reply_for_all_outcomes() {
        for outcome_is_succeeded in [false, true] {
            let verdict = evaluate_user_facing_task_close_delivery(
                UserFacingTaskCloseDeliveryFacts {
                    is_user_facing_top_level: true,
                    outcome_is_succeeded,
                    has_user_reply: false,
                },
            );
            assert_eq!(
                verdict,
                UserFacingTaskCloseDeliveryVerdict::RejectMissingUserReply,
                "top-level task.close with outcome_is_succeeded={outcome_is_succeeded} and no userReply must be rejected"
            );
        }
    }

    #[test]
    fn tech_master_direct_conclusion_chat_source_is_user_facing_and_subagent_is_internal() {
        assert_eq!(
            classify_task_conclusion_chat_source(ConsoleAgentRole::TechMaster, false, false, false),
            SessionChatSource::ExplicitUserFacingConclusion
        );
        assert_eq!(
            classify_task_conclusion_chat_source(ConsoleAgentRole::TechMaster, true, false, false),
            SessionChatSource::InternalTicketOrSubtaskConclusion
        );
        assert_eq!(
            classify_task_conclusion_chat_source(ConsoleAgentRole::TechMaster, false, true, false),
            SessionChatSource::InternalTicketOrSubtaskConclusion
        );
    }
}
