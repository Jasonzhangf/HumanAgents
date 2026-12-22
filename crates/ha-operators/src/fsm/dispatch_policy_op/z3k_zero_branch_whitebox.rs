//! Whitebox behavioral and zero-branch regression tests for Z3K-3 dispatch_policy_op refactor.

use super::*;

const PURE_HEADER: &str = concat!("// @chip:", "circuit-pure");

const Z3K3_TARGETS: &[(&str, &str)] = &[
    ("archive_validation.rs", include_str!("archive_validation.rs")),
    ("kind_admission.rs", include_str!("kind_admission.rs")),
    ("plan_tables.rs", include_str!("plan_tables.rs")),
    ("response.rs", include_str!("response.rs")),
    ("swarm_role.rs", include_str!("swarm_role.rs")),
    ("swarm_send.rs", include_str!("swarm_send.rs")),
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
fn z3k3_dispatch_policy_targets_declare_circuit_pure_and_zero_branch() {
    for (rel, src) in Z3K3_TARGETS {
        assert!(
            src.lines().take(24).any(|line| line.trim() == PURE_HEADER),
            "{rel} must declare the circuit-pure header"
        );
        let prod = production_prefix(&src);
        assert_eq!(
            count_if_match_tokens(prod),
            0,
            "{rel} production section must have zero handwritten if/match tokens"
        );
    }
}

#[test]
fn z3k3_dispatch_role_and_archive_guards_preserve_semantics() {
    assert_eq!(
        parse_swarm_spawn_role_strict(Some(" Reviewer ")).unwrap(),
        Some(RequestedSwarmRole::Subagent(SubagentRole::Reviewer))
    );
    assert!(parse_swarm_spawn_role_strict(Some("implementer")).is_err());
    assert!(parse_swarm_spawn_role_strict(Some("  ")).unwrap().is_none());

    let coding = lookup_admission_by_task_kind(TaskKind::Coding);
    let err = validate_dispatch_archive_facts("p1", &coding, &[], &["BUG-1".into()])
        .expect_err("missing explicit archive id must fail closed");
    assert!(err.contains("BUG-1"), "missing id must be reported: {err}");

    assert_eq!(
        evaluate_swarm_role_and_target_admission(
            "p1:explicit",
            None,
            false,
            Some("p1"),
            None,
            None,
        )
        .unwrap(),
        SwarmTopologyRoute::SameProjectHandoffToImplicitLeader {
            project_id: "p1".into(),
            implicit_leader_key: "p1:implicit".into(),
        }
    );
    assert!(evaluate_swarm_role_and_target_admission(
        "global:ceo",
        None,
        false,
        Some("global"),
        Some("p2:implicit"),
        None,
    )
    .is_err());
    assert_eq!(
        evaluate_swarm_role_and_target_admission(
            "global:ceo",
            None,
            false,
            Some("global"),
            Some("p2:explicit"),
            None,
        )
        .unwrap(),
        SwarmTopologyRoute::CrossProjectToTargetExplicit {
            target_project_id: "p2".into(),
            target_explicit_key: "p2:explicit".into(),
        }
    );
}

#[test]
fn z3k3_delivery_event_identity_and_empty_journal_guard() {
    let ev = build_collab_delivery_event_id("ticket_wakeup", "p2:explicit", "tkt-1", "10");
    assert_eq!(ev, "ev:ticket_wakeup:p2:explicit:tkt-1:10");
    assert_eq!(
        resolve_collab_delivery_event_id(Some(&ev), "ticket_wakeup", None).as_deref(),
        Some(ev.as_str())
    );
    assert_eq!(
        resolve_collab_delivery_event_id(Some("evt-9"), "comm_send", None).as_deref(),
        Some("event:evt-9")
    );
    assert!(resolve_swarm_redelivery(&[], "evt-missing", TaskStatus::Created).is_err());
}
