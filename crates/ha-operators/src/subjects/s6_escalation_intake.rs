//! S6 Escalation & Intake (`Approval` triage + `InboxItem` admission):
//! pure compile-time-typed `CompositeChip` pipelines.
//!
//! Two chips cover the S6 subject:
//! - `S6_ESCALATION_TRIAGE`: `ValidateEscalationTransition -> ResolveApproverAndOptions -> BuildPendingApprovalPlan`
//!   -> `AdmittedEscalationTriage`
//! - `S6_INBOX_INTAKE`: `ValidateInboxTarget -> AdjudicateInboxIntake`
//!   -> `AdmittedInboxIntake`
//!
//! All discrete decisions delegate to the shared AppSDK Table Engine operators
//! (`evaluate_task_transition`, `resolve_escalation_approver_decision`, `lookup_approval_kind_event`,
//! `normalize_approval_options`, `is_inbox_active`) and `appsdk_table_engine::find_rule` tables.
//! Zero IO, zero wall-clock/RNG side effects, and zero fabricated default options or approvals.

use crate::escalation_op::{normalize_approval_options, resolve_escalation_approver_decision};
use crate::fsm::{
    effective_runtime_slot, enabled_task_operations, evaluate_control_plane_preemption,
    evaluate_task_transition, is_inbox_active, is_task_op_enabled, lookup_approval_kind_event,
    lookup_role_policy_for_key, ControlPlanePreemptionAction, ControlPlanePreemptionFacts, TaskOp,
    TaskOpContext,
};
use crate::intake_op::{
    authorize_intake, can_steer, chat_agent, chat_route, parse_session_slash_command, ChatRoute,
    ExplicitIntakeDecision, IntakeFailure, SessionSlashCommandKind,
};
use appsdk_chip_compiler::compile_chips;
use ha_types::{
    is_design_agent_key, AdmittedChatIntakeRoute, AdmittedEscalationTriage, AdmittedInboxIntake,
    ApprovalKind, BlockedCapability, ChatIntakeContext, ChatIntakeDispatchKind,
    ChatIntakeRouteRequest, ChatPreemptionDisposition, ChatSlashCommandKind, ConsoleAgentRole,
    EscalationTargetRef, InboxCategory, InboxIntakeAction, InboxItemStatus, InboxPriority,
    KernelError, PendingApproval, ProjectScopeId, TaskSnapshot, TaskStage, TaskStatus,
    ValidatedChatIntake, DEFAULT_CEO_AGENT_KEY,
};
use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};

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
    if requested_by.is_empty() {
        return Err("requestedBy must not be empty".to_string());
    }
    if req.reason.trim().is_empty() {
        return Err("escalation reason must not be empty".to_string());
    }

    let requester_role = ConsoleAgentRole::from_agent_key(requested_by);
    if req.capability.is_none() {
        let uses_ask_user_when_not_agent_only = matches!(
            requester_role,
            ConsoleAgentRole::Explicit | ConsoleAgentRole::Ceo | ConsoleAgentRole::Auditor
        );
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
    }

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
    let event_kind = if requires_human {
        kind_event.event_kind_on_human
    } else {
        kind_event.event_kind_on_agent
    };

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
    if approval_id.is_empty() {
        return Err("approvalId must not be empty".to_string());
    }
    let created_at = resolved.created_at.trim();
    if created_at.is_empty() {
        return Err("approval createdAt must not be empty".to_string());
    }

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

    Ok(AdmittedEscalationTriage {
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
    })
}

/// Compile-time wired S6 escalation triage chip (`S6EscalationTriage`).
#[compile_chips(typed)]
pub fn s6_escalation_triage<'a>(
) -> impl CompositeChip<EscalationTriageContext<'a>, EscalationTriageRequest<'a>, AdmittedEscalationTriage> {
    StaticChain::bind_chips(
        "S6EscalationTriage",
        "escalation_triage_request",
        "admitted_escalation_triage",
        [
            Chip::new(
                "ValidateEscalationTransition",
                "escalation_triage_request",
                "validated_escalation_transition",
                Effect::Pure,
                validate_escalation_transition,
            ),
            Chip::new(
                "ResolveApproverAndOptions",
                "validated_escalation_transition",
                "resolved_approver_and_options",
                Effect::Pure,
                resolve_approver_and_options,
            ),
            Chip::new(
                "BuildPendingApprovalPlan",
                "resolved_approver_and_options",
                "admitted_escalation_triage",
                Effect::Pure,
                build_pending_approval_plan,
            ),
        ],
    )
}

// ---------------------------------------------------------------------------
// 2. S6InboxIntakeChip: ValidateInboxTarget -> AdjudicateInboxIntake
// ---------------------------------------------------------------------------

/// Existing active inbox item snapshot used for dedupe adjudication.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExistingInboxMatch {
    pub item_id: String,
    pub status: InboxItemStatus,
    pub priority: InboxPriority,
}

/// Raw request entering `S6_INBOX_INTAKE`.
#[derive(Debug, Clone)]
pub struct InboxIntakeRequest {
    pub target_agent_key: Box<String>,
    pub project_id: Option<Box<String>>,
    pub category: InboxCategory,
    pub priority: InboxPriority,
    pub title: Box<String>,
    pub summary: Box<String>,
    pub source: Box<String>,
    pub dedupe_key: Option<Box<String>>,
    pub ref_task_id: Option<Box<String>>,
    pub ref_ticket_id: Option<Box<String>>,
    pub existing_active_match: Option<ExistingInboxMatch>,
}

/// Port emitted after validating target agent, non-empty metadata, and optional project scope.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedInboxTarget {
    pub target_agent_key: String,
    pub project: Option<ProjectScopeId>,
    pub category: InboxCategory,
    pub priority: InboxPriority,
    pub title: String,
    pub summary: String,
    pub source: String,
    pub dedupe_key: Option<String>,
    pub ref_task_id: Option<String>,
    pub ref_ticket_id: Option<String>,
    pub existing_active_match: Option<ExistingInboxMatch>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InboxIntakeDisposition {
    CreateNew,
    UpdateExistingAndUpgradePriority,
    UpdateExistingKeepPriority,
    RejectDedupeMismatch,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InboxIntakeAdjudicationRow {
    pub has_dedupe_key: bool,
    pub has_active_match: bool,
    pub incoming_outranks_existing: Option<bool>,
    pub disposition: InboxIntakeDisposition,
}

// @table:decisions module=s6_escalation_intake object=InboxIntakeAdjudication
pub const INBOX_INTAKE_ADJUDICATION_TABLE: &[InboxIntakeAdjudicationRow] = &[
    InboxIntakeAdjudicationRow {
        has_dedupe_key: false,
        has_active_match: false,
        incoming_outranks_existing: None,
        disposition: InboxIntakeDisposition::CreateNew,
    },
    InboxIntakeAdjudicationRow {
        has_dedupe_key: false,
        has_active_match: true,
        incoming_outranks_existing: None,
        disposition: InboxIntakeDisposition::RejectDedupeMismatch,
    },
    InboxIntakeAdjudicationRow {
        has_dedupe_key: true,
        has_active_match: false,
        incoming_outranks_existing: None,
        disposition: InboxIntakeDisposition::CreateNew,
    },
    InboxIntakeAdjudicationRow {
        has_dedupe_key: true,
        has_active_match: true,
        incoming_outranks_existing: Some(true),
        disposition: InboxIntakeDisposition::UpdateExistingAndUpgradePriority,
    },
    InboxIntakeAdjudicationRow {
        has_dedupe_key: true,
        has_active_match: true,
        incoming_outranks_existing: Some(false),
        disposition: InboxIntakeDisposition::UpdateExistingKeepPriority,
    },
];

/// Cold policy table injected into `s6_inbox_intake` via `&S6InboxIntakePolicyTable`.
#[derive(Debug, Clone, Copy)]
pub struct S6InboxIntakePolicyTable {
    pub forbidden_targets: &'static [&'static str],
    pub adjudication_rules: &'static [InboxIntakeAdjudicationRow],
}

pub const DEFAULT_S6_INBOX_INTAKE_POLICY_TABLE: S6InboxIntakePolicyTable =
    S6InboxIntakePolicyTable {
        forbidden_targets: &["human"],
        adjudication_rules: INBOX_INTAKE_ADJUDICATION_TABLE,
    };

/// Step 1 (`s6_inbox_intake`): validates target agent key (rejects blank and forbidden targets),
/// title, source, and parses optional `ProjectScopeId`.
fn validate_inbox_target(
    policy: &S6InboxIntakePolicyTable,
    req: InboxIntakeRequest,
) -> Result<ValidatedInboxTarget, String> {
    let target_agent_key = req.target_agent_key.trim().to_string();
    if target_agent_key.is_empty() {
        return Err("targetAgentKey must not be empty".to_string());
    }
    if policy
        .forbidden_targets
        .iter()
        .any(|forbidden| *forbidden == target_agent_key)
    {
        return Err("inbox intake targets agent task bars only, not human".to_string());
    }
    let title = req.title.trim().to_string();
    if title.is_empty() {
        return Err("inbox title must not be empty".to_string());
    }
    let source = req.source.trim().to_string();
    if source.is_empty() {
        return Err("inbox source must not be empty".to_string());
    }
    let project = ProjectScopeId::parse_optional(req.project_id.as_ref().map(|b| b.as_str()));
    let trim_opt = |v: Option<Box<String>>| {
        v.map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    };

    Ok(ValidatedInboxTarget {
        target_agent_key,
        project,
        category: req.category,
        priority: req.priority,
        title,
        summary: req.summary.trim().to_string(),
        source,
        dedupe_key: trim_opt(req.dedupe_key),
        ref_task_id: trim_opt(req.ref_task_id),
        ref_ticket_id: trim_opt(req.ref_ticket_id),
        existing_active_match: req.existing_active_match,
    })
}

/// Step 2 (`s6_inbox_intake`): evaluates active-item dedupe and priority upgrade via
/// `policy.adjudication_rules` (`appsdk_table_engine::find_rule`).
fn adjudicate_inbox_intake(
    policy: &S6InboxIntakePolicyTable,
    validated: ValidatedInboxTarget,
) -> Result<AdmittedInboxIntake, String> {
    let has_dedupe_key = validated.dedupe_key.is_some();
    let active_match = validated
        .existing_active_match
        .as_ref()
        .filter(|m| is_inbox_active(m.status));
    let has_active_match = active_match.is_some();
    let incoming_outranks =
        active_match.is_some_and(|m| validated.priority.rank() < m.priority.rank());
    let m_opt = |opt: Option<bool>, actual: bool| opt.map_or(true, |v| v == actual);

    let row = appsdk_table_engine::find_rule(policy.adjudication_rules, |r| {
        r.has_dedupe_key == has_dedupe_key
            && r.has_active_match == has_active_match
            && m_opt(r.incoming_outranks_existing, incoming_outranks)
    })
    .map_err(str::to_string)?
    .ok_or_else(|| "INBOX_INTAKE_ADJUDICATION_TABLE missing rule".to_string())?;

    let action = match row.disposition {
        InboxIntakeDisposition::CreateNew => InboxIntakeAction::CreateNew,
        InboxIntakeDisposition::UpdateExistingAndUpgradePriority => {
            let matched = active_match.expect("active_match present when has_active_match");
            InboxIntakeAction::UpdateExistingActive {
                existing_id: matched.item_id.clone(),
                upgrade_priority: true,
            }
        }
        InboxIntakeDisposition::UpdateExistingKeepPriority => {
            let matched = active_match.expect("active_match present when has_active_match");
            InboxIntakeAction::UpdateExistingActive {
                existing_id: matched.item_id.clone(),
                upgrade_priority: false,
            }
        }
        InboxIntakeDisposition::RejectDedupeMismatch => {
            return Err("active dedupe match requires a non-empty dedupe_key".to_string());
        }
    };

    AdmittedInboxIntake::new(
        &validated.target_agent_key,
        validated.project,
        validated.category,
        validated.priority,
        &validated.title,
        &validated.summary,
        &validated.source,
        validated.dedupe_key.as_deref(),
        validated.ref_task_id.as_deref(),
        validated.ref_ticket_id.as_deref(),
        action,
    )
}

/// Compile-time wired S6 agent priority inbox intake chip (`S6InboxIntake`).
#[compile_chips(typed)]
pub fn s6_inbox_intake(
) -> impl CompositeChip<S6InboxIntakePolicyTable, InboxIntakeRequest, AdmittedInboxIntake> {
    StaticChain::bind_chips(
        "S6InboxIntake",
        "inbox_intake_request",
        "admitted_inbox_intake",
        [
            Chip::new(
                "ValidateInboxTarget",
                "inbox_intake_request",
                "validated_inbox_target",
                Effect::Pure,
                validate_inbox_target,
            ),
            Chip::new(
                "AdjudicateInboxIntake",
                "validated_inbox_target",
                "admitted_inbox_intake",
                Effect::Pure,
                adjudicate_inbox_intake,
            ),
        ],
    )
}

// ---------------------------------------------------------------------------
// 3. S6ChatIntakeRouteChip: ValidateChatIntakeInput -> AdjudicateChatIntakeDispatch
// ---------------------------------------------------------------------------

/// Evaluates whether `agent_key` is genuinely busy or preemptible for human-origin chat input
/// using `CONTROL_PLANE_PREEMPTION_TABLE` and `effective_runtime_slot`.
pub fn evaluate_chat_preemption_for_agent_iter<'a>(
    agent_key: &str,
    active_tasks: impl IntoIterator<Item = &'a TaskSnapshot>,
) -> ChatPreemptionDisposition {
    let is_control_plane =
        lookup_role_policy_for_key(agent_key, None, is_design_agent_key(agent_key))
            .is_control_plane_slot;
    let mut has_active_human = false;
    let mut has_active_bg = false;
    for t in active_tasks {
        let genuinely_running = !t.archived
            && t.stage != Some(TaskStage::Closed)
            && matches!(
                t.status,
                TaskStatus::Running | TaskStatus::Queued | TaskStatus::Created
            );
        if genuinely_running && effective_runtime_slot(t) == agent_key {
            if t.last_input_is_human_origin {
                has_active_human = true;
            } else {
                has_active_bg = true;
            }
        }
    }
    match evaluate_control_plane_preemption(ControlPlanePreemptionFacts {
        is_control_plane,
        incoming_is_human_origin: true,
        has_active_human_turn: has_active_human,
        has_active_background_turn: has_active_bg,
    }) {
        ControlPlanePreemptionAction::AdmitImmediately => ChatPreemptionDisposition::Idle,
        ControlPlanePreemptionAction::PreemptActiveBackground => {
            ChatPreemptionDisposition::PreemptActiveBackground
        }
        ControlPlanePreemptionAction::SerializeWait => ChatPreemptionDisposition::SerializeWait,
    }
}

pub fn evaluate_chat_preemption_for_agent(
    agent_key: &str,
    active_tasks: &[TaskSnapshot],
) -> ChatPreemptionDisposition {
    evaluate_chat_preemption_for_agent_iter(agent_key, active_tasks.iter())
}

fn map_slash_kind(kind: SessionSlashCommandKind) -> ChatSlashCommandKind {
    match kind {
        SessionSlashCommandKind::Compact => ChatSlashCommandKind::Compact,
        SessionSlashCommandKind::Clear => ChatSlashCommandKind::Clear,
        SessionSlashCommandKind::New => ChatSlashCommandKind::New,
    }
}

/// Step 1 (`s6_chat_intake_route`): validates canonical chat agent identity, normalizes provider
/// and delivery idempotency fields, detects session slash commands, and enforces target task
/// existence and project scope.
fn validate_chat_intake_input<'a>(
    ctx: &ChatIntakeContext,
    req: ChatIntakeRouteRequest<'a>,
) -> Result<ValidatedChatIntake, String> {
    let agent = chat_agent(req.raw_agent_key.unwrap_or(DEFAULT_CEO_AGENT_KEY))
        .map_err(|e| KernelError::from(e).to_string())?;
    let chosen_provider = req
        .provider_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    let delivery_event_id = req
        .delivery_event_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);

    let slash_command = if !ctx.is_replay_cutoff && !ctx.disable_slash_commands {
        parse_session_slash_command(req.text)
            .map(|cmd| (map_slash_kind(cmd.kind), cmd.command, cmd.args))
    } else {
        None
    };

    if slash_command.is_none() && ctx.target_task_id.is_some() {
        if ctx.target_task.is_none() || !ctx.target_task_belongs_to_agent_project {
            return Err(KernelError::from(IntakeFailure::Forbidden).to_string());
        }
    }

    Ok(ValidatedChatIntake {
        agent,
        text: req.text.to_string(),
        target_task_id: ctx.target_task_id.clone(),
        chosen_provider,
        mode: ctx.mode.clone(),
        delivery_event_id,
        is_replay_cutoff: ctx.is_replay_cutoff,
        slash_command,
    })
}

/// Step 2 (`s6_chat_intake_route`): adjudicates slash commands vs control-plane preemption,
/// waiting-approval resumption, FIFO queue admission, active-task steer, or fresh classification.
fn adjudicate_chat_intake_dispatch(
    ctx: &ChatIntakeContext,
    validated: ValidatedChatIntake,
) -> Result<AdmittedChatIntakeRoute, String> {
    let preemption =
        evaluate_chat_preemption_for_agent(validated.agent.canonical.as_str(), &ctx.active_tasks);

    if let Some((kind, command, args)) = validated.slash_command {
        if kind == ChatSlashCommandKind::Compact && preemption == ChatPreemptionDisposition::SerializeWait {
            return Err(
                "当前会话仍有运行中任务，请等待完成或先停止后再执行 /compact。".to_string(),
            );
        }
        return Ok(AdmittedChatIntakeRoute {
            agent: validated.agent,
            chosen_provider: validated.chosen_provider,
            delivery_event_id: validated.delivery_event_id,
            preemption,
            dispatch: ChatIntakeDispatchKind::SlashCommand {
                kind,
                command: command.to_string(),
                args,
            },
        });
    }

    let route = if validated.is_replay_cutoff {
        ChatRoute::Classify
    } else {
        chat_route(
            validated.mode.as_deref(),
            preemption == ChatPreemptionDisposition::SerializeWait,
        )
        .map_err(|e| KernelError::from(e).to_string())?
    };

    if !validated.is_replay_cutoff {
        if let (Some(wtid), Some(ref snap)) = (
            validated.target_task_id.as_deref(),
            ctx.target_task.as_ref(),
        ) {
            let waiting_on_human = is_task_op_enabled(
                &enabled_task_operations(snap, &TaskOpContext::default()),
                TaskOp::AcceptHumanReply,
            );
            if waiting_on_human {
                if snap
                    .pending_approval
                    .as_ref()
                    .is_some_and(|approval| approval.kind == ApprovalKind::Permission)
                {
                    return Err("权限申请须通过明确的授权操作处理".to_string());
                }
                return Ok(AdmittedChatIntakeRoute {
                    agent: validated.agent,
                    chosen_provider: validated.chosen_provider,
                    delivery_event_id: validated.delivery_event_id,
                    preemption,
                    dispatch: ChatIntakeDispatchKind::ResumeWaiting {
                        waiting_task_id: wtid.to_string(),
                    },
                });
            }
        }

        if route == ChatRoute::Queue {
            if ctx
                .target_task
                .as_ref()
                .is_some_and(|t| !can_steer(&validated.agent, t))
            {
                return Err(KernelError::from(IntakeFailure::Forbidden).to_string());
            }
            return Ok(AdmittedChatIntakeRoute {
                agent: validated.agent,
                chosen_provider: validated.chosen_provider,
                delivery_event_id: validated.delivery_event_id,
                preemption,
                dispatch: ChatIntakeDispatchKind::Enqueue {
                    task_id: validated.target_task_id,
                },
            });
        }
    }

    let steer_tid = if validated.is_replay_cutoff {
        None
    } else if let Some(tid) = validated.target_task_id {
        authorize_intake(
            &validated.agent,
            &ExplicitIntakeDecision::RouteTask {
                task_id: tid.clone(),
                action: "steer".to_string(),
                directive: validated.text.clone(),
            },
            ctx.target_task.as_ref(),
            false,
            false,
        )
        .map_err(|e| KernelError::from(e).to_string())?;
        Some(tid)
    } else if route == ChatRoute::Steer {
        ctx.agent_live_tasks
            .iter()
            .find(|t| {
                effective_runtime_slot(t) == validated.agent.canonical.as_str()
                    && t.status.is_live()
                    && can_steer(&validated.agent, t)
            })
            .map(|t| t.task_id.clone())
    } else {
        None
    };

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum UnsteeredIntakeMode {
        DirectLocalDispatch,
        ClassifyViaAuxiliaryModel,
    }

    struct UnsteeredIntakeRouteRule {
        is_replay_cutoff: Option<bool>,
        is_fake_provider: Option<bool>,
        can_route_cross_project: Option<bool>,
        has_ambiguous_own_slot_tasks: Option<bool>,
        mode: UnsteeredIntakeMode,
    }

    // Project Interaction Agent (`!can_route_cross_project`) is itself the concurrent human-facing
    // router: whenever `<= 1` live steerable task sits on its own control-plane slot, skip the
    // auxiliary Intake LLM round-trip in 0ms (`DirectLocalDispatch`), both on normal turns and
    // on session rerun cutoffs (`is_replay_cutoff = None`). CEO (`can_route_cross_project = true`)
    // still classifies cross-project reruns via auxiliary model.
    // @table:decisions object=ChatIntake kind=unsteered_fastpath_routing module=s6_escalation_intake
    const CHAT_INTAKE_UNSTEERED_ROUTE_TABLE: &[UnsteeredIntakeRouteRule] = &[
        UnsteeredIntakeRouteRule {
            is_replay_cutoff: None,
            is_fake_provider: Some(true),
            can_route_cross_project: None,
            has_ambiguous_own_slot_tasks: None,
            mode: UnsteeredIntakeMode::ClassifyViaAuxiliaryModel,
        },
        UnsteeredIntakeRouteRule {
            is_replay_cutoff: None,
            is_fake_provider: Some(false),
            can_route_cross_project: Some(true),
            has_ambiguous_own_slot_tasks: None,
            mode: UnsteeredIntakeMode::ClassifyViaAuxiliaryModel,
        },
        UnsteeredIntakeRouteRule {
            is_replay_cutoff: None,
            is_fake_provider: Some(false),
            can_route_cross_project: Some(false),
            has_ambiguous_own_slot_tasks: Some(true),
            mode: UnsteeredIntakeMode::ClassifyViaAuxiliaryModel,
        },
        UnsteeredIntakeRouteRule {
            is_replay_cutoff: None,
            is_fake_provider: Some(false),
            can_route_cross_project: Some(false),
            has_ambiguous_own_slot_tasks: Some(false),
            mode: UnsteeredIntakeMode::DirectLocalDispatch,
        },
    ];

    let dispatch = match steer_tid {
        Some(task_id) => ChatIntakeDispatchKind::SteerTask { task_id },
        None => {
            let can_route_cross_project = crate::fsm::lookup_scope_visibility(
                ha_types::ConsoleAgentRole::from_agent_key(validated.agent.canonical.as_str()),
            )
            .can_route_cross_project;
            let own_slot_steerable_count = ctx
                .agent_live_tasks
                .iter()
                .filter(|t| {
                    effective_runtime_slot(t) == validated.agent.canonical.as_str()
                        && t.status.is_live()
                        && can_steer(&validated.agent, t)
                })
                .count();
            let has_ambiguous_own_slot_tasks = own_slot_steerable_count > 1;
            let matched = appsdk_table_engine::find_rule(CHAT_INTAKE_UNSTEERED_ROUTE_TABLE, |r| {
                r.is_replay_cutoff.is_none_or(|v| v == validated.is_replay_cutoff)
                    && r.is_fake_provider.is_none_or(|v| v == ctx.is_fake_provider)
                    && r.can_route_cross_project.is_none_or(|v| v == can_route_cross_project)
                    && r.has_ambiguous_own_slot_tasks
                        .is_none_or(|v| v == has_ambiguous_own_slot_tasks)
            })
            .map_err(|code| code.to_string())?
            .ok_or_else(|| "CHAT_INTAKE_UNSTEERED_ROUTE_TABLE_NO_MATCH".to_string())?;

            match matched.mode {
                UnsteeredIntakeMode::DirectLocalDispatch => ChatIntakeDispatchKind::DirectLocalDispatch {
                    title: ha_types::PENDING_REQUIREMENT_TITLE.to_string(),
                },
                UnsteeredIntakeMode::ClassifyViaAuxiliaryModel => {
                    ChatIntakeDispatchKind::ClassifyNewOrSteer
                }
            }
        }
    };

    Ok(AdmittedChatIntakeRoute {
        agent: validated.agent,
        chosen_provider: validated.chosen_provider,
        delivery_event_id: validated.delivery_event_id,
        preemption,
        dispatch,
    })
}

/// Compile-time wired S6 chat intake routing chip (`S6ChatIntakeRoute`).
#[compile_chips(typed)]
pub fn s6_chat_intake_route<'a>(
) -> impl CompositeChip<ChatIntakeContext, ChatIntakeRouteRequest<'a>, AdmittedChatIntakeRoute> {
    StaticChain::bind_chips(
        "S6ChatIntakeRoute",
        "chat_intake_route_request",
        "admitted_chat_intake_route",
        [
            Chip::new(
                "ValidateChatIntakeInput",
                "chat_intake_route_request",
                "validated_chat_intake",
                Effect::Pure,
                validate_chat_intake_input,
            ),
            Chip::new(
                "AdjudicateChatIntakeDispatch",
                "validated_chat_intake",
                "admitted_chat_intake_route",
                Effect::Pure,
                adjudicate_chat_intake_dispatch,
            ),
        ],
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IntakeConcurrencyAction {
    AllowWithoutIntakeSlot,
    AcquireExclusiveIntakeSlot,
    SupersedeExistingIntakesAndAcquire,
    EnqueueFifoBehindActiveIntake,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IntakeConcurrencyRequest {
    pub is_slash_or_replay: bool,
    pub has_same_agent_active_intake: bool,
    pub requested_mode_is_steer: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IntakeConcurrencyRule {
    pub is_slash_or_replay: bool,
    pub has_same_agent_active_intake: Option<bool>,
    pub requested_mode_is_steer: Option<bool>,
    pub action: IntakeConcurrencyAction,
}

// @table:decisions object=IntakeConcurrency module=s6_escalation_intake
pub const INTAKE_CONCURRENCY_POLICY_TABLE: &[IntakeConcurrencyRule] = &[
    IntakeConcurrencyRule {
        is_slash_or_replay: true,
        has_same_agent_active_intake: None,
        requested_mode_is_steer: None,
        action: IntakeConcurrencyAction::AllowWithoutIntakeSlot,
    },
    IntakeConcurrencyRule {
        is_slash_or_replay: false,
        has_same_agent_active_intake: Some(false),
        requested_mode_is_steer: None,
        action: IntakeConcurrencyAction::AcquireExclusiveIntakeSlot,
    },
    IntakeConcurrencyRule {
        is_slash_or_replay: false,
        has_same_agent_active_intake: Some(true),
        requested_mode_is_steer: Some(true),
        action: IntakeConcurrencyAction::SupersedeExistingIntakesAndAcquire,
    },
    IntakeConcurrencyRule {
        is_slash_or_replay: false,
        has_same_agent_active_intake: Some(true),
        requested_mode_is_steer: Some(false),
        action: IntakeConcurrencyAction::EnqueueFifoBehindActiveIntake,
    },
];

/// Table-driven S6 per-agent intake concurrency & ordering lookup (demoted from single-lookup empty-cold-slot shell).
pub fn evaluate_intake_concurrency_with_table(
    table: &[IntakeConcurrencyRule],
    req: IntakeConcurrencyRequest,
) -> Result<IntakeConcurrencyAction, String> {
    let m = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);
    let rule = appsdk_table_engine::find_rule(table, |r| {
        r.is_slash_or_replay == req.is_slash_or_replay
            && m(r.has_same_agent_active_intake, req.has_same_agent_active_intake)
            && m(r.requested_mode_is_steer, req.requested_mode_is_steer)
    })
    .map_err(|code| format!("INTAKE_CONCURRENCY_POLICY_TABLE conflict: {code}"))?
    .ok_or_else(|| "INTAKE_CONCURRENCY_POLICY_TABLE missing rule".to_string())?;
    Ok(rule.action)
}

pub fn evaluate_intake_concurrency_admission(
    req: IntakeConcurrencyRequest,
) -> Result<IntakeConcurrencyAction, String> {
    evaluate_intake_concurrency_with_table(INTAKE_CONCURRENCY_POLICY_TABLE, req)
}

// ---------------------------------------------------------------------------
// 5. S6ApprovalResolutionPlanChip:
//    ValidateApprovalDecisionAndFsm -> AdjudicateApprovalDisposition -> SynthesizeApprovalExecutionPlan
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApprovalDecisionVerb {
    Approve,
    Reject,
    Escalate,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ApprovalDecisionVerbRule {
    pub wire_decision: &'static str,
    pub verb: ApprovalDecisionVerb,
    pub fsm_op: TaskOp,
}

// @table:decisions module=s6_escalation_intake object=ApprovalDecisionVerb
pub const APPROVAL_DECISION_VERB_TABLE: &[ApprovalDecisionVerbRule] = &[
    ApprovalDecisionVerbRule {
        wire_decision: "approve",
        verb: ApprovalDecisionVerb::Approve,
        fsm_op: TaskOp::ApproveApproval,
    },
    ApprovalDecisionVerbRule {
        wire_decision: "approved",
        verb: ApprovalDecisionVerb::Approve,
        fsm_op: TaskOp::ApproveApproval,
    },
    ApprovalDecisionVerbRule {
        wire_decision: "reject",
        verb: ApprovalDecisionVerb::Reject,
        fsm_op: TaskOp::RejectApproval,
    },
    ApprovalDecisionVerbRule {
        wire_decision: "rejected",
        verb: ApprovalDecisionVerb::Reject,
        fsm_op: TaskOp::RejectApproval,
    },
    ApprovalDecisionVerbRule {
        wire_decision: "escalate",
        verb: ApprovalDecisionVerb::Escalate,
        fsm_op: TaskOp::EscalateApproval,
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApprovalResolutionDisposition {
    EscalateChain,
    RejectPermissionResume,
    RejectAndCloseTask,
    RefuseAgentCapabilityHandoverToHuman,
    ApproveAutoCompleteFakeProvider,
    ApproveAndResumeExecution,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ApprovalResolutionDispositionRule {
    pub verb: ApprovalDecisionVerb,
    pub is_agent_channel: Option<bool>,
    pub is_permission_approval: Option<bool>,
    pub has_blocked_capability: Option<bool>,
    pub is_human_authority: Option<bool>,
    pub is_fake_provider: Option<bool>,
    pub disposition: ApprovalResolutionDisposition,
}

// @table:decisions module=s6_escalation_intake object=ApprovalResolutionDisposition
pub const APPROVAL_RESOLUTION_DISPOSITION_TABLE: &[ApprovalResolutionDispositionRule] = &[
    ApprovalResolutionDispositionRule {
        verb: ApprovalDecisionVerb::Escalate,
        is_agent_channel: None,
        is_permission_approval: None,
        has_blocked_capability: None,
        is_human_authority: None,
        is_fake_provider: None,
        disposition: ApprovalResolutionDisposition::EscalateChain,
    },
    ApprovalResolutionDispositionRule {
        verb: ApprovalDecisionVerb::Reject,
        is_agent_channel: Some(true),
        is_permission_approval: Some(true),
        has_blocked_capability: None,
        is_human_authority: None,
        is_fake_provider: None,
        disposition: ApprovalResolutionDisposition::RejectPermissionResume,
    },
    ApprovalResolutionDispositionRule {
        verb: ApprovalDecisionVerb::Reject,
        is_agent_channel: Some(false),
        is_permission_approval: None,
        has_blocked_capability: None,
        is_human_authority: None,
        is_fake_provider: None,
        disposition: ApprovalResolutionDisposition::RejectAndCloseTask,
    },
    ApprovalResolutionDispositionRule {
        verb: ApprovalDecisionVerb::Reject,
        is_agent_channel: Some(true),
        is_permission_approval: Some(false),
        has_blocked_capability: None,
        is_human_authority: None,
        is_fake_provider: None,
        disposition: ApprovalResolutionDisposition::RejectAndCloseTask,
    },
    ApprovalResolutionDispositionRule {
        verb: ApprovalDecisionVerb::Approve,
        is_agent_channel: None,
        is_permission_approval: None,
        has_blocked_capability: Some(true),
        is_human_authority: Some(false),
        is_fake_provider: None,
        disposition: ApprovalResolutionDisposition::RefuseAgentCapabilityHandoverToHuman,
    },
    ApprovalResolutionDispositionRule {
        verb: ApprovalDecisionVerb::Approve,
        is_agent_channel: None,
        is_permission_approval: None,
        has_blocked_capability: Some(false),
        is_human_authority: None,
        is_fake_provider: Some(true),
        disposition: ApprovalResolutionDisposition::ApproveAutoCompleteFakeProvider,
    },
    ApprovalResolutionDispositionRule {
        verb: ApprovalDecisionVerb::Approve,
        is_agent_channel: None,
        is_permission_approval: None,
        has_blocked_capability: Some(true),
        is_human_authority: Some(true),
        is_fake_provider: Some(true),
        disposition: ApprovalResolutionDisposition::ApproveAutoCompleteFakeProvider,
    },
    ApprovalResolutionDispositionRule {
        verb: ApprovalDecisionVerb::Approve,
        is_agent_channel: None,
        is_permission_approval: None,
        has_blocked_capability: Some(false),
        is_human_authority: None,
        is_fake_provider: Some(false),
        disposition: ApprovalResolutionDisposition::ApproveAndResumeExecution,
    },
    ApprovalResolutionDispositionRule {
        verb: ApprovalDecisionVerb::Approve,
        is_agent_channel: None,
        is_permission_approval: None,
        has_blocked_capability: Some(true),
        is_human_authority: Some(true),
        is_fake_provider: Some(false),
        disposition: ApprovalResolutionDisposition::ApproveAndResumeExecution,
    },
];

#[derive(Debug, Clone, Copy)]
pub struct S6ApprovalResolutionPolicyTable {
    pub verb_rules: &'static [ApprovalDecisionVerbRule],
    pub disposition_rules: &'static [ApprovalResolutionDispositionRule],
}

pub const DEFAULT_S6_APPROVAL_RESOLUTION_POLICY_TABLE: S6ApprovalResolutionPolicyTable =
    S6ApprovalResolutionPolicyTable {
        verb_rules: APPROVAL_DECISION_VERB_TABLE,
        disposition_rules: APPROVAL_RESOLUTION_DISPOSITION_TABLE,
    };

#[derive(Debug, Clone)]
pub struct ApprovalResolutionRequestBody {
    pub snap: TaskSnapshot,
    pub raw_decision: String,
    pub actor: String,
    pub note: Option<String>,
    pub channel: ha_types::ApprovalChannel,
    pub delivery_event_id: Option<String>,
    pub is_fake_provider: bool,
}

/// Compact 8-byte hot input port for `S6ApprovalResolutionPlan`.
#[derive(Debug, Clone)]
pub struct ApprovalResolutionRequest(pub Box<ApprovalResolutionRequestBody>);

#[derive(Debug, Clone)]
struct ValidatedApprovalResolution {
    body: Box<ApprovalResolutionRequestBody>,
    verb: ApprovalDecisionVerb,
    actor_label: String,
}

#[derive(Debug, Clone)]
struct AdjudicatedApprovalResolution {
    validated: ValidatedApprovalResolution,
    disposition: ApprovalResolutionDisposition,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovalExecutorHandoffPlan {
    pub from_owner: String,
    pub to_executor: String,
    pub reason: &'static str,
    pub note: String,
}

#[derive(Debug, Clone)]
pub enum AdmittedApprovalResolutionPlan {
    EscalateChain {
        next_approval: PendingApproval,
        reason: String,
        actor_label: String,
        blocked_event_data: std::collections::BTreeMap<String, serde_json::Value>,
        requires_human: bool,
        wake_internal_approver: bool,
    },
    RejectPermissionResume {
        deny_note: String,
        resolved_event_data: std::collections::BTreeMap<String, serde_json::Value>,
        executor_handoff: Option<ApprovalExecutorHandoffPlan>,
    },
    RejectAndCloseTask {
        reject_reason: String,
        resolved_event_data: std::collections::BTreeMap<String, serde_json::Value>,
    },
    RefuseAgentCapabilityHandoverToHuman {
        capability: BlockedCapability,
        blocked_event_data: std::collections::BTreeMap<String, serde_json::Value>,
    },
    ApproveExecution {
        actor_label: String,
        approve_note: String,
        approve_source: &'static str,
        human_raw_note: Option<String>,
        granted_outside_path: Option<String>,
        resolved_event_data: std::collections::BTreeMap<String, serde_json::Value>,
        auto_complete_fake_summary: Option<String>,
        executor_handoff: Option<ApprovalExecutorHandoffPlan>,
    },
}

fn validate_approval_decision_and_fsm(
    policy: &S6ApprovalResolutionPolicyTable,
    req: ApprovalResolutionRequest,
) -> Result<ValidatedApprovalResolution, String> {
    let body = req.0;
    let norm = body.raw_decision.trim().to_ascii_lowercase();
    let actor_label = if body.actor.trim().is_empty() {
        "human".to_string()
    } else {
        body.actor.trim().to_string()
    };
    let verb_rule = appsdk_table_engine::find_rule(policy.verb_rules, |r| r.wire_decision == norm)
        .map_err(str::to_string)?;
    let fsm_op = verb_rule.map_or(TaskOp::ApproveApproval, |r| r.fsm_op);
    evaluate_task_transition(
        &body.snap,
        fsm_op,
        &TaskOpContext {
            approval_channel: Some(body.channel),
            ..Default::default()
        },
    )?;
    let Some(rule) = verb_rule else {
        return Err(format!(
            "unsupported approval decision: {} (expected approve, reject, or escalate)",
            body.raw_decision
        ));
    };
    Ok(ValidatedApprovalResolution {
        body,
        verb: rule.verb,
        actor_label,
    })
}

fn adjudicate_approval_disposition(
    policy: &S6ApprovalResolutionPolicyTable,
    validated: ValidatedApprovalResolution,
) -> Result<AdjudicatedApprovalResolution, String> {
    let is_agent_channel = matches!(validated.body.channel, ha_types::ApprovalChannel::Agent);
    let is_permission_approval = validated
        .body
        .snap
        .pending_approval
        .as_ref()
        .is_some_and(|a| a.kind == ApprovalKind::Permission);
    let has_blocked_capability = validated
        .body
        .snap
        .pending_approval
        .as_ref()
        .is_some_and(|a| a.blocked_capability.is_some());
    let is_human_authority = validated.body.channel.is_human_authority();
    let is_fake_provider = validated.body.is_fake_provider;

    let m_opt = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);
    let rule = appsdk_table_engine::find_rule(policy.disposition_rules, |r| {
        r.verb == validated.verb
            && m_opt(r.is_agent_channel, is_agent_channel)
            && m_opt(r.is_permission_approval, is_permission_approval)
            && m_opt(r.has_blocked_capability, has_blocked_capability)
            && m_opt(r.is_human_authority, is_human_authority)
            && m_opt(r.is_fake_provider, is_fake_provider)
    })
    .map_err(str::to_string)?
    .ok_or_else(|| "APPROVAL_RESOLUTION_DISPOSITION_TABLE missing rule".to_string())?;

    Ok(AdjudicatedApprovalResolution {
        validated,
        disposition: rule.disposition,
    })
}

fn synthesize_approval_execution_plan(
    _policy: &S6ApprovalResolutionPolicyTable,
    adjudicated: AdjudicatedApprovalResolution,
) -> Result<AdmittedApprovalResolutionPlan, String> {
    use serde_json::{json, Value};
    use std::collections::BTreeMap;

    let ValidatedApprovalResolution {
        body,
        actor_label,
        ..
    } = adjudicated.validated;
    let trimmed_note = body
        .note
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let trimmed_delivery_id = body
        .delivery_event_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    match adjudicated.disposition {
        ApprovalResolutionDisposition::EscalateChain => {
            let mut next_approval = body.snap.pending_approval.clone().ok_or_else(|| {
                "当前任务不存在待处理的审批请求，框架拒绝凭空补造审批".to_string()
            })?;
            let reason = trimmed_note
                .map(ToString::to_string)
                .or_else(|| {
                    let existing = next_approval.reason.trim();
                    (!existing.is_empty()).then(|| existing.to_string())
                })
                .ok_or_else(|| {
                    "升级审批缺少明确的审批原因（note），框架不自动填充默认文案".to_string()
                })?;
            next_approval.reason = reason.clone();
            let step = crate::fsm::resolve_next_approval_escalation(
                &next_approval.current_approver,
                &next_approval.escalation_chain,
                next_approval.blocked_capability.is_some(),
            )?;
            next_approval.current_approver = step.next_approver.clone();
            next_approval.requires_human = step.requires_human;

            let mut m = BTreeMap::new();
            m.insert("reason".into(), Value::String(reason.clone()));
            m.insert(
                "proxyAgent".into(),
                Value::String(next_approval.origin_initiator.clone()),
            );
            if let Ok(v) = serde_json::to_value(&next_approval) {
                m.insert("approval".into(), v);
            }
            Ok(AdmittedApprovalResolutionPlan::EscalateChain {
                next_approval,
                reason,
                actor_label,
                blocked_event_data: m,
                requires_human: step.requires_human,
                wake_internal_approver: step.wake_internal_approver,
            })
        }
        ApprovalResolutionDisposition::RejectPermissionResume => {
            let deny_note = body
                .note
                .as_deref()
                .filter(|n| !n.trim().is_empty())
                .map(|n| format!("权限申请被 {actor_label} 拒绝（仅拒绝本次越权申请，任务继续执行）：{n}"))
                .unwrap_or_else(|| {
                    format!("权限申请被 {actor_label} 拒绝（请改用工作区内合规方案继续执行）")
                });
            let mut rm = BTreeMap::new();
            rm.insert("decision".into(), Value::String("rejected".into()));
            rm.insert("actor".into(), Value::String(actor_label.clone()));
            rm.insert("note".into(), Value::String(deny_note.clone()));
            let executor_handoff = body.snap.agent_key.as_deref().and_then(|exec_key| {
                let cur_owner = body.snap.current_owner.as_deref().unwrap_or("");
                (!exec_key.trim().is_empty() && cur_owner != exec_key).then(|| {
                    ApprovalExecutorHandoffPlan {
                        from_owner: if cur_owner.is_empty() {
                            actor_label.clone()
                        } else {
                            cur_owner.to_string()
                        },
                        to_executor: exec_key.to_string(),
                        reason: "approval_rejected_continue",
                        note: deny_note.clone(),
                    }
                })
            });
            Ok(AdmittedApprovalResolutionPlan::RejectPermissionResume {
                deny_note,
                resolved_event_data: rm,
                executor_handoff,
            })
        }
        ApprovalResolutionDisposition::RejectAndCloseTask => {
            let reject_reason = body
                .note
                .as_deref()
                .filter(|n| !n.trim().is_empty())
                .map(|n| format!("审批被 {actor_label} 明确拒绝：{n}"))
                .unwrap_or_else(|| format!("审批被 {actor_label} 明确拒绝，任务执行失败并关闭"));
            let mut rm = BTreeMap::new();
            rm.insert("decision".into(), Value::String("rejected".into()));
            rm.insert("actor".into(), Value::String(actor_label));
            rm.insert(
                "channel".into(),
                serde_json::to_value(body.channel).unwrap_or_else(|_| Value::String("agent".into())),
            );
            rm.insert("note".into(), Value::String(reject_reason.clone()));
            if let Some(eid) = trimmed_delivery_id {
                rm.insert("deliveryEventId".into(), Value::String(eid.to_string()));
            }
            Ok(AdmittedApprovalResolutionPlan::RejectAndCloseTask {
                reject_reason,
                resolved_event_data: rm,
            })
        }
        ApprovalResolutionDisposition::RefuseAgentCapabilityHandoverToHuman => {
            let mut next = body
                .snap
                .pending_approval
                .clone()
                .ok_or_else(|| "capability refusals require a pending approval".to_string())?;
            let cap = next
                .blocked_capability
                .ok_or_else(|| "capability refusal requires blocked_capability".to_string())?;
            next.current_approver = "human".to_string();
            next.requires_human = true;
            next.blocked_capability = Some(cap);
            let refusal_notice = format!(
                "[系统 · 审批能力拒绝通知] {actor_label} 的 `approval.approve` 未授予 {cap:?} 能力，                 本次请示已移交人类审批队列，人类尚未处理，不要把它当作人类放行。\n{}\n                 请不要再重试该删除命令；保留目标目录，在收口说明中登记为待人类清理。其余工作继续推进。",
                cap.agent_approval_limitation()
            );
            let mut m = BTreeMap::new();
            m.insert("reason".into(), Value::String(next.reason.clone()));
            m.insert("executorDirective".into(), Value::String(refusal_notice));
            m.insert("question".into(), Value::String(next.reason.clone()));
            m.insert("proxyAgent".into(), Value::String("human".into()));
            m.insert(
                "approvalRefusedReason".into(),
                Value::String(cap.agent_approval_limitation().to_string()),
            );
            if let Ok(v) = serde_json::to_value(&next) {
                m.insert("approval".into(), v);
            }
            Ok(AdmittedApprovalResolutionPlan::RefuseAgentCapabilityHandoverToHuman {
                capability: cap,
                blocked_event_data: m,
            })
        }
        ApprovalResolutionDisposition::ApproveAutoCompleteFakeProvider
        | ApprovalResolutionDisposition::ApproveAndResumeExecution => {
            let capability = body
                .snap
                .pending_approval
                .as_ref()
                .and_then(|p| p.blocked_capability);
            let mut approve_note = body
                .note
                .as_deref()
                .filter(|n| !n.trim().is_empty())
                .map(ToString::to_string)
                .unwrap_or_else(|| format!("已由 {actor_label} 审批通过，继续执行"));
            if let Some(cap) = capability {
                approve_note = format!("{approve_note}\n{}", cap.human_resolution_directive());
            }
            let mut am = BTreeMap::new();
            am.insert("decision".into(), Value::String("approved".into()));
            am.insert("actor".into(), Value::String(actor_label.clone()));
            am.insert(
                "channel".into(),
                serde_json::to_value(body.channel).unwrap_or_else(|_| Value::String("agent".into())),
            );
            am.insert("grantedDeletion".into(), Value::Bool(false));
            am.insert("note".into(), Value::String(approve_note.clone()));
            if let Some(eid) = trimmed_delivery_id {
                am.insert("deliveryEventId".into(), Value::String(eid.to_string()));
            }
            let granted_outside_path = body
                .snap
                .pending_approval
                .as_ref()
                .and_then(|p| crate::tool_ops::extract_outside_workspace_path(&p.reason));
            if let Some(ref gp) = granted_outside_path {
                am.insert("grantedPaths".into(), json!([gp]));
            }
            let is_human_channel = matches!(body.channel, ha_types::ApprovalChannel::Human);
            let approve_source = if is_human_channel {
                "answer"
            } else {
                "approval_approved"
            };
            let human_raw_note = if is_human_channel {
                trimmed_note.map(ToString::to_string)
            } else {
                None
            };
            let is_fake = matches!(
                adjudicated.disposition,
                ApprovalResolutionDisposition::ApproveAutoCompleteFakeProvider
            );
            let auto_complete_fake_summary =
                is_fake.then(|| format!("审批通过后已完成任务：{approve_note}"));
            let executor_handoff = if is_fake {
                None
            } else {
                body.snap.agent_key.as_deref().and_then(|exec_key| {
                    let cur_owner = body.snap.current_owner.as_deref().unwrap_or("");
                    (!exec_key.trim().is_empty()
                        && cur_owner != exec_key
                        && ConsoleAgentRole::from_agent_key(exec_key) == ConsoleAgentRole::Implicit)
                        .then(|| ApprovalExecutorHandoffPlan {
                            from_owner: if cur_owner.is_empty() {
                                actor_label.clone()
                            } else {
                                cur_owner.to_string()
                            },
                            to_executor: exec_key.to_string(),
                            reason: "approval_approved_return_to_executor",
                            note: approve_note.clone(),
                        })
                })
            };
            Ok(AdmittedApprovalResolutionPlan::ApproveExecution {
                actor_label,
                approve_note,
                approve_source,
                human_raw_note,
                granted_outside_path,
                resolved_event_data: am,
                auto_complete_fake_summary,
                executor_handoff,
            })
        }
    }
}

/// Single authoritative S6 approval resolution planning chip (`S6ApprovalResolutionPlan`).
#[compile_chips(typed)]
pub fn s6_approval_resolution_plan() -> impl CompositeChip<
    S6ApprovalResolutionPolicyTable,
    ApprovalResolutionRequest,
    AdmittedApprovalResolutionPlan,
> {
    StaticChain::bind_chips(
        "S6ApprovalResolutionPlan",
        "approval_resolution_request",
        "admitted_approval_resolution_plan",
        [
            Chip::new(
                "ValidateApprovalDecisionAndFsm",
                "approval_resolution_request",
                "validated_approval_resolution",
                Effect::Pure,
                validate_approval_decision_and_fsm,
            ),
            Chip::new(
                "AdjudicateApprovalDisposition",
                "validated_approval_resolution",
                "adjudicated_approval_resolution",
                Effect::Pure,
                adjudicate_approval_disposition,
            ),
            Chip::new(
                "SynthesizeApprovalExecutionPlan",
                "adjudicated_approval_resolution",
                "admitted_approval_resolution_plan",
                Effect::Pure,
                synthesize_approval_execution_plan,
            ),
        ],
    )
}

/// Sorts inbox items in canonical presentation and claim order:
/// Status (`Queued` -> `Claimed` -> `Done` -> `Dismissed`), then Priority (`P0`..`P3`),
/// then Category (`Resource` -> `Approval` -> `Task` -> `Memory` -> `Watchdog`), then `created_at`.
pub fn sort_inbox_items(items: &mut [ha_types::AgentInboxItem]) {
    use ha_types::{InboxCategory, InboxItemStatus};
    items.sort_by(|a, b| {
        let status_rank = |s: InboxItemStatus| match s {
            InboxItemStatus::Queued => 0u8,
            InboxItemStatus::Claimed => 1,
            InboxItemStatus::Done => 2,
            InboxItemStatus::Dismissed => 3,
        };
        let cat_rank = |c: InboxCategory| match c {
            InboxCategory::Resource => 0u8,
            InboxCategory::Approval => 1,
            InboxCategory::Task => 2,
            InboxCategory::Memory => 3,
            InboxCategory::Watchdog => 4,
        };
        status_rank(a.status)
            .cmp(&status_rank(b.status))
            .then_with(|| a.priority.rank().cmp(&b.priority.rank()))
            .then_with(|| cat_rank(a.category).cmp(&cat_rank(b.category)))
            .then_with(|| a.created_at.cmp(&b.created_at))
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use ha_types::{
        default_explicit_agent_for_project, default_implicit_agent_for_project, TaskStage,
        TaskStatus, DEFAULT_CEO_AGENT_KEY,
    };

    #[test]
    fn sorts_queued_p0_resource_ahead_of_claimed_and_lower_priority() {
        use ha_types::{AgentInboxItem, InboxCategory, InboxItemStatus, InboxPriority};
        let mk = |id: &str, status: InboxItemStatus, priority: InboxPriority, category: InboxCategory| AgentInboxItem {
            id: id.into(),
            target_agent_key: "proj:explicit".into(),
            project_id: Some("proj".into()),
            category,
            priority,
            status,
            title: id.into(),
            summary: String::new(),
            source: "test".into(),
            dedupe_key: None,
            ref_task_id: None,
            ref_ticket_id: None,
            claimed_by_task_id: None,
            claimed_at: None,
            created_at: "2026-12-09T00:00:00Z".into(),
            updated_at: "2026-12-09T00:00:00Z".into(),
        };
        let mut items = vec![
            mk("done-p0", InboxItemStatus::Done, InboxPriority::P0, InboxCategory::Resource),
            mk("q-p2", InboxItemStatus::Queued, InboxPriority::P2, InboxCategory::Task),
            mk("q-p0-watch", InboxItemStatus::Queued, InboxPriority::P0, InboxCategory::Watchdog),
            mk("q-p0-res", InboxItemStatus::Queued, InboxPriority::P0, InboxCategory::Resource),
        ];
        sort_inbox_items(&mut items);
        let ids: Vec<&str> = items.iter().map(|i| i.id.as_str()).collect();
        assert_eq!(ids, vec!["q-p0-res", "q-p0-watch", "q-p2", "done-p0"]);
    }

    fn sample_task(project_id: &str, agent_key: &str, status: TaskStatus) -> TaskSnapshot {
        let stage = if status == TaskStatus::Succeeded {
            TaskStage::Closed
        } else {
            TaskStage::Executing
        };
        serde_json::from_value(serde_json::json!({
            "taskId": "task-s6-0001",
            "title": "S6 test task",
            "directive": "Execute task",
            "projectId": project_id,
            "creatorId": default_explicit_agent_for_project(project_id),
            "agentKey": agent_key,
            "currentOwner": agent_key,
            "ownerEpoch": 1,
            "taskCategory": "standard",
            "taskKind": "debug",
            "status": status,
            "stage": stage,
            "turnCount": 1,
            "createdAt": "2026-12-15T00:00:00Z",
            "updatedAt": "2026-12-15T00:00:00Z"
        }))
        .unwrap()
    }

    fn run_triage_test(
        task: &TaskSnapshot,
        kind: ApprovalKind,
        requested_by: &str,
        options: &[String],
        capability: Option<BlockedCapability>,
        agent_only: bool,
        raw_approver: &str,
        chain_override: Option<Result<EscalationChainFacts, String>>,
    ) -> Result<AdmittedEscalationTriage, String> {
        let proj = task.project_id.as_deref().unwrap_or("proj-a");
        let explicit = default_explicit_agent_for_project(proj);
        let resolved_chain = chain_override.unwrap_or_else(|| {
            Ok(EscalationChainFacts {
                chain: vec![requested_by.into(), explicit.clone(), "human".into()],
                origin_initiator: explicit,
                raw_approver: raw_approver.into(),
            })
        });
        let ctx = EscalationTriageContext {
            task,
            resolved_chain,
            approval_id: "apr-test0001",
            created_at: "2026-12-15T00:00:00Z",
        };
        let req = EscalationTriageRequest {
            kind,
            reason: "Need explicit decision",
            options,
            requested_by,
            multi_select: false,
            capability,
            agent_only,
        };
        s6_escalation_triage().run(&ctx, req)
    }

    #[test]
    fn inspect_and_port_wiring_match_for_all_s6_chips() {
        let triage_insp = s6_escalation_triage().inspect();
        assert_eq!(
            triage_insp.execution.iter().map(|s| s.chip.as_str()).collect::<Vec<_>>(),
            [
                "ValidateEscalationTransition",
                "ResolveApproverAndOptions",
                "BuildPendingApprovalPlan",
            ]
        );
        pipeline_runtime::graph_topology(&triage_insp.graph).unwrap();
        assert_eq!(triage_insp.graph.id, "S6EscalationTriage");

        let inbox_insp = s6_inbox_intake().inspect();
        assert_eq!(
            inbox_insp.execution.iter().map(|s| s.chip.as_str()).collect::<Vec<_>>(),
            ["ValidateInboxTarget", "AdjudicateInboxIntake"]
        );
        pipeline_runtime::graph_topology(&inbox_insp.graph).unwrap();
        assert_eq!(inbox_insp.graph.id, "S6InboxIntake");
    }

    #[test]
    fn implicit_agent_never_requires_human_without_human_only_capability() {
        let imp = default_implicit_agent_for_project("proj-a");
        let exp = default_explicit_agent_for_project("proj-a");
        let task = sample_task("proj-a", &imp, TaskStatus::Running);

        for (kind, agent_only, raw_approver) in [
            (ApprovalKind::Permission, false, exp.as_str()),
            (ApprovalKind::Feedback, false, exp.as_str()),
            (ApprovalKind::Feedback, true, exp.as_str()),
            (ApprovalKind::Feedback, true, "human"),
        ] {
            let admitted = run_triage_test(&task, kind, &imp, &vec![], None, agent_only, raw_approver, None)
                .unwrap();
            assert!(!admitted.requires_human, "implicit agent must not escalate to human");
            assert!(!admitted.approval.requires_human);
            assert_eq!(admitted.current_approver, exp);
            assert_eq!(admitted.event_kind, "task.blocked");
            assert!(admitted.notify_internal_approver);
            assert!(!admitted.notify_human_permission_owner);
            assert!(
                admitted.normalized_options.is_empty(),
                "zero fabricated default options allowed"
            );
        }
    }

    #[test]
    fn explicit_ask_user_vs_ask_agent_and_zero_fabricated_options() {
        let exp = default_explicit_agent_for_project("proj-a");
        let task = sample_task("proj-a", &exp, TaskStatus::Running);

        // Explicit ask.user (agent_only=false) -> human + task.waiting + pass-through options only
        let ask_user = run_triage_test(&task, ApprovalKind::Feedback, &exp, &vec!["  Proceed  ".into(), "".into(), "Proceed".into(), "Abort".into()], None, false, "human", None)
            .unwrap();
        assert!(ask_user.requires_human);
        assert_eq!(ask_user.current_approver, "human");
        assert_eq!(ask_user.event_kind, "task.waiting");
        assert!(!ask_user.notify_internal_approver);
        assert_eq!(ask_user.normalized_options, vec!["Proceed", "Abort"]);

        // Explicit ask.user with empty options must keep empty options (zero fabrication)
        let ask_user_no_opts = run_triage_test(&task, ApprovalKind::Feedback, &exp, &vec!["  ".into()], None, false, "human", None)
            .unwrap();
        assert!(ask_user_no_opts.normalized_options.is_empty());

        // Explicit ask.agent (agent_only=true) -> global:ceo, requires_human = false
        let ask_agent = run_triage_test(&task, ApprovalKind::Feedback, &exp, &vec![], None, true, "human", None)
            .unwrap();
        assert!(!ask_agent.requires_human);
        assert_eq!(ask_agent.current_approver, DEFAULT_CEO_AGENT_KEY);
        assert_eq!(ask_agent.event_kind, "task.blocked");
        assert!(ask_agent.notify_internal_approver);
    }

    #[test]
    fn capability_escalation_routes_directly_to_human_even_for_implicit() {
        let imp = default_implicit_agent_for_project("proj-a");
        let exp = default_explicit_agent_for_project("proj-a");
        let task = sample_task("proj-a", &imp, TaskStatus::Running);

        let admitted = run_triage_test(&task, ApprovalKind::Permission, &imp, &vec![], Some(BlockedCapability::BulkDelete), false, &exp, None)
            .unwrap();
        assert!(admitted.requires_human);
        assert_eq!(admitted.current_approver, "human");
        assert_eq!(admitted.event_kind, "task.blocked");
        assert_eq!(
            admitted.approval.blocked_capability,
            Some(BlockedCapability::BulkDelete)
        );
        assert!(!admitted.notify_internal_approver);
        assert!(!admitted.notify_human_permission_owner);
    }

    #[test]
    fn closed_task_and_missing_responsibility_facts_fail_closed() {
        let exp = default_explicit_agent_for_project("proj-a");
        let closed_task = sample_task("proj-a", &exp, TaskStatus::Succeeded);
        let closed_err = run_triage_test(
            &closed_task,
            ApprovalKind::Feedback,
            &exp,
            &[],
            None,
            false,
            "human",
            Some(Err("should not reach step 2".into())),
        )
        .unwrap_err();
        assert!(!closed_err.contains("should not reach step 2"), "{closed_err}");

        let running_task = sample_task("proj-a", &exp, TaskStatus::Running);
        let missing_chain_err = run_triage_test(
            &running_task,
            ApprovalKind::Feedback,
            &exp,
            &[],
            None,
            false,
            "human",
            Some(Err("缺少持久化责任归属事实".into())),
        )
        .unwrap_err();
        assert!(
            missing_chain_err.contains("缺少持久化责任归属事实"),
            "{missing_chain_err}"
        );
    }

    #[test]
    fn inbox_intake_chip_adjudicates_dedupe_priority_and_rejects_invalid_targets() {
        let new_item = s6_inbox_intake()
            .run(
                &DEFAULT_S6_INBOX_INTAKE_POLICY_TABLE,
                InboxIntakeRequest {
                    target_agent_key: Box::new(" proj-a:explicit ".into()),
                    project_id: Some(Box::new(" proj-a ".into())),
                    category: InboxCategory::Approval,
                    priority: InboxPriority::P0,
                    title: Box::new(" Triage approval ".into()),
                    summary: Box::new(" details ".into()),
                    source: Box::new(" escalation ".into()),
                    dedupe_key: Some(Box::new(" apr:1 ".into())),
                    ref_task_id: Some(Box::new(" task-1 ".into())),
                    ref_ticket_id: None,
                    existing_active_match: None,
                },
            )
            .unwrap();
        assert_eq!(new_item.action, InboxIntakeAction::CreateNew);
        assert_eq!(new_item.target_agent_key, "proj-a:explicit");
        assert_eq!(new_item.dedupe_key.as_deref(), Some("apr:1"));

        // Active match with lower existing priority -> upgrade priority
        let upgrade = s6_inbox_intake()
            .run(
                &DEFAULT_S6_INBOX_INTAKE_POLICY_TABLE,
                InboxIntakeRequest {
                    target_agent_key: Box::new("proj-a:explicit".into()),
                    project_id: Some(Box::new("proj-a".into())),
                    category: InboxCategory::Approval,
                    priority: InboxPriority::P0,
                    title: Box::new("Triage approval".into()),
                    summary: Box::new("urgent".into()),
                    source: Box::new("escalation".into()),
                    dedupe_key: Some(Box::new("apr:1".into())),
                    ref_task_id: None,
                    ref_ticket_id: None,
                    existing_active_match: Some(ExistingInboxMatch {
                        item_id: "ibx-1".into(),
                        status: InboxItemStatus::Queued,
                        priority: InboxPriority::P2,
                    }),
                },
            )
            .unwrap();
        assert_eq!(
            upgrade.action,
            InboxIntakeAction::UpdateExistingActive {
                existing_id: "ibx-1".into(),
                upgrade_priority: true,
            }
        );

        // Terminal match does NOT trigger update -> creates new
        let after_done = s6_inbox_intake()
            .run(
                &DEFAULT_S6_INBOX_INTAKE_POLICY_TABLE,
                InboxIntakeRequest {
                    target_agent_key: Box::new("proj-a:explicit".into()),
                    project_id: Some(Box::new("proj-a".into())),
                    category: InboxCategory::Task,
                    priority: InboxPriority::P1,
                    title: Box::new("New cycle".into()),
                    summary: Box::new("fresh".into()),
                    source: Box::new("swarm".into()),
                    dedupe_key: Some(Box::new("apr:1".into())),
                    ref_task_id: None,
                    ref_ticket_id: None,
                    existing_active_match: Some(ExistingInboxMatch {
                        item_id: "ibx-done".into(),
                        status: InboxItemStatus::Done,
                        priority: InboxPriority::P0,
                    }),
                },
            )
            .unwrap();
        assert_eq!(after_done.action, InboxIntakeAction::CreateNew);

        // Human target rejected fail-closed
        let human_err = s6_inbox_intake()
            .run(
                &DEFAULT_S6_INBOX_INTAKE_POLICY_TABLE,
                InboxIntakeRequest {
                    target_agent_key: Box::new("human".into()),
                    project_id: None,
                    category: InboxCategory::Approval,
                    priority: InboxPriority::P0,
                    title: Box::new("Invalid".into()),
                    summary: Box::new("human belongs in PendingApproval".into()),
                    source: Box::new("escalation".into()),
                    dedupe_key: None,
                    ref_task_id: None,
                    ref_ticket_id: None,
                    existing_active_match: None,
                },
            )
            .unwrap_err();
        assert!(human_err.contains("not human"), "{human_err}");
    }

    #[test]
    fn chat_intake_route_chip_wiring_and_dispatch_decisions() {
        let insp = s6_chat_intake_route().inspect();
        assert_eq!(insp.graph.id, "S6ChatIntakeRoute");
        assert_eq!(
            insp.execution
                .iter()
                .map(|s| s.chip.as_str())
                .collect::<Vec<_>>(),
            ["ValidateChatIntakeInput", "AdjudicateChatIntakeDispatch"]
        );
        pipeline_runtime::graph_topology(&insp.graph).unwrap();

        let exp = default_explicit_agent_for_project("proj-a");
        let imp = default_implicit_agent_for_project("proj-a");

        let empty_ctx = ChatIntakeContext::default();
        let exp_str = exp.as_str();
        let base_req = |text: &'static str| ChatIntakeRouteRequest {
            text,
            raw_agent_key: Some(exp_str),
            provider_id: Some("  prov-1 "),
            delivery_event_id: Some("  ev-1 "),
        };

        // 1. Slash command parsing & busy /compact rejection
        let slash_new = s6_chat_intake_route()
            .run(&empty_ctx, base_req("/new  新会话 "))
            .unwrap();
        assert_eq!(
            slash_new.dispatch,
            ChatIntakeDispatchKind::SlashCommand {
                kind: ChatSlashCommandKind::New,
                command: "new".into(),
                args: "新会话".into(),
            }
        );
        assert_eq!(slash_new.chosen_provider.as_deref(), Some("prov-1"));
        assert_eq!(slash_new.delivery_event_id.as_deref(), Some("ev-1"));

        // Unix filesystem path is NOT mistaken for a slash command, and idle project Explicit
        // short-circuits directly to DirectLocalDispatch via CHAT_INTAKE_UNSTEERED_ROUTE_TABLE.
        let unix_path = s6_chat_intake_route()
            .run(&empty_ctx, base_req("/Volumes/extension/code/humanagent"))
            .unwrap();
        assert_eq!(
            unix_path.dispatch,
            ChatIntakeDispatchKind::DirectLocalDispatch {
                title: ha_types::PENDING_REQUIREMENT_TITLE.into()
            }
        );
        // Cross-project CEO still routes through ClassifyNewOrSteer even when idle.
        let ceo_idle = s6_chat_intake_route()
            .run(
                &empty_ctx,
                ChatIntakeRouteRequest {
                    raw_agent_key: Some(ha_types::DEFAULT_CEO_AGENT_KEY),
                    ..base_req("/Volumes/extension/code/humanagent")
                },
            )
            .unwrap();
        assert_eq!(ceo_idle.dispatch, ChatIntakeDispatchKind::ClassifyNewOrSteer);

        // /compact rejected when an active human-origin Explicit turn is running
        let mut active_human = sample_task("proj-a", &exp, TaskStatus::Running);
        active_human.last_input_is_human_origin = true;
        let compact_busy = s6_chat_intake_route()
            .run(
                &ChatIntakeContext {
                    active_tasks: vec![active_human.clone()],
                    ..Default::default()
                },
                base_req("/compact"),
            )
            .unwrap_err();
        assert!(compact_busy.contains("/compact"), "{compact_busy}");

        // 2. Control-plane preemption: background turn yields (PreemptActiveBackground),
        //    so even mode="queue" does NOT enqueue behind a background turn; whereas human turn serializes.
        let mut active_bg = sample_task("proj-a", &exp, TaskStatus::Running);
        active_bg.task_id = "task-bg".into();
        active_bg.last_input_is_human_origin = false;
        let mut active_imp = sample_task("proj-a", &imp, TaskStatus::Running);
        active_imp.task_id = "task-imp".into();
        active_imp.current_owner = Some(exp.clone());
        active_imp.last_input_is_human_origin = true;

        let preempted = s6_chat_intake_route()
            .run(
                &ChatIntakeContext {
                    active_tasks: vec![active_bg, active_imp.clone()],
                    agent_live_tasks: vec![active_imp],
                    mode: Some("queue".into()),
                    ..Default::default()
                },
                ChatIntakeRouteRequest {
                    raw_agent_key: Some("proj-a:interaction"),
                    ..base_req("立即处理")
                },
            )
            .unwrap();
        assert_eq!(preempted.agent.canonical, "proj-a:explicit");
        assert_eq!(
            preempted.preemption,
            ChatPreemptionDisposition::PreemptActiveBackground
        );
        assert_eq!(
            preempted.dispatch,
            ChatIntakeDispatchKind::DirectLocalDispatch {
                title: ha_types::PENDING_REQUIREMENT_TITLE.into()
            }
        );

        let queued = s6_chat_intake_route()
            .run(
                &ChatIntakeContext {
                    active_tasks: vec![active_human.clone()],
                    mode: Some("queue".into()),
                    ..Default::default()
                },
                base_req("排队任务"),
            )
            .unwrap();
        assert_eq!(queued.preemption, ChatPreemptionDisposition::SerializeWait);
        assert_eq!(
            queued.dispatch,
            ChatIntakeDispatchKind::Enqueue { task_id: None }
        );

        // 3. Waiting-on-human resumption & Permission rejection
        let mut waiting_human = sample_task("proj-a", &exp, TaskStatus::Waiting);
        waiting_human.task_id = "task-wait".into();
        waiting_human.pending_approval = Some(PendingApproval {
            approval_id: "apr-1".into(),
            kind: ApprovalKind::Feedback,
            reason: "Proceed?".into(),
            requested_by: exp.clone(),
            origin_initiator: exp.clone(),
            current_approver: "human".into(),
            escalation_chain: vec![exp.clone(), "human".into()],
            requires_human: true,
            blocked_capability: None,
            created_at: "2026-12-15T00:00:00Z".into(),
        });
        let resumed = s6_chat_intake_route()
            .run(
                &ChatIntakeContext {
                    target_task: Some(waiting_human.clone()),
                    target_task_id: Some("task-wait".into()),
                    target_task_belongs_to_agent_project: true,
                    ..Default::default()
                },
                base_req("继续"),
            )
            .unwrap();
        assert_eq!(
            resumed.dispatch,
            ChatIntakeDispatchKind::ResumeWaiting {
                waiting_task_id: "task-wait".into()
            }
        );

        let mut waiting_perm = waiting_human;
        waiting_perm.pending_approval.as_mut().unwrap().kind = ApprovalKind::Permission;
        let perm_err = s6_chat_intake_route()
            .run(
                &ChatIntakeContext {
                    target_task: Some(waiting_perm),
                    target_task_id: Some("task-wait".into()),
                    target_task_belongs_to_agent_project: true,
                    ..Default::default()
                },
                base_req("批准"),
            )
            .unwrap_err();
        assert!(perm_err.contains("权限申请"), "{perm_err}");

        // 4. Active-task steer & replay cutoff bypass
        let steered = s6_chat_intake_route()
            .run(
                &ChatIntakeContext {
                    agent_live_tasks: vec![active_human],
                    mode: Some("steer".into()),
                    ..Default::default()
                },
                base_req("调整方案"),
            )
            .unwrap();
        assert_eq!(
            steered.dispatch,
            ChatIntakeDispatchKind::SteerTask {
                task_id: "task-s6-0001".into()
            }
        );

        let replay_explicit = s6_chat_intake_route()
            .run(
                &ChatIntakeContext {
                    is_replay_cutoff: true,
                    ..Default::default()
                },
                base_req("/clear"),
            )
            .unwrap();
        assert_eq!(
            replay_explicit.dispatch,
            ChatIntakeDispatchKind::DirectLocalDispatch {
                title: ha_types::PENDING_REQUIREMENT_TITLE.into()
            }
        );

        let replay_ceo = s6_chat_intake_route()
            .run(
                &ChatIntakeContext {
                    is_replay_cutoff: true,
                    ..Default::default()
                },
                ChatIntakeRouteRequest {
                    raw_agent_key: Some(ha_types::DEFAULT_CEO_AGENT_KEY),
                    ..base_req("梳理全局项目进度")
                },
            )
            .unwrap();
        assert_eq!(replay_ceo.dispatch, ChatIntakeDispatchKind::ClassifyNewOrSteer);

        // 5. Internal role (:implicit) rejected at chat intake boundary
        let bad_agent = s6_chat_intake_route()
            .run(
                &empty_ctx,
                ChatIntakeRouteRequest {
                    raw_agent_key: Some(imp.as_str()),
                    ..base_req("hi")
                },
            )
            .unwrap_err();
        assert!(bad_agent.contains("角色入口红线"), "{bad_agent}");
    }

    #[test]
    fn s6_intake_concurrency_admission_covers_all_table_rows() {
        for has_active in [false, true] {
            for is_steer in [false, true] {
                assert_eq!(
                    evaluate_intake_concurrency_admission(IntakeConcurrencyRequest {
                        is_slash_or_replay: true,
                        has_same_agent_active_intake: has_active,
                        requested_mode_is_steer: is_steer,
                    })
                    .unwrap(),
                    IntakeConcurrencyAction::AllowWithoutIntakeSlot
                );
            }
        }
        assert_eq!(
            evaluate_intake_concurrency_admission(IntakeConcurrencyRequest {
                is_slash_or_replay: false,
                has_same_agent_active_intake: false,
                requested_mode_is_steer: false,
            })
            .unwrap(),
            IntakeConcurrencyAction::AcquireExclusiveIntakeSlot
        );
        assert_eq!(
            evaluate_intake_concurrency_admission(IntakeConcurrencyRequest {
                is_slash_or_replay: false,
                has_same_agent_active_intake: true,
                requested_mode_is_steer: true,
            })
            .unwrap(),
            IntakeConcurrencyAction::SupersedeExistingIntakesAndAcquire
        );
        assert_eq!(
            evaluate_intake_concurrency_admission(IntakeConcurrencyRequest {
                is_slash_or_replay: false,
                has_same_agent_active_intake: true,
                requested_mode_is_steer: false,
            })
            .unwrap(),
            IntakeConcurrencyAction::EnqueueFifoBehindActiveIntake
        );
    }

    #[test]
    fn approval_resolution_disposition_table_is_complete_and_unambiguous_over_all_96_states() {
        let insp = s6_approval_resolution_plan().inspect();
        assert_eq!(
            insp.execution.iter().map(|s| s.chip.as_str()).collect::<Vec<_>>(),
            [
                "ValidateApprovalDecisionAndFsm",
                "AdjudicateApprovalDisposition",
                "SynthesizeApprovalExecutionPlan",
            ]
        );
        pipeline_runtime::graph_topology(&insp.graph).unwrap();
        assert_eq!(std::mem::size_of::<ApprovalResolutionRequest>(), 8);

        let m_opt = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);
        for verb in [
            ApprovalDecisionVerb::Escalate,
            ApprovalDecisionVerb::Reject,
            ApprovalDecisionVerb::Approve,
        ] {
            for is_agent in [false, true] {
                for is_perm in [false, true] {
                    for has_cap in [false, true] {
                        for is_human in [false, true] {
                            for is_fake in [false, true] {
                                let matched = appsdk_table_engine::find_rule(
                                    APPROVAL_RESOLUTION_DISPOSITION_TABLE,
                                    |r| {
                                        r.verb == verb
                                            && m_opt(r.is_agent_channel, is_agent)
                                            && m_opt(r.is_permission_approval, is_perm)
                                            && m_opt(r.has_blocked_capability, has_cap)
                                            && m_opt(r.is_human_authority, is_human)
                                            && m_opt(r.is_fake_provider, is_fake)
                                    },
                                )
                                .expect("APPROVAL_RESOLUTION_DISPOSITION_TABLE must have zero ambiguity");
                                assert!(
                                    matched.is_some(),
                                    "missing disposition rule for ({verb:?}, agent={is_agent}, perm={is_perm}, cap={has_cap}, human={is_human}, fake={is_fake})"
                                );
                            }
                        }
                    }
                }
            }
        }
    }
}
