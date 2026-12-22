// @chip:circuit-pure
//! Pure Ontology-Bound FSM Operator for two-layer Memory Proposal Approval (`MemoryApprovalStatus`).
//! Enforces the strict boundary:
//! - Independent Reviewer may ONLY auto-reject (`ReviewAutoReject`), NEVER approve into memory files.
//! - Human user is the SOLE authority for `HumanApprove` (`Pending -> Approved`).

use super::EnabledOp;
use ha_config::ha_ontology;
use ha_types::{MemoryApprovalStatus, MemoryEntry};
use pipeline_runtime::ontology::{TransitionRule as OntologyTransitionRule, Transitions};
use pipeline_runtime::operators::{cmp, logic, mux};
use serde::{Deserialize, Serialize};
use std::sync::OnceLock;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryApprovalOp {
    ReviewAutoReject,
    HumanApprove,
    HumanReject,
}

const ALL_MEMORY_APPROVAL_OPS: &[MemoryApprovalOp] = &[
    MemoryApprovalOp::ReviewAutoReject,
    MemoryApprovalOp::HumanApprove,
    MemoryApprovalOp::HumanReject,
];

fn memory_guard_allow(_: &()) -> Result<(), &'static str> {
    Ok(())
}

const fn mem_edge(
    from: MemoryApprovalStatus,
    op: MemoryApprovalOp,
    to: MemoryApprovalStatus,
) -> OntologyTransitionRule<MemoryApprovalStatus, MemoryApprovalOp, ()> {
    OntologyTransitionRule {
        from,
        op,
        to,
        guard: memory_guard_allow,
    }
}

const MEMORY_APPROVAL_ONTOLOGY_TRANSITIONS: &[OntologyTransitionRule<
    MemoryApprovalStatus,
    MemoryApprovalOp,
    (),
>] = &[
    mem_edge(
        MemoryApprovalStatus::Pending,
        MemoryApprovalOp::ReviewAutoReject,
        MemoryApprovalStatus::Removed,
    ),
    mem_edge(
        MemoryApprovalStatus::Pending,
        MemoryApprovalOp::HumanApprove,
        MemoryApprovalStatus::Approved,
    ),
    mem_edge(
        MemoryApprovalStatus::Pending,
        MemoryApprovalOp::HumanReject,
        MemoryApprovalStatus::Removed,
    ),
    mem_edge(
        MemoryApprovalStatus::Approved,
        MemoryApprovalOp::HumanReject,
        MemoryApprovalStatus::Removed,
    ),
];

fn memory_approval_transitions(
) -> &'static Transitions<'static, MemoryApprovalStatus, MemoryApprovalOp, ()> {
    static TRANSITIONS: OnceLock<Transitions<'static, MemoryApprovalStatus, MemoryApprovalOp, ()>> =
        OnceLock::new();
    TRANSITIONS.get_or_init(|| {
        ha_ontology()
            .transitions("MemoryEntry", MEMORY_APPROVAL_ONTOLOGY_TRANSITIONS)
            .expect("MemoryEntry transition table must bind cleanly against ha_ontology()")
    })
}

fn memory_approval_deny_reason(
    _status: MemoryApprovalStatus,
    op: MemoryApprovalOp,
) -> &'static str {
    mux::mux2(
        cmp::eq(op, MemoryApprovalOp::ReviewAutoReject),
        "仅待审批（pending）提案可由独立审查自动驳回",
        mux::mux2(
            cmp::eq(op, MemoryApprovalOp::HumanApprove),
            "该记忆提案已终态，不可重复批准",
            "该记忆条目已移除",
        ),
    )
}

/// Pure ontology-bound operation-enablement query for `MemoryEntry`.
pub fn enabled_memory_approval_operations(entry: &MemoryEntry) -> Vec<EnabledOp<MemoryApprovalOp>> {
    super::table_engine::ontology_enabled_operations(
        memory_approval_transitions(),
        entry.status,
        ALL_MEMORY_APPROVAL_OPS,
        &(),
        memory_approval_deny_reason,
    )
}

pub fn is_memory_approval_op_enabled(status: MemoryApprovalStatus, op: MemoryApprovalOp) -> bool {
    super::table_engine::ontology_evaluate_transition(
        memory_approval_transitions(),
        status,
        op,
        &(),
        memory_approval_deny_reason,
    )
    .is_ok()
}

/// Pure ontology-bound state-transition validator enforcing two-layer authority (human-only approval).
pub fn evaluate_memory_approval_transition(
    entry: &MemoryEntry,
    op: MemoryApprovalOp,
    is_human_actor: bool,
) -> Result<MemoryApprovalStatus, String> {
    let non_human_approve = logic::and(
        cmp::eq(op, MemoryApprovalOp::HumanApprove),
        logic::not(is_human_actor),
    );
    let Some(()) = logic::not(non_human_approve).then_some(()) else {
        return Err(
            "[MemoryApprovalFSM 拒绝] 记忆/Skill 提案批准仅限人类终审，独立 Reviewer 或后台 Agent 禁止自动放行落盘。"
                .to_string(),
        );
    };
    super::table_engine::ontology_evaluate_transition(
        memory_approval_transitions(),
        entry.status,
        op,
        &(),
        memory_approval_deny_reason,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use ha_types::MemoryTargetScope;

    fn mk_entry(status: MemoryApprovalStatus) -> MemoryEntry {
        MemoryEntry {
            id: "mem-1".into(),
            scope: MemoryTargetScope::ProjectMemory,
            project_id: Some("p1".into()),
            task_id: None,
            checkpoint_id: None,
            title: "rule".into(),
            content: "body".into(),
            target_skill: None,
            target_file: "MEMORY.md".into(),
            status,
            approved: false,
            created_at: "2026-12-09T00:00:00Z".into(),
            review_advice: None,
            is_meta_reflection: false,
        }
    }

    #[test]
    fn memory_approval_fsm_blocks_non_human_approve_and_allows_reviewer_reject() {
        let e = mk_entry(MemoryApprovalStatus::Pending);
        assert!(
            evaluate_memory_approval_transition(&e, MemoryApprovalOp::HumanApprove, false).is_err()
        );
        assert_eq!(
            evaluate_memory_approval_transition(&e, MemoryApprovalOp::HumanApprove, true).unwrap(),
            MemoryApprovalStatus::Approved
        );
        assert_eq!(
            evaluate_memory_approval_transition(&e, MemoryApprovalOp::ReviewAutoReject, false)
                .unwrap(),
            MemoryApprovalStatus::Removed
        );

        let done = mk_entry(MemoryApprovalStatus::Approved);
        assert!(
            evaluate_memory_approval_transition(&done, MemoryApprovalOp::HumanApprove, true)
                .is_err()
        );
        assert_eq!(
            evaluate_memory_approval_transition(&done, MemoryApprovalOp::HumanReject, true)
                .unwrap(),
            MemoryApprovalStatus::Removed
        );
        let removed = mk_entry(MemoryApprovalStatus::Removed);
        assert!(
            evaluate_memory_approval_transition(&removed, MemoryApprovalOp::HumanReject, true)
                .is_err()
        );
    }
}
