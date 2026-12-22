//! Whitebox behavioral and zero-branch regression tests for Z3K-4 fsm infra refactor.

use super::*;

const PURE_HEADER: &str = concat!("// @chip:", "circuit-pure");

const Z3K4_TARGETS: &[(&str, &str)] = &[
    ("cluster_lease_fsm_op.rs", include_str!("cluster_lease_fsm_op.rs")),
    ("queue_admission_op.rs", include_str!("queue_admission_op.rs")),
    ("runtime_policy_dag.rs", include_str!("runtime_policy_dag.rs")),
    (
        "ticket_holder_watchdog_op.rs",
        include_str!("ticket_holder_watchdog_op.rs"),
    ),
];

fn production_prefix(src: &str) -> &str {
    src.split("#[cfg(test)]").next().unwrap_or(src)
}

fn count_if_match_tokens(src: &str) -> usize {
    let code_only: String = src
        .lines()
        .filter(|line| !line.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    code_only
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .filter(|tok| *tok == "if" || *tok == "match")
        .count()
}

#[test]
fn z3k4_fsm_infra_targets_declare_circuit_pure_and_zero_branch() {
    for (rel, src) in Z3K4_TARGETS {
        assert!(
            src.lines().take(24).any(|line| line.trim() == PURE_HEADER),
            "{rel} must declare the circuit-pure header"
        );
        let prod = production_prefix(src);
        assert_eq!(
            count_if_match_tokens(prod),
            0,
            "{rel} production section must have zero handwritten if/match tokens"
        );
    }
}

#[test]
fn z3k4_cluster_lease_epoch_fence_and_promotion_preserved() {
    use cluster_lease_fsm_op::*;
    let stale = evaluate_cluster_lease_transition(
        ClusterRoleState::ActiveCeo,
        5,
        ClusterLeaseEvent::RemoteCeoHeartbeat { remote_epoch: 5 },
    );
    assert_eq!(stale.next_role, ClusterRoleState::ActiveCeo);
    assert!(!stale.changed);
    let newer = evaluate_cluster_lease_transition(
        ClusterRoleState::ActiveCeo,
        5,
        ClusterLeaseEvent::RemoteCeoHeartbeat { remote_epoch: 6 },
    );
    assert_eq!(newer.next_role, ClusterRoleState::LocalPresident);
    assert_eq!(newer.next_epoch, 6);
    let promoted = evaluate_cluster_lease_transition(
        ClusterRoleState::LocalPresident,
        6,
        ClusterLeaseEvent::LeaseTimeoutCheck {
            now_ms: 100_000,
            last_heartbeat_ms: 10_000,
            lease_ttl_ms: 60_000,
        },
    );
    assert_eq!(promoted.next_role, ClusterRoleState::ActiveCeo);
    assert_eq!(promoted.next_epoch, 7);
}

#[test]
fn z3k4_watchdog_and_queue_admission_preserve_priorities() {
    use queue_admission_op::*;
    use ticket_holder_watchdog_op::*;

    let mut facts = TicketHolderWatchdogFacts {
        age_secs: 120,
        holder_is_busy: false,
        holder_is_paused: false,
        has_provider_error: false,
        provider_error_already_reported: false,
        wake_count: 0,
        secs_since_last_wake: None,
    };
    assert_eq!(
        evaluate_ticket_holder_watchdog(&facts),
        Some(TicketHolderWatchdogOp::WakeHolder)
    );
    facts.age_secs = 20;
    assert_eq!(evaluate_ticket_holder_watchdog(&facts), None);
    facts.holder_is_paused = true;
    facts.holder_is_busy = true;
    facts.has_provider_error = true;
    assert_eq!(
        classify_ticket_holder_watchdog_state(&facts),
        TicketHolderWatchdogState::Unknown
    );

    assert_eq!(
        evaluate_queue_admission(QueueAdmissionFacts {
            paused: true,
            dependency_failed: true,
            ..Default::default()
        }),
        QueueAdmissionDecision::Wait
    );
    assert_eq!(
        evaluate_queue_admission(QueueAdmissionFacts {
            dependency_failed: true,
            ..Default::default()
        }),
        QueueAdmissionDecision::FailDependency
    );
    assert_eq!(ProjectSwarmMode::Parallel.as_str(), "parallel");
    let policy = evaluate_project_swarm_concurrency_policy(
        &ha_types::ProjectConcurrencyConfig {
            high_concurrency: true,
            max_concurrency: 8,
            berserk_mode: false,
        },
    );
    assert_eq!(policy.effective_worker_queue_cap, 7);
}

#[test]
fn z3k4_runtime_policy_validation_and_authority_preserved() {
    use runtime_policy_dag::*;
    let mut ov = RuntimePolicyTableOverride::default();
    ov.role_sandbox_unrestricted.insert("bogus".into(), true);
    assert!(validate_runtime_policy_override(&ov).is_err());

    assert!(authorize_policy_table_mutation(
        ha_types::ConsoleAgentRole::Explicit,
        Some("p1"),
        PolicyMutationScope::Project("p1"),
    )
    .is_ok());
    assert!(authorize_policy_table_mutation(
        ha_types::ConsoleAgentRole::Explicit,
        Some("p1"),
        PolicyMutationScope::Global,
    )
    .is_err());
    assert!(authorize_policy_table_mutation(
        ha_types::ConsoleAgentRole::Implicit,
        Some("p1"),
        PolicyMutationScope::Project("p1"),
    )
    .is_err());
}
