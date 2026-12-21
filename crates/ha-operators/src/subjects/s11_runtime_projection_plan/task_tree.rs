// @chip:circuit-pure
// ---- Shared TGS tree/phase/approval pure helpers (S11TaskTreeStatusAndPhaseChip) ----
use pipeline_runtime::operators::{cmp, logic, mux};

pub fn tree_effective_task_status(
    effective_status: ha_types::TaskStatus,
    tree_live_descendant_count: usize,
    human_approval_required: bool,
    desc_waiting_human: bool,
    effective_blocked: bool,
    desc_blocked_waiting_human: bool,
) -> ha_types::TaskStatus {
    use ha_types::TaskStatus;
    let execution_active = logic::or(
        crate::status_projection_op::is_execution_active_task_status(effective_status),
        tree_live_descendant_count > 0,
    );
    let approval_wait = logic::or(human_approval_required, desc_waiting_human);
    let blocked = logic::or(effective_blocked, desc_blocked_waiting_human);
    let approval_status = mux::mux2(blocked, TaskStatus::Blocked, TaskStatus::Waiting);
    mux::mux2(
        execution_active,
        TaskStatus::Running,
        mux::mux2(approval_wait, approval_status, effective_status),
    )
}

/// Pure human-approval-required predicate reused by projection and dispatch.
pub fn is_human_approval_required_pure(
    eff_status: ha_types::TaskStatus,
    snap: &ha_types::TaskSnapshot,
) -> bool {
    let Some(()) = crate::status_projection_op::is_attention_task_status(eff_status).then_some(())
    else {
        return false;
    };
    let excluded_category = logic::or3(
        cmp::eq(snap.task_category, ha_types::TaskCategory::DesignMember),
        cmp::eq(snap.task_category, ha_types::TaskCategory::MemoryAudit),
        cmp::eq(snap.task_category, ha_types::TaskCategory::SystemDiagnostic),
    );
    let excluded_role = logic::or(
        cmp::eq(snap.subagent_role, Some(ha_types::SubagentRole::Reviewer)),
        cmp::eq(snap.subagent_role, Some(ha_types::SubagentRole::Auditor)),
    );
    let excluded = logic::or3(snap.archived, excluded_category, excluded_role);
    let Some(()) = logic::not(excluded).then_some(()) else {
        return false;
    };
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
    let role_is_auditor = cmp::eq(subagent_role, Some(ha_types::SubagentRole::Auditor));
    let role_is_reviewer = cmp::eq(subagent_role, Some(ha_types::SubagentRole::Reviewer));
    let rework = logic::or3(parent_rejected, prior_sibling_rejected, self_rejected)
        || desc_has_rejected_reviewer;
    mux::mux2(
        role_is_auditor,
        "auditing",
        mux::mux2(
            role_is_reviewer,
            "reviewing",
            mux::mux2(
                has_live_auditor,
                "auditing",
                mux::mux2(
                    has_live_reviewer,
                    "reviewing",
                    mux::mux2(rework, "rework", "executing"),
                ),
            ),
        ),
    )
}
