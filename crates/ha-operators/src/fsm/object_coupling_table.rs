//! Single Authoritative Cross-Object Lifecycle Coupling Table (`Bug <-> Ticket <-> Task <-> Board`).
//!
//! Individual object FSMs (`BugFSM`, `TicketFSM`, `TaskFSM`, `BoardLane`) govern single-object
//! transitions. THIS table governs every cross-object coupling invariant so runtime guards,
//! backend auto-close, and API diagnostics share ONE zero-IO source of truth:
//! 1. `CROSS_OBJECT_EXIT_TABLE` — exhaustive conservation rules for `task.close`,
//!    `turn.end`, `bug.close`, and `backend_dispatch` auto-close.
//!
//! Never patch individual exit/close handlers with ad-hoc `if` branches: update the table row here.

use ha_types::table_rule;
use super::approval_policy_op::{
    lookup_approval_policy, lookup_role_policy, ApprovalRouteTarget, ApprovalTrigger,
};
use ha_types::{CloseStopReason, ConsoleAgentRole, DeliveryOutcome};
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

table_rule! {
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
    #[serde(rename_all = "camelCase")]
    pub struct CommSendRouteRule {
        pub is_cross_project: Option<bool>,
        pub target_is_ceo: Option<bool>,
        pub caller_can_submit_to_ceo: Option<bool>,
        pub caller_is_subagent: Option<bool>,
        pub caller_project_is_global: Option<bool>,
        pub target_external_inbound_allowed: Option<bool>,
        pub target_is_control_plane: Option<bool>,
        pub auto_fix: Option<bool>,
        pub disposition: CommSendTargetDisposition = CommSendTargetDisposition::DenyNonExplicitToCeo,
        pub coalesce_single_runtime: bool,
        pub error_code: Option<super::error_catalog::AgentErrorCode>,
    }
}

/// Facts collected by the runtime PEP and passed into `evaluate_comm_send_route`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CommSendRouteFacts {
    pub is_cross_project: bool,
    pub caller_role: ConsoleAgentRole,
    pub target_role: ConsoleAgentRole,
    pub auto_fix: bool,
    pub caller_is_subagent: bool,
    pub caller_project_is_global: bool,
}

/// @table:decisions module=cross_object_lifecycle object=CommSendRoute
pub const COMM_SEND_ROUTE_TABLE: &[CommSendRouteRule] = &[
    // CEO escalation boundary: a non-global-project caller that is a subagent, or whose role
    // cannot submit to CEO, must go through its own project Explicit and never address global:ceo.
    CommSendRouteRule {
        target_is_ceo: Some(true),
        caller_can_submit_to_ceo: Some(false),
        caller_project_is_global: Some(false),
        disposition: CommSendTargetDisposition::DenyNonExplicitToCeo,
        error_code: Some(super::error_catalog::AgentErrorCode::CrossProjectAccessDenied),
            ..CommSendRouteRule::dflt()
        },
    CommSendRouteRule {
        target_is_ceo: Some(true),
        caller_is_subagent: Some(true),
        caller_project_is_global: Some(false),
        disposition: CommSendTargetDisposition::DenyNonExplicitToCeo,
        error_code: Some(super::error_catalog::AgentErrorCode::CrossProjectAccessDenied),
            ..CommSendRouteRule::dflt()
        },
    CommSendRouteRule {
        is_cross_project: Some(true),
        target_is_ceo: Some(true),
        caller_can_submit_to_ceo: Some(false),
        disposition: CommSendTargetDisposition::DenyNonExplicitToCeo,
        error_code: Some(super::error_catalog::AgentErrorCode::CrossProjectAccessDenied),
            ..CommSendRouteRule::dflt()
        },
    CommSendRouteRule {
        is_cross_project: Some(true),
        target_external_inbound_allowed: Some(false),
        disposition: CommSendTargetDisposition::DenyCrossProjectImplicit,
        error_code: Some(super::error_catalog::AgentErrorCode::CrossProjectAccessDenied),
            ..CommSendRouteRule::dflt()
        },
    CommSendRouteRule {
        is_cross_project: Some(true),
        target_external_inbound_allowed: Some(true),
        disposition: CommSendTargetDisposition::RouteToTargetExplicit,
        coalesce_single_runtime: false,
            ..CommSendRouteRule::dflt()
        },
    // Control-plane targets (Explicit / CEO) ALWAYS coalesce into their single runtime +
    // deduplicated Priority Inbox form item (even when legacy `autoFix=true` is passed),
    // preventing unanchored background `:implicit` task storms bypassing `Bug -> Ticket -> Task`.
    CommSendRouteRule {
        is_cross_project: Some(false),
        target_is_control_plane: Some(true),
        disposition: CommSendTargetDisposition::DeliverDirect,
        coalesce_single_runtime: false,
            ..CommSendRouteRule::dflt()
        },
    CommSendRouteRule { disposition: CommSendTargetDisposition::DeliverDirect,
            ..CommSendRouteRule::dflt()
        },
];

pub fn evaluate_comm_send_route(facts: CommSendRouteFacts) -> &'static CommSendRouteRule {
    let CommSendRouteFacts {
        is_cross_project,
        caller_role,
        target_role,
        auto_fix,
        caller_is_subagent,
        caller_project_is_global,
    } = facts;
    let target_policy = lookup_role_policy(target_role, None, false);
    let target_is_ceo = target_role == ConsoleAgentRole::Ceo;
    let caller_can_submit_to_ceo =
        super::approval_policy_op::lookup_scope_visibility(caller_role).can_submit_to_ceo;
    Ok::<_, &'static str>(appsdk_table_engine::ordered(COMM_SEND_ROUTE_TABLE, |r| {
            r.is_cross_project
                .is_none_or(|v| v == is_cross_project)
                && r.target_is_ceo.is_none_or(|v| v == target_is_ceo)
                && r.caller_can_submit_to_ceo
                    .is_none_or(|v| v == caller_can_submit_to_ceo)
                && r.caller_is_subagent
                    .is_none_or(|v| v == caller_is_subagent)
                && r.caller_project_is_global
                    .is_none_or(|v| v == caller_project_is_global)
                && r.target_external_inbound_allowed
                    .is_none_or(|v| v == target_policy.external_inbound_allowed)
                && r.target_is_control_plane
                    .is_none_or(|v| v == target_policy.is_control_plane_slot)
                && r.auto_fix.is_none_or(|v| v == auto_fix)
        })).ok().flatten()
        .expect("COMM_SEND_ROUTE_TABLE has fallback rule")
}

pub use ha_config::{ha_ontology, HA_OBJECT_RULES, HA_RELATION_RULES};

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

table_rule! {
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct TurnEndConservationRule {
        pub should_rollback: Option<bool>,
        pub is_design_agent: Option<bool>,
        pub is_closed: Option<bool>,
        pub has_parent_or_subagent: Option<bool>,
        pub has_agent_creator: Option<bool>,
        pub has_inflight_delegations: Option<bool>,
        pub verdict: CrossObjectVerdict = CrossObjectVerdict::Allow,
        pub error_code: Option<super::error_catalog::AgentErrorCode>,
        pub reason: &'static str,
    }
}

/// @table:decisions object=CrossObjectExit module=cross_object_lifecycle
/// A turn yields execution to a receiver. Task and ticket disposition have
/// separate admission rules at their own write entry points.
pub const TURN_END_CONSERVATION_TABLE: &[TurnEndConservationRule] = &[
    TurnEndConservationRule {
        should_rollback: Some(true),
        verdict: CrossObjectVerdict::Allow,
        reason: "回滚分支允许退出本轮",
            ..TurnEndConservationRule::dflt()
        },
    TurnEndConservationRule {
        should_rollback: Some(false),
        is_design_agent: Some(true),
        verdict: CrossObjectVerdict::Allow,
        reason: "Design 会审成员将执行权交回会审编排器",
            ..TurnEndConservationRule::dflt()
        },
    TurnEndConservationRule {
        should_rollback: Some(false),
        is_design_agent: Some(false),
        has_parent_or_subagent: Some(true),
        verdict: CrossObjectVerdict::Allow,
        reason: "子任务将执行权交回父任务",
            ..TurnEndConservationRule::dflt()
        },
    TurnEndConservationRule {
        should_rollback: Some(false),
        is_design_agent: Some(false),
        has_parent_or_subagent: Some(false),
        has_agent_creator: Some(true),
        verdict: CrossObjectVerdict::Allow,
        reason: "受托任务将执行权交回发起 Agent",
            ..TurnEndConservationRule::dflt()
        },
    TurnEndConservationRule {
        should_rollback: Some(false),
        is_design_agent: Some(false),
        has_parent_or_subagent: Some(false),
        has_agent_creator: Some(false),
        has_inflight_delegations: Some(true),
        verdict: CrossObjectVerdict::Allow,
        reason: "顶层任务已有在途委派，可以等待回调",
            ..TurnEndConservationRule::dflt()
        },
    TurnEndConservationRule {
        should_rollback: Some(false),
        is_design_agent: Some(false),
        is_closed: Some(false),
        has_parent_or_subagent: Some(false),
        has_agent_creator: Some(false),
        has_inflight_delegations: Some(false),
        verdict: CrossObjectVerdict::Allow,
        reason: "顶层任务本轮执行完毕，礼让待命释放运行时",
            ..TurnEndConservationRule::dflt()
        },
    TurnEndConservationRule {
        should_rollback: Some(false),
        is_design_agent: Some(false),
        is_closed: Some(true),
        has_parent_or_subagent: Some(false),
        has_agent_creator: Some(false),
        has_inflight_delegations: Some(false),
        verdict: CrossObjectVerdict::Allow,
        reason: "已关闭顶层任务允许结束本轮",
            ..TurnEndConservationRule::dflt()
        },
];

pub fn evaluate_turn_end_conservation_table(
    facts: TurnEndConservationFacts,
) -> Result<(), String> {
    let Some(rule) = Ok::<_, &'static str>(appsdk_table_engine::ordered(TURN_END_CONSERVATION_TABLE, |r| {
        matches_opt(r.should_rollback, facts.should_rollback)
            && matches_opt(r.is_design_agent, facts.is_design_agent)
            && matches_opt(r.is_closed, facts.is_closed)
            && matches_opt(r.has_parent_or_subagent, facts.has_parent_or_subagent)
            && matches_opt(r.has_agent_creator, facts.has_agent_creator)
            && matches_opt(r.has_inflight_delegations, facts.has_inflight_delegations)
    })).ok().flatten() else {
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

table_rule! {
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
    #[serde(rename_all = "camelCase")]
    pub struct TaskCloseTicketConservationRule {
        pub outcome_is_succeeded: Option<bool>,
        pub is_self_shared_main_session: Option<bool>,
        pub has_unsettled_unlinked_inbound_ticket: Option<bool>,
        pub verdict: CrossObjectVerdict = CrossObjectVerdict::Allow,
        pub error_code: Option<super::error_catalog::AgentErrorCode>,
        pub reason: &'static str,
    }
}

/// @table:decisions object=TaskCloseTicketConservation module=cross_object_lifecycle
/// Exhaustive decision table preventing a shared Explicit/CEO Main Session from closing itself
/// (`task.close(outcome="succeeded")`) while still holding an unclosed inbound Ticket with no
/// dedicated `:implicit` execution task linked (`linked_task_id == None`), which would orphan
/// the inbound Ticket without ever delivering a callback to the issuer.
pub const TASK_CLOSE_TICKET_CONSERVATION_TABLE: &[TaskCloseTicketConservationRule] = &[
    TaskCloseTicketConservationRule {
        outcome_is_succeeded: Some(false),
        verdict: CrossObjectVerdict::Allow,
        reason: "非 succeeded（如 stopped/failed 止损清理）始终放行关闭任务实例",
            ..TaskCloseTicketConservationRule::dflt()
        },
    TaskCloseTicketConservationRule {
        outcome_is_succeeded: Some(true),
        is_self_shared_main_session: Some(false),
        verdict: CrossObjectVerdict::Allow,
        reason: "专职执行任务或子任务的关闭由 reconcile 与父链验收统一处理",
            ..TaskCloseTicketConservationRule::dflt()
        },
    TaskCloseTicketConservationRule {
        outcome_is_succeeded: Some(true),
        is_self_shared_main_session: Some(true),
        has_unsettled_unlinked_inbound_ticket: Some(false),
        verdict: CrossObjectVerdict::Allow,
        reason: "主会话名下无未结案无主入站 Ticket（已结案或已委派专职执行任务），允许关闭",
            ..TaskCloseTicketConservationRule::dflt()
        },
    TaskCloseTicketConservationRule {
        outcome_is_succeeded: Some(true),
        is_self_shared_main_session: Some(true),
        has_unsettled_unlinked_inbound_ticket: Some(true),
        verdict: CrossObjectVerdict::Allow,
        error_code: None,
        reason: "软化入站工单守恒：允许主会话正常收口，不再因未关联工单硬拒绝关闭",
            ..TaskCloseTicketConservationRule::dflt()
        },
];

pub fn evaluate_task_close_ticket_conservation_table(
    facts: TaskCloseTicketConservationFacts<'_>,
) -> Result<(), String> {
    let Some(rule) = Ok::<_, &'static str>(appsdk_table_engine::ordered(TASK_CLOSE_TICKET_CONSERVATION_TABLE, |r| {
        matches_opt(r.outcome_is_succeeded, facts.outcome_is_succeeded)
            && matches_opt(
                r.is_self_shared_main_session,
                facts.is_self_shared_main_session,
            )
            && matches_opt(
                r.has_unsettled_unlinked_inbound_ticket,
                facts.has_unsettled_unlinked_inbound_ticket,
            )
    })).ok().flatten() else {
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
        appsdk_table_engine::ordered(EFFECTS, |(guard, _)| {
            guard(rollback, inflight, self_closes, shared)
        })
        .expect("complete turn-end policy")
        .1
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
    appsdk_table_engine::ordered(DISPOSITION, |(guard, _)| guard(snap, changed, inflight))
        .expect("complete output disposition")
        .1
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
    appsdk_table_engine::ordered(EFFECTS, |(guard, _)| guard(&facts))
        .expect("complete model output policy")
        .1
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OutputSettlementPolicy {
    pub skip_checkpoint: bool,
    pub checkpoint_outcome: &'static str,
    pub task_status_override: Option<ha_types::TaskStatus>,
}

#[derive(Debug, Clone, Copy)]
struct OutputSettlementRule {
    is_record_only: Option<bool>,
    is_close: Option<bool>,
    admission_ok: Option<bool>,
    policy: OutputSettlementPolicy,
}

// @table:decisions object=OutputSettlementPolicy module=object_coupling_table
const OUTPUT_EFFECT_SETTLEMENT_POLICY_TABLE: &[OutputSettlementRule] = &[
    OutputSettlementRule {
        is_record_only: Some(true),
        is_close: None,
        admission_ok: None,
        policy: OutputSettlementPolicy {
            skip_checkpoint: true,
            checkpoint_outcome: "progress",
            task_status_override: None,
        },
    },
    OutputSettlementRule {
        is_record_only: Some(false),
        is_close: Some(true),
        admission_ok: Some(true),
        policy: OutputSettlementPolicy {
            skip_checkpoint: false,
            checkpoint_outcome: "succeeded",
            task_status_override: Some(ha_types::TaskStatus::Succeeded),
        },
    },
    OutputSettlementRule {
        is_record_only: Some(false),
        is_close: Some(true),
        admission_ok: Some(false),
        policy: OutputSettlementPolicy {
            skip_checkpoint: false,
            checkpoint_outcome: "failed",
            task_status_override: Some(ha_types::TaskStatus::Failed),
        },
    },
    OutputSettlementRule {
        is_record_only: Some(false),
        is_close: Some(false),
        admission_ok: None,
        policy: OutputSettlementPolicy {
            skip_checkpoint: false,
            checkpoint_outcome: "progress",
            task_status_override: Some(ha_types::TaskStatus::Waiting),
        },
    },
];

/// Resolves checkpoint outcome and task status override for `backend_dispatch` so
/// non-closing `OutputEffect`s (`WaitForDelegations`, `WaitForTimer`, `DisplayShared`)
/// never stamp `status=succeeded` onto still-active/waiting tasks.
pub fn output_effect_settlement_policy(
    effect: OutputEffect,
    admission_ok: bool,
) -> OutputSettlementPolicy {
    let is_record_only = effect == OutputEffect::RecordOnly;
    let is_close = matches!(
        effect,
        OutputEffect::CloseAsHolder | OutputEffect::CloseAsCoordinator
    );
    appsdk_table_engine::ordered(OUTPUT_EFFECT_SETTLEMENT_POLICY_TABLE, |r| {
        r.is_record_only.is_none_or(|v| v == is_record_only)
            && r.is_close.is_none_or(|v| v == is_close)
            && r.admission_ok.is_none_or(|v| v == admission_ok)
    })
    .expect("complete output settlement policy")
    .policy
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
    appsdk_table_engine::ordered(CLOSE, |(guard, _)| guard(facts, can_self_close))
        .expect("complete backend close policy")
        .1
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CommSendCreatorMode {
    Sender,
    TargetProjectExplicit,
}

table_rule! {
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
    pub struct CommSendParentPolicy {
        pub role: ConsoleAgentRole = ConsoleAgentRole::Explicit,
        pub attach_sender_as_parent: bool,
        pub creator_mode: CommSendCreatorMode = CommSendCreatorMode::Sender,
    }
}

/// @table:decisions object=CommSendParentPolicy module=cross_object_lifecycle
/// Exhaustive role policy governing whether `comm.send(autoFix/wake)` attaches the sender as
/// `parent_task_id` or detaches and assigns `creator_id` to the target project's Explicit agent
/// (ephemeral background roles close on `turn.end` and must never orphan execution children).
pub const COMM_SEND_PARENT_POLICY_TABLE: &[CommSendParentPolicy] = &[
        CommSendParentPolicy { role: ConsoleAgentRole::Ceo, attach_sender_as_parent: true,
            ..CommSendParentPolicy::dflt()
        },
        CommSendParentPolicy { role: ConsoleAgentRole::Explicit, attach_sender_as_parent: true,
            ..CommSendParentPolicy::dflt()
        },
        CommSendParentPolicy { role: ConsoleAgentRole::Implicit, attach_sender_as_parent: true,
            ..CommSendParentPolicy::dflt()
        },
        CommSendParentPolicy {
            role: ConsoleAgentRole::Memory,
            creator_mode: CommSendCreatorMode::TargetProjectExplicit,
            ..CommSendParentPolicy::dflt()
        },
        CommSendParentPolicy {
            role: ConsoleAgentRole::Patrol,
            creator_mode: CommSendCreatorMode::TargetProjectExplicit,
            ..CommSendParentPolicy::dflt()
        },
        CommSendParentPolicy {
            role: ConsoleAgentRole::Auditor,
            creator_mode: CommSendCreatorMode::TargetProjectExplicit,
            ..CommSendParentPolicy::dflt()
        },
        CommSendParentPolicy {
            role: ConsoleAgentRole::TechMaster,
            creator_mode: CommSendCreatorMode::TargetProjectExplicit,
            ..CommSendParentPolicy::dflt()
        },
    ];

pub fn evaluate_comm_send_parent_policy(sender_role: ConsoleAgentRole) -> CommSendParentPolicy {
    *appsdk_table_engine::find_rule(COMM_SEND_PARENT_POLICY_TABLE, |r| {
        r.role == sender_role
    })
    .expect("unique table rule")
    .expect("one parent policy per role")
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
        appsdk_table_engine::ordered(BUCKETS, |r| {
            r.0.is_none_or(|s| s == status) && matches_opt(r.1, is_closed)
        })
        .expect("complete outcome buckets")
        .2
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

table_rule! {
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct TaskOutcomeNotifyRule {
        pub is_user_facing_role: Option<bool>,
        pub is_delegated_child: Option<bool>,
        pub is_background_internal: Option<bool>,
        pub status_bucket: Option<TaskOutcomeStatusBucket>,
        pub requires_manager_acceptance: Option<bool>,
        pub is_reviewer: Option<bool>,
        pub has_automatic_successor: Option<bool>,
        pub action: TaskOutcomeNotifyAction = TaskOutcomeNotifyAction::None,
        pub rationale: &'static str,
    }
}

/// @table:decisions object=TaskOutcomeNotification module=cross_object_lifecycle
/// Selects which task outcomes require a reasoning wake. A submitted result with an automatic
/// successor is consumed by the DAG. Manager acceptance, Reviewer receipts, failures, and
/// standalone returns wake their current owner.
pub const TASK_OUTCOME_NOTIFICATION_TABLE: &[TaskOutcomeNotifyRule] = &[
    TaskOutcomeNotifyRule {
        is_background_internal: Some(true),
        action: TaskOutcomeNotifyAction::None,
        rationale: "后台内部角色走独立审批与会审通道，不直接唤醒用户会话",
            ..TaskOutcomeNotifyRule::dflt()
        },
    TaskOutcomeNotifyRule {
        is_background_internal: Some(false),
        status_bucket: Some(TaskOutcomeStatusBucket::Live),
        action: TaskOutcomeNotifyAction::None,
        rationale: "任务仍在运行或等待输入，不触发结束交代",
            ..TaskOutcomeNotifyRule::dflt()
        },
    TaskOutcomeNotifyRule {
        is_delegated_child: Some(true),
        is_background_internal: Some(false),
        status_bucket: Some(TaskOutcomeStatusBucket::SucceededOrClosed),
        is_reviewer: Some(true),
        action: TaskOutcomeNotifyAction::WakeParentToReport,
        rationale: "Reviewer 回执是验收输入，完成后唤醒验收责任人",
            ..TaskOutcomeNotifyRule::dflt()
        },
    TaskOutcomeNotifyRule {
        is_delegated_child: Some(true),
        is_background_internal: Some(false),
        status_bucket: Some(TaskOutcomeStatusBucket::SucceededOrClosed),
        requires_manager_acceptance: Some(true),
        action: TaskOutcomeNotifyAction::WakeParentToReport,
        rationale: "Manager 明确选择验收的提交必须唤醒验收责任人",
            ..TaskOutcomeNotifyRule::dflt()
        },
    TaskOutcomeNotifyRule {
        is_delegated_child: Some(true),
        is_background_internal: Some(false),
        status_bucket: Some(TaskOutcomeStatusBucket::SucceededOrClosed),
        requires_manager_acceptance: Some(false),
        is_reviewer: Some(false),
        has_automatic_successor: Some(true),
        action: TaskOutcomeNotifyAction::None,
        rationale: "存在可自动运行的后继时由 DAG 消费中间结果，不额外唤醒 Manager",
            ..TaskOutcomeNotifyRule::dflt()
        },
    TaskOutcomeNotifyRule {
        is_delegated_child: Some(true),
        is_background_internal: Some(false),
        status_bucket: Some(TaskOutcomeStatusBucket::SucceededOrClosed),
        requires_manager_acceptance: Some(false),
        is_reviewer: Some(false),
        has_automatic_successor: Some(false),
        action: TaskOutcomeNotifyAction::WakeParentToReport,
        rationale: "没有自动后继的独立交付必须交回原派发者（无论角色身份）",
            ..TaskOutcomeNotifyRule::dflt()
        },
    TaskOutcomeNotifyRule {
        is_delegated_child: Some(true),
        is_background_internal: Some(false),
        status_bucket: Some(TaskOutcomeStatusBucket::Failed),
        action: TaskOutcomeNotifyAction::WakeParentToReport,
        rationale: "失败必须唤醒原派发者处置并保留恢复责任（无论角色身份）",
            ..TaskOutcomeNotifyRule::dflt()
        },
    TaskOutcomeNotifyRule {
        is_delegated_child: Some(true),
        is_background_internal: Some(false),
        status_bucket: Some(TaskOutcomeStatusBucket::Blocked),
        action: TaskOutcomeNotifyAction::WakeParentToReport,
        rationale: "受阻结果必须唤醒原派发者处理（无论角色身份）",
            ..TaskOutcomeNotifyRule::dflt()
        },
    TaskOutcomeNotifyRule {
        is_delegated_child: Some(true),
        is_background_internal: Some(false),
        status_bucket: Some(TaskOutcomeStatusBucket::Stopped),
        action: TaskOutcomeNotifyAction::WakeParentToReport,
        rationale: "停止结果必须唤醒原派发者并保留恢复责任（无论角色身份）",
            ..TaskOutcomeNotifyRule::dflt()
        },
    TaskOutcomeNotifyRule {
        is_user_facing_role: Some(false),
        is_delegated_child: Some(false),
        is_background_internal: Some(false),
        status_bucket: Some(TaskOutcomeStatusBucket::Failed),
        action: TaskOutcomeNotifyAction::WakeParentToReport,
        rationale: "非委派后台任务执行失败必须升级通知项目交互 Agent（:explicit）处理并向用户交代",
            ..TaskOutcomeNotifyRule::dflt()
        },
    TaskOutcomeNotifyRule {
        is_user_facing_role: Some(false),
        is_delegated_child: Some(false),
        is_background_internal: Some(false),
        status_bucket: Some(TaskOutcomeStatusBucket::Blocked),
        action: TaskOutcomeNotifyAction::WakeParentToReport,
        rationale: "非委派后台任务受阻必须升级通知项目交互 Agent（:explicit）处理并向用户交代",
            ..TaskOutcomeNotifyRule::dflt()
        },
    TaskOutcomeNotifyRule {
        is_user_facing_role: Some(false),
        is_delegated_child: Some(false),
        is_background_internal: Some(false),
        status_bucket: Some(TaskOutcomeStatusBucket::SucceededOrClosed),
        action: TaskOutcomeNotifyAction::None,
        rationale: "无显式发起方的后台任务正常完成不直接唤醒用户会话",
            ..TaskOutcomeNotifyRule::dflt()
        },
    TaskOutcomeNotifyRule {
        is_user_facing_role: Some(false),
        is_delegated_child: Some(false),
        is_background_internal: Some(false),
        status_bucket: Some(TaskOutcomeStatusBucket::Stopped),
        action: TaskOutcomeNotifyAction::None,
        rationale: "无显式发起方的后台任务手动停止不直接唤醒用户会话",
            ..TaskOutcomeNotifyRule::dflt()
        },
    TaskOutcomeNotifyRule {
        is_user_facing_role: Some(true),
        is_delegated_child: Some(false),
        is_background_internal: Some(false),
        status_bucket: Some(TaskOutcomeStatusBucket::SucceededOrClosed),
        action: TaskOutcomeNotifyAction::ReportDirectlyToUser,
        rationale: "顶层用户面角色完成后向用户交代结果",
            ..TaskOutcomeNotifyRule::dflt()
        },
    TaskOutcomeNotifyRule {
        is_user_facing_role: Some(true),
        is_delegated_child: Some(false),
        is_background_internal: Some(false),
        status_bucket: Some(TaskOutcomeStatusBucket::Failed),
        action: TaskOutcomeNotifyAction::ReportDirectlyToUser,
        rationale: "顶层用户面角色失败后向用户交代原因",
            ..TaskOutcomeNotifyRule::dflt()
        },
    TaskOutcomeNotifyRule {
        is_user_facing_role: Some(true),
        is_delegated_child: Some(false),
        is_background_internal: Some(false),
        status_bucket: Some(TaskOutcomeStatusBucket::Blocked),
        action: TaskOutcomeNotifyAction::ReportDirectlyToUser,
        rationale: "顶层用户面角色受阻后向用户交代所需动作",
            ..TaskOutcomeNotifyRule::dflt()
        },
    TaskOutcomeNotifyRule {
        is_user_facing_role: Some(true),
        is_delegated_child: Some(false),
        is_background_internal: Some(false),
        status_bucket: Some(TaskOutcomeStatusBucket::Stopped),
        action: TaskOutcomeNotifyAction::ReportDirectlyToUser,
        rationale: "顶层用户面角色停止后向用户交代当前结果",
            ..TaskOutcomeNotifyRule::dflt()
        },
];

/// Evaluates the required notification action on turn exit strictly from `TASK_OUTCOME_NOTIFICATION_TABLE`.
pub fn evaluate_task_outcome_notification_table(
    facts: TaskOutcomeNotifyFacts,
) -> TaskOutcomeNotifyAction {
    Ok::<_, &'static str>(appsdk_table_engine::ordered(TASK_OUTCOME_NOTIFICATION_TABLE, |r| {
            matches_opt(r.is_user_facing_role, facts.is_user_facing_role)
                && matches_opt(r.is_delegated_child, facts.is_delegated_child)
                && matches_opt(r.is_background_internal, facts.is_background_internal)
                && r.status_bucket
                    .is_none_or(|expected| expected == facts.status_bucket)
                && matches_opt(r.requires_manager_acceptance, facts.requires_manager_acceptance)
                && matches_opt(r.is_reviewer, facts.is_reviewer)
                && matches_opt(r.has_automatic_successor, facts.has_automatic_successor)
        })).ok().flatten()
        .map(|r| r.action)
        .unwrap_or(TaskOutcomeNotifyAction::None)
}

table_rule! {
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct OutcomeDeliveryJournalKindRule {
        pub bucket: TaskOutcomeStatusBucket = TaskOutcomeStatusBucket::Live,
        pub journal_kind: Option<&'static str>,
        pub journal_kinds: &'static [&'static str] = &[],
    }
}

// @table:decisions object=OutcomeDeliveryJournalKind module=cross_object_lifecycle
pub const OUTCOME_DELIVERY_JOURNAL_KIND_TABLE: &[OutcomeDeliveryJournalKindRule] = &[
    OutcomeDeliveryJournalKindRule {
        bucket: TaskOutcomeStatusBucket::Failed,
        journal_kind: Some("task.failed"),
        journal_kinds: &["task.failed", "task.error"],
        ..OutcomeDeliveryJournalKindRule::dflt()
    },
    OutcomeDeliveryJournalKindRule {
        bucket: TaskOutcomeStatusBucket::Blocked,
        journal_kind: Some("task.blocked"),
        journal_kinds: &["task.blocked"],
        ..OutcomeDeliveryJournalKindRule::dflt()
    },
    OutcomeDeliveryJournalKindRule {
        bucket: TaskOutcomeStatusBucket::Stopped,
        journal_kind: Some("task.stopped"),
        journal_kinds: &["task.stopped"],
        ..OutcomeDeliveryJournalKindRule::dflt()
    },
    OutcomeDeliveryJournalKindRule {
        bucket: TaskOutcomeStatusBucket::SucceededOrClosed,
        ..OutcomeDeliveryJournalKindRule::dflt()
    },
    OutcomeDeliveryJournalKindRule {
        bucket: TaskOutcomeStatusBucket::Live,
        ..OutcomeDeliveryJournalKindRule::dflt()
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

pub fn resolve_outcome_delivery_journal_kinds(
    bucket: TaskOutcomeStatusBucket,
) -> &'static [&'static str] {
    appsdk_table_engine::find_rule(OUTCOME_DELIVERY_JOURNAL_KIND_TABLE, |r| {
        r.bucket == bucket
    })
    .ok()
    .flatten()
    .map(|r| r.journal_kinds)
    .unwrap_or(&[])
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AnomalyEscalationFallback {
    UseCreator,
    EscalateProjectExplicit,
    None,
}

table_rule! {
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct AnomalyEscalationFallbackRule {
        pub has_valid_creator: Option<bool>,
        pub parent_cannot_wake: Option<bool>,
        pub is_anomaly_bucket: Option<bool>,
        pub holder_is_target_explicit: Option<bool>,
        pub fallback: AnomalyEscalationFallback = AnomalyEscalationFallback::UseCreator,
    }
}

// @table:decisions object=AnomalyEscalationFallback module=cross_object_lifecycle
pub const ANOMALY_ESCALATION_FALLBACK_TABLE: &[AnomalyEscalationFallbackRule] = &[
    AnomalyEscalationFallbackRule {
        has_valid_creator: Some(true),
        fallback: AnomalyEscalationFallback::UseCreator,
            ..AnomalyEscalationFallbackRule::dflt()
        },
    AnomalyEscalationFallbackRule {
        has_valid_creator: Some(false),
        parent_cannot_wake: Some(true),
        fallback: AnomalyEscalationFallback::EscalateProjectExplicit,
            ..AnomalyEscalationFallbackRule::dflt()
        },
    AnomalyEscalationFallbackRule {
        has_valid_creator: Some(false),
        is_anomaly_bucket: Some(true),
        holder_is_target_explicit: Some(false),
        fallback: AnomalyEscalationFallback::EscalateProjectExplicit,
            ..AnomalyEscalationFallbackRule::dflt()
        },
    AnomalyEscalationFallbackRule { fallback: AnomalyEscalationFallback::None,
            ..AnomalyEscalationFallbackRule::dflt()
        },
];

pub fn resolve_anomaly_escalation_fallback(
    has_valid_creator: bool,
    parent_cannot_wake: bool,
    is_anomaly_bucket: bool,
    holder_is_target_explicit: bool,
) -> AnomalyEscalationFallback {
    appsdk_table_engine::ordered(ANOMALY_ESCALATION_FALLBACK_TABLE, |r| {
        matches_opt(r.has_valid_creator, has_valid_creator)
            && matches_opt(r.parent_cannot_wake, parent_cannot_wake)
            && matches_opt(r.is_anomaly_bucket, is_anomaly_bucket)
            && matches_opt(r.holder_is_target_explicit, holder_is_target_explicit)
    })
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

table_rule! {
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
    #[serde(rename_all = "camelCase")]
    pub struct MemoryCurationTriggerRule {
        #[serde(skip)]
        guard: [Option<bool>; 5] = [None; 5],
        pub condition: &'static str,
        pub verdict: MemoryCurationVerdict = MemoryCurationVerdict::AllowBackgroundSilent,
        pub visible_in_explicit_session: bool,
        pub rationale: &'static str,
    }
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
        rationale: "仅任务真正完成结案且有实质交付时在后台静默触发记忆扫描，显式会话零体现",
            ..MemoryCurationTriggerRule::dflt()
        },
    MemoryCurationTriggerRule {
        guard: [None; 5],
        condition: "failed || stopped || blocked || waiting || !closed || subagent || pure_chat",
        verdict: MemoryCurationVerdict::Skip,
        rationale: "未完成、失败、停止、纯对话或子任务严禁触发记忆 Agent",
            ..MemoryCurationTriggerRule::dflt()
        },
];

pub fn evaluate_memory_curation_trigger(
    facts: MemoryCurationTriggerFacts,
) -> MemoryCurationVerdict {
    let fields = [facts.outcome_is_succeeded, facts.stage_is_closed, facts.is_top_level_user_task,
        facts.has_substantive_delivery, facts.skips_memory_curation];
    Ok::<_, &'static str>(appsdk_table_engine::ordered(MEMORY_CURATION_TRIGGER_TABLE, |r| { r.guard.into_iter().zip(fields)
        .all(|(required, actual)| matches_opt(required, actual)) })).ok().flatten().expect("memory trigger").verdict
}

// ---------------------------------------------------------------------------
// Table 7: Explicit Agent P0 User Priority Preemption (`EXPLICIT_PRIORITY_TABLE`)
// ---------------------------------------------------------------------------

table_rule! {
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
    #[serde(rename_all = "camelCase")]
    pub struct ExplicitPriorityRule {
        pub is_control_plane: bool,
        pub is_direct_user_input: bool,
        pub priority_bonus: usize,
        pub tier: &'static str,
        pub rationale: &'static str,
    }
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
            ..ExplicitPriorityRule::dflt()
        },
    ExplicitPriorityRule {
        is_control_plane: true,
        priority_bonus: 100_000,
        tier: "P1_CONTROL_CALLBACK",
        rationale: "后台 Ticket 回调、审批裁决与巡检唤醒低于用户直接输入，严禁阻塞前台对话",
            ..ExplicitPriorityRule::dflt()
        },
    ExplicitPriorityRule { tier: "P2_WORKER_EXECUTION", rationale: "隐式编排与子任务在后台并发槽位执行",
            ..ExplicitPriorityRule::dflt()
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

table_rule! {
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
    #[serde(rename_all = "camelCase")]
    pub struct BugTicketConservationRule {
        pub has_unresolved_linked_bug: bool,
        pub resolves_bug_with_delivery: Option<bool>,
        pub has_other_active_ticket_for_bug: Option<bool>,
        pub verdict: CrossObjectVerdict = CrossObjectVerdict::Allow,
        pub error_code: Option<super::error_catalog::AgentErrorCode>,
        pub reason: &'static str,
    }
}

/// @table:decisions object=BugTicketConservation module=cross_object_lifecycle
/// Hard conservation law: while a Bug remains unresolved, at least one active Ticket must remain
/// open (assigned to Implicit / downstream execution). Closing the LAST open Ticket of an
/// unresolved Bug without genuinely resolving the Bug is Fail-Closed rejected.
pub const BUG_TICKET_CONSERVATION_TABLE: &[BugTicketConservationRule] = &[
    BugTicketConservationRule { verdict: CrossObjectVerdict::Allow, reason: "无未解决关联 Bug，允许关闭 Ticket",
            ..BugTicketConservationRule::dflt()
        },
    BugTicketConservationRule {
        has_unresolved_linked_bug: true,
        resolves_bug_with_delivery: Some(true),
        verdict: CrossObjectVerdict::Allow,
        reason: "本次关闭已完成真实交付并同步解决关联 Bug，允许关闭 Ticket",
            ..BugTicketConservationRule::dflt()
        },
    BugTicketConservationRule {
        has_unresolved_linked_bug: true,
        resolves_bug_with_delivery: Some(false),
        has_other_active_ticket_for_bug: Some(true),
        verdict: CrossObjectVerdict::Allow,
        reason: "关联 Bug 下已存在其他未关闭的后续活跃 Ticket 承接下一步拆解，允许关闭当前阶段 Ticket",
            ..BugTicketConservationRule::dflt()
        },
    BugTicketConservationRule {
        has_unresolved_linked_bug: true,
        resolves_bug_with_delivery: Some(false),
        has_other_active_ticket_for_bug: Some(false),
        verdict: CrossObjectVerdict::Deny,
        error_code: Some(super::error_catalog::AgentErrorCode::BugTicketConservationBlocksTurnEnd),
        reason: "Bug-Ticket 守恒违约：关联 Bug 尚未解决，且该 Bug 下没有其他进行中的后续 Ticket。严禁仅汇报进度就关闭最后一个 Ticket；请先新开下一步拆解 Ticket 并派给隐式 Agent，或完成真实修复验收后再关闭。",
            ..BugTicketConservationRule::dflt()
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

table_rule! {
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
    #[serde(rename_all = "camelCase")]
    pub struct SessionChatVisibilityRule {
        pub source: SessionChatSource = SessionChatSource::ExplicitUserFacingConclusion,
        pub verdict: CrossObjectVerdict = CrossObjectVerdict::Allow,
        pub reason: &'static str,
    }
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
            ..SessionChatVisibilityRule::dflt()
        },
    SessionChatVisibilityRule {
        source: SessionChatSource::MemoryAgentConclusion,
        verdict: CrossObjectVerdict::Deny,
        reason: "记忆 Agent 为纯后台静默审计，严禁写入显式会话",
            ..SessionChatVisibilityRule::dflt()
        },
    SessionChatVisibilityRule {
        source: SessionChatSource::InternalTicketOrSubtaskConclusion,
        verdict: CrossObjectVerdict::Deny,
        reason: "内部 Ticket / 隐式执行 / 子任务结案与停止事件严禁直接倾倒进显式会话，由显式 Agent 提取语义后向用户汇报",
            ..SessionChatVisibilityRule::dflt()
        },
    SessionChatVisibilityRule {
        source: SessionChatSource::InternalTicketDispatchNotice,
        verdict: CrossObjectVerdict::Deny,
        reason: "内部 Ticket 派发通知走 comm.send 与 Ticket 看板，严禁混入显式会话",
            ..SessionChatVisibilityRule::dflt()
        },
    SessionChatVisibilityRule {
        source: SessionChatSource::InternalCrossProjectDispatchNotice,
        verdict: CrossObjectVerdict::Deny,
        reason: "跨项目内部挂单走内部通信与任务面板，严禁直接写入用户会话",
            ..SessionChatVisibilityRule::dflt()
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
    appsdk_table_engine::ordered(SOURCES, |(guard, _)| {
        guard(role, has_subagent_role, has_live_parent, is_internal_ticket_task)
    })
    .expect("complete chat sources")
    .1
}

// ---------------------------------------------------------------------------
// Table 13: Canonical Task Input Source Classification (`TASK_INPUT_SOURCE_TABLE`)
// ---------------------------------------------------------------------------

table_rule! {
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
    #[serde(rename_all = "camelCase")]
    pub struct TaskInputSourceSpec {
        pub source: &'static str,
        pub live_delivery: bool,
        pub is_human_origin: bool,
        pub can_trigger_goal_update: bool,
        pub updates_active_goal_anchor: bool,
        pub mirror_to_chat: bool,
        pub coalesce_notification: bool,
        pub model_tag_zh: &'static str,
        pub ui_tag_label: &'static str,
    }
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
        is_human_origin: true,
        can_trigger_goal_update: true,
        updates_active_goal_anchor: true,
        mirror_to_chat: true,
        model_tag_zh: "最新回复/输入",
        ui_tag_label: "用户输入 / 补充",
            ..TaskInputSourceSpec::dflt()
        },
    TaskInputSourceSpec {
        source: "human",
        is_human_origin: true,
        can_trigger_goal_update: true,
        updates_active_goal_anchor: true,
        mirror_to_chat: true,
        model_tag_zh: "最新回复/输入",
        ui_tag_label: "用户输入 / 补充",
            ..TaskInputSourceSpec::dflt()
        },
    TaskInputSourceSpec {
        source: "steer",
        is_human_origin: true,
        can_trigger_goal_update: true,
        updates_active_goal_anchor: true,
        mirror_to_chat: true,
        model_tag_zh: "用户 Steer 转向",
        ui_tag_label: "用户 Steer 转向",
            ..TaskInputSourceSpec::dflt()
        },
    TaskInputSourceSpec {
        source: "amend",
        is_human_origin: true,
        can_trigger_goal_update: true,
        updates_active_goal_anchor: true,
        mirror_to_chat: true,
        model_tag_zh: "用户目标补充/变更",
        ui_tag_label: "需求补充 / 变更",
            ..TaskInputSourceSpec::dflt()
        },
    TaskInputSourceSpec {
        source: "answer",
        is_human_origin: true,
        mirror_to_chat: true,
        model_tag_zh: "用户选择 / 回答",
        ui_tag_label: "用户选择 / 回答",
            ..TaskInputSourceSpec::dflt()
        },
    TaskInputSourceSpec {
        source: "chat_reuse",
        is_human_origin: true,
        can_trigger_goal_update: true,
        updates_active_goal_anchor: true,
        model_tag_zh: "最新回复/输入",
        ui_tag_label: "用户输入 / 补充",
            ..TaskInputSourceSpec::dflt()
        },
    TaskInputSourceSpec { source: "timer", model_tag_zh: "系统定时唤醒", ui_tag_label: "定时器到期唤醒",
            ..TaskInputSourceSpec::dflt()
        },
    TaskInputSourceSpec {
        source: "managed_exec",
        live_delivery: true,
        model_tag_zh: "托管命令执行结果",
        ui_tag_label: "托管命令结果回投",
            ..TaskInputSourceSpec::dflt()
        },
    TaskInputSourceSpec {
        source: "comm_send",
        coalesce_notification: true,
        model_tag_zh: "Agent 协作消息",
        ui_tag_label: "Agent 协作消息",
            ..TaskInputSourceSpec::dflt()
        },
    TaskInputSourceSpec {
        source: "task_outcome",
        live_delivery: true,
        coalesce_notification: true,
        model_tag_zh: "子任务结果通知",
        ui_tag_label: "子任务结果通知",
            ..TaskInputSourceSpec::dflt()
        },
    TaskInputSourceSpec {
        source: SWARM_BOARD_INPUT,
        live_delivery: true,
        coalesce_notification: true,
        model_tag_zh: "Swarm Board 通知",
        ui_tag_label: "Swarm Board 通知",
            ..TaskInputSourceSpec::dflt()
        },
    TaskInputSourceSpec {
        source: SWARM_DIRECTED_INPUT,
        live_delivery: true,
        model_tag_zh: "Agent 定向任务指令",
        ui_tag_label: "Agent 定向任务指令",
            ..TaskInputSourceSpec::dflt()
        },
    TaskInputSourceSpec { source: "approval_approved", model_tag_zh: "审批放行通知", ui_tag_label: "审批放行通知",
            ..TaskInputSourceSpec::dflt()
        },
    TaskInputSourceSpec { source: "approval_rejected", model_tag_zh: "审批拒绝通知", ui_tag_label: "审批拒绝通知",
            ..TaskInputSourceSpec::dflt()
        },
    TaskInputSourceSpec { source: "framework_watchdog", model_tag_zh: "系统守护唤醒", ui_tag_label: "系统守护唤醒",
            ..TaskInputSourceSpec::dflt()
        },
    TaskInputSourceSpec { source: "framework-monitor", model_tag_zh: "系统守护唤醒", ui_tag_label: "系统守护唤醒",
            ..TaskInputSourceSpec::dflt()
        },
    TaskInputSourceSpec {
        source: "framework_review_wakeup",
        coalesce_notification: true,
        model_tag_zh: "Review 唤醒",
        ui_tag_label: "Review 唤醒",
            ..TaskInputSourceSpec::dflt()
        },
    TaskInputSourceSpec {
        source: "auto_recovery",
        live_delivery: true,
        coalesce_notification: true,
        model_tag_zh: "故障恢复核查",
        ui_tag_label: "自动恢复核查",
            ..TaskInputSourceSpec::dflt()
        },
    TaskInputSourceSpec {
        source: "manager_supervision",
        live_delivery: true,
        coalesce_notification: true,
        model_tag_zh: "异常巡检处置",
        ui_tag_label: "Manager 异常巡检",
            ..TaskInputSourceSpec::dflt()
        },
    TaskInputSourceSpec {
        source: "ticket_wakeup",
        coalesce_notification: true,
        model_tag_zh: "持票唤醒",
        ui_tag_label: "持票唤醒",
            ..TaskInputSourceSpec::dflt()
        },
    TaskInputSourceSpec {
        source: "self_repair_submit",
        live_delivery: true,
        model_tag_zh: "契约补交续推",
        ui_tag_label: "契约补交续推",
            ..TaskInputSourceSpec::dflt()
        },
    TaskInputSourceSpec { source: "checkpoint_branch_reset", model_tag_zh: "存档点分支切换续推", ui_tag_label: "存档点分支切换续推",
            ..TaskInputSourceSpec::dflt()
        },
    TaskInputSourceSpec {
        source: "legacy_untagged",
        coalesce_notification: true,
        model_tag_zh: "追加输入 / 唤醒",
        ui_tag_label: "任务输入 / 唤醒",
            ..TaskInputSourceSpec::dflt()
        },
];

pub fn classify_task_input_source(
    source: Option<&str>,
    is_steer: bool,
    is_answer: bool,
) -> Result<&'static TaskInputSourceSpec, ha_types::KernelError> {
    const LEGACY: &[(Option<bool>, Option<bool>, &'static str)] = &[
        (Some(true), None, "steer"),
        (Some(false), Some(true), "answer"),
        (Some(false), Some(false), "legacy_untagged"),
    ];
    if let Some(spec) = appsdk_table_engine::find_rule(TASK_INPUT_SOURCE_TABLE, |row| {
        Some(row.source) == source.map(str::trim)
    })
    .map_err(|code| ha_types::KernelError::Invalid(code.into()))?
    {
        return Ok(spec);
    }
    let key = appsdk_table_engine::find_rule(LEGACY, |r| {
        matches_opt(r.0, is_steer) && matches_opt(r.1, is_answer)
    })
    .map_err(|code| ha_types::KernelError::Invalid(code.into()))?
    .ok_or_else(|| ha_types::KernelError::Invalid("TABLE_NO_MATCH".into()))?
    .2;
    appsdk_table_engine::find_rule(TASK_INPUT_SOURCE_TABLE, |row| row.source == key)
        .map_err(|code| ha_types::KernelError::Invalid(code.into()))?
        .ok_or_else(|| ha_types::KernelError::Invalid("TABLE_NO_MATCH".into()))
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

table_rule! {
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
    #[serde(rename_all = "camelCase")]
    pub struct TicketParentInheritRule {
        #[serde(skip)]
        guard: [Option<bool>; 4] = [None; 4],
        pub condition: &'static str,
        pub action: TicketParentInheritAction = TicketParentInheritAction::Inherit,
        pub rationale: &'static str,
    }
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
            ..TicketParentInheritRule::dflt()
        },
    TicketParentInheritRule {
        guard: [None; 4],
        condition: "!has_parent || !parent_is_active || !same_target_project || is_cross_project",
        action: TicketParentInheritAction::ClearToRoot,
        rationale: "跨项目协作、向上发起独立 Ticket、已结案父票或异项目父票一律清空 parentTicketId",
            ..TicketParentInheritRule::dflt()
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
    Ok::<_, &'static str>(appsdk_table_engine::ordered(TICKET_PARENT_INHERITANCE_TABLE, |r| {
        r.guard
            .into_iter()
            .zip(fields)
            .all(|(required, actual)| matches_opt(required, actual))
    })).ok().flatten()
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

table_rule! {
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
    #[serde(rename_all = "camelCase")]
    pub struct TaskTicketReuseRule {
        #[serde(skip)]
        guard: [Option<bool>; 2] = [None; 2],
        pub condition: &'static str,
        pub blocked_closed: bool,
        pub mismatch: bool,
        pub action: TaskTicketReuseAction = TaskTicketReuseAction::ReuseExisting,
        pub rationale: &'static str,
    }
}

/// @table:decisions object=Task kind=ticket_reuse module=fsm
/// A closed session requires explicit restart authority on its unresolved Ticket.
/// Formal successful settlement and late child delivery never supply that authority.
pub const TASK_TICKET_REUSE_TABLE: &[TaskTicketReuseRule] = &[
    TaskTicketReuseRule {
        guard: [Some(false); 2],
        condition: "!blocked_closed && !mismatch",
        action: TaskTicketReuseAction::ReuseExisting,
        rationale: "兼容的未关闭会话或原负责人显式重启的未决票停止会话可复用",
            ..TaskTicketReuseRule::dflt()
        },
    TaskTicketReuseRule {
        guard: [None; 2],
        condition: "blocked_closed || mismatch",
        blocked_closed: true,
        mismatch: true,
        action: TaskTicketReuseAction::SpawnFreshTask,
        rationale: "已关闭（Closed）任务或 taskKind/父链失配的旧实例严禁复用，必须新建干净执行任务",
            ..TaskTicketReuseRule::dflt()
        },
];

pub fn evaluate_task_ticket_reuse(facts: TaskTicketReuseFacts) -> TaskTicketReuseAction {
    let fields = [facts.candidate_is_closed && !facts.authorized_restart,
        facts.kind_mismatch || facts.parent_mismatch];
    Ok::<_, &'static str>(appsdk_table_engine::ordered(TASK_TICKET_REUSE_TABLE, |r| { r.guard.into_iter().zip(fields)
        .all(|(required, actual)| matches_opt(required, actual)) })).ok().flatten().expect("ticket reuse").action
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

table_rule! {
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
    #[serde(rename_all = "camelCase")]
    pub struct ControlPlanePreemptionRule {
        pub is_control_plane: Option<bool>,
        pub incoming_is_human_origin: Option<bool>,
        pub has_active_human_turn: Option<bool>,
        pub has_active_background_turn: Option<bool>,
        pub action: ControlPlanePreemptionAction = ControlPlanePreemptionAction::AdmitImmediately,
        pub rationale: &'static str,
    }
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
        has_active_human_turn: Some(false),
        has_active_background_turn: Some(false),
        action: ControlPlanePreemptionAction::AdmitImmediately,
        rationale: "槽位空闲，零排队立即准入执行",
            ..ControlPlanePreemptionRule::dflt()
        },
    ControlPlanePreemptionRule {
        is_control_plane: Some(true),
        incoming_is_human_origin: Some(true),
        has_active_human_turn: Some(false),
        has_active_background_turn: Some(true),
        action: ControlPlanePreemptionAction::PreemptActiveBackground,
        rationale: "显式/CEO 收到人类直接输入时，立即抢占并重排正在跑的后台回调轮次，严禁人类请求排队",
            ..ControlPlanePreemptionRule::dflt()
        },
    ControlPlanePreemptionRule {
        action: ControlPlanePreemptionAction::SerializeWait,
        rationale: "已有同级人类轮次运行中或当前为后台回调，按单运行时法则串行等待",
            ..ControlPlanePreemptionRule::dflt()
        },
];

pub fn evaluate_control_plane_preemption(
    facts: ControlPlanePreemptionFacts,
) -> ControlPlanePreemptionAction {
    Ok::<_, &'static str>(appsdk_table_engine::ordered(CONTROL_PLANE_PREEMPTION_TABLE, |r| {
            matches_opt(r.is_control_plane, facts.is_control_plane)
                && matches_opt(r.incoming_is_human_origin, facts.incoming_is_human_origin)
                && matches_opt(r.has_active_human_turn, facts.has_active_human_turn)
                && matches_opt(
                    r.has_active_background_turn,
                    facts.has_active_background_turn,
                )
        })).ok().flatten()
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
}

table_rule! {
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
    #[serde(rename_all = "camelCase")]
    pub struct UserFacingTaskCloseDeliveryRule {
        pub is_user_facing_top_level: Option<bool>,
        pub outcome_is_succeeded: Option<bool>,
        pub has_user_reply: Option<bool>,
        pub verdict: UserFacingTaskCloseDeliveryVerdict = UserFacingTaskCloseDeliveryVerdict::Allow,
        pub rationale: &'static str,
    }
}

/// @table:decisions module=cross_object_lifecycle object=UserFacingTaskCloseDelivery
pub const USER_FACING_TASK_CLOSE_DELIVERY_TABLE: &[UserFacingTaskCloseDeliveryRule] = &[
    UserFacingTaskCloseDeliveryRule {
        is_user_facing_top_level: Some(true),
        has_user_reply: Some(true),
        verdict: UserFacingTaskCloseDeliveryVerdict::Allow,
        rationale: "显式 Agent / CEO 已提供面向用户的完整 userReply，允许关闭顶层任务",
            ..UserFacingTaskCloseDeliveryRule::dflt()
        },
    UserFacingTaskCloseDeliveryRule {
        is_user_facing_top_level: Some(true),
        has_user_reply: Some(false),
        verdict: UserFacingTaskCloseDeliveryVerdict::RejectMissingUserReply,
        rationale: "顶层任务无论 succeeded、stopped 或 failed 均必须提供面向人类的 userReply，严禁静默关闭",
            ..UserFacingTaskCloseDeliveryRule::dflt()
        },
    UserFacingTaskCloseDeliveryRule {
        is_user_facing_top_level: Some(false),
        verdict: UserFacingTaskCloseDeliveryVerdict::Allow,
        rationale: "内部子任务关闭放行（若误传 userReply 则忽略，避免多余校验浪费轮次）",
            ..UserFacingTaskCloseDeliveryRule::dflt()
        },
];

ha_types::impl_rule_match! {
    UserFacingTaskCloseDeliveryRule as UserFacingTaskCloseDeliveryFacts { opt: [is_user_facing_top_level, outcome_is_succeeded, has_user_reply]; }
}

pub fn evaluate_user_facing_task_close_delivery(facts: UserFacingTaskCloseDeliveryFacts) -> UserFacingTaskCloseDeliveryVerdict {
    ha_types::table_match::expected(USER_FACING_TASK_CLOSE_DELIVERY_TABLE, &facts, "USER_FACING_TASK_CLOSE_DELIVERY_TABLE", |r| r.verdict)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CloseOutcomeKind {
    Succeeded,
    Stopped,
    Failed,
}

// @table:protocols object=CloseOutcomeKindAlias module=fsm dir=alias protocol=close-outcome-kind
const CLOSE_OUTCOME_KIND_ALIAS_TABLE: &[(&str, CloseOutcomeKind)] = &[
    ("succeeded", CloseOutcomeKind::Succeeded),
    ("stopped", CloseOutcomeKind::Stopped),
    ("failed", CloseOutcomeKind::Failed),
];

impl CloseOutcomeKind {
    pub fn from_outcome_str(raw: &str) -> Self {
        let normalized = raw.trim().to_ascii_lowercase();
        appsdk_table_engine::find_rule(CLOSE_OUTCOME_KIND_ALIAS_TABLE, |row| row.0 == normalized.as_str())
            .expect("CLOSE_OUTCOME_KIND_ALIAS_TABLE aliases must be unique")
            .map(|row| row.1)
            .unwrap_or(Self::Succeeded)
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
}

table_rule! {
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
    #[serde(rename_all = "camelCase")]
    pub struct UserFacingCloseContractRule {
        pub outcome: CloseOutcomeKind = CloseOutcomeKind::Succeeded,
        pub stop_reason_is_blocked: Option<bool>,
        pub verdict: UserFacingCloseContractVerdict = UserFacingCloseContractVerdict::Allow { ui_outcome: "" },
        pub rationale: &'static str,
    }
}

/// @table:decisions module=cross_object_lifecycle object=UserFacingCloseContract
pub const USER_FACING_CLOSE_CONTRACT_TABLE: &[UserFacingCloseContractRule] = &[
    UserFacingCloseContractRule {
        outcome: CloseOutcomeKind::Succeeded,
        verdict: UserFacingCloseContractVerdict::Allow { ui_outcome: "succeeded" },
        rationale: "成功关闭不强制 stopReason/nextStep",
            ..UserFacingCloseContractRule::dflt()
        },
    UserFacingCloseContractRule {
        outcome: CloseOutcomeKind::Stopped,
        stop_reason_is_blocked: Some(true),
        verdict: UserFacingCloseContractVerdict::Allow { ui_outcome: "blocked" },
        rationale: "受阻停止映射为 blocked 卡片",
            ..UserFacingCloseContractRule::dflt()
        },
    UserFacingCloseContractRule {
        outcome: CloseOutcomeKind::Stopped,
        stop_reason_is_blocked: Some(false),
        verdict: UserFacingCloseContractVerdict::Allow { ui_outcome: "stopped" },
        rationale: "普通停止不强制 stopReason/nextStep",
            ..UserFacingCloseContractRule::dflt()
        },
    UserFacingCloseContractRule {
        outcome: CloseOutcomeKind::Failed,
        verdict: UserFacingCloseContractVerdict::Allow { ui_outcome: "failed" },
        rationale: "失败关闭不强制 stopReason/nextStep",
            ..UserFacingCloseContractRule::dflt()
        },
];

pub fn evaluate_user_facing_close_contract(
    facts: UserFacingCloseContractFacts,
) -> UserFacingCloseContractVerdict {
    let is_blocked = facts.is_user_facing_top_level
        && facts.stop_reason == Some(CloseStopReason::Blocked);
    appsdk_table_engine::find_rule(USER_FACING_CLOSE_CONTRACT_TABLE, |r| {
        r.outcome == facts.outcome
            && matches_opt(r.stop_reason_is_blocked, is_blocked)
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

table_rule! {
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
    #[serde(rename_all = "camelCase")]
    pub struct TopLevelCloseDeliveryOutcomeRule {
        pub is_user_facing_top_level: Option<bool>,
        pub outcome_is_succeeded: Option<bool>,
        pub deny_delivery_outcome: Option<DeliveryOutcome>,
        pub is_non_terminal_delivery: Option<bool>,
        pub verdict: TopLevelCloseDeliveryOutcomeVerdict = TopLevelCloseDeliveryOutcomeVerdict::Allow,
        pub rationale: &'static str,
    }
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
            ..TopLevelCloseDeliveryOutcomeRule::dflt()
        },
    TopLevelCloseDeliveryOutcomeRule {
        is_user_facing_top_level: Some(true),
        outcome_is_succeeded: Some(true),
        deny_delivery_outcome: Some(DeliveryOutcome::HandedOff),
        is_non_terminal_delivery: Some(true),
        verdict: TopLevelCloseDeliveryOutcomeVerdict::DenyNonTerminalDeliveryOutcome,
        rationale: "顶层任务 handed_off 不可按 succeeded 正式结案",
            ..TopLevelCloseDeliveryOutcomeRule::dflt()
        },
    TopLevelCloseDeliveryOutcomeRule {
        is_user_facing_top_level: Some(true),
        outcome_is_succeeded: Some(true),
        deny_delivery_outcome: Some(DeliveryOutcome::Rejected),
        is_non_terminal_delivery: Some(true),
        verdict: TopLevelCloseDeliveryOutcomeVerdict::DenyNonTerminalDeliveryOutcome,
        rationale: "顶层任务 rejected 不可按 succeeded 正式结案",
            ..TopLevelCloseDeliveryOutcomeRule::dflt()
        },
    TopLevelCloseDeliveryOutcomeRule {
        is_user_facing_top_level: Some(true),
        outcome_is_succeeded: Some(true),
        is_non_terminal_delivery: Some(false),
        verdict: TopLevelCloseDeliveryOutcomeVerdict::Allow,
        rationale: "顶层任务无未终态交付标签或已达可结案交付结果",
            ..TopLevelCloseDeliveryOutcomeRule::dflt()
        },
    TopLevelCloseDeliveryOutcomeRule {
        is_user_facing_top_level: Some(true),
        outcome_is_succeeded: Some(false),
        verdict: TopLevelCloseDeliveryOutcomeVerdict::Allow,
        rationale: "顶层任务 stopped/failed 允许如实记录任何 deliveryOutcome",
            ..TopLevelCloseDeliveryOutcomeRule::dflt()
        },
    TopLevelCloseDeliveryOutcomeRule {
        is_user_facing_top_level: Some(false),
        verdict: TopLevelCloseDeliveryOutcomeVerdict::Allow,
        rationale: "内部任务由 evaluate_close_conservation 与独立验收算子裁决",
            ..TopLevelCloseDeliveryOutcomeRule::dflt()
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

table_rule! {
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
    #[serde(rename_all = "camelCase")]
    pub struct UserFacingTurnEndIdleDeliveryRule {
        pub is_user_facing_top_level: Option<bool>,
        pub effect_is_idle: Option<bool>,
        pub is_already_closed: Option<bool>,
        pub has_explicit_user_summary: Option<bool>,
        pub verdict: UserFacingTurnEndIdleDeliveryVerdict = UserFacingTurnEndIdleDeliveryVerdict::Allow,
        pub rationale: &'static str,
    }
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
            ..UserFacingTurnEndIdleDeliveryRule::dflt()
        },
    UserFacingTurnEndIdleDeliveryRule {
        is_user_facing_top_level: Some(true),
        effect_is_idle: Some(true),
        is_already_closed: Some(false),
        has_explicit_user_summary: Some(true),
        verdict: UserFacingTurnEndIdleDeliveryVerdict::Allow,
        rationale: "顶层任务显式传入 userSummary 后允许阶段性待命",
            ..UserFacingTurnEndIdleDeliveryRule::dflt()
        },
    UserFacingTurnEndIdleDeliveryRule {
        is_user_facing_top_level: Some(true),
        effect_is_idle: Some(true),
        is_already_closed: Some(true),
        verdict: UserFacingTurnEndIdleDeliveryVerdict::Allow,
        rationale: "已关闭顶层任务允许结束收尾轮次",
            ..UserFacingTurnEndIdleDeliveryRule::dflt()
        },
    UserFacingTurnEndIdleDeliveryRule {
        is_user_facing_top_level: Some(true),
        effect_is_idle: Some(false),
        verdict: UserFacingTurnEndIdleDeliveryVerdict::Allow,
        rationale: "存在在途异步委派（Wait）或回滚/交回时允许无 userSummary 退出",
            ..UserFacingTurnEndIdleDeliveryRule::dflt()
        },
    UserFacingTurnEndIdleDeliveryRule {
        is_user_facing_top_level: Some(false),
        verdict: UserFacingTurnEndIdleDeliveryVerdict::Allow,
        rationale: "内部任务通过 summary 交回上游，无需 userSummary",
            ..UserFacingTurnEndIdleDeliveryRule::dflt()
        },
];

ha_types::impl_rule_match! {
    UserFacingTurnEndIdleDeliveryRule as UserFacingTurnEndIdleDeliveryFacts { opt: [is_user_facing_top_level, effect_is_idle, is_already_closed, has_explicit_user_summary]; }
}

pub fn evaluate_user_facing_turn_end_idle_delivery(facts: UserFacingTurnEndIdleDeliveryFacts) -> UserFacingTurnEndIdleDeliveryVerdict {
    ha_types::table_match::expected(USER_FACING_TURN_END_IDLE_DELIVERY_TABLE, &facts, "USER_FACING_TURN_END_IDLE_DELIVERY_TABLE", |r| r.verdict)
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

table_rule! {
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
    #[serde(rename_all = "camelCase")]
    pub struct NotificationCoalesceRule {
        pub coalesce_enabled: Option<bool>,
        pub window_active: Option<bool>,
        pub within_window: Option<bool>,
        pub has_other_live_children: Option<bool>,
        pub verdict: NotificationCoalesceVerdict = NotificationCoalesceVerdict::WakeNow,
    }
}

/// @table:decisions object=NotificationWake kind=coalesce_policy module=fsm
pub const NOTIFICATION_COALESCE_TABLE: &[NotificationCoalesceRule] = &[
    NotificationCoalesceRule { coalesce_enabled: Some(false), verdict: NotificationCoalesceVerdict::WakeNow,
            ..NotificationCoalesceRule::dflt()
        },
    NotificationCoalesceRule {
        coalesce_enabled: Some(true),
        window_active: Some(false),
        verdict: NotificationCoalesceVerdict::WakeNow,
            ..NotificationCoalesceRule::dflt()
        },
    NotificationCoalesceRule {
        coalesce_enabled: Some(true),
        window_active: Some(true),
        within_window: Some(false),
        verdict: NotificationCoalesceVerdict::WakeNow,
            ..NotificationCoalesceRule::dflt()
        },
    NotificationCoalesceRule {
        coalesce_enabled: Some(true),
        window_active: Some(true),
        within_window: Some(true),
        has_other_live_children: Some(false),
        verdict: NotificationCoalesceVerdict::WakeNow,
            ..NotificationCoalesceRule::dflt()
        },
    NotificationCoalesceRule {
        coalesce_enabled: Some(true),
        window_active: Some(true),
        within_window: Some(true),
        has_other_live_children: Some(true),
        verdict: NotificationCoalesceVerdict::CoalesceRemainingWindow,
            ..NotificationCoalesceRule::dflt()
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

table_rule! {
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
    #[serde(rename_all = "camelCase")]
    pub struct TaskConclusionChatDedupeRule {
        pub same_checkpoint_id: Option<bool>,
        pub same_owner_epoch: Option<bool>,
        pub same_trimmed_body: Option<bool>,
        pub has_distinct_checkpoint_ids: Option<bool>,
        pub legacy_both_unversioned_same_task_conclusion: Option<bool>,
        pub action: TaskConclusionChatDedupeAction = TaskConclusionChatDedupeAction::SkipDuplicate,
    }
}

/// @table:decisions object=TaskConclusionChatDedupe module=cross_object_lifecycle
/// Deduplicates conclusion chat writes per `(conclusionCheckpointId, trimmedBody, conclusionOwnerEpoch)`
/// so reopened shared main sessions within the same owner epoch still emit conclusions that carry
/// a distinct checkpoint ID and a new body, while same-checkpoint / identical-body / uncheckpointed
/// same-epoch duplicates are skipped.
pub const TASK_CONCLUSION_CHAT_DEDUPE_TABLE: &[TaskConclusionChatDedupeRule] = &[
    TaskConclusionChatDedupeRule {
        same_checkpoint_id: Some(true),
        action: TaskConclusionChatDedupeAction::SkipDuplicate,
            ..TaskConclusionChatDedupeRule::dflt()
        },
    TaskConclusionChatDedupeRule {
        same_checkpoint_id: Some(false),
        same_trimmed_body: Some(true),
        action: TaskConclusionChatDedupeAction::SkipDuplicate,
            ..TaskConclusionChatDedupeRule::dflt()
        },
    TaskConclusionChatDedupeRule {
        same_checkpoint_id: Some(false),
        same_trimmed_body: Some(false),
        has_distinct_checkpoint_ids: Some(true),
        action: TaskConclusionChatDedupeAction::Emit,
            ..TaskConclusionChatDedupeRule::dflt()
        },
    TaskConclusionChatDedupeRule {
        same_checkpoint_id: Some(false),
        same_owner_epoch: Some(true),
        same_trimmed_body: Some(false),
        has_distinct_checkpoint_ids: Some(false),
        action: TaskConclusionChatDedupeAction::SkipDuplicate,
            ..TaskConclusionChatDedupeRule::dflt()
        },
    TaskConclusionChatDedupeRule {
        same_checkpoint_id: Some(false),
        same_owner_epoch: Some(false),
        same_trimmed_body: Some(false),
        has_distinct_checkpoint_ids: Some(false),
        legacy_both_unversioned_same_task_conclusion: Some(true),
        action: TaskConclusionChatDedupeAction::SkipDuplicate,
            ..TaskConclusionChatDedupeRule::dflt()
        },
    TaskConclusionChatDedupeRule {
        same_checkpoint_id: Some(false),
        same_owner_epoch: Some(false),
        same_trimmed_body: Some(false),
        has_distinct_checkpoint_ids: Some(false),
        legacy_both_unversioned_same_task_conclusion: Some(false),
        action: TaskConclusionChatDedupeAction::Emit,
            ..TaskConclusionChatDedupeRule::dflt()
        },
];

ha_types::impl_rule_match! {
    TaskConclusionChatDedupeRule as TaskConclusionChatDedupeFacts { opt: [same_checkpoint_id, same_owner_epoch, same_trimmed_body, has_distinct_checkpoint_ids, legacy_both_unversioned_same_task_conclusion]; }
}

pub fn evaluate_task_conclusion_chat_dedupe(
    facts: TaskConclusionChatDedupeFacts,
) -> TaskConclusionChatDedupeAction {
    ha_types::table_match::expected(TASK_CONCLUSION_CHAT_DEDUPE_TABLE, &facts, "TASK_CONCLUSION_CHAT_DEDUPE_TABLE", |r| r.action)
}


#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CrossProjectTaskScopeVerdict {
    Allow,
    DenyCrossProject,
}

table_rule! {
    #[derive(Debug, Clone, Copy)]
    pub struct CrossProjectTaskScopeRule {
        pub caller_project_is_global: Option<bool>,
        pub target_in_caller_project: Option<bool>,
        pub verdict: CrossProjectTaskScopeVerdict = CrossProjectTaskScopeVerdict::Allow,
    }
}

// @table:decisions module=cross_object_lifecycle object=CrossProjectTaskScope
pub const CROSS_PROJECT_TASK_SCOPE_TABLE: &[CrossProjectTaskScopeRule] = &[
    CrossProjectTaskScopeRule {
        caller_project_is_global: Some(true),
        verdict: CrossProjectTaskScopeVerdict::Allow,
            ..CrossProjectTaskScopeRule::dflt()
        },
    CrossProjectTaskScopeRule {
        caller_project_is_global: Some(false),
        target_in_caller_project: Some(true),
        verdict: CrossProjectTaskScopeVerdict::Allow,
            ..CrossProjectTaskScopeRule::dflt()
        },
    CrossProjectTaskScopeRule {
        caller_project_is_global: Some(false),
        target_in_caller_project: Some(false),
        verdict: CrossProjectTaskScopeVerdict::DenyCrossProject,
            ..CrossProjectTaskScopeRule::dflt()
        },
];

pub fn evaluate_cross_project_task_scope(
    caller_project_is_global: bool,
    target_in_caller_project: bool,
) -> CrossProjectTaskScopeVerdict {
    appsdk_table_engine::find_rule(CROSS_PROJECT_TASK_SCOPE_TABLE, |r| {
        r.caller_project_is_global
            .is_none_or(|v| v == caller_project_is_global)
            && r.target_in_caller_project
                .is_none_or(|v| v == target_in_caller_project)
    })
    .expect("CROSS_PROJECT_TASK_SCOPE_TABLE must be mutually exclusive")
    .expect("CROSS_PROJECT_TASK_SCOPE_TABLE must cover all scope facts")
    .verdict
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AskAgentAdmissionVerdict {
    Allow,
    DenyCeoDirectHumanSession,
}

table_rule! {
    #[derive(Debug, Clone, Copy)]
    pub struct AskAgentAdmissionRule {
        pub caller_can_manage_global_workspace: Option<bool>,
        pub is_remote_node: Option<bool>,
        pub has_upstream_creator: Option<bool>,
        pub verdict: AskAgentAdmissionVerdict = AskAgentAdmissionVerdict::Allow,
    }
}

// @table:decisions module=cross_object_lifecycle object=AskAgentAdmission
pub const ASK_AGENT_ADMISSION_TABLE: &[AskAgentAdmissionRule] = &[
    AskAgentAdmissionRule {
        caller_can_manage_global_workspace: Some(true),
        is_remote_node: Some(false),
        has_upstream_creator: Some(false),
        verdict: AskAgentAdmissionVerdict::DenyCeoDirectHumanSession,
            ..AskAgentAdmissionRule::dflt()
        },
    AskAgentAdmissionRule {
        caller_can_manage_global_workspace: Some(true),
        is_remote_node: Some(false),
        has_upstream_creator: Some(true),
        verdict: AskAgentAdmissionVerdict::Allow,
            ..AskAgentAdmissionRule::dflt()
        },
    AskAgentAdmissionRule {
        caller_can_manage_global_workspace: Some(true),
        is_remote_node: Some(true),
        verdict: AskAgentAdmissionVerdict::Allow,
            ..AskAgentAdmissionRule::dflt()
        },
    AskAgentAdmissionRule {
        caller_can_manage_global_workspace: Some(false),
        verdict: AskAgentAdmissionVerdict::Allow,
            ..AskAgentAdmissionRule::dflt()
        },
];

pub fn evaluate_ask_agent_admission(
    caller_can_manage_global_workspace: bool,
    is_remote_node: bool,
    has_upstream_creator: bool,
) -> AskAgentAdmissionVerdict {
    appsdk_table_engine::find_rule(ASK_AGENT_ADMISSION_TABLE, |r| {
        r.caller_can_manage_global_workspace
            .is_none_or(|v| v == caller_can_manage_global_workspace)
            && r.is_remote_node.is_none_or(|v| v == is_remote_node)
            && r.has_upstream_creator.is_none_or(|v| v == has_upstream_creator)
    })
    .expect("ASK_AGENT_ADMISSION_TABLE must be mutually exclusive")
    .expect("ASK_AGENT_ADMISSION_TABLE must cover all admission facts")
    .verdict
}

#[cfg(test)]
mod output_settlement_policy_tests {
    use super::*;

    #[test]
    fn non_closing_output_effects_persist_waiting_progress_not_succeeded() {
        for effect in [
            OutputEffect::WaitForDelegations { display: false },
            OutputEffect::WaitForDelegations { display: true },
            OutputEffect::WaitForTimer,
            OutputEffect::DisplayShared,
        ] {
            let p = output_effect_settlement_policy(effect, true);
            assert!(!p.skip_checkpoint);
            assert_eq!(p.checkpoint_outcome, "progress");
            assert_eq!(p.task_status_override, Some(ha_types::TaskStatus::Waiting));
        }

        let rec = output_effect_settlement_policy(OutputEffect::RecordOnly, true);
        assert!(rec.skip_checkpoint);

        let close_ok = output_effect_settlement_policy(OutputEffect::CloseAsHolder, true);
        assert!(!close_ok.skip_checkpoint);
        assert_eq!(close_ok.checkpoint_outcome, "succeeded");
        assert_eq!(close_ok.task_status_override, Some(ha_types::TaskStatus::Succeeded));

        let close_err = output_effect_settlement_policy(OutputEffect::CloseAsHolder, false);
        assert!(!close_err.skip_checkpoint);
        assert_eq!(close_err.checkpoint_outcome, "failed");
        assert_eq!(close_err.task_status_override, Some(ha_types::TaskStatus::Failed));
    }
}
