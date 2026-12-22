//! Whitebox tests for strict CEO escalation boundaries (BUG-2026-1221-CEO-ESCALATION-BOUNDARY):
//! 1. Non-global project `implicit` and subagents NEVER return/escalate directly to `global:ceo`.
//! 2. `build_escalation_chain_for_origin` omits `global:ceo` for non-global project tasks.
//! 3. `evaluate_comm_send_route_with_caller` & `s3_ticket_create_admission` block non-Explicit -> CEO.
//! 4. `REVIEW_WAKEUP_RETRY_POLICY_TABLE` never escalates non-CEO `ReadyForReview` to CEO.
//! 5. `ZOMBIE_COORD_TABLE` never escalates internal `requires_human=false` blocked tasks to CEO,
//!    and DOES escalate timed-out non-global Explicit `requires_human=true` human waits to CEO.
//! 6. `authorize_approval_resolution` allows CEO approval ONLY when `current_approver == global:ceo`
//!    and `blocked_capability.is_none()`.

use ha_operators::escalation_op::{
    build_escalation_chain_for_origin, resolve_escalation_approver_decision,
    resolve_lineage_return_target, resolve_ticket_issuer_target, LineageReturnCandidates,
};
use ha_operators::fsm::{
    evaluate_review_wakeup_retry_policy, evaluate_zombie_coord_step,
    ReviewWakeupRetryAction, ReviewWakeupRetryFacts, ZombieCoordOp, MAX_REVIEW_WAKEUP_ATTEMPTS,
};
use ha_types::{
    default_explicit_agent_for_project, default_implicit_agent_for_project, ApprovalKind,
    ConsoleAgentRole, DEFAULT_CEO_AGENT_KEY,
};
use std::collections::HashSet;

#[test]
fn non_global_lineage_return_never_bypasses_explicit_to_ceo() {
    let exp = default_explicit_agent_for_project("proj-a");
    let imp = default_implicit_agent_for_project("proj-a");
    let reg: HashSet<String> = [exp.clone(), imp.clone(), DEFAULT_CEO_AGENT_KEY.to_string()]
        .into_iter()
        .collect();

    // Case 1: proj-a:implicit executing a task created by proj-a:explicit with a CEO ticket
    let cands_with_ceo_ticket = LineageReturnCandidates {
        parent_agent_key: None,
        ticket_issuer_key: Some(DEFAULT_CEO_AGENT_KEY),
        creator_id: Some(&exp),
        origin_initiator_key: Some(DEFAULT_CEO_AGENT_KEY),
        project_id: Some("proj-a"),
    };
    assert_eq!(
        resolve_lineage_return_target(&cands_with_ceo_ticket, &imp, &reg),
        exp,
        "non-global implicit with CEO ticket MUST return to project explicit, NEVER global:ceo"
    );

    // Case 2: even when creator_id is empty and explicit is unregistered, non-global project stays in project
    let empty_reg = HashSet::new();
    let orphan_cands = LineageReturnCandidates {
        parent_agent_key: None,
        ticket_issuer_key: Some(DEFAULT_CEO_AGENT_KEY),
        creator_id: None,
        origin_initiator_key: Some(DEFAULT_CEO_AGENT_KEY),
        project_id: Some("proj-a"),
    };
    assert_eq!(
        resolve_lineage_return_target(&orphan_cands, &imp, &empty_reg),
        exp,
        "non-global orphan task MUST return to <project>:explicit, NEVER global:ceo"
    );

    // Case 3: global project still returns to global:ceo
    let global_cands = LineageReturnCandidates {
        parent_agent_key: None,
        ticket_issuer_key: None,
        creator_id: None,
        origin_initiator_key: Some(DEFAULT_CEO_AGENT_KEY),
        project_id: Some("global"),
    };
    assert_eq!(
        resolve_lineage_return_target(&global_cands, "global:implicit", &reg),
        DEFAULT_CEO_AGENT_KEY
    );
}

#[test]
fn resolve_ticket_issuer_target_prefers_creator_and_parent_over_ceo_ticket() {
    let exp = default_explicit_agent_for_project("proj-a");
    assert_eq!(
        resolve_ticket_issuer_target(
            Some(DEFAULT_CEO_AGENT_KEY),
            None,
            Some(&exp),
            DEFAULT_CEO_AGENT_KEY,
        ),
        exp,
        "same-project creator must beat CEO ticket issuer"
    );
}

#[test]
fn non_global_escalation_chain_excludes_global_ceo() {
    let exp = default_explicit_agent_for_project("proj-a");
    let imp = default_implicit_agent_for_project("proj-a");
    for req_by in [&imp, &exp] {
        let (chain, _approver, _req_human) = build_escalation_chain_for_origin(
            req_by,
            Some("proj-a"),
            DEFAULT_CEO_AGENT_KEY,
            &ApprovalKind::Feedback,
        );
        assert!(
            !chain.iter().any(|x| x == DEFAULT_CEO_AGENT_KEY),
            "non-global escalation chain for {req_by} must NOT contain global:ceo, got {chain:?}"
        );
    }

    // Global project chain keeps global:ceo
    let (g_chain, _, _) = build_escalation_chain_for_origin(
        "global:implicit",
        Some("global"),
        DEFAULT_CEO_AGENT_KEY,
        &ApprovalKind::Feedback,
    );
    assert!(g_chain.iter().any(|x| x == DEFAULT_CEO_AGENT_KEY));
}

#[test]
fn non_explicit_approver_normalization_never_falls_back_to_ceo() {
    let exp = default_explicit_agent_for_project("proj-a");
    let imp = default_implicit_agent_for_project("proj-a");
    let (approver, req_human) = resolve_escalation_approver_decision(
        &imp,
        ConsoleAgentRole::Implicit,
        Some("proj-a"),
        DEFAULT_CEO_AGENT_KEY,
        true,
        false,
    );
    assert_eq!(
        approver, exp,
        "non-global implicit ask.agent must resolve to <project>:explicit, never global:ceo"
    );
    assert!(!req_human);

    // Explicit calling ask.agent still routes to global:ceo (Requirement 2b)
    let (ceo_approver, ceo_req_human) = resolve_escalation_approver_decision(
        &exp,
        ConsoleAgentRole::Explicit,
        Some("proj-a"),
        "human",
        true,
        false,
    );
    assert_eq!(ceo_approver, DEFAULT_CEO_AGENT_KEY);
    assert!(!ceo_req_human);
}

#[test]
fn review_wakeup_retry_policy_never_escalates_non_ceo_to_ceo() {
    let final_retry = MAX_REVIEW_WAKEUP_ATTEMPTS.saturating_sub(1);
    let action = evaluate_review_wakeup_retry_policy(ReviewWakeupRetryFacts {
        target_owner_is_busy: false,
        target_owner_waits_for_human: false,
        target_owner_is_ceo: false,
        attempt_count: final_retry,
        cooldown_elapsed: true,
    });
    assert_eq!(
        action,
        ReviewWakeupRetryAction::DeliverToOwner,
        "non-CEO FinalRetry must retry owner, never escalate single-project RFR to global:ceo"
    );

    let exhausted = evaluate_review_wakeup_retry_policy(ReviewWakeupRetryFacts {
        target_owner_is_busy: false,
        target_owner_waits_for_human: false,
        target_owner_is_ceo: false,
        attempt_count: MAX_REVIEW_WAKEUP_ATTEMPTS,
        cooldown_elapsed: true,
    });
    assert_eq!(exhausted, ReviewWakeupRetryAction::ConvergeFailed);
}

#[test]
fn zombie_coord_internal_blocked_never_escalates_to_ceo() {
    let second = ha_operators::fsm::ZombieCoordFacts::internal_blocked(false, 1, true);
    let (_, op, _) = evaluate_zombie_coord_step(&second);
    assert_eq!(
        op,
        ZombieCoordOp::WakeOwner,
        "internal non-human blocked task on attempt 2 must wake owner, NEVER escalate to CEO"
    );

    let human_timeout = ha_operators::fsm::ZombieCoordFacts {
        requires_human: true,
        human_wait_ceo_timeout_eligible: true,
        has_live_adjudication: false,
        prev_attempts: 0,
        cooldown_elapsed: true,
    };
    assert_eq!(
        evaluate_zombie_coord_step(&human_timeout).1,
        ZombieCoordOp::EscalateHumanTimeoutToCeo
    );
}

#[test]
fn authorize_approval_allows_ceo_only_on_timed_out_non_capability_approval() {
    use ha_operators::fsm::{authorize_approval_resolution_with_role, ApprovalResolutionDirective};
    use ha_types::{ApprovalChannel, BlockedCapability};

    // CEO can approve once current_approver == global:ceo and no blocked_capability
    assert_eq!(
        authorize_approval_resolution_with_role(
            ApprovalChannel::Agent,
            Some(ConsoleAgentRole::Ceo),
            "approve",
            true,
            DEFAULT_CEO_AGENT_KEY,
            "proj-a:explicit",
            None,
        ),
        Ok(ApprovalResolutionDirective::Proceed)
    );

    // Non-CEO agent cannot approve requires_human even if current_approver == global:ceo
    assert!(authorize_approval_resolution_with_role(
        ApprovalChannel::Agent,
        Some(ConsoleAgentRole::Explicit),
        "approve",
        true,
        DEFAULT_CEO_AGENT_KEY,
        "proj-a:explicit",
        None,
    )
    .is_err());

    // Pre-timeout (current_approver == "human") cannot be approved by CEO
    assert!(authorize_approval_resolution_with_role(
        ApprovalChannel::Agent,
        Some(ConsoleAgentRole::Ceo),
        "approve",
        true,
        "human",
        "proj-a:explicit",
        None,
    )
    .is_err());

    // BlockedCapability (destructive action) still refuses CEO and redirects to human
    assert_eq!(
        authorize_approval_resolution_with_role(
            ApprovalChannel::Agent,
            Some(ConsoleAgentRole::Ceo),
            "approve",
            true,
            DEFAULT_CEO_AGENT_KEY,
            "proj-a:explicit",
            Some(BlockedCapability::BulkDelete),
        ),
        Ok(ApprovalResolutionDirective::RefuseAndEscalateToHuman)
    );
}
