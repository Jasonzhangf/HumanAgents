// @chip:circuit-pure
//! S8 Knowledge & Design (`S8_KNOWLEDGE_DESIGN`, layer `L3Peripheral`):
//! pure compile-time-typed `CompositeChip` pipelines.
//!
//! Two chips cover the S8 subject:
//! - `S8_MEMORY_SETTLEMENT`: `ValidateMemoryApprovalTransition -> ResolveMemorySettlementPlan`
//!   -> `AdmittedMemorySettlement`
//! - `S8_DESIGN_ADMISSION`: `ValidateDesignScope -> AdjudicateDesignTransition`
//!   -> `AdmittedDesignTransition`
//!
//! All discrete decisions delegate to the shared AppSDK Table Engine operators
//! (`evaluate_memory_approval_transition`, `is_meta_reflection_proposal`,
//! `evaluate_design_transition`) and `appsdk_table_engine::find_rule` tables.
//! Zero IO, zero `std::fs`, and zero wall-clock/RNG side effects.

pub mod s8_design_lifecycle;
pub mod s8_memory_approval_plan;
pub mod design_op;
pub mod memory_lifecycle_op;


use crate::fsm::{
    evaluate_design_transition, evaluate_memory_approval_transition, DesignOp, MemoryApprovalOp,
};
use crate::memory_lifecycle_op::is_meta_reflection_proposal;
use appsdk_chip_compiler::compile_chips;
use ha_types::{
    AdmittedDesignTransition, AdmittedMemorySettlement, DesignSessionRef, DesignSessionStatus,
    MemoryApprovalStatus, MemoryEntry, MemorySettlementRef, MemorySettlementTarget,
    ProjectScopeId,
};
use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};
use pipeline_runtime::operators::{cmp, logic, mux};

// ---------------------------------------------------------------------------
// 1. S8MemorySettlementChip:
//    ValidateMemoryApprovalTransition -> ResolveMemorySettlementPlan
// ---------------------------------------------------------------------------

/// Raw request entering `S8_MEMORY_SETTLEMENT`.
#[derive(Debug, Clone)]
pub struct MemorySettlementRequest {
    pub memory_id: String,
    pub approved: bool,
    pub is_human_actor: bool,
    pub is_ceo_delegated: bool,
    pub entry: Option<Box<MemoryEntry>>,
}

/// Port emitted after validating memory identity and `MemoryApprovalFSM` transition legality.
#[derive(Debug, Clone)]
pub struct ValidatedMemorySettlement {
    pub memory: MemorySettlementRef,
    pub approved: bool,
    pub is_human_actor: bool,
    pub next_status: MemoryApprovalStatus,
    pub entry: Option<MemoryEntry>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemorySettlementTargetRule {
    pub has_entry: bool,
    pub target: MemorySettlementTarget,
}

// @table:decisions module=s8_knowledge_design object=MemorySettlementTarget
pub const MEMORY_SETTLEMENT_TARGET_TABLE: &[MemorySettlementTargetRule] = &[
    MemorySettlementTargetRule {
        has_entry: false,
        target: MemorySettlementTarget::SkipMissing,
    },
    MemorySettlementTargetRule {
        has_entry: true,
        target: MemorySettlementTarget::StandardMemoryDoc,
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemorySettlementLedgerRule {
    pub approved: bool,
    pub is_meta_reflection: Option<bool>,
    pub is_human_actor: Option<bool>,
    pub ledger_event_kind: &'static str,
    pub track_reflection: bool,
}

// @table:decisions module=s8_knowledge_design object=MemorySettlementLedger
pub const MEMORY_SETTLEMENT_LEDGER_TABLE: &[MemorySettlementLedgerRule] = &[
    MemorySettlementLedgerRule {
        approved: true,
        is_meta_reflection: None,
        is_human_actor: None,
        ledger_event_kind: "memory.approved",
        track_reflection: false,
    },
    MemorySettlementLedgerRule {
        approved: false,
        is_meta_reflection: Some(true),
        is_human_actor: None,
        ledger_event_kind: "memory.removed",
        track_reflection: false,
    },
    MemorySettlementLedgerRule {
        approved: false,
        is_meta_reflection: Some(false),
        is_human_actor: Some(false),
        ledger_event_kind: "memory.removed",
        track_reflection: false,
    },
    MemorySettlementLedgerRule {
        approved: false,
        is_meta_reflection: Some(false),
        is_human_actor: Some(true),
        ledger_event_kind: "memory.removed",
        track_reflection: true,
    },
];

/// Cold policy table injected into `s8_memory_settlement` via `&S8MemorySettlementPolicyTable`.
#[derive(Debug, Clone, Copy)]
pub struct S8MemorySettlementPolicyTable {
    pub require_human_for_missing_entry_approval: bool,
    pub target_rules: &'static [MemorySettlementTargetRule],
    pub ledger_rules: &'static [MemorySettlementLedgerRule],
}

pub const DEFAULT_S8_MEMORY_SETTLEMENT_POLICY_TABLE: S8MemorySettlementPolicyTable =
    S8MemorySettlementPolicyTable {
        require_human_for_missing_entry_approval: true,
        target_rules: MEMORY_SETTLEMENT_TARGET_TABLE,
        ledger_rules: MEMORY_SETTLEMENT_LEDGER_TABLE,
    };

fn resolve_memory_next_status(
    policy: &S8MemorySettlementPolicyTable,
    memory: &MemorySettlementRef,
    req: &MemorySettlementRequest,
) -> Result<MemoryApprovalStatus, String> {
    let is_authorized_approver = logic::or(req.is_human_actor, req.is_ceo_delegated);
    let Some(entry) = req.entry.as_ref() else {
        let disallowed = logic::and3(
            policy.require_human_for_missing_entry_approval,
            req.approved,
            logic::not(is_authorized_approver),
        );
        let Some(()) = logic::not(disallowed).then_some(()) else {
            return Err(
                "[MemoryApprovalFSM 拒绝] 未经授权的后台 Agent 禁止直接触发 HumanApprove 落盘（请走 CEO 代审通道或人类终审）。"
                    .to_string(),
            );
        };
        return Ok(mux::mux2(
            req.approved,
            MemoryApprovalStatus::Approved,
            MemoryApprovalStatus::Removed,
        ));
    };
    let Some(()) = cmp::eq(entry.id.trim(), memory.memory_id()).then_some(()) else {
        return Err(format!(
            "memory entry id mismatch: expected `{}`, got `{}`",
            memory.memory_id(),
            entry.id.trim()
        ));
    };
    let approve_op = mux::mux2(
        req.is_human_actor,
        MemoryApprovalOp::HumanApprove,
        mux::mux2(
            req.is_ceo_delegated,
            MemoryApprovalOp::CeoDelegatedApprove,
            MemoryApprovalOp::HumanApprove,
        ),
    );
    let reject_op = mux::mux2(
        req.is_human_actor,
        MemoryApprovalOp::HumanReject,
        MemoryApprovalOp::ReviewAutoReject,
    );
    let op = mux::mux2(req.approved, approve_op, reject_op);
    evaluate_memory_approval_transition(entry, op, req.is_human_actor)
}

/// Step 1 (`s8_memory_settlement`): parses `MemorySettlementRef` and validates the transition
/// via `evaluate_memory_approval_transition` (human or CEO-delegated approval authority).
fn validate_memory_approval_transition(
    policy: &S8MemorySettlementPolicyTable,
    req: MemorySettlementRequest,
) -> Result<ValidatedMemorySettlement, String> {
    let project =
        ProjectScopeId::parse_optional(req.entry.as_ref().and_then(|e| e.project_id.as_deref()));
    let memory = MemorySettlementRef::new(&req.memory_id, project)?;

    let next_status = resolve_memory_next_status(policy, &memory, &req)?;

    Ok(ValidatedMemorySettlement {
        memory,
        approved: req.approved,
        is_human_actor: req.is_human_actor,
        next_status,
        entry: req.entry.map(|b| *b),
    })
}

/// Step 2 (`s8_memory_settlement`): resolves target document routing (`SkipMissing`,
/// `StandardMemoryDoc`) and meta-reflection tracking via `appsdk_table_engine::find_rule`.
fn resolve_memory_settlement_plan(
    policy: &S8MemorySettlementPolicyTable,
    validated: ValidatedMemorySettlement,
) -> Result<AdmittedMemorySettlement, String> {
    let has_entry = validated.entry.is_some();
    let m_opt = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);

    let target_rule = appsdk_table_engine::find_rule(policy.target_rules, |r| {
        r.has_entry == has_entry
    })
    .map_err(str::to_string)?
    .ok_or_else(|| "MEMORY_SETTLEMENT_TARGET_TABLE missing rule".to_string())?;

    let is_meta_reflection = validated
        .entry
        .as_ref()
        .is_some_and(|e| is_meta_reflection_proposal(None, e.is_meta_reflection, &e.title));

    let ledger_rule = appsdk_table_engine::find_rule(policy.ledger_rules, |r| {
        r.approved == validated.approved
            && m_opt(r.is_meta_reflection, is_meta_reflection)
            && m_opt(r.is_human_actor, validated.is_human_actor)
    })
    .map_err(str::to_string)?
    .ok_or_else(|| "MEMORY_SETTLEMENT_LEDGER_TABLE missing rule".to_string())?;

    Ok(AdmittedMemorySettlement {
        memory: validated.memory,
        approved: validated.approved,
        next_status: validated.next_status,
        ledger_event_kind: ledger_rule.ledger_event_kind,
        track_reflection: ledger_rule.track_reflection,
        is_meta_reflection,
        target: target_rule.target,
        entry: validated.entry,
    })
}

/// Single authoritative S8 memory approval settlement chip.
#[compile_chips(typed)]
pub fn s8_memory_settlement(
) -> impl CompositeChip<S8MemorySettlementPolicyTable, MemorySettlementRequest, AdmittedMemorySettlement>
{
    StaticChain::bind_chips(
        "S8MemorySettlement",
        "memory_settlement_request",
        "admitted_memory_settlement",
        [
            Chip::new(
                "ValidateMemoryApprovalTransition",
                "memory_settlement_request",
                "validated_memory_settlement",
                Effect::Pure,
                validate_memory_approval_transition,
            ),
            Chip::new(
                "ResolveMemorySettlementPlan",
                "validated_memory_settlement",
                "admitted_memory_settlement",
                Effect::Pure,
                resolve_memory_settlement_plan,
            ),
        ],
    )
}

// ---------------------------------------------------------------------------
// 2. S8DesignAdmissionChip: ValidateDesignScope -> AdjudicateDesignTransition
// ---------------------------------------------------------------------------

/// Raw request entering `S8_DESIGN_ADMISSION`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesignAdmissionRequest {
    pub design_id: String,
    pub project_id: String,
    pub current_status: DesignSessionStatus,
    pub op: DesignOp,
    pub has_draft: bool,
}

/// Port emitted after validating `DesignSessionRef` and non-empty project scope.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedDesignScope {
    pub session: DesignSessionRef,
    pub current_status: DesignSessionStatus,
    pub op: DesignOp,
    pub has_draft: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DesignAdmissionEventRule {
    pub next_is_approved: bool,
    pub event_type: &'static str,
    pub clears_active_holder: bool,
}

// @table:decisions module=s8_knowledge_design object=DesignAdmissionEvent
pub const DESIGN_ADMISSION_EVENT_TABLE: &[DesignAdmissionEventRule] = &[
    DesignAdmissionEventRule {
        next_is_approved: true,
        event_type: "design.approved",
        clears_active_holder: true,
    },
    DesignAdmissionEventRule {
        next_is_approved: false,
        event_type: "design.updated",
        clears_active_holder: true,
    },
];

/// Cold policy table injected into `s8_design_admission` via `&S8DesignAdmissionPolicyTable`.
#[derive(Debug, Clone, Copy)]
pub struct S8DesignAdmissionPolicyTable {
    pub event_rules: &'static [DesignAdmissionEventRule],
}

pub const DEFAULT_S8_DESIGN_ADMISSION_POLICY_TABLE: S8DesignAdmissionPolicyTable =
    S8DesignAdmissionPolicyTable {
        event_rules: DESIGN_ADMISSION_EVENT_TABLE,
    };

/// Step 1 (`s8_design_admission`): validates non-empty project scope and traversal-safe `DesignSessionRef`.
fn validate_design_scope(
    _policy: &S8DesignAdmissionPolicyTable,
    req: DesignAdmissionRequest,
) -> Result<ValidatedDesignScope, String> {
    let project = ProjectScopeId::parse(&req.project_id)?;
    let session = DesignSessionRef::new(&req.design_id, project)?;
    Ok(ValidatedDesignScope {
        session,
        current_status: req.current_status,
        op: req.op,
        has_draft: req.has_draft,
    })
}

/// Step 2 (`s8_design_admission`): adjudicates the `DesignSession` transition via
/// `evaluate_design_transition` (`design_fsm_op`) and `policy.event_rules`.
fn adjudicate_design_transition(
    policy: &S8DesignAdmissionPolicyTable,
    validated: ValidatedDesignScope,
) -> Result<AdmittedDesignTransition, String> {
    let to =
        evaluate_design_transition(validated.current_status, validated.op, validated.has_draft)?;
    let next_is_approved = to == DesignSessionStatus::Approved;
    let event_rule = appsdk_table_engine::find_rule(policy.event_rules, |r| {
        r.next_is_approved == next_is_approved
    })
    .map_err(str::to_string)?
    .ok_or_else(|| "DESIGN_ADMISSION_EVENT_TABLE missing rule".to_string())?;

    Ok(AdmittedDesignTransition {
        session: validated.session,
        from: validated.current_status,
        to,
        has_draft: validated.has_draft,
        event_type: event_rule.event_type,
        clears_active_holder: event_rule.clears_active_holder,
    })
}

/// Single authoritative S8 collaborative design admission chip.
#[compile_chips(typed)]
pub fn s8_design_admission(
) -> impl CompositeChip<S8DesignAdmissionPolicyTable, DesignAdmissionRequest, AdmittedDesignTransition>
{
    StaticChain::bind_chips(
        "S8DesignAdmission",
        "design_admission_request",
        "admitted_design_transition",
        [
            Chip::new(
                "ValidateDesignScope",
                "design_admission_request",
                "validated_design_scope",
                Effect::Pure,
                validate_design_scope,
            ),
            Chip::new(
                "AdjudicateDesignTransition",
                "validated_design_scope",
                "admitted_design_transition",
                Effect::Pure,
                adjudicate_design_transition,
            ),
        ],
    )
}

