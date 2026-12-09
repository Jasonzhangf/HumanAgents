//! Pure FSM Operator for two-layer Memory Proposal Approval (`MemoryApprovalStatus`).
//! Enforces the strict boundary:
//! - Independent Reviewer may ONLY auto-reject (`ReviewAutoReject`), NEVER approve into memory files.
//! - Human user is the SOLE authority for `HumanApprove` (`Pending -> Approved`).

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

/// Pure isolated operation-enablement table for `MemoryEntry`.
pub fn enabled_memory_approval_operations(
    entry: &MemoryEntry,
) -> Vec<EnabledOp<MemoryApprovalOp>> {
    let pending = entry.status == MemoryApprovalStatus::Pending;
    let auto_reject = if pending {
        EnabledOp::allow(MemoryApprovalOp::ReviewAutoReject)
    } else {
        EnabledOp::deny(MemoryApprovalOp::ReviewAutoReject, "仅待审批（pending）提案可由独立审查自动驳回")
    };
    let approve = if pending {
        EnabledOp::allow(MemoryApprovalOp::HumanApprove)
    } else {
        EnabledOp::deny(MemoryApprovalOp::HumanApprove, "该记忆提案已终态，不可重复批准")
    };
    let reject = if entry.status != MemoryApprovalStatus::Removed {
        EnabledOp::allow(MemoryApprovalOp::HumanReject)
    } else {
        EnabledOp::deny(MemoryApprovalOp::HumanReject, "该记忆条目已移除")
    };
    vec![auto_reject, approve, reject]
}

/// Pure state-transition validator enforcing two-layer authority (human-only approval).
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
    let ops = enabled_memory_approval_operations(entry);
    if let Some(found) = ops.into_iter().find(|o| o.op == op) {
        if !found.enabled {
            return Err(found.reason.unwrap_or_else(|| {
                format!(
                    "[MemoryApprovalFSM 拒绝] 状态 {:?} 不允许执行 {:?}",
                    entry.status, op
                )
            }));
        }
    }
    let next = match op {
        MemoryApprovalOp::HumanApprove => MemoryApprovalStatus::Approved,
        MemoryApprovalOp::ReviewAutoReject | MemoryApprovalOp::HumanReject => {
            MemoryApprovalStatus::Removed
        }
    };
    Ok(next)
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
