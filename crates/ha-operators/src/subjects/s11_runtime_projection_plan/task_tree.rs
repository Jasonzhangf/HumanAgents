// ---- Shared TGS tree/phase/approval pure helpers (S11TaskTreeStatusAndPhaseChip) ----

pub fn tree_effective_task_status(
    effective_status: ha_types::TaskStatus,
    tree_live_descendant_count: usize,
    human_approval_required: bool,
    desc_waiting_human: bool,
    effective_blocked: bool,
    desc_blocked_waiting_human: bool,
) -> ha_types::TaskStatus {
    use ha_types::TaskStatus;
    if crate::status_projection_op::is_execution_active_task_status(effective_status)
        || tree_live_descendant_count > 0
    {
        TaskStatus::Running
    } else if human_approval_required || desc_waiting_human {
        if effective_blocked || desc_blocked_waiting_human {
            TaskStatus::Blocked
        } else {
            TaskStatus::Waiting
        }
    } else {
        effective_status
    }
}

/// Pure human-approval-required predicate reused by projection and dispatch.
pub fn is_human_approval_required_pure(
    eff_status: ha_types::TaskStatus,
    snap: &ha_types::TaskSnapshot,
) -> bool {
    if !crate::status_projection_op::is_attention_task_status(eff_status) {
        return false;
    }
    if snap.archived
        || matches!(
            snap.task_category,
            ha_types::TaskCategory::DesignMember
                | ha_types::TaskCategory::MemoryAudit
                | ha_types::TaskCategory::SystemDiagnostic
        )
        || matches!(
            snap.subagent_role,
            Some(ha_types::SubagentRole::Reviewer | ha_types::SubagentRole::Auditor)
        )
    {
        return false;
    }
    snap.pending_approval
        .as_ref()
        .is_some_and(|a| a.requires_human && a.current_approver == "human")
}

/// Shared TaskOpContext builder + enabled-op computation for runtime callers.
pub fn compute_enabled_task_ops_pure(
    effective: &ha_types::TaskSnapshot,
    is_paused: bool,
    is_agent_issued: bool,
    has_live_subtasks: bool,
    waiting_on_timer: bool,
    waiting_on_managed_exec: bool,
    caller_role: Option<ha_types::ConsoleAgentRole>,
    approval_channel: Option<ha_types::ApprovalChannel>,
    engineering_delivery_blocked_reason: Option<String>,
) -> Vec<crate::fsm::EnabledOp<crate::fsm::TaskOp>> {
    crate::fsm::enabled_task_operations(
        effective,
        &crate::fsm::TaskOpContext {
            is_agent_issued,
            has_live_subtasks,
            waiting_on_timer,
            waiting_on_managed_exec,
            is_paused,
            caller_role,
            approval_channel,
            engineering_delivery_blocked_reason,
        },
    )
}

/// Shared projected execution-phase resolution (S11TaskTreeStatusAndPhaseChip).
#[allow(clippy::too_many_arguments)]
pub fn resolve_projected_execution_phase_pure(
    subagent_role: Option<ha_types::SubagentRole>,
    has_live_auditor: bool,
    has_live_reviewer: bool,
    parent_rejected: bool,
    prior_sibling_rejected: bool,
    self_rejected: bool,
    desc_has_rejected_reviewer: bool,
) -> &'static str {
    match subagent_role {
        Some(ha_types::SubagentRole::Auditor) => return "auditing",
        Some(ha_types::SubagentRole::Reviewer) => return "reviewing",
        _ => {}
    }
    if has_live_auditor {
        return "auditing";
    }
    if has_live_reviewer {
        return "reviewing";
    }
    if self_rejected || parent_rejected || prior_sibling_rejected || desc_has_rejected_reviewer {
        return "rework";
    }
    "executing"
}
