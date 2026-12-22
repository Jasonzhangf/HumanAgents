// @chip:circuit-pure
//! S3 Commitment (`Ticket`) operators composed via compile-time `#[compile_chips(typed)]` wiring.
//!
//! - `s3_ticket_create_admission()`: `ValidateCrossProjectScope -> AdjudicateDispatchKindAndArchive`
//!   (reusable pre-dispatch admission producing `AdmittedTicketDispatch`).
//! - `s3_ticket_dispatch()`: `AdmitTicketCreate(s3_ticket_create_admission) ->
//!   AdjudicateDelegationReuse` (compiled `S3TicketDelegation` SESE graph).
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
    format_agent_error, lookup_role_policy_for_key, lookup_scope_visibility,
    lookup_ticket_kind_spec, should_upgrade_ticket_kind_on_reuse, validate_dispatch_archive_facts,
    AgentErrorCode, BugTicketConservationFacts, DispatchBugFact, SwarmDispatchAdmissionRow,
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
use pipeline_runtime::operators::{cmp, logic};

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
    pub target_project_id: Box<String>,
    pub from_agent_key: Box<String>,
    pub requested_assignee: Option<String>,
    pub title: String,
    pub description: String,
    /// Remote machine routing in `op_ticket_create` may target `remote:<dev>` instead of `<proj>:explicit`.
    pub allow_remote_explicit_assignee: bool,
    pub kind_archive: Box<TicketKindArchiveFacts>,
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
            target_project_id: Box::new(target_project_id.trim().to_string()),
            from_agent_key: Box::new(from_agent_key.trim().to_string()),
            requested_assignee: requested_assignee
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string),
            title: title.trim().to_string(),
            description: description.trim().to_string(),
            allow_remote_explicit_assignee: false,
            kind_archive: Box::new(kind_archive),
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

/// Cold policy table injected into `s3_ticket_create_admission` via `&S3TicketCreatePolicyTable`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct S3TicketCreatePolicyTable {
    pub forbid_same_project_ticket: bool,
    pub require_target_explicit_assignee: bool,
}

pub const DEFAULT_S3_TICKET_CREATE_POLICY_TABLE: S3TicketCreatePolicyTable =
    S3TicketCreatePolicyTable {
        forbid_same_project_ticket: true,
        require_target_explicit_assignee: true,
    };

/// Runtime commitment and parent-inheritance facts used by `AdjudicateDelegationReuse`
/// via `&TicketDelegationContext`.
#[derive(Debug, Clone)]
pub struct TicketDelegationContext {
    pub create_policy: S3TicketCreatePolicyTable,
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
            create_policy: DEFAULT_S3_TICKET_CREATE_POLICY_TABLE,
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

/// Final S3 dispatch plan returned by `S3TicketDispatchChip`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdmittedTicketDispatchPlan {
    pub dispatch: AdmittedTicketDispatch,
    pub reuse_action: TicketReuseDelegationAction,
    pub parent_action: TicketParentInheritAction,
    pub default_task_kind: TaskKind,
}

fn validate_cross_project_scope(
    policy: &S3TicketCreatePolicyTable,
    req: TicketDispatchRequest,
) -> Result<ValidatedTicketScope, String> {
    let project = ProjectScopeId::parse(&req.target_project_id)?;
    let from_agent_key = req.from_agent_key.trim().to_string();
    let Some(()) = logic::not(from_agent_key.is_empty()).then_some(()) else {
        return Err("fromAgentKey must not be empty".to_string());
    };
    let caller_proj = project_id_from_agent_key(&from_agent_key);
    let target_canon = canonical_project_id(project.as_str());
    let internal_ticket_forbidden = logic::and(
        policy.forbid_same_project_ticket,
        cmp::eq(target_canon, caller_proj),
    );
    let Some(()) = logic::not(internal_ticket_forbidden).then_some(()) else {
        return Err("同项目执行须使用 task.create，不能创建内部 Ticket".to_string());
    };

    let caller_role = ha_types::ConsoleAgentRole::from_agent_key(&from_agent_key);
    let non_explicit_to_ceo_forbidden = logic::all(&[
        logic::not(from_agent_key.starts_with("remote:")),
        logic::not(ha_types::is_global_project(caller_proj)),
        ha_types::is_global_project(project.as_str()),
        logic::not(lookup_scope_visibility(caller_role).can_submit_to_ceo),
    ]);
    let Some(()) = logic::not(non_explicit_to_ceo_forbidden).then_some(()) else {
        return Err(format_agent_error(
            AgentErrorCode::CrossProjectAccessDenied,
            &format!(
                "CEO 升级边界红线：内部子 Agent / 隐式 Agent 禁止跨过本项目显式 Agent（{}）直接向 global:ceo 创建工单。",
                default_explicit_agent_for_project(caller_proj)
            ),
        ));
    };

    let expected_explicit = default_explicit_agent_for_project(project.as_str());
    let assignee_agent_key = req
        .requested_assignee
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| expected_explicit.clone());

    let Some(()) = lookup_role_policy_for_key(&assignee_agent_key, None, false)
        .external_inbound_allowed
        .then_some(())
    else {
        return Err(format_agent_error(
            AgentErrorCode::CrossProjectAccessDenied,
            &format!(
                "跨项目封装红线：跨项目 Ticket 只能挂单到目标项目的显式 Agent（{expected_explicit}），禁止直接指派给对方隐式 Agent（{assignee_agent_key}）。"
            ),
        ));
    };
    let invalid_explicit_assignee = logic::and(
        policy.require_target_explicit_assignee,
        logic::and(
            !req.allow_remote_explicit_assignee,
            cmp::ne(assignee_agent_key.as_str(), expected_explicit.as_str()),
        ),
    );
    let Some(()) = logic::not(invalid_explicit_assignee).then_some(()) else {
        return Err(format_agent_error(
            AgentErrorCode::CrossProjectAccessDenied,
            "跨项目 Ticket 只能交给目标项目的显式 Agent",
        ));
    };
    let title = req.title.trim().to_string();
    let Some(()) = logic::not(title.is_empty()).then_some(()) else {
        return Err(format_agent_error(
            AgentErrorCode::InvalidInput,
            "派发契约拒绝：ticket.create 缺少必填字段 title。",
        ));
    };

    Ok(ValidatedTicketScope {
        project,
        from_agent_key,
        assignee_agent_key,
        title,
        description: req.description,
        kind_archive: *req.kind_archive,
    })
}

fn adjudicate_kind_and_archive(
    scope: ValidatedTicketScope,
) -> Result<AdmittedTicketDispatch, String> {
    let (canonical_kind, bug_ids) = 'archive: {
        let TicketKindArchiveFacts::Raw {
            raw_kind,
            resolved_bug_facts,
            missing_bug_ids,
        } = scope.kind_archive
        else {
            let TicketKindArchiveFacts::PreAdmitted {
                admission,
                validated_bug_ids,
            } = scope.kind_archive
            else {
                return Err("ticket kind archive facts missing".to_string());
            };
            break 'archive (admission.wire_name, validated_bug_ids);
        };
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
        break 'archive (admission.wire_name, validated_ids);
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
    policy: &S3TicketCreatePolicyTable,
    req: TicketDispatchRequest,
) -> Result<ValidatedTicketScope, String> {
    validate_cross_project_scope(policy, req)
}

/// Step 2 (standalone admission): evaluates dispatch kind and linked archives into `AdmittedTicketDispatch`.
fn adjudicate_dispatch_kind_and_archive_step(
    _policy: &S3TicketCreatePolicyTable,
    scope: ValidatedTicketScope,
) -> Result<AdmittedTicketDispatch, String> {
    adjudicate_kind_and_archive(scope)
}

/// Step 2 (full dispatch): adjudicates delegation reuse (`TICKET_REUSE_DELEGATION_TABLE`) and parent inheritance.
fn adjudicate_delegation_reuse(
    delegation: &TicketDelegationContext,
    dispatch: AdmittedTicketDispatch,
) -> Result<AdmittedTicketDispatchPlan, String> {
    let is_single_bug_archive = dispatch.bugs.len() == 1;
    let active_reuse = logic::and(
        is_single_bug_archive,
        cmp::eq(
            delegation.existing_commitment,
            ExistingTicketCommitmentState::Active,
        ),
    );
    let (delegation_identity, upgrade_kind_to_engineering) = active_reuse
        .then(|| {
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
        })
        .unwrap_or((TicketDelegationIdentity::SameCrossProjectDelegation, false));

    let reuse_action = evaluate_ticket_reuse_delegation(TicketReuseDelegationFacts {
        is_single_bug_archive,
        existing_commitment: delegation.existing_commitment,
        delegation_identity,
        upgrade_kind_to_engineering,
    })?;
    let Some(()) = cmp::ne(
        reuse_action,
        TicketReuseDelegationAction::RejectDistinctDelegation,
    )
    .then_some(()) else {
        return Err("Bug already has an active Ticket for a different delegation".to_string());
    };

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
pub fn s3_ticket_create_admission(
) -> impl CompositeChip<S3TicketCreatePolicyTable, TicketDispatchRequest, AdmittedTicketDispatch> {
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

/// Full S3 Ticket dispatch chip (`S3TicketDispatch`), composing `s3_ticket_create_admission()`
/// as a nested sub-chip followed by `AdjudicateDelegationReuse`.
#[compile_chips(typed)]
pub fn s3_ticket_dispatch(
) -> impl CompositeChip<TicketDelegationContext, TicketDispatchRequest, AdmittedTicketDispatchPlan>
{
    StaticChain::bind_chips(
        "S3TicketDispatch",
        "ticket_dispatch_request",
        "admitted_ticket_dispatch_plan",
        [
            Chip::new(
                "AdmitTicketCreate",
                "ticket_dispatch_request",
                "admitted_ticket_dispatch",
                Effect::Pure,
                |ctx: &TicketDelegationContext, req| {
                    s3_ticket_create_admission().run(&ctx.create_policy, req)
                },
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

/// Cold pre-collected runtime facts injected into `s3_ticket_settlement` via `&TicketSettlementContext`.
#[derive(Debug, Clone)]
pub struct TicketSettlementContext<'a> {
    pub ticket: &'a TicketRecord,
    pub delivery_outcome: Result<DeliveryOutcome, String>,
    pub acceptance_verdict: Option<EngineeringDeliveryAcceptanceVerdict>,
    pub has_other_active_ticket: bool,
    pub has_unclosed_live_tasks: bool,
    pub has_unresolved_linked_bug: bool,
}

/// Compact hot-port request (`<= 64B`) entering S3 Ticket settlement adjudication.
#[derive(Debug, Clone, Copy)]
pub struct TicketSettlementRequest<'a> {
    pub actor: &'a str,
    pub rejected: bool,
    pub resolution: &'a str,
    pub remote_report_idempotency_key: Option<&'a str>,
}

#[derive(Debug, Clone)]
pub struct ValidatedTicketSettlementRequest {
    pub ticket_ref: TicketCommitmentRef,
    pub actor: String,
    pub rejected: bool,
    pub resolution: String,
}

#[derive(Debug, Clone)]
pub struct VerifiedTicketSettlementAcceptance {
    pub ticket_ref: TicketCommitmentRef,
    pub rejected: bool,
    pub resolution: String,
    pub delivery_outcome: DeliveryOutcome,
    pub has_valid_ok_review: bool,
}

/// Settlement step 1: validates summary/resolution, remote idempotency key, and parses `TicketCommitmentRef`.
fn validate_settlement_request<'a>(
    ctx: &TicketSettlementContext<'a>,
    req: TicketSettlementRequest<'a>,
) -> Result<ValidatedTicketSettlementRequest, String> {
    let ticket = ctx.ticket;
    let project = ProjectScopeId::parse(&ticket.project_id)?;
    let ticket_ref = TicketCommitmentRef::new(&ticket.ticket_id, project)?;
    let resolution = req.resolution.trim().to_string();
    let Some(()) = logic::not(resolution.is_empty()).then_some(()) else {
        return Err(format_agent_error(
            AgentErrorCode::MissingRequiredSummary,
            "交还 Ticket 必须携带非空 summary / resolution 字段，严禁空摘要结案。",
        ));
    };
    let empty_idempotency_key = req
        .remote_report_idempotency_key
        .map(|key| key.trim().is_empty())
        .unwrap_or(false);
    let Some(()) = logic::not(empty_idempotency_key).then_some(()) else {
        return Err("remote Ticket report requires a non-empty idempotency key".to_string());
    };
    Ok(ValidatedTicketSettlementRequest {
        ticket_ref,
        actor: req.actor.to_string(),
        rejected: req.rejected,
        resolution,
    })
}

/// Settlement step 2: verifies delivery acceptance (`resolve` vs `reject`) and Bug-Ticket conservation.
fn verify_delivery_acceptance<'a>(
    ctx: &TicketSettlementContext<'a>,
    req: ValidatedTicketSettlementRequest,
) -> Result<VerifiedTicketSettlementAcceptance, String> {
    let ticket = ctx.ticket;
    let Some(()) = logic::not(req.rejected).then_some(()) else {
        return Ok(VerifiedTicketSettlementAcceptance {
            ticket_ref: req.ticket_ref,
            rejected: true,
            resolution: req.resolution,
            delivery_outcome: DeliveryOutcome::Rejected,
            has_valid_ok_review: false,
        });
    };

    let missing_acceptance = || {
        format_agent_error(
            AgentErrorCode::ErpReviewReceiptMissing,
            &format!(
                "[ERP 工单状态机拒绝] Ticket `{}` 缺少工程交付验收裁决，禁止直接核销。",
                ticket.ticket_id
            ),
        )
    };
    let Some(verdict) = ctx.acceptance_verdict.as_ref() else {
        return Err(missing_acceptance());
    };
    let EngineeringDeliveryAcceptanceVerdict::Allow { .. } = verdict else {
        let EngineeringDeliveryAcceptanceVerdict::Deny { reason, .. } = verdict else {
            return Err(missing_acceptance());
        };
        return Err(reason.clone());
    };

    let delivery_outcome = ctx.delivery_outcome.clone()?;
    let Some(()) = cmp::ne(delivery_outcome, DeliveryOutcome::Rejected).then_some(()) else {
        return Err(format!(
            "Ticket {} 不能以 rejected 交付结果核销 resolve，请使用 ticket.reject。",
            ticket.ticket_id
        ));
    };

    logic::and(
        !ticket.bug_ids.is_empty(),
        cmp::ne(req.actor.as_str(), "system:reconcile"),
    )
    .then(|| {
        evaluate_bug_ticket_conservation(BugTicketConservationFacts {
            has_unresolved_linked_bug: ctx.has_unresolved_linked_bug,
            resolves_bug_with_delivery: delivery_outcome.resolves_business_archive(),
            has_other_active_ticket_for_bug: ctx.has_other_active_ticket,
        })
    })
    .transpose()?
    .map(|_| ());

    Ok(VerifiedTicketSettlementAcceptance {
        ticket_ref: req.ticket_ref,
        rejected: false,
        resolution: req.resolution,
        delivery_outcome,
        has_valid_ok_review: true,
    })
}

/// Settlement step 3: evaluates `evaluate_ticket_transition` / `evaluate_ticket_resolve_guard`
/// and produces `AdmittedTicketSettlement`.
fn evaluate_settlement_transition<'a>(
    ctx: &TicketSettlementContext<'a>,
    verified: VerifiedTicketSettlementAcceptance,
) -> Result<AdmittedTicketSettlement, String> {
    let ticket = ctx.ticket;
    let resolve_status = logic::not(verified.rejected)
        .then(|| {
            evaluate_ticket_resolve_guard(
                ticket,
                &TicketResolveGuardContext {
                    has_valid_ok_review: verified.has_valid_ok_review,
                    acceptance_denial_reason: None,
                    is_last_active_ticket_for_tasks: !ctx.has_other_active_ticket,
                    has_unclosed_live_tasks: ctx.has_unclosed_live_tasks,
                },
            )
        })
        .transpose()?;
    let next_status = 'status: {
        let Some(status) = resolve_status else {
            break 'status evaluate_ticket_transition(ticket, TicketStatus::Rejected, false)?;
        };
        break 'status status;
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
pub fn s3_ticket_settlement<'a>(
) -> impl CompositeChip<TicketSettlementContext<'a>, TicketSettlementRequest<'a>, AdmittedTicketSettlement>
{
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
            adm_insp
                .execution
                .iter()
                .map(|s| s.chip.as_str())
                .collect::<Vec<_>>(),
            [
                "ValidateCrossProjectScope",
                "AdjudicateDispatchKindAndArchive"
            ]
        );
        pipeline_runtime::graph_topology(&adm_insp.graph).unwrap();
        assert_eq!(adm_insp.graph.id, "S3TicketCreateAdmission");

        let disp_insp = s3_ticket_dispatch().inspect();
        assert_eq!(
            disp_insp
                .execution
                .iter()
                .map(|s| s.chip.as_str())
                .collect::<Vec<_>>(),
            ["AdmitTicketCreate", "AdjudicateDelegationReuse",]
        );
        pipeline_runtime::graph_topology(&disp_insp.graph).unwrap();
        assert_eq!(disp_insp.graph.id, "S3TicketDispatch");

        let settle_insp = s3_ticket_settlement().inspect();
        assert_eq!(
            settle_insp
                .execution
                .iter()
                .map(|s| s.chip.as_str())
                .collect::<Vec<_>>(),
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
    fn dispatch_chip_short_circuits_same_project_and_non_explicit_assignee() {
        // Even with an invalid kind (`bogus`), step 1 rejects same-project before step 2 runs.
        let same_proj = s3_ticket_dispatch()
            .run(
                &TicketDelegationContext::default(),
                raw_req(
                    "proj-a",
                    "proj-a:explicit",
                    None,
                    "bogus",
                    "Local handoff",
                    vec![],
                ),
            )
            .unwrap_err();
        assert!(
            same_proj.contains("同项目执行须使用 task.create"),
            "{same_proj}"
        );

        // Non-explicit assignee (`proj-b:implicit`) stops at step 1 before step 2 (`bogus`) runs.
        let implicit_err = s3_ticket_dispatch()
            .run(
                &TicketDelegationContext::default(),
                raw_req(
                    "proj-b",
                    "proj-a:explicit",
                    Some("proj-b:implicit"),
                    "bogus",
                    "Bypass explicit",
                    vec![],
                ),
            )
            .unwrap_err();
        assert!(implicit_err.contains("跨项目封装红线"), "{implicit_err}");

        // Wrong explicit assignee (`proj-c:explicit` for `proj-b`) is rejected.
        let wrong_explicit = s3_ticket_create_admission()
            .run(
                &DEFAULT_S3_TICKET_CREATE_POLICY_TABLE,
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
            create_policy: DEFAULT_S3_TICKET_CREATE_POLICY_TABLE,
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
        let plan = s3_ticket_dispatch().run(&reuse_ctx, req.clone()).unwrap();
        assert_eq!(
            plan.reuse_action,
            TicketReuseDelegationAction::ReuseKeepKind
        );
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
        let conflict = s3_ticket_dispatch().run(&conflict_ctx, req).unwrap_err();
        assert!(conflict.contains("different delegation"), "{conflict}");
    }

    #[test]
    fn settlement_chip_enforces_acceptance_and_fsm_transitions() {
        let active_ticket = sample_ticket("bug", TicketStatus::InProgress);

        // Blank resolution fails in step 1 even before delivery acceptance is checked.
        let blank = s3_ticket_settlement()
            .run(
                &TicketSettlementContext {
                    ticket: &active_ticket,
                    delivery_outcome: Err("missing".into()),
                    acceptance_verdict: None,
                    has_other_active_ticket: false,
                    has_unclosed_live_tasks: false,
                    has_unresolved_linked_bug: false,
                },
                TicketSettlementRequest {
                    actor: "proj-b:explicit",
                    rejected: false,
                    resolution: "   ",
                    remote_report_idempotency_key: None,
                },
            )
            .unwrap_err();
        assert!(blank.contains("summary / resolution"), "{blank}");

        // Denied acceptance stops in step 2.
        let denied = s3_ticket_settlement()
            .run(
                &TicketSettlementContext {
                    ticket: &active_ticket,
                    delivery_outcome: Ok(DeliveryOutcome::VerifiedDelivered),
                    acceptance_verdict: Some(EngineeringDeliveryAcceptanceVerdict::Deny {
                        kind: EngineeringAcceptanceFailureKind::MissingReceipt,
                        reason: "missing ReviewReceipt".into(),
                    }),
                    has_other_active_ticket: false,
                    has_unclosed_live_tasks: false,
                    has_unresolved_linked_bug: false,
                },
                TicketSettlementRequest {
                    actor: "proj-b:explicit",
                    rejected: false,
                    resolution: "fixed",
                    remote_report_idempotency_key: None,
                },
            )
            .unwrap_err();
        assert!(denied.contains("missing ReviewReceipt"), "{denied}");

        // Valid resolve produces AdmittedTicketSettlement(Resolved).
        let ok_resolve = s3_ticket_settlement()
            .run(
                &TicketSettlementContext {
                    ticket: &active_ticket,
                    delivery_outcome: Ok(DeliveryOutcome::VerifiedDelivered),
                    acceptance_verdict: Some(EngineeringDeliveryAcceptanceVerdict::Allow {
                        verified_receipt: None,
                    }),
                    has_other_active_ticket: false,
                    has_unclosed_live_tasks: false,
                    has_unresolved_linked_bug: false,
                },
                TicketSettlementRequest {
                    actor: "proj-b:explicit",
                    rejected: false,
                    resolution: "verified and reviewed",
                    remote_report_idempotency_key: None,
                },
            )
            .unwrap();
        assert_eq!(ok_resolve.to, TicketStatus::Resolved);
        assert_eq!(
            ok_resolve.delivery_outcome,
            DeliveryOutcome::VerifiedDelivered
        );
        assert_eq!(
            ok_resolve.resolution.as_deref(),
            Some("verified and reviewed")
        );

        // Terminal Resolved cannot be rejected in step 3.
        let resolved_ticket = sample_ticket("bug", TicketStatus::Resolved);
        let terminal_err = s3_ticket_settlement()
            .run(
                &TicketSettlementContext {
                    ticket: &resolved_ticket,
                    delivery_outcome: Ok(DeliveryOutcome::Rejected),
                    acceptance_verdict: None,
                    has_other_active_ticket: false,
                    has_unclosed_live_tasks: false,
                    has_unresolved_linked_bug: false,
                },
                TicketSettlementRequest {
                    actor: "proj-b:explicit",
                    rejected: true,
                    resolution: "late reject",
                    remote_report_idempotency_key: None,
                },
            )
            .unwrap_err();
        assert!(terminal_err.contains("终态"), "{terminal_err}");
    }
}
