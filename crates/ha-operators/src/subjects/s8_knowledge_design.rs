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

use crate::chip::{Chain2, ChipEffect, ChipStepMeta, Composite, TypedChip};
use crate::fsm::{
    evaluate_design_transition, evaluate_memory_approval_transition, DesignOp, MemoryApprovalOp,
};
use crate::memory_lifecycle_op::is_meta_reflection_proposal;
use ha_types::{
    AdmittedDesignTransition, AdmittedMemorySettlement, DesignSessionRef, DesignSessionStatus,
    MemoryApprovalStatus, MemoryEntry, MemorySettlementRef, MemorySettlementTarget,
    MemoryTargetScope, ProjectScopeId,
};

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
    pub entry: Option<MemoryEntry>,
}

/// Port emitted after validating memory identity and `MemoryApprovalFSM` transition legality.
#[derive(Debug, Clone)]
pub struct ValidatedMemorySettlement {
    pub memory: MemorySettlementRef,
    pub approved: bool,
    pub next_status: MemoryApprovalStatus,
    pub entry: Option<MemoryEntry>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct MemorySettlementTargetRule {
    has_entry: bool,
    is_erp_skill: Option<bool>,
    target: MemorySettlementTarget,
}

// @table:decisions module=s8_knowledge_design object=MemorySettlementTarget
const MEMORY_SETTLEMENT_TARGET_TABLE: &[MemorySettlementTargetRule] = &[
    MemorySettlementTargetRule {
        has_entry: false,
        is_erp_skill: None,
        target: MemorySettlementTarget::SkipMissing,
    },
    MemorySettlementTargetRule {
        has_entry: true,
        is_erp_skill: Some(true),
        target: MemorySettlementTarget::ErpSkillLedger,
    },
    MemorySettlementTargetRule {
        has_entry: true,
        is_erp_skill: Some(false),
        target: MemorySettlementTarget::StandardMemoryDoc,
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct MemorySettlementLedgerRule {
    approved: bool,
    is_meta_reflection: Option<bool>,
    ledger_event_kind: &'static str,
    track_reflection: bool,
}

// @table:decisions module=s8_knowledge_design object=MemorySettlementLedger
const MEMORY_SETTLEMENT_LEDGER_TABLE: &[MemorySettlementLedgerRule] = &[
    MemorySettlementLedgerRule {
        approved: true,
        is_meta_reflection: None,
        ledger_event_kind: "memory.approved",
        track_reflection: false,
    },
    MemorySettlementLedgerRule {
        approved: false,
        is_meta_reflection: Some(true),
        ledger_event_kind: "memory.removed",
        track_reflection: false,
    },
    MemorySettlementLedgerRule {
        approved: false,
        is_meta_reflection: Some(false),
        ledger_event_kind: "memory.removed",
        track_reflection: true,
    },
];

/// Step 1 (`S8_MEMORY_SETTLEMENT`): parses `MemorySettlementRef` and validates the transition
/// via `evaluate_memory_approval_transition` (human-only approval enforcement).
pub struct ValidateMemoryApprovalTransition;

impl TypedChip<(), MemorySettlementRequest, ValidatedMemorySettlement, String>
    for ValidateMemoryApprovalTransition
{
    fn run(
        &self,
        _: &(),
        req: MemorySettlementRequest,
    ) -> Result<ValidatedMemorySettlement, String> {
        let project = ProjectScopeId::parse_optional(
            req.entry.as_ref().and_then(|e| e.project_id.as_deref()),
        );
        let memory = MemorySettlementRef::new(&req.memory_id, project)?;

        let next_status = match req.entry.as_ref() {
            Some(entry) => {
                if entry.id.trim() != memory.memory_id() {
                    return Err(format!(
                        "memory entry id mismatch: expected `{}`, got `{}`",
                        memory.memory_id(),
                        entry.id.trim()
                    ));
                }
                let op = if req.approved {
                    MemoryApprovalOp::HumanApprove
                } else {
                    MemoryApprovalOp::HumanReject
                };
                evaluate_memory_approval_transition(entry, op, req.is_human_actor)?
            }
            None => {
                if req.approved && !req.is_human_actor {
                    return Err(
                        "[MemoryApprovalFSM 拒绝] 记忆/Skill 提案批准仅限人类终审，独立 Reviewer 或后台 Agent 禁止自动放行落盘。"
                            .to_string(),
                    );
                }
                if req.approved {
                    MemoryApprovalStatus::Approved
                } else {
                    MemoryApprovalStatus::Removed
                }
            }
        };

        Ok(ValidatedMemorySettlement {
            memory,
            approved: req.approved,
            next_status,
            entry: req.entry,
        })
    }

    fn steps(&self) -> Vec<ChipStepMeta> {
        vec![ChipStepMeta::new(
            "ValidateMemoryApprovalTransition",
            "memory_settlement_request",
            "validated_memory_settlement",
            ChipEffect::Pure,
        )]
    }
}

/// Step 2 (`S8_MEMORY_SETTLEMENT`): resolves target document routing (`SkipMissing`,
/// `ErpSkillLedger`, `StandardMemoryDoc`) and meta-reflection tracking via
/// `appsdk_table_engine::find_rule`.
pub struct ResolveMemorySettlementPlan;

impl TypedChip<(), ValidatedMemorySettlement, AdmittedMemorySettlement, String>
    for ResolveMemorySettlementPlan
{
    fn run(
        &self,
        _: &(),
        validated: ValidatedMemorySettlement,
    ) -> Result<AdmittedMemorySettlement, String> {
        let has_entry = validated.entry.is_some();
        let is_erp_skill = validated
            .entry
            .as_ref()
            .is_some_and(|e| e.scope == MemoryTargetScope::ErpSkill);
        let m_opt = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);

        let target_rule = appsdk_table_engine::find_rule(MEMORY_SETTLEMENT_TARGET_TABLE, |r| {
            r.has_entry == has_entry && m_opt(r.is_erp_skill, is_erp_skill)
        })
        .map_err(str::to_string)?
        .ok_or_else(|| "MEMORY_SETTLEMENT_TARGET_TABLE missing rule".to_string())?;

        let is_meta_reflection = validated.entry.as_ref().is_some_and(|e| {
            is_meta_reflection_proposal(None, e.is_meta_reflection, &e.title)
        });

        let ledger_rule = appsdk_table_engine::find_rule(MEMORY_SETTLEMENT_LEDGER_TABLE, |r| {
            r.approved == validated.approved && m_opt(r.is_meta_reflection, is_meta_reflection)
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

    fn steps(&self) -> Vec<ChipStepMeta> {
        vec![ChipStepMeta::new(
            "ResolveMemorySettlementPlan",
            "validated_memory_settlement",
            "admitted_memory_settlement",
            ChipEffect::Pure,
        )]
    }
}

pub type S8MemorySettlementChip = Composite<
    Chain2<ValidateMemoryApprovalTransition, ResolveMemorySettlementPlan, ValidatedMemorySettlement>,
>;

/// Single authoritative S8 memory approval settlement chip.
pub static S8_MEMORY_SETTLEMENT: S8MemorySettlementChip = Composite::new(
    "S8MemorySettlement",
    Chain2::new(
        ValidateMemoryApprovalTransition,
        ResolveMemorySettlementPlan,
    ),
);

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
struct DesignAdmissionEventRule {
    next_is_approved: bool,
    event_type: &'static str,
    clears_active_holder: bool,
}

// @table:decisions module=s8_knowledge_design object=DesignAdmissionEvent
const DESIGN_ADMISSION_EVENT_TABLE: &[DesignAdmissionEventRule] = &[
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

/// Step 1 (`S8_DESIGN_ADMISSION`): validates non-empty project scope and traversal-safe `DesignSessionRef`.
pub struct ValidateDesignScope;

impl TypedChip<(), DesignAdmissionRequest, ValidatedDesignScope, String> for ValidateDesignScope {
    fn run(&self, _: &(), req: DesignAdmissionRequest) -> Result<ValidatedDesignScope, String> {
        let project = ProjectScopeId::parse(&req.project_id)?;
        let session = DesignSessionRef::new(&req.design_id, project)?;
        Ok(ValidatedDesignScope {
            session,
            current_status: req.current_status,
            op: req.op,
            has_draft: req.has_draft,
        })
    }

    fn steps(&self) -> Vec<ChipStepMeta> {
        vec![ChipStepMeta::new(
            "ValidateDesignScope",
            "design_admission_request",
            "validated_design_scope",
            ChipEffect::Pure,
        )]
    }
}

/// Step 2 (`S8_DESIGN_ADMISSION`): adjudicates the `DesignSession` transition via
/// `evaluate_design_transition` (`design_fsm_op`) and `DESIGN_ADMISSION_EVENT_TABLE`.
pub struct AdjudicateDesignTransition;

impl TypedChip<(), ValidatedDesignScope, AdmittedDesignTransition, String>
    for AdjudicateDesignTransition
{
    fn run(
        &self,
        _: &(),
        validated: ValidatedDesignScope,
    ) -> Result<AdmittedDesignTransition, String> {
        let to = evaluate_design_transition(
            validated.current_status,
            validated.op,
            validated.has_draft,
        )?;
        let next_is_approved = to == DesignSessionStatus::Approved;
        let event_rule = appsdk_table_engine::find_rule(DESIGN_ADMISSION_EVENT_TABLE, |r| {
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

    fn steps(&self) -> Vec<ChipStepMeta> {
        vec![ChipStepMeta::new(
            "AdjudicateDesignTransition",
            "validated_design_scope",
            "admitted_design_transition",
            ChipEffect::Pure,
        )]
    }
}

pub type S8DesignAdmissionChip =
    Composite<Chain2<ValidateDesignScope, AdjudicateDesignTransition, ValidatedDesignScope>>;

/// Single authoritative S8 collaborative design admission chip.
pub static S8_DESIGN_ADMISSION: S8DesignAdmissionChip = Composite::new(
    "S8DesignAdmission",
    Chain2::new(ValidateDesignScope, AdjudicateDesignTransition),
);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chip::{verify_port_wiring, CompositeChip};

    fn sample_entry(
        id: &str,
        scope: MemoryTargetScope,
        status: MemoryApprovalStatus,
        title: &str,
        is_meta_reflection: bool,
    ) -> MemoryEntry {
        let is_erp = scope == MemoryTargetScope::ErpSkill;
        MemoryEntry {
            id: id.into(),
            scope,
            project_id: Some("proj-s8".into()),
            task_id: Some("task-1".into()),
            checkpoint_id: None,
            title: title.into(),
            content: "Always route S8 settlement through typed chips.".into(),
            target_skill: is_erp.then(|| "internal-collaboration-ticket".into()),
            target_file: "memory/projects/proj-s8.md".into(),
            status,
            approved: status == MemoryApprovalStatus::Approved,
            created_at: "2026-12-15T00:00:00Z".into(),
            review_advice: None,
            is_meta_reflection,
        }
    }

    #[test]
    fn inspect_and_port_wiring_match_for_all_s8_chips() {
        let mem_steps = S8_MEMORY_SETTLEMENT.inspect();
        assert_eq!(
            mem_steps.iter().map(|s| s.name).collect::<Vec<_>>(),
            [
                "ValidateMemoryApprovalTransition",
                "ResolveMemorySettlementPlan",
            ]
        );
        verify_port_wiring(&mem_steps).unwrap();
        assert_eq!(S8_MEMORY_SETTLEMENT.name(), "S8MemorySettlement");

        let design_steps = S8_DESIGN_ADMISSION.inspect();
        assert_eq!(
            design_steps.iter().map(|s| s.name).collect::<Vec<_>>(),
            ["ValidateDesignScope", "AdjudicateDesignTransition"]
        );
        verify_port_wiring(&design_steps).unwrap();
        assert_eq!(S8_DESIGN_ADMISSION.name(), "S8DesignAdmission");
    }

    #[test]
    fn dagpipe_graph_arcs_match_s8_chip_ports() {
        let graph: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../docs/dagpipe/graphs/s8-knowledge-design.graph.json"
        ))
        .unwrap();
        let nodes = graph["nodes"].as_array().unwrap();
        let edges = graph["edges"].as_array().unwrap();
        assert_eq!(nodes.len(), 5);
        assert_eq!(edges.len(), 4);

        for (idx, edge) in edges.iter().enumerate() {
            assert_eq!(edge["from"], nodes[idx]["id"]);
            assert_eq!(edge["to"], nodes[idx + 1]["id"]);
            assert_eq!(edge["arc_id"], nodes[idx]["output"]["id"]);
            assert_eq!(edge["arc_id"], nodes[idx + 1]["inputs"][0]);
        }

        let mem_steps = S8_MEMORY_SETTLEMENT.inspect();
        for (node, step) in nodes[0..2].iter().zip(&mem_steps) {
            assert_eq!(node["inputs"][0], step.input_port, "node {}", node["id"]);
            assert_eq!(node["output"]["id"], step.output_port, "node {}", node["id"]);
        }

        let design_steps = S8_DESIGN_ADMISSION.inspect();
        for (node, step) in nodes[3..5].iter().zip(&design_steps) {
            assert_eq!(node["inputs"][0], step.input_port, "node {}", node["id"]);
            assert_eq!(node["output"]["id"], step.output_port, "node {}", node["id"]);
        }
    }

    #[test]
    fn memory_settlement_routes_erp_skill_standard_doc_and_missing_entry() {
        let erp_entry = sample_entry(
            "mem-erp1",
            MemoryTargetScope::ErpSkill,
            MemoryApprovalStatus::Pending,
            "Explicit route rule",
            false,
        );
        let erp_admitted = S8_MEMORY_SETTLEMENT
            .run(
                &(),
                MemorySettlementRequest {
                    memory_id: "mem-erp1".into(),
                    approved: true,
                    is_human_actor: true,
                    entry: Some(erp_entry),
                },
            )
            .unwrap();
        assert_eq!(erp_admitted.target, MemorySettlementTarget::ErpSkillLedger);
        assert_eq!(erp_admitted.next_status, MemoryApprovalStatus::Approved);
        assert_eq!(erp_admitted.ledger_event_kind, "memory.approved");
        assert!(!erp_admitted.track_reflection);
        assert!(!erp_admitted.is_meta_reflection);

        let std_entry = sample_entry(
            "mem-std1",
            MemoryTargetScope::ProjectMemory,
            MemoryApprovalStatus::Pending,
            "Project invariant",
            false,
        );
        let std_admitted = S8_MEMORY_SETTLEMENT
            .run(
                &(),
                MemorySettlementRequest {
                    memory_id: "mem-std1".into(),
                    approved: true,
                    is_human_actor: true,
                    entry: Some(std_entry),
                },
            )
            .unwrap();
        assert_eq!(
            std_admitted.target,
            MemorySettlementTarget::StandardMemoryDoc
        );
        assert_eq!(std_admitted.next_status, MemoryApprovalStatus::Approved);
        assert_eq!(std_admitted.ledger_event_kind, "memory.approved");
        assert!(!std_admitted.track_reflection);

        let missing_admitted = S8_MEMORY_SETTLEMENT
            .run(
                &(),
                MemorySettlementRequest {
                    memory_id: "mem-missing".into(),
                    approved: false,
                    is_human_actor: true,
                    entry: None,
                },
            )
            .unwrap();
        assert_eq!(missing_admitted.target, MemorySettlementTarget::SkipMissing);
        assert_eq!(missing_admitted.next_status, MemoryApprovalStatus::Removed);
        assert_eq!(missing_admitted.ledger_event_kind, "memory.removed");
        assert!(missing_admitted.track_reflection);
    }

    #[test]
    fn memory_settlement_enforces_human_actor_fsm_and_meta_reflection_tracking() {
        let regular = sample_entry(
            "mem-reg1",
            MemoryTargetScope::ProjectMemory,
            MemoryApprovalStatus::Pending,
            "Routine rule",
            false,
        );

        // Non-human actor cannot approve into durable memory docs.
        assert!(S8_MEMORY_SETTLEMENT
            .run(
                &(),
                MemorySettlementRequest {
                    memory_id: "mem-reg1".into(),
                    approved: true,
                    is_human_actor: false,
                    entry: Some(regular.clone()),
                },
            )
            .is_err());

        // Human rejection of regular entry emits `track_reflection = true`.
        let rejected_regular = S8_MEMORY_SETTLEMENT
            .run(
                &(),
                MemorySettlementRequest {
                    memory_id: "mem-reg1".into(),
                    approved: false,
                    is_human_actor: true,
                    entry: Some(regular),
                },
            )
            .unwrap();
        assert_eq!(rejected_regular.ledger_event_kind, "memory.removed");
        assert!(rejected_regular.track_reflection);
        assert!(!rejected_regular.is_meta_reflection);

        // Human rejection of meta-reflection proposal suppresses recursive `track_reflection`.
        let meta_by_flag = sample_entry(
            "mem-meta1",
            MemoryTargetScope::UserPreference,
            MemoryApprovalStatus::Pending,
            "Screening preference",
            true,
        );
        let rejected_meta_flag = S8_MEMORY_SETTLEMENT
            .run(
                &(),
                MemorySettlementRequest {
                    memory_id: "mem-meta1".into(),
                    approved: false,
                    is_human_actor: true,
                    entry: Some(meta_by_flag),
                },
            )
            .unwrap();
        assert!(rejected_meta_flag.is_meta_reflection);
        assert!(!rejected_meta_flag.track_reflection);

        let meta_by_prefix = sample_entry(
            "mem-meta2",
            MemoryTargetScope::UserPreference,
            MemoryApprovalStatus::Pending,
            "用户对记忆 Agent 的筛选习惯：禁止流水账",
            false,
        );
        let rejected_meta_prefix = S8_MEMORY_SETTLEMENT
            .run(
                &(),
                MemorySettlementRequest {
                    memory_id: "mem-meta2".into(),
                    approved: false,
                    is_human_actor: true,
                    entry: Some(meta_by_prefix),
                },
            )
            .unwrap();
        assert!(rejected_meta_prefix.is_meta_reflection);
        assert!(!rejected_meta_prefix.track_reflection);

        // Terminal FSM guards: approved cannot re-approve; removed cannot re-reject.
        let approved = sample_entry(
            "mem-done",
            MemoryTargetScope::GlobalMemory,
            MemoryApprovalStatus::Approved,
            "Done",
            false,
        );
        assert!(S8_MEMORY_SETTLEMENT
            .run(
                &(),
                MemorySettlementRequest {
                    memory_id: "mem-done".into(),
                    approved: true,
                    is_human_actor: true,
                    entry: Some(approved),
                },
            )
            .is_err());

        let removed = sample_entry(
            "mem-gone",
            MemoryTargetScope::GlobalMemory,
            MemoryApprovalStatus::Removed,
            "Gone",
            false,
        );
        assert!(S8_MEMORY_SETTLEMENT
            .run(
                &(),
                MemorySettlementRequest {
                    memory_id: "mem-gone".into(),
                    approved: false,
                    is_human_actor: true,
                    entry: Some(removed),
                },
            )
            .is_err());
    }

    #[test]
    fn design_admission_enforces_scope_fsm_edges_and_event_types() {
        // Traversal or blank design/project IDs are rejected before FSM evaluation.
        assert!(S8_DESIGN_ADMISSION
            .run(
                &(),
                DesignAdmissionRequest {
                    design_id: "../bad".into(),
                    project_id: "proj-s8".into(),
                    current_status: DesignSessionStatus::Ready,
                    op: DesignOp::Start,
                    has_draft: false,
                },
            )
            .is_err());
        assert!(S8_DESIGN_ADMISSION
            .run(
                &(),
                DesignAdmissionRequest {
                    design_id: "design-1".into(),
                    project_id: "   ".into(),
                    current_status: DesignSessionStatus::Ready,
                    op: DesignOp::Start,
                    has_draft: false,
                },
            )
            .is_err());

        // Start: Ready -> Running (`design.updated`)
        let started = S8_DESIGN_ADMISSION
            .run(
                &(),
                DesignAdmissionRequest {
                    design_id: "design-1".into(),
                    project_id: "proj-s8".into(),
                    current_status: DesignSessionStatus::Ready,
                    op: DesignOp::Start,
                    has_draft: false,
                },
            )
            .unwrap();
        assert_eq!(started.from, DesignSessionStatus::Ready);
        assert_eq!(started.to, DesignSessionStatus::Running);
        assert_eq!(started.event_type, "design.updated");
        assert!(started.clears_active_holder);

        // Approve requires draft (`has_draft = true`) and emits `design.approved`.
        assert!(S8_DESIGN_ADMISSION
            .run(
                &(),
                DesignAdmissionRequest {
                    design_id: "design-1".into(),
                    project_id: "proj-s8".into(),
                    current_status: DesignSessionStatus::PausedForHuman,
                    op: DesignOp::Approve,
                    has_draft: false,
                },
            )
            .is_err());
        let approved = S8_DESIGN_ADMISSION
            .run(
                &(),
                DesignAdmissionRequest {
                    design_id: "design-1".into(),
                    project_id: "proj-s8".into(),
                    current_status: DesignSessionStatus::Running,
                    op: DesignOp::Approve,
                    has_draft: true,
                },
            )
            .unwrap();
        assert_eq!(approved.to, DesignSessionStatus::Approved);
        assert_eq!(approved.event_type, "design.approved");

        // Approved -> Revise -> Running (`design.updated`), Running -> Delete denied.
        let revised = S8_DESIGN_ADMISSION
            .run(
                &(),
                DesignAdmissionRequest {
                    design_id: "design-1".into(),
                    project_id: "proj-s8".into(),
                    current_status: DesignSessionStatus::Approved,
                    op: DesignOp::Revise,
                    has_draft: true,
                },
            )
            .unwrap();
        assert_eq!(revised.to, DesignSessionStatus::Running);
        assert_eq!(revised.event_type, "design.updated");

        assert!(S8_DESIGN_ADMISSION
            .run(
                &(),
                DesignAdmissionRequest {
                    design_id: "design-1".into(),
                    project_id: "proj-s8".into(),
                    current_status: DesignSessionStatus::Running,
                    op: DesignOp::Delete,
                    has_draft: false,
                },
            )
            .is_err());
    }
}
