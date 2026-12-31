// @chip:circuit-pure
use ha_types::chip_chain::{Chain3, ChipChainSpec, ChipStepSpec};
use pipeline_runtime::ontology::Effect;
use super::*;
use pipeline_runtime::operators::{cmp, logic, mux};

// ---------------------------------------------------------------------------
// 1. S6EscalationTriageChip:
//    ValidateEscalationTransition -> ResolveApproverAndOptions -> BuildPendingApprovalPlan
// ---------------------------------------------------------------------------

/// Pre-resolved responsibility chain facts from persisted runtime Task/Ticket state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EscalationChainFacts {
    pub chain: Vec<String>,
    pub origin_initiator: String,
    pub raw_approver: String,
}

/// Cold task & responsibility-chain context injected via `&EscalationTriageContext` into `S6_ESCALATION_TRIAGE`.
#[derive(Debug, Clone)]
pub struct EscalationTriageContext<'a> {
    pub task: &'a TaskSnapshot,
    pub resolved_chain: Result<EscalationChainFacts, String>,
    pub approval_id: &'a str,
    pub created_at: &'a str,
}

/// Compact hot-port request (`<= 64B`) entering `S6_ESCALATION_TRIAGE`.
#[derive(Debug, Clone)]
pub struct EscalationTriageRequest<'a> {
    pub kind: ApprovalKind,
    pub reason: &'a str,
    pub options: &'a [String],
    pub requested_by: &'a str,
    pub multi_select: bool,
    pub capability: Option<BlockedCapability>,
    pub agent_only: bool,
}

/// Port emitted after verifying the task transition and requester boundary.
#[derive(Debug, Clone)]
pub struct ValidatedEscalationTransition {
    pub target: EscalationTargetRef,
    pub kind: ApprovalKind,
    pub reason: String,
    pub options: Vec<String>,
    pub requested_by: String,
    pub requester_role: ConsoleAgentRole,
    pub multi_select: bool,
    pub capability: Option<BlockedCapability>,
    pub agent_only: bool,
    pub resolved_chain: Result<EscalationChainFacts, String>,
    pub approval_id: String,
    pub created_at: String,
}

/// Port emitted after resolving the approver, human flag, event kind, and pass-through options.
#[derive(Debug, Clone)]
pub struct ResolvedApproverAndOptions {
    pub target: EscalationTargetRef,
    pub kind: ApprovalKind,
    pub reason: String,
    pub requested_by: String,
    pub multi_select: bool,
    pub capability: Option<BlockedCapability>,
    pub chain: Vec<String>,
    pub origin_initiator: String,
    pub current_approver: String,
    pub requires_human: bool,
    pub event_kind: &'static str,
    pub normalized_options: Vec<String>,
    pub approval_id: String,
    pub created_at: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct EscalationAskOpRule {
    agent_only: bool,
    uses_ask_user_when_not_agent_only: bool,
    op: TaskOp,
}

// @table:decisions module=s6_escalation_intake object=EscalationAskOp
const ESCALATION_ASK_OP_TABLE: &[EscalationAskOpRule] = &[
    EscalationAskOpRule {
        agent_only: true,
        uses_ask_user_when_not_agent_only: false,
        op: TaskOp::AskAgent,
    },
    EscalationAskOpRule {
        agent_only: true,
        uses_ask_user_when_not_agent_only: true,
        op: TaskOp::AskAgent,
    },
    EscalationAskOpRule {
        agent_only: false,
        uses_ask_user_when_not_agent_only: true,
        op: TaskOp::AskUser,
    },
    EscalationAskOpRule {
        agent_only: false,
        uses_ask_user_when_not_agent_only: false,
        op: TaskOp::AskAgent,
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct EscalationNotificationRule {
    requires_human: bool,
    is_permission: Option<bool>,
    approver_is_human_literal: Option<bool>,
    notify_internal_approver: bool,
    notify_human_permission_owner: bool,
}

// @table:decisions module=s6_escalation_intake object=EscalationNotification
const ESCALATION_NOTIFICATION_TABLE: &[EscalationNotificationRule] = &[
    EscalationNotificationRule {
        requires_human: false,
        is_permission: None,
        approver_is_human_literal: None,
        notify_internal_approver: true,
        notify_human_permission_owner: false,
    },
    EscalationNotificationRule {
        requires_human: true,
        is_permission: Some(true),
        approver_is_human_literal: Some(false),
        notify_internal_approver: false,
        notify_human_permission_owner: true,
    },
    EscalationNotificationRule {
        requires_human: true,
        is_permission: Some(true),
        approver_is_human_literal: Some(true),
        notify_internal_approver: false,
        notify_human_permission_owner: false,
    },
    EscalationNotificationRule {
        requires_human: true,
        is_permission: Some(false),
        approver_is_human_literal: None,
        notify_internal_approver: false,
        notify_human_permission_owner: false,
    },
];

/// Step 1 (`s6_escalation_triage`): validates task target, non-empty requester/reason,
/// and TaskFSM `AskUser` / `AskAgent` transition when no `BlockedCapability` overrides it.
fn validate_escalation_transition<'a>(
    ctx: &EscalationTriageContext<'a>,
    req: EscalationTriageRequest<'a>,
) -> Result<ValidatedEscalationTransition, String> {
    let task = ctx.task;
    let project = ProjectScopeId::parse_optional(task.project_id.as_deref());
    let target = EscalationTargetRef::new(&task.task_id, project)?;
    let requested_by = req.requested_by.trim();
    let Some(()) = logic::not(requested_by.is_empty()).then_some(()) else {
        return Err("requestedBy must not be empty".to_string());
    };
    let Some(()) = logic::not(req.reason.trim().is_empty()).then_some(()) else {
        return Err("escalation reason must not be empty".to_string());
    };

    let requester_role = ConsoleAgentRole::from_agent_key(requested_by);
    let transition_check: Result<(), String> = req
        .capability
        .is_none()
        .then(|| -> Result<(), String> {
            let uses_ask_user_when_not_agent_only =
                logic::or3(
                    cmp::eq(requester_role, ConsoleAgentRole::Explicit),
                    cmp::eq(requester_role, ConsoleAgentRole::Ceo),
                    cmp::eq(requester_role, ConsoleAgentRole::Auditor),
                ) || cmp::eq(requester_role, ConsoleAgentRole::TechMaster);
            let rule = appsdk_table_engine::find_rule(ESCALATION_ASK_OP_TABLE, |r| {
                r.agent_only == req.agent_only
                    && r.uses_ask_user_when_not_agent_only == uses_ask_user_when_not_agent_only
            })
            .map_err(str::to_string)?
            .ok_or_else(|| "ESCALATION_ASK_OP_TABLE missing rule".to_string())?;

            evaluate_task_transition(
                task,
                rule.op,
                &TaskOpContext {
                    caller_role: Some(requester_role),
                    ..Default::default()
                },
            )?;
            Ok(())
        })
        .unwrap_or(Ok(()));
    transition_check?;

    Ok(ValidatedEscalationTransition {
        target,
        kind: req.kind,
        reason: req.reason.to_string(),
        options: req.options.to_vec(),
        requested_by: requested_by.to_string(),
        requester_role,
        multi_select: req.multi_select,
        capability: req.capability,
        agent_only: req.agent_only,
        resolved_chain: ctx.resolved_chain.clone(),
        approval_id: ctx.approval_id.to_string(),
        created_at: ctx.created_at.to_string(),
    })
}

/// Step 2 (`s6_escalation_triage`): resolves approver & `requires_human` via
/// `ESCALATION_APPROVER_DECISION_TABLE`, pass-through `normalize_approval_options`, and
/// `lookup_approval_kind_event`.
fn resolve_approver_and_options<'a>(
    _: &EscalationTriageContext<'a>,
    validated: ValidatedEscalationTransition,
) -> Result<ResolvedApproverAndOptions, String> {
    let chain_facts = validated.resolved_chain?;
    let (current_approver, requires_human) = resolve_escalation_approver_decision(
        &validated.requested_by,
        validated.requester_role,
        validated.target.project().map(ProjectScopeId::as_str),
        &chain_facts.raw_approver,
        validated.agent_only,
        validated.capability.is_some(),
    );
    let normalized_options = normalize_approval_options(&validated.kind, &validated.options);
    let kind_event = lookup_approval_kind_event(validated.kind.clone());
    let event_kind = mux::mux2(
        requires_human,
        kind_event.event_kind_on_human,
        kind_event.event_kind_on_agent,
    );

    Ok(ResolvedApproverAndOptions {
        target: validated.target,
        kind: validated.kind,
        reason: validated.reason,
        requested_by: validated.requested_by,
        multi_select: validated.multi_select,
        capability: validated.capability,
        chain: chain_facts.chain,
        origin_initiator: chain_facts.origin_initiator,
        current_approver,
        requires_human,
        event_kind,
        normalized_options,
        approval_id: validated.approval_id,
        created_at: validated.created_at,
    })
}

/// Step 3 (`s6_escalation_triage`): constructs the final `AdmittedEscalationTriage`
/// and `PendingApproval` payload with zero fabricated defaults.
fn build_pending_approval_plan<'a>(
    _: &EscalationTriageContext<'a>,
    resolved: ResolvedApproverAndOptions,
) -> Result<AdmittedEscalationTriage, String> {
    let approval_id = resolved.approval_id.trim();
    let Some(()) = logic::not(approval_id.is_empty()).then_some(()) else {
        return Err("approvalId must not be empty".to_string());
    };
    let created_at = resolved.created_at.trim();
    let Some(()) = logic::not(created_at.is_empty()).then_some(()) else {
        return Err("approval createdAt must not be empty".to_string());
    };

    let is_permission = resolved.kind == ApprovalKind::Permission;
    let approver_is_human_literal = resolved.current_approver == "human";
    let m = |opt: Option<bool>, actual: bool| opt.map_or(true, |v| v == actual);
    let notif_rule = appsdk_table_engine::find_rule(ESCALATION_NOTIFICATION_TABLE, |r| {
        r.requires_human == resolved.requires_human
            && m(r.is_permission, is_permission)
            && m(r.approver_is_human_literal, approver_is_human_literal)
    })
    .map_err(str::to_string)?
    .ok_or_else(|| "ESCALATION_NOTIFICATION_TABLE missing rule".to_string())?;

    let approval = PendingApproval {
        approval_id: approval_id.to_string(),
        kind: resolved.kind,
        reason: resolved.reason,
        requested_by: resolved.requested_by,
        origin_initiator: resolved.origin_initiator.clone(),
        current_approver: resolved.current_approver.clone(),
        escalation_chain: resolved.chain,
        requires_human: resolved.requires_human,
        blocked_capability: resolved.capability,
        created_at: created_at.to_string(),
    };

    Ok(AdmittedEscalationTriage::mint(
        ha_types::ontology::__mint_seal(),
        ha_types::ontology::AdmittedEscalationTriageInput {
            target: resolved.target,
            approval,
            event_kind: resolved.event_kind,
            normalized_options: resolved.normalized_options,
            multi_select: resolved.multi_select,
            origin_initiator: resolved.origin_initiator,
            current_approver: resolved.current_approver,
            requires_human: resolved.requires_human,
            notify_internal_approver: notif_rule.notify_internal_approver,
            notify_human_permission_owner: notif_rule.notify_human_permission_owner,
        },
    ))
}

pub const CHIP_CHAIN_S6_ESCALATION_TRIAGE: ChipChainSpec<3> = ChipChainSpec::new(
    "S6EscalationTriage",
    "escalation_triage_request",
    "admitted_escalation_triage",
    [
        ChipStepSpec::new("ValidateEscalationTransition", "escalation_triage_request", "validated_escalation_transition", Effect::Pure),
        ChipStepSpec::new("ResolveApproverAndOptions", "validated_escalation_transition", "resolved_approver_and_options", Effect::Pure),
        ChipStepSpec::new("BuildPendingApprovalPlan", "resolved_approver_and_options", "admitted_escalation_triage", Effect::Pure),
    ],
);

/// Compile-time wired S6 escalation triage chip (`S6EscalationTriage`).

pub fn s6_escalation_triage<'a>(
) -> impl CompositeChip<EscalationTriageContext<'a>, EscalationTriageRequest<'a>, AdmittedEscalationTriage> {
    Chain3::new(
        &CHIP_CHAIN_S6_ESCALATION_TRIAGE,
        validate_escalation_transition,
        resolve_approver_and_options,
        build_pending_approval_plan,
    )
}
