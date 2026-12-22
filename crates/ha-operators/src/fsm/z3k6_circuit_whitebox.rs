//! Whitebox behavioral and zero-branch regression tests for Z3K-6 circuit_fsm_op refactor.

use super::circuit_fsm_op::*;
use crate::provider_health_op::CircuitState;

const PURE_HEADER: &str = concat!("// @chip:", "circuit-pure");
const CIRCUIT_SRC: &str = include_str!("circuit_fsm_op.rs");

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
fn z3k6_circuit_target_declares_circuit_pure_and_zero_branch() {
    assert!(
        CIRCUIT_SRC.lines().take(24).any(|line| line.trim() == PURE_HEADER),
        "circuit_fsm_op.rs must declare the circuit-pure header"
    );
    assert_eq!(
        count_if_match_tokens(CIRCUIT_SRC),
        0,
        "circuit_fsm_op.rs must have zero handwritten if/match tokens"
    );
}

#[test]
fn z3k6_circuit_transition_guards_and_errors_preserve_semantics() {
    let facts = CircuitTransitionFacts {
        threshold_reached: true,
        cooldown_expired: false,
    };
    assert_eq!(
        evaluate_circuit_transition_with_rules(
            CIRCUIT_TRANSITIONS,
            CircuitState::Degraded,
            CircuitOp::RecordFailure,
            facts,
        )
        .unwrap(),
        CircuitState::Open
    );
    assert_eq!(
        evaluate_circuit_transition_with_rules(
            CIRCUIT_TRANSITIONS,
            CircuitState::Degraded,
            CircuitOp::RecordSuccess,
            facts,
        )
        .unwrap(),
        CircuitState::Healthy
    );
    let deny = evaluate_circuit_transition_with_rules(
        CIRCUIT_TRANSITIONS,
        CircuitState::Open,
        CircuitOp::RouteRequest,
        facts,
    )
    .unwrap_err();
    assert!(deny.contains("禁止路由请求"));
    assert!(check_circuit_op_enabled_with_rules(
        CIRCUIT_TRANSITIONS,
        CircuitState::Open,
        CircuitOp::RouteRequest
    )
    .unwrap() == false);
    assert!(check_circuit_op_enabled_with_rules(
        CIRCUIT_TRANSITIONS,
        CircuitState::Healthy,
        CircuitOp::RouteRequest
    )
    .unwrap());

    let mut conflicting = CIRCUIT_TRANSITIONS.to_vec();
    conflicting.push(CircuitTransitionRule::new(
        CircuitState::Degraded,
        CircuitOp::RecordFailure,
        Some(true),
        Some(false),
        CircuitState::Healthy,
    ));
    assert_eq!(
        evaluate_circuit_transition_with_rules(
            &conflicting,
            CircuitState::Degraded,
            CircuitOp::RecordFailure,
            facts,
        )
        .unwrap_err(),
        "TABLE_RULE_AMBIGUOUS"
    );
}
