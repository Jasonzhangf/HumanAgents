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

use crate::chip::{Chain2, Chain3, ChipEffect, ChipStepMeta, Composite, TypedChip};
use crate::escalation_op::{normalize_approval_options, resolve_escalation_approver_decision};
use crate::fsm::{
    evaluate_task_transition, is_inbox_active, lookup_approval_kind_event, TaskOp, TaskOpContext,
};
use ha_types::{
    AdmittedEscalationTriage, AdmittedInboxIntake, ApprovalKind, BlockedCapability,
    ConsoleAgentRole, EscalationTargetRef, InboxCategory, InboxIntakeAction, InboxItemStatus,
    InboxPriority, PendingApproval, ProjectScopeId, TaskSnapshot,
};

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

/// Raw request entering `S6_ESCALATION_TRIAGE`.
#[derive(Debug, Clone)]
pub struct EscalationTriageRequest {
    pub task: TaskSnapshot,
    pub kind: ApprovalKind,
    pub reason: String,
    pub options: Vec<String>,
    pub requested_by: String,
    pub multi_select: bool,
    pub capability: Option<BlockedCapability>,
    pub agent_only: bool,
    pub resolved_chain: Result<EscalationChainFacts, String>,
    pub approval_id: String,
    pub created_at: String,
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

/// Step 1 (`S6_ESCALATION_TRIAGE`): validates task target, non-empty requester/reason,
/// and TaskFSM `AskUser` / `AskAgent` transition when no `BlockedCapability` overrides it.
pub struct ValidateEscalationTransition;

impl TypedChip<(), EscalationTriageRequest, ValidatedEscalationTransition, String>
    for ValidateEscalationTransition
{
    fn run(
        &self,
        _: &(),
        req: EscalationTriageRequest,
    ) -> Result<ValidatedEscalationTransition, String> {
        let project = ProjectScopeId::parse_optional(req.task.project_id.as_deref());
        let target = EscalationTargetRef::new(&req.task.task_id, project)?;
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
                &req.task,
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
            reason: req.reason,
            options: req.options,
            requested_by: requested_by.to_string(),
            requester_role,
            multi_select: req.multi_select,
            capability: req.capability,
            agent_only: req.agent_only,
            resolved_chain: req.resolved_chain,
            approval_id: req.approval_id,
            created_at: req.created_at,
        })
    }

    fn steps(&self) -> Vec<ChipStepMeta> {
        vec![ChipStepMeta::new(
            "ValidateEscalationTransition",
            "escalation_triage_request",
            "validated_escalation_transition",
            ChipEffect::Pure,
        )]
    }
}

/// Step 2 (`S6_ESCALATION_TRIAGE`): resolves approver & `requires_human` via
/// `ESCALATION_APPROVER_DECISION_TABLE`, pass-through `normalize_approval_options`, and
/// `lookup_approval_kind_event`.
pub struct ResolveApproverAndOptions;

impl TypedChip<(), ValidatedEscalationTransition, ResolvedApproverAndOptions, String>
    for ResolveApproverAndOptions
{
    fn run(
        &self,
        _: &(),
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

    fn steps(&self) -> Vec<ChipStepMeta> {
        vec![ChipStepMeta::new(
            "ResolveApproverAndOptions",
            "validated_escalation_transition",
            "resolved_approver_and_options",
            ChipEffect::Pure,
        )]
    }
}

/// Step 3 (`S6_ESCALATION_TRIAGE`): constructs the final `AdmittedEscalationTriage`
/// and `PendingApproval` payload with zero fabricated defaults.
pub struct BuildPendingApprovalPlan;

impl TypedChip<(), ResolvedApproverAndOptions, AdmittedEscalationTriage, String>
    for BuildPendingApprovalPlan
{
    fn run(
        &self,
        _: &(),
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

    fn steps(&self) -> Vec<ChipStepMeta> {
        vec![ChipStepMeta::new(
            "BuildPendingApprovalPlan",
            "resolved_approver_and_options",
            "admitted_escalation_triage",
            ChipEffect::Pure,
        )]
    }
}

pub type S6EscalationTriageChip = Composite<
    Chain3<
        ValidateEscalationTransition,
        ResolveApproverAndOptions,
        BuildPendingApprovalPlan,
        ValidatedEscalationTransition,
        ResolvedApproverAndOptions,
    >,
>;

/// Single authoritative S6 escalation triage chip.
pub static S6_ESCALATION_TRIAGE: S6EscalationTriageChip = Composite::new(
    "S6EscalationTriage",
    Chain3::new(
        ValidateEscalationTransition,
        ResolveApproverAndOptions,
        BuildPendingApprovalPlan,
    ),
);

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
    pub target_agent_key: String,
    pub project_id: Option<String>,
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
enum InboxIntakeDisposition {
    CreateNew,
    UpdateExistingAndUpgradePriority,
    UpdateExistingKeepPriority,
    RejectDedupeMismatch,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct InboxIntakeAdjudicationRow {
    has_dedupe_key: bool,
    has_active_match: bool,
    incoming_outranks_existing: Option<bool>,
    disposition: InboxIntakeDisposition,
}

// @table:decisions module=s6_escalation_intake object=InboxIntakeAdjudication
const INBOX_INTAKE_ADJUDICATION_TABLE: &[InboxIntakeAdjudicationRow] = &[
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

/// Step 1 (`S6_INBOX_INTAKE`): validates target agent key (rejects blank and `"human"`),
/// title, source, and parses optional `ProjectScopeId`.
pub struct ValidateInboxTarget;

impl TypedChip<(), InboxIntakeRequest, ValidatedInboxTarget, String> for ValidateInboxTarget {
    fn run(&self, _: &(), req: InboxIntakeRequest) -> Result<ValidatedInboxTarget, String> {
        let target_agent_key = req.target_agent_key.trim().to_string();
        if target_agent_key.is_empty() {
            return Err("targetAgentKey must not be empty".to_string());
        }
        if target_agent_key == "human" {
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
        let project = ProjectScopeId::parse_optional(req.project_id.as_deref());
        let trim_opt = |v: Option<String>| {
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

    fn steps(&self) -> Vec<ChipStepMeta> {
        vec![ChipStepMeta::new(
            "ValidateInboxTarget",
            "inbox_intake_request",
            "validated_inbox_target",
            ChipEffect::Pure,
        )]
    }
}

/// Step 2 (`S6_INBOX_INTAKE`): evaluates active-item dedupe and priority upgrade via
/// `INBOX_INTAKE_ADJUDICATION_TABLE` (`appsdk_table_engine::find_rule`).
pub struct AdjudicateInboxIntake;

impl TypedChip<(), ValidatedInboxTarget, AdmittedInboxIntake, String> for AdjudicateInboxIntake {
    fn run(&self, _: &(), validated: ValidatedInboxTarget) -> Result<AdmittedInboxIntake, String> {
        let has_dedupe_key = validated.dedupe_key.is_some();
        let active_match = validated
            .existing_active_match
            .as_ref()
            .filter(|m| is_inbox_active(m.status));
        let has_active_match = active_match.is_some();
        let incoming_outranks =
            active_match.is_some_and(|m| validated.priority.rank() < m.priority.rank());
        let m_opt = |opt: Option<bool>, actual: bool| opt.map_or(true, |v| v == actual);

        let row = appsdk_table_engine::find_rule(INBOX_INTAKE_ADJUDICATION_TABLE, |r| {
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

    fn steps(&self) -> Vec<ChipStepMeta> {
        vec![ChipStepMeta::new(
            "AdjudicateInboxIntake",
            "validated_inbox_target",
            "admitted_inbox_intake",
            ChipEffect::Pure,
        )]
    }
}

pub type S6InboxIntakeChip =
    Composite<Chain2<ValidateInboxTarget, AdjudicateInboxIntake, ValidatedInboxTarget>>;

/// Single authoritative S6 agent priority inbox intake chip.
pub static S6_INBOX_INTAKE: S6InboxIntakeChip = Composite::new(
    "S6InboxIntake",
    Chain2::new(ValidateInboxTarget, AdjudicateInboxIntake),
);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chip::{verify_port_wiring, CompositeChip};
    use ha_types::{
        default_explicit_agent_for_project, default_implicit_agent_for_project, TaskStage,
        TaskStatus, DEFAULT_CEO_AGENT_KEY,
    };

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

    fn base_req(
        task: TaskSnapshot,
        kind: ApprovalKind,
        requested_by: &str,
        options: Vec<String>,
        capability: Option<BlockedCapability>,
        agent_only: bool,
        raw_approver: &str,
    ) -> EscalationTriageRequest {
        let proj = task.project_id.as_deref().unwrap_or("proj-a");
        let explicit = default_explicit_agent_for_project(proj);
        EscalationTriageRequest {
            task,
            kind,
            reason: "Need explicit decision".into(),
            options,
            requested_by: requested_by.into(),
            multi_select: false,
            capability,
            agent_only,
            resolved_chain: Ok(EscalationChainFacts {
                chain: vec![requested_by.into(), explicit.clone(), "human".into()],
                origin_initiator: explicit,
                raw_approver: raw_approver.into(),
            }),
            approval_id: "apr-test0001".into(),
            created_at: "2026-12-15T00:00:00Z".into(),
        }
    }

    #[test]
    fn inspect_and_port_wiring_match_for_all_s6_chips() {
        let triage_steps = S6_ESCALATION_TRIAGE.inspect();
        assert_eq!(
            triage_steps.iter().map(|s| s.name).collect::<Vec<_>>(),
            [
                "ValidateEscalationTransition",
                "ResolveApproverAndOptions",
                "BuildPendingApprovalPlan",
            ]
        );
        verify_port_wiring(&triage_steps).unwrap();
        assert_eq!(S6_ESCALATION_TRIAGE.name(), "S6EscalationTriage");

        let inbox_steps = S6_INBOX_INTAKE.inspect();
        assert_eq!(
            inbox_steps.iter().map(|s| s.name).collect::<Vec<_>>(),
            ["ValidateInboxTarget", "AdjudicateInboxIntake"]
        );
        verify_port_wiring(&inbox_steps).unwrap();
        assert_eq!(S6_INBOX_INTAKE.name(), "S6InboxIntake");
    }

    #[test]
    fn dagpipe_graph_arcs_match_s6_chip_ports() {
        let graph: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../docs/dagpipe/graphs/s6-escalation-intake.graph.json"
        ))
        .unwrap();
        let nodes = graph["nodes"].as_array().unwrap();
        let edges = graph["edges"].as_array().unwrap();
        assert_eq!(nodes.len(), 6);
        assert_eq!(edges.len(), 5);

        for (idx, edge) in edges.iter().enumerate() {
            assert_eq!(edge["from"], nodes[idx]["id"]);
            assert_eq!(edge["to"], nodes[idx + 1]["id"]);
            assert_eq!(edge["arc_id"], nodes[idx]["output"]["id"]);
            assert_eq!(edge["arc_id"], nodes[idx + 1]["inputs"][0]);
        }

        let triage_steps = S6_ESCALATION_TRIAGE.inspect();
        for (node, step) in nodes[0..3].iter().zip(&triage_steps) {
            assert_eq!(node["inputs"][0], step.input_port, "node {}", node["id"]);
            assert_eq!(node["output"]["id"], step.output_port, "node {}", node["id"]);
        }

        let inbox_steps = S6_INBOX_INTAKE.inspect();
        for (node, step) in nodes[4..6].iter().zip(&inbox_steps) {
            assert_eq!(node["inputs"][0], step.input_port, "node {}", node["id"]);
            assert_eq!(node["output"]["id"], step.output_port, "node {}", node["id"]);
        }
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
            let admitted = S6_ESCALATION_TRIAGE
                .run(
                    &(),
                    base_req(
                        task.clone(),
                        kind,
                        &imp,
                        vec![],
                        None,
                        agent_only,
                        raw_approver,
                    ),
                )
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
        let ask_user = S6_ESCALATION_TRIAGE
            .run(
                &(),
                base_req(
                    task.clone(),
                    ApprovalKind::Feedback,
                    &exp,
                    vec!["  Proceed  ".into(), "".into(), "Proceed".into(), "Abort".into()],
                    None,
                    false,
                    "human",
                ),
            )
            .unwrap();
        assert!(ask_user.requires_human);
        assert_eq!(ask_user.current_approver, "human");
        assert_eq!(ask_user.event_kind, "task.waiting");
        assert!(!ask_user.notify_internal_approver);
        assert_eq!(ask_user.normalized_options, vec!["Proceed", "Abort"]);

        // Explicit ask.user with empty options must keep empty options (zero fabrication)
        let ask_user_no_opts = S6_ESCALATION_TRIAGE
            .run(
                &(),
                base_req(
                    task.clone(),
                    ApprovalKind::Feedback,
                    &exp,
                    vec!["  ".into()],
                    None,
                    false,
                    "human",
                ),
            )
            .unwrap();
        assert!(ask_user_no_opts.normalized_options.is_empty());

        // Explicit ask.agent (agent_only=true) -> global:ceo, requires_human = false
        let ask_agent = S6_ESCALATION_TRIAGE
            .run(
                &(),
                base_req(
                    task,
                    ApprovalKind::Feedback,
                    &exp,
                    vec![],
                    None,
                    true,
                    "human",
                ),
            )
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

        let admitted = S6_ESCALATION_TRIAGE
            .run(
                &(),
                base_req(
                    task,
                    ApprovalKind::Permission,
                    &imp,
                    vec![],
                    Some(BlockedCapability::BulkDelete),
                    false,
                    &exp,
                ),
            )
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
        let closed_err = S6_ESCALATION_TRIAGE
            .run(
                &(),
                EscalationTriageRequest {
                    resolved_chain: Err("should not reach step 2".into()),
                    ..base_req(
                        closed_task,
                        ApprovalKind::Feedback,
                        &exp,
                        vec![],
                        None,
                        false,
                        "human",
                    )
                },
            )
            .unwrap_err();
        assert!(!closed_err.contains("should not reach step 2"), "{closed_err}");

        let running_task = sample_task("proj-a", &exp, TaskStatus::Running);
        let missing_chain_err = S6_ESCALATION_TRIAGE
            .run(
                &(),
                EscalationTriageRequest {
                    resolved_chain: Err("缺少持久化责任归属事实".into()),
                    ..base_req(
                        running_task,
                        ApprovalKind::Feedback,
                        &exp,
                        vec![],
                        None,
                        false,
                        "human",
                    )
                },
            )
            .unwrap_err();
        assert!(
            missing_chain_err.contains("缺少持久化责任归属事实"),
            "{missing_chain_err}"
        );
    }

    #[test]
    fn inbox_intake_chip_adjudicates_dedupe_priority_and_rejects_invalid_targets() {
        let new_item = S6_INBOX_INTAKE
            .run(
                &(),
                InboxIntakeRequest {
                    target_agent_key: " proj-a:explicit ".into(),
                    project_id: Some(" proj-a ".into()),
                    category: InboxCategory::Approval,
                    priority: InboxPriority::P0,
                    title: " Triage approval ".into(),
                    summary: " details ".into(),
                    source: " escalation ".into(),
                    dedupe_key: Some(" apr:1 ".into()),
                    ref_task_id: Some(" task-1 ".into()),
                    ref_ticket_id: None,
                    existing_active_match: None,
                },
            )
            .unwrap();
        assert_eq!(new_item.action, InboxIntakeAction::CreateNew);
        assert_eq!(new_item.target_agent_key, "proj-a:explicit");
        assert_eq!(new_item.dedupe_key.as_deref(), Some("apr:1"));

        // Active match with lower existing priority -> upgrade priority
        let upgrade = S6_INBOX_INTAKE
            .run(
                &(),
                InboxIntakeRequest {
                    target_agent_key: "proj-a:explicit".into(),
                    project_id: Some("proj-a".into()),
                    category: InboxCategory::Approval,
                    priority: InboxPriority::P0,
                    title: "Triage approval".into(),
                    summary: "urgent".into(),
                    source: "escalation".into(),
                    dedupe_key: Some("apr:1".into()),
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
        let after_done = S6_INBOX_INTAKE
            .run(
                &(),
                InboxIntakeRequest {
                    target_agent_key: "proj-a:explicit".into(),
                    project_id: Some("proj-a".into()),
                    category: InboxCategory::Task,
                    priority: InboxPriority::P1,
                    title: "New cycle".into(),
                    summary: "fresh".into(),
                    source: "swarm".into(),
                    dedupe_key: Some("apr:1".into()),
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
        let human_err = S6_INBOX_INTAKE
            .run(
                &(),
                InboxIntakeRequest {
                    target_agent_key: "human".into(),
                    project_id: None,
                    category: InboxCategory::Approval,
                    priority: InboxPriority::P0,
                    title: "Invalid".into(),
                    summary: "human belongs in PendingApproval".into(),
                    source: "escalation".into(),
                    dedupe_key: None,
                    ref_task_id: None,
                    ref_ticket_id: None,
                    existing_active_match: None,
                },
            )
            .unwrap_err();
        assert!(human_err.contains("not human"), "{human_err}");
    }
}
