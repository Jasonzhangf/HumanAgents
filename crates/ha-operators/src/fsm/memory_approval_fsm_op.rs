//! Pure FSM Operator for two-layer Memory Proposal Approval (`MemoryApprovalStatus`).
//! Enforces the strict boundary:
//! - Independent Reviewer may ONLY auto-reject (`ReviewAutoReject`), NEVER approve into memory files.
//! - Human user is the SOLE authority for `HumanApprove` (`Pending -> Approved`).

use super::table_engine::{
    table_enabled_operations, table_evaluate_transition, table_is_op_enabled, TransitionRule,
};
use super::EnabledOp;
use ha_types::{MemoryApprovalStatus, MemoryEntry};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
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

const MEMORY_APPROVAL_TRANSITIONS: &[TransitionRule<MemoryApprovalStatus, MemoryApprovalOp>] = &[
    TransitionRule::new(MemoryApprovalStatus::Pending, MemoryApprovalOp::ReviewAutoReject, MemoryApprovalStatus::Removed),
    TransitionRule::new(MemoryApprovalStatus::Pending, MemoryApprovalOp::HumanApprove, MemoryApprovalStatus::Approved),
    TransitionRule::new(MemoryApprovalStatus::Pending, MemoryApprovalOp::HumanReject, MemoryApprovalStatus::Removed),
    TransitionRule::new(MemoryApprovalStatus::Approved, MemoryApprovalOp::HumanReject, MemoryApprovalStatus::Removed),
];

fn memory_approval_deny_reason(_status: MemoryApprovalStatus, op: MemoryApprovalOp) -> &'static str {
    match op {
        MemoryApprovalOp::ReviewAutoReject => "仅待审批（pending）提案可由独立审查自动驳回",
        MemoryApprovalOp::HumanApprove => "该记忆提案已终态，不可重复批准",
        MemoryApprovalOp::HumanReject => "该记忆条目已移除",
    }
}

/// Pure table-driven operation-enablement query for `MemoryEntry`.
pub fn enabled_memory_approval_operations(
    entry: &MemoryEntry,
) -> Vec<EnabledOp<MemoryApprovalOp>> {
    table_enabled_operations(
        entry.status,
        ALL_MEMORY_APPROVAL_OPS,
        MEMORY_APPROVAL_TRANSITIONS,
        memory_approval_deny_reason,
    )
}

pub fn is_memory_approval_op_enabled(status: MemoryApprovalStatus, op: MemoryApprovalOp) -> bool {
    table_is_op_enabled(status, op, MEMORY_APPROVAL_TRANSITIONS)
}

/// Pure table-driven state-transition validator enforcing two-layer authority (human-only approval).
pub fn evaluate_memory_approval_transition(
    entry: &MemoryEntry,
    op: MemoryApprovalOp,
    is_human_actor: bool,
) -> Result<MemoryApprovalStatus, String> {
    if op == MemoryApprovalOp::HumanApprove && !is_human_actor {
        return Err(
            "[MemoryApprovalFSM 拒绝] 记忆/Skill 提案批准仅限人类终审，独立 Reviewer 或后台 Agent 禁止自动放行落盘。"
                .to_string(),
        );
    }
    table_evaluate_transition(
        entry.status,
        op,
        MEMORY_APPROVAL_TRANSITIONS,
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
        assert!(evaluate_memory_approval_transition(&e, MemoryApprovalOp::HumanApprove, false).is_err());
        assert_eq!(
            evaluate_memory_approval_transition(&e, MemoryApprovalOp::HumanApprove, true).unwrap(),
            MemoryApprovalStatus::Approved
        );
        assert_eq!(
            evaluate_memory_approval_transition(&e, MemoryApprovalOp::ReviewAutoReject, false).unwrap(),
            MemoryApprovalStatus::Removed
        );

        let done = mk_entry(MemoryApprovalStatus::Approved);
        assert!(evaluate_memory_approval_transition(&done, MemoryApprovalOp::HumanApprove, true).is_err());
        assert_eq!(
            evaluate_memory_approval_transition(&done, MemoryApprovalOp::HumanReject, true).unwrap(),
            MemoryApprovalStatus::Removed
        );
        let removed = mk_entry(MemoryApprovalStatus::Removed);
        assert!(evaluate_memory_approval_transition(&removed, MemoryApprovalOp::HumanReject, true).is_err());
    }
}
