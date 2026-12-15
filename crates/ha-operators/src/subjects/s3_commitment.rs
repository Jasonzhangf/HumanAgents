//! S3 Commitment (`Ticket`) operators composed via compile-time `#[compile_chips(typed)]` wiring.
//!
//! - `s3_ticket_create_admission()`: `ValidateCrossProjectScope -> AdjudicateDispatchKindAndArchive`
//!   (reusable pre-dispatch admission producing `AdmittedTicketDispatch`).
//! - `s3_ticket_dispatch()`: `ValidateCrossProjectScope -> AdjudicateDispatchKindAndArchive ->
//!   AdjudicateDelegationReuse` (graph `docs/dagpipe/graphs/s3-ticket-delegation.graph.json`).
//! - `s3_ticket_settlement()`: `ValidateSettlementRequest -> VerifyDeliveryAcceptance ->
//!   EvaluateSettlementTransition` (producing `AdmittedTicketSettlement`).
//!
//! All discrete decisions delegate to the shared AppSDK Table Engine operators
//! (`evaluate_dispatch_kind_admission`, `validate_dispatch_archive_facts`,
//! `evaluate_ticket_reuse_delegation`, `evaluate_ticket_parent_inheritance`,
//! `evaluate_bug_ticket_conservation`, `evaluate_ticket_resolve_guard`,
//! `evaluate_ticket_transition`).

use crate::fsm::ticket_fsm_op::{
    classify_ticket_delegation_identity, evaluate_ticket_reuse_delegation,
    ExistingTicketCommitmentState, TicketDelegationIdentity, TicketReuseDelegationAction,
    TicketReuseDelegationFacts,
};
use crate::fsm::{
    evaluate_bug_ticket_conservation, evaluate_dispatch_kind_admission,
    evaluate_ticket_parent_inheritance, evaluate_ticket_resolve_guard, evaluate_ticket_transition,
    format_agent_error, lookup_role_policy_for_key, lookup_ticket_kind_spec,
    should_upgrade_ticket_kind_on_reuse, validate_dispatch_archive_facts, AgentErrorCode,
    BugTicketConservationFacts, DispatchBugFact, SwarmDispatchAdmissionRow,
    TicketParentInheritAction, TicketParentInheritFacts, TicketResolveGuardContext,
};
use crate::review_op::EngineeringDeliveryAcceptanceVerdict;
use appsdk_chip_compiler::compile_chips;
use ha_types::{
    canonical_project_id, default_explicit_agent_for_project, project_id_from_agent_key,
    AdmittedTicketDispatch, AdmittedTicketSettlement, BugArchiveRef, DeliveryOutcome,
    ProjectScopeId, RemoteTicketOrigin, TaskKind, TicketCommitmentRef, TicketRecord, TicketStatus,
};
use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};

/// Kind and archive facts supplied at the ticket admission boundary.
#[derive(Debug, Clone)]
pub enum TicketKindArchiveFacts {
    /// Raw wire kind and collected Bug/Feature facts to be adjudicated once.
    Raw {
        raw_kind: String,
        resolved_bug_facts: Vec<DispatchBugFact>,
        missing_bug_ids: Vec<String>,
    },
    /// Already-admitted kind row and validated bug IDs from `dispatch/task/create.rs`.
    PreAdmitted {
        admission: &'static SwarmDispatchAdmissionRow,
        validated_bug_ids: Vec<String>,
    },
}

/// Raw request entering S3 cross-project Ticket admission.
#[derive(Debug, Clone)]
pub struct TicketDispatchRequest {
    pub target_project_id: String,
    pub from_agent_key: String,
    pub requested_assignee: Option<String>,
    pub title: String,
    pub description: String,
    /// Remote machine routing in `op_ticket_create` may target `remote:<dev>` instead of `<proj>:explicit`.
    pub allow_remote_explicit_assignee: bool,
    pub kind_archive: TicketKindArchiveFacts,
}

impl TicketDispatchRequest {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        target_project_id: &str,
        from_agent_key: &str,
        requested_assignee: Option<&str>,
        title: &str,
        description: &str,
        kind_archive: TicketKindArchiveFacts,
    ) -> Self {
        Self {
            target_project_id: target_project_id.trim().to_string(),
            from_agent_key: from_agent_key.trim().to_string(),
            requested_assignee: requested_assignee
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string),
            title: title.trim().to_string(),
            description: description.trim().to_string(),
            allow_remote_explicit_assignee: false,
            kind_archive,
        }
    }
}

/// Request whose cross-project scope and target explicit boundary passed validation.
#[derive(Debug, Clone)]
pub struct ValidatedTicketScope {
    pub project: ProjectScopeId,
    pub from_agent_key: String,
    pub assignee_agent_key: String,
    pub title: String,
    pub description: String,
    pub kind_archive: TicketKindArchiveFacts,
}

/// Runtime commitment and parent-inheritance facts used by `AdjudicateDelegationReuse`.
#[derive(Debug, Clone)]
pub struct TicketDelegationContext {
    pub existing_commitment: ExistingTicketCommitmentState,
    pub existing_ticket_kind: Option<String>,
    pub existing_from_agent_key: Option<String>,
    pub existing_remote_origin: Option<RemoteTicketOrigin>,
    pub incoming_remote_origin: Option<RemoteTicketOrigin>,
    pub parent_ticket_facts: TicketParentInheritFacts,
}

impl Default for TicketDelegationContext {
    fn default() -> Self {
        Self {
            existing_commitment: ExistingTicketCommitmentState::None,
            existing_ticket_kind: None,
            existing_from_agent_key: None,
            existing_remote_origin: None,
            incoming_remote_origin: None,
            parent_ticket_facts: TicketParentInheritFacts {
                has_inherited_parent: false,
                parent_is_active: false,
                parent_same_target_project: false,
                is_cross_project: true,
                can_forward_cross_project_parent: false,
            },
        }
    }
}

/// Full S3 Ticket dispatch input carrying admission fields and delegation context.
#[derive(Debug, Clone)]
pub struct TicketDelegationRequest {
    pub request: TicketDispatchRequest,
    pub delegation: TicketDelegationContext,
}

#[derive(Debug, Clone)]
pub struct ValidatedTicketDelegationScope {
    pub scope: ValidatedTicketScope,
    pub delegation: TicketDelegationContext,
}

#[derive(Debug, Clone)]
pub struct AdmittedTicketDispatchWithContext {
    pub dispatch: AdmittedTicketDispatch,
    pub delegation: TicketDelegationContext,
}

/// Final S3 dispatch plan returned by `S3TicketDispatchChip`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdmittedTicketDispatchPlan {
    pub dispatch: AdmittedTicketDispatch,
    pub reuse_action: TicketReuseDelegationAction,
    pub parent_action: TicketParentInheritAction,
    pub default_task_kind: TaskKind,
}

fn validate_cross_project_scope(req: TicketDispatchRequest) -> Result<ValidatedTicketScope, String> {
    let project = ProjectScopeId::parse(&req.target_project_id)?;
    let from_agent_key = req.from_agent_key.trim().to_string();
    if from_agent_key.is_empty() {
        return Err("fromAgentKey must not be empty".to_string());
    }
    let caller_proj = project_id_from_agent_key(&from_agent_key);
    let target_canon = canonical_project_id(project.as_str());
    if target_canon == caller_proj {
        return Err("同项目执行须使用 task.create，不能创建内部 Ticket".to_string());
    }

    let expected_explicit = default_explicit_agent_for_project(project.as_str());
    let assignee_agent_key = req
        .requested_assignee
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| expected_explicit.clone());

    if !lookup_role_policy_for_key(&assignee_agent_key, None, false).external_inbound_allowed {
        return Err(format_agent_error(
            AgentErrorCode::CrossProjectAccessDenied,
            &format!(
                "跨项目封装红线：跨项目 Ticket 只能挂单到目标项目的显式 Agent（{expected_explicit}），禁止直接指派给对方隐式 Agent（{assignee_agent_key}）。"
            ),
        ));
    }
    if !req.allow_remote_explicit_assignee && assignee_agent_key != expected_explicit {
        return Err(format_agent_error(
            AgentErrorCode::CrossProjectAccessDenied,
            "跨项目 Ticket 只能交给目标项目的显式 Agent",
        ));
    }
    let title = req.title.trim().to_string();
    if title.is_empty() {
        return Err(format_agent_error(
            AgentErrorCode::InvalidInput,
            "派发契约拒绝：ticket.create 缺少必填字段 title。",
        ));
    }

    Ok(ValidatedTicketScope {
        project,
        from_agent_key,
        assignee_agent_key,
        title,
        description: req.description,
        kind_archive: req.kind_archive,
    })
}

fn adjudicate_kind_and_archive(scope: ValidatedTicketScope) -> Result<AdmittedTicketDispatch, String> {
    let (canonical_kind, bug_ids) = match scope.kind_archive {
        TicketKindArchiveFacts::Raw {
            raw_kind,
            resolved_bug_facts,
            missing_bug_ids,
        } => {
            let norm = raw_kind.trim();
            let admission = evaluate_dispatch_kind_admission(
                (!norm.is_empty()).then_some(norm),
                None,
                None,
                None,
                None,
            )?;
            let validated_ids = validate_dispatch_archive_facts(
                scope.project.as_str(),
                admission,
                &resolved_bug_facts,
                &missing_bug_ids,
            )?;
            (admission.wire_name, validated_ids)
        }
        TicketKindArchiveFacts::PreAdmitted {
            admission,
            validated_bug_ids,
        } => (admission.wire_name, validated_bug_ids),
    };

    let mut bugs = Vec::with_capacity(bug_ids.len());
    for bid in bug_ids {
        bugs.push(BugArchiveRef::new(&bid, scope.project.clone())?);
    }

    AdmittedTicketDispatch::new(
        scope.project,
        &scope.from_agent_key,
        &scope.assignee_agent_key,
        canonical_kind,
        &scope.title,
        &scope.description,
        bugs,
    )
}

/// Step 1 (standalone admission): enforces cross-project scope and target explicit boundary.
fn validate_cross_project_scope_step(
    _: &(),
    req: TicketDispatchRequest,
) -> Result<ValidatedTicketScope, String> {
    validate_cross_project_scope(req)
}

/// Step 2 (standalone admission): evaluates dispatch kind and linked archives into `AdmittedTicketDispatch`.
fn adjudicate_dispatch_kind_and_archive_step(
    _: &(),
    scope: ValidatedTicketScope,
) -> Result<AdmittedTicketDispatch, String> {
    adjudicate_kind_and_archive(scope)
}

/// Step 1 (full dispatch): validates cross-project scope while preserving delegation facts.
fn validate_delegated_ticket_scope(
    _: &(),
    input: TicketDelegationRequest,
) -> Result<ValidatedTicketDelegationScope, String> {
    let scope = validate_cross_project_scope(input.request)?;
    Ok(ValidatedTicketDelegationScope {
        scope,
        delegation: input.delegation,
    })
}

/// Step 2 (full dispatch): evaluates kind and archive facts while carrying delegation context.
fn adjudicate_delegated_kind_and_archive(
    _: &(),
    input: ValidatedTicketDelegationScope,
) -> Result<AdmittedTicketDispatchWithContext, String> {
    let dispatch = adjudicate_kind_and_archive(input.scope)?;
    Ok(AdmittedTicketDispatchWithContext {
        dispatch,
        delegation: input.delegation,
    })
}

/// Step 3 (full dispatch): adjudicates delegation reuse (`TICKET_REUSE_DELEGATION_TABLE`) and parent inheritance.
fn adjudicate_delegation_reuse(
    _: &(),
    input: AdmittedTicketDispatchWithContext,
) -> Result<AdmittedTicketDispatchPlan, String> {
    let AdmittedTicketDispatchWithContext {
        dispatch,
        delegation,
    } = input;
    let is_single_bug_archive = dispatch.bugs.len() == 1;
    let (delegation_identity, upgrade_kind_to_engineering) =
        if is_single_bug_archive && delegation.existing_commitment == ExistingTicketCommitmentState::Active {
            let existing_from = delegation.existing_from_agent_key.as_deref().unwrap_or("");
            let identity = classify_ticket_delegation_identity(
                existing_from,
                delegation.existing_remote_origin.as_ref(),
                &dispatch.from_agent_key,
                delegation.incoming_remote_origin.as_ref(),
            );
            let upgrade = delegation
                .existing_ticket_kind
                .as_deref()
                .is_some_and(|k| should_upgrade_ticket_kind_on_reuse(k, &dispatch.kind));
            (identity, upgrade)
        } else {
            (TicketDelegationIdentity::SameCrossProjectDelegation, false)
        };

    let reuse_action = evaluate_ticket_reuse_delegation(TicketReuseDelegationFacts {
        is_single_bug_archive,
        existing_commitment: delegation.existing_commitment,
        delegation_identity,
        upgrade_kind_to_engineering,
    })?;
    if reuse_action == TicketReuseDelegationAction::RejectDistinctDelegation {
        return Err("Bug already has an active Ticket for a different delegation".to_string());
    }

    let parent_action = evaluate_ticket_parent_inheritance(delegation.parent_ticket_facts);
    let default_task_kind = lookup_ticket_kind_spec(&dispatch.kind)
        .map(|spec| spec.default_task_kind)
        .unwrap_or(TaskKind::Simple);

    Ok(AdmittedTicketDispatchPlan {
        dispatch,
        reuse_action,
        parent_action,
        default_task_kind,
    })
}

/// Reusable pre-dispatch admission chip (`S3TicketCreateAdmission`).
#[compile_chips(typed)]
pub fn s3_ticket_create_admission() -> impl CompositeChip<(), TicketDispatchRequest, AdmittedTicketDispatch> {
    StaticChain::bind_chips(
        "S3TicketCreateAdmission",
        "ticket_dispatch_request",
        "admitted_ticket_dispatch",
        [
            Chip::new(
                "ValidateCrossProjectScope",
                "ticket_dispatch_request",
                "validated_ticket_scope",
                Effect::Pure,
                validate_cross_project_scope_step,
            ),
            Chip::new(
                "AdjudicateDispatchKindAndArchive",
                "validated_ticket_scope",
                "admitted_ticket_dispatch",
                Effect::Pure,
                adjudicate_dispatch_kind_and_archive_step,
            ),
        ],
    )
}

/// Full S3 Ticket dispatch chip (`S3TicketDispatch`).
#[compile_chips(typed)]
pub fn s3_ticket_dispatch() -> impl CompositeChip<(), TicketDelegationRequest, AdmittedTicketDispatchPlan> {
    StaticChain::bind_chips(
        "S3TicketDispatch",
        "ticket_dispatch_request",
        "admitted_ticket_dispatch_plan",
        [
            Chip::new(
                "ValidateCrossProjectScope",
                "ticket_dispatch_request",
                "validated_ticket_scope",
                Effect::Pure,
                validate_delegated_ticket_scope,
            ),
            Chip::new(
                "AdjudicateDispatchKindAndArchive",
                "validated_ticket_scope",
                "admitted_ticket_dispatch",
                Effect::Pure,
                adjudicate_delegated_kind_and_archive,
            ),
            Chip::new(
                "AdjudicateDelegationReuse",
                "admitted_ticket_dispatch",
                "admitted_ticket_dispatch_plan",
                Effect::Pure,
                adjudicate_delegation_reuse,
            ),
        ],
    )
}

// ---------------------------------------------------------------------------
// S3 Settlement (`ticket.resolve` / `ticket.reject` / `system:reconcile`)
// ---------------------------------------------------------------------------

/// Raw request entering S3 Ticket settlement adjudication.
#[derive(Debug, Clone)]
pub struct TicketSettlementRequest {
    pub ticket: TicketRecord,
    pub actor: String,
    pub rejected: bool,
    pub resolution: String,
    pub remote_report_idempotency_key: Option<String>,
    pub delivery_outcome: Result<DeliveryOutcome, String>,
    pub acceptance_verdict: Option<EngineeringDeliveryAcceptanceVerdict>,
    pub has_other_active_ticket: bool,
    pub has_unclosed_live_tasks: bool,
    pub has_unresolved_linked_bug: bool,
}

#[derive(Debug, Clone)]
pub struct ValidatedTicketSettlementRequest {
    pub ticket_ref: TicketCommitmentRef,
    pub ticket: TicketRecord,
    pub actor: String,
    pub rejected: bool,
    pub resolution: String,
    pub delivery_outcome: Result<DeliveryOutcome, String>,
    pub acceptance_verdict: Option<EngineeringDeliveryAcceptanceVerdict>,
    pub has_other_active_ticket: bool,
    pub has_unclosed_live_tasks: bool,
    pub has_unresolved_linked_bug: bool,
}

#[derive(Debug, Clone)]
pub struct VerifiedTicketSettlementAcceptance {
    pub ticket_ref: TicketCommitmentRef,
    pub ticket: TicketRecord,
    pub rejected: bool,
    pub resolution: String,
    pub delivery_outcome: DeliveryOutcome,
    pub has_valid_ok_review: bool,
    pub has_other_active_ticket: bool,
    pub has_unclosed_live_tasks: bool,
}

/// Settlement step 1: validates summary/resolution, remote idempotency key, and parses `TicketCommitmentRef`.
fn validate_settlement_request(
    _: &(),
    req: TicketSettlementRequest,
) -> Result<ValidatedTicketSettlementRequest, String> {
    let project = ProjectScopeId::parse(&req.ticket.project_id)?;
    let ticket_ref = TicketCommitmentRef::new(&req.ticket.ticket_id, project)?;
    let resolution = req.resolution.trim().to_string();
    if resolution.is_empty() {
        return Err(format_agent_error(
            AgentErrorCode::MissingRequiredSummary,
            "交还 Ticket 必须携带非空 summary / resolution 字段，严禁空摘要结案。",
        ));
    }
    if let Some(ref key) = req.remote_report_idempotency_key {
        if key.trim().is_empty() {
            return Err("remote Ticket report requires a non-empty idempotency key".to_string());
        }
    }
    Ok(ValidatedTicketSettlementRequest {
        ticket_ref,
        ticket: req.ticket,
        actor: req.actor,
        rejected: req.rejected,
        resolution,
        delivery_outcome: req.delivery_outcome,
        acceptance_verdict: req.acceptance_verdict,
        has_other_active_ticket: req.has_other_active_ticket,
        has_unclosed_live_tasks: req.has_unclosed_live_tasks,
        has_unresolved_linked_bug: req.has_unresolved_linked_bug,
    })
}

/// Settlement step 2: verifies delivery acceptance (`resolve` vs `reject`) and Bug-Ticket conservation.
fn verify_delivery_acceptance(
    _: &(),
    req: ValidatedTicketSettlementRequest,
) -> Result<VerifiedTicketSettlementAcceptance, String> {
    if req.rejected {
        return Ok(VerifiedTicketSettlementAcceptance {
            ticket_ref: req.ticket_ref,
            ticket: req.ticket,
            rejected: true,
            resolution: req.resolution,
            delivery_outcome: DeliveryOutcome::Rejected,
            has_valid_ok_review: false,
            has_other_active_ticket: req.has_other_active_ticket,
            has_unclosed_live_tasks: req.has_unclosed_live_tasks,
        });
    }

    match req.acceptance_verdict {
        Some(EngineeringDeliveryAcceptanceVerdict::Allow { .. }) => {}
        Some(EngineeringDeliveryAcceptanceVerdict::Deny { reason, .. }) => {
            return Err(reason);
        }
        None => {
            return Err(format_agent_error(
                AgentErrorCode::ErpReviewReceiptMissing,
                &format!(
                    "[ERP 工单状态机拒绝] Ticket `{}` 缺少工程交付验收裁决，禁止直接核销。",
                    req.ticket.ticket_id
                ),
            ));
        }
    }

    let delivery_outcome = req.delivery_outcome?;
    if delivery_outcome == DeliveryOutcome::Rejected {
        return Err(format!(
            "Ticket {} 不能以 rejected 交付结果核销 resolve，请使用 ticket.reject。",
            req.ticket.ticket_id
        ));
    }

    if !req.ticket.bug_ids.is_empty() && req.actor != "system:reconcile" {
        evaluate_bug_ticket_conservation(BugTicketConservationFacts {
            has_unresolved_linked_bug: req.has_unresolved_linked_bug,
            resolves_bug_with_delivery: delivery_outcome.resolves_business_archive(),
            has_other_active_ticket_for_bug: req.has_other_active_ticket,
        })?;
    }

    Ok(VerifiedTicketSettlementAcceptance {
        ticket_ref: req.ticket_ref,
        ticket: req.ticket,
        rejected: false,
        resolution: req.resolution,
        delivery_outcome,
        has_valid_ok_review: true,
        has_other_active_ticket: req.has_other_active_ticket,
        has_unclosed_live_tasks: req.has_unclosed_live_tasks,
    })
}

/// Settlement step 3: evaluates `evaluate_ticket_transition` / `evaluate_ticket_resolve_guard`
/// and produces `AdmittedTicketSettlement`.
fn evaluate_settlement_transition(
    _: &(),
    verified: VerifiedTicketSettlementAcceptance,
) -> Result<AdmittedTicketSettlement, String> {
    let next_status = if verified.rejected {
        evaluate_ticket_transition(&verified.ticket, TicketStatus::Rejected, false)?
    } else {
        evaluate_ticket_resolve_guard(
            &verified.ticket,
            &TicketResolveGuardContext {
                has_valid_ok_review: verified.has_valid_ok_review,
                acceptance_denial_reason: None,
                is_last_active_ticket_for_tasks: !verified.has_other_active_ticket,
                has_unclosed_live_tasks: verified.has_unclosed_live_tasks,
            },
        )?
    };

    Ok(AdmittedTicketSettlement::new(
        verified.ticket_ref,
        next_status,
        verified.delivery_outcome,
        Some(&verified.resolution),
    ))
}

/// Full S3 Ticket settlement chip (`S3TicketSettlement`).
#[compile_chips(typed)]
pub fn s3_ticket_settlement(
) -> impl CompositeChip<(), TicketSettlementRequest, AdmittedTicketSettlement> {
    StaticChain::bind_chips(
        "S3TicketSettlement",
        "ticket_settlement_request",
        "admitted_ticket_settlement",
        [
            Chip::new(
                "ValidateSettlementRequest",
                "ticket_settlement_request",
                "validated_settlement_request",
                Effect::Pure,
                validate_settlement_request,
            ),
            Chip::new(
                "VerifyDeliveryAcceptance",
                "validated_settlement_request",
                "verified_settlement_acceptance",
                Effect::Pure,
                verify_delivery_acceptance,
            ),
            Chip::new(
                "EvaluateSettlementTransition",
                "verified_settlement_acceptance",
                "admitted_ticket_settlement",
                Effect::Pure,
                evaluate_settlement_transition,
            ),
        ],
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::review_op::EngineeringAcceptanceFailureKind;
    use ha_types::BugKind;

    fn sample_ticket(kind: &str, status: TicketStatus) -> TicketRecord {
        TicketRecord {
            ticket_id: "tkt-ceo-0001".into(),
            parent_ticket_id: None,
            project_id: "proj-b".into(),
            kind: kind.into(),
            title: "Fix cross-project issue".into(),
            description: "details".into(),
            status,
            assignee_agent_key: "proj-b:explicit".into(),
            from_agent_key: "proj-a:explicit".into(),
            from_project_id: Some("proj-a".into()),
            from_task_id: None,
            linked_task_id: None,
            remote_origin: None,
            bug_ids: vec![],
            review_receipts: vec![],
            summary: None,
            resolution: None,
            remote_delivery_outcome: None,
            remote_report_idempotency_key: None,
            remote_report_summary: None,
            remote_delivery_proof: None,
            created_at: "2026-12-15T00:00:00Z".into(),
            updated_at: "2026-12-15T00:00:00Z".into(),
        }
    }

    fn raw_req(
        target_proj: &str,
        from_agent: &str,
        assignee: Option<&str>,
        kind: &str,
        title: &str,
        bugs: Vec<DispatchBugFact>,
    ) -> TicketDispatchRequest {
        TicketDispatchRequest::new(
            target_proj,
            from_agent,
            assignee,
            title,
            "delegated work",
            TicketKindArchiveFacts::Raw {
                raw_kind: kind.into(),
                resolved_bug_facts: bugs,
                missing_bug_ids: vec![],
            },
        )
    }

    #[test]
    fn inspect_and_port_wiring_match_all_s3_chips() {
        let adm_insp = s3_ticket_create_admission().inspect();
        assert_eq!(
            adm_insp.execution.iter().map(|s| s.chip.as_str()).collect::<Vec<_>>(),
            ["ValidateCrossProjectScope", "AdjudicateDispatchKindAndArchive"]
        );
        pipeline_runtime::graph_topology(&adm_insp.graph).unwrap();
        assert_eq!(adm_insp.graph.id, "S3TicketCreateAdmission");

        let disp_insp = s3_ticket_dispatch().inspect();
        assert_eq!(
            disp_insp.execution.iter().map(|s| s.chip.as_str()).collect::<Vec<_>>(),
            [
                "ValidateCrossProjectScope",
                "AdjudicateDispatchKindAndArchive",
                "AdjudicateDelegationReuse",
            ]
        );
        pipeline_runtime::graph_topology(&disp_insp.graph).unwrap();
        assert_eq!(disp_insp.graph.id, "S3TicketDispatch");

        let settle_insp = s3_ticket_settlement().inspect();
        assert_eq!(
            settle_insp.execution.iter().map(|s| s.chip.as_str()).collect::<Vec<_>>(),
            [
                "ValidateSettlementRequest",
                "VerifyDeliveryAcceptance",
                "EvaluateSettlementTransition",
            ]
        );
        pipeline_runtime::graph_topology(&settle_insp.graph).unwrap();
        assert_eq!(settle_insp.graph.id, "S3TicketSettlement");
    }

    #[test]
    fn dagpipe_graph_arcs_match_chip_ports() {
        let graph: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../docs/dagpipe/graphs/s3-ticket-delegation.graph.json"
        ))
        .unwrap();
        let nodes = graph["nodes"].as_array().unwrap();
        let edges = graph["edges"].as_array().unwrap();
        let insp = s3_ticket_dispatch().inspect();
        assert_eq!(nodes.len(), insp.graph.nodes.len());
        for (node, compiled_node) in nodes.iter().zip(&insp.graph.nodes) {
            assert_eq!(node["inputs"][0], compiled_node.inputs[0], "node {}", node["id"]);
            assert_eq!(node["output"]["id"], compiled_node.output.id, "node {}", node["id"]);
        }
        assert_eq!(edges.len(), nodes.len() - 1);
        for (i, edge) in edges.iter().enumerate() {
            assert_eq!(edge["from"], nodes[i]["id"]);
            assert_eq!(edge["to"], nodes[i + 1]["id"]);
            assert_eq!(edge["arc_id"], nodes[i]["output"]["id"]);
        }
    }

    #[test]
    fn dispatch_chip_short_circuits_same_project_and_non_explicit_assignee() {
        // Even with an invalid kind (`bogus`), step 1 rejects same-project before step 2 runs.
        let same_proj = s3_ticket_dispatch()
            .run(
                &(),
                TicketDelegationRequest {
                    request: raw_req("proj-a", "proj-a:explicit", None, "bogus", "Local handoff", vec![]),
                    delegation: TicketDelegationContext::default(),
                },
            )
            .unwrap_err();
        assert!(same_proj.contains("同项目执行须使用 task.create"), "{same_proj}");

        // Non-explicit assignee (`proj-b:implicit`) stops at step 1 before step 2 (`bogus`) runs.
        let implicit_err = s3_ticket_dispatch()
            .run(
                &(),
                TicketDelegationRequest {
                    request: raw_req(
                        "proj-b",
                        "proj-a:explicit",
                        Some("proj-b:implicit"),
                        "bogus",
                        "Bypass explicit",
                        vec![],
                    ),
                    delegation: TicketDelegationContext::default(),
                },
            )
            .unwrap_err();
        assert!(implicit_err.contains("跨项目封装红线"), "{implicit_err}");

        // Wrong explicit assignee (`proj-c:explicit` for `proj-b`) is rejected.
        let wrong_explicit = s3_ticket_create_admission()
            .run(
                &(),
                raw_req(
                    "proj-b",
                    "proj-a:explicit",
                    Some("proj-c:explicit"),
                    "simple",
                    "Cross-project",
                    vec![],
                ),
            )
            .unwrap_err();
        assert!(wrong_explicit.contains("显式 Agent"), "{wrong_explicit}");
    }

    #[test]
    fn dispatch_chip_evaluates_kind_archive_and_delegation_reuse() {
        let bug_fact = DispatchBugFact {
            bug_id: "BUG-101".into(),
            project_id: "proj-b".into(),
            kind: BugKind::Bug,
            is_closed_like: false,
        };
        let req = raw_req(
            "proj-b",
            "proj-a:explicit",
            None,
            "bug",
            "Fix bug 101",
            vec![bug_fact],
        );

        let reuse_ctx = TicketDelegationContext {
            existing_commitment: ExistingTicketCommitmentState::Active,
            existing_ticket_kind: Some("debug".into()),
            existing_from_agent_key: Some("proj-a:explicit".into()),
            existing_remote_origin: None,
            incoming_remote_origin: None,
            parent_ticket_facts: TicketParentInheritFacts {
                has_inherited_parent: false,
                parent_is_active: false,
                parent_same_target_project: false,
                is_cross_project: true,
                can_forward_cross_project_parent: false,
            },
        };
        let plan = s3_ticket_dispatch()
            .run(
                &(),
                TicketDelegationRequest {
                    request: req.clone(),
                    delegation: reuse_ctx,
                },
            )
            .unwrap();
        assert_eq!(plan.reuse_action, TicketReuseDelegationAction::ReuseKeepKind);
        assert_eq!(plan.dispatch.project.as_str(), "proj-b");
        assert_eq!(plan.dispatch.assignee_agent_key, "proj-b:explicit");
        assert_eq!(plan.dispatch.bugs.len(), 1);
        assert_eq!(plan.dispatch.bugs[0].bug_id(), "BUG-101");

        // Distinct remote delegation on the same active single bug must reject.
        let conflict_ctx = TicketDelegationContext {
            existing_commitment: ExistingTicketCommitmentState::Active,
            existing_ticket_kind: Some("bug".into()),
            existing_from_agent_key: Some("remote:node-x:ceo".into()),
            existing_remote_origin: Some(RemoteTicketOrigin {
                node_id: "node-x".into(),
                from_agent_key: "remote:node-x:ceo".into(),
                origin_ticket_id: "tkt-r-1".into(),
            }),
            incoming_remote_origin: None,
            ..Default::default()
        };
        let conflict = s3_ticket_dispatch()
            .run(
                &(),
                TicketDelegationRequest {
                    request: req,
                    delegation: conflict_ctx,
                },
            )
            .unwrap_err();
        assert!(conflict.contains("different delegation"), "{conflict}");
    }

    #[test]
    fn settlement_chip_enforces_acceptance_and_fsm_transitions() {
        let active_ticket = sample_ticket("bug", TicketStatus::InProgress);

        // Blank resolution fails in step 1 even before delivery acceptance is checked.
        let blank = s3_ticket_settlement()
            .run(
                &(),
                TicketSettlementRequest {
                    ticket: active_ticket.clone(),
                    actor: "proj-b:explicit".into(),
                    rejected: false,
                    resolution: "   ".into(),
                    remote_report_idempotency_key: None,
                    delivery_outcome: Err("missing".into()),
                    acceptance_verdict: None,
                    has_other_active_ticket: false,
                    has_unclosed_live_tasks: false,
                    has_unresolved_linked_bug: false,
                },
            )
            .unwrap_err();
        assert!(blank.contains("summary / resolution"), "{blank}");

        // Denied acceptance stops in step 2.
        let denied = s3_ticket_settlement()
            .run(
                &(),
                TicketSettlementRequest {
                    ticket: active_ticket.clone(),
                    actor: "proj-b:explicit".into(),
                    rejected: false,
                    resolution: "fixed".into(),
                    remote_report_idempotency_key: None,
                    delivery_outcome: Ok(DeliveryOutcome::VerifiedDelivered),
                    acceptance_verdict: Some(EngineeringDeliveryAcceptanceVerdict::Deny {
                        kind: EngineeringAcceptanceFailureKind::MissingReceipt,
                        reason: "missing ReviewReceipt".into(),
                    }),
                    has_other_active_ticket: false,
                    has_unclosed_live_tasks: false,
                    has_unresolved_linked_bug: false,
                },
            )
            .unwrap_err();
        assert!(denied.contains("missing ReviewReceipt"), "{denied}");

        // Valid resolve produces AdmittedTicketSettlement(Resolved).
        let ok_resolve = s3_ticket_settlement()
            .run(
                &(),
                TicketSettlementRequest {
                    ticket: active_ticket,
                    actor: "proj-b:explicit".into(),
                    rejected: false,
                    resolution: "verified and reviewed".into(),
                    remote_report_idempotency_key: None,
                    delivery_outcome: Ok(DeliveryOutcome::VerifiedDelivered),
                    acceptance_verdict: Some(EngineeringDeliveryAcceptanceVerdict::Allow {
                        verified_receipt: None,
                    }),
                    has_other_active_ticket: false,
                    has_unclosed_live_tasks: false,
                    has_unresolved_linked_bug: false,
                },
            )
            .unwrap();
        assert_eq!(ok_resolve.to, TicketStatus::Resolved);
        assert_eq!(ok_resolve.delivery_outcome, DeliveryOutcome::VerifiedDelivered);
        assert_eq!(ok_resolve.resolution.as_deref(), Some("verified and reviewed"));

        // Terminal Resolved cannot be rejected in step 3.
        let resolved_ticket = sample_ticket("bug", TicketStatus::Resolved);
        let terminal_err = s3_ticket_settlement()
            .run(
                &(),
                TicketSettlementRequest {
                    ticket: resolved_ticket,
                    actor: "proj-b:explicit".into(),
                    rejected: true,
                    resolution: "late reject".into(),
                    remote_report_idempotency_key: None,
                    delivery_outcome: Ok(DeliveryOutcome::Rejected),
                    acceptance_verdict: None,
                    has_other_active_ticket: false,
                    has_unclosed_live_tasks: false,
                    has_unresolved_linked_bug: false,
                },
            )
            .unwrap_err();
        assert!(terminal_err.contains("终态"), "{terminal_err}");
    }
}
