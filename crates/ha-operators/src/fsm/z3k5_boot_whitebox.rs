//! Whitebox behavioral and zero-branch regression tests for Z3K-5 boot_fsm_op refactor.

use super::boot_fsm_op::*;
use super::*;

const PURE_HEADER: &str = concat!("// @chip:", "circuit-pure");
const BOOT_SRC: &str = include_str!("boot_fsm_op.rs");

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
fn z3k5_boot_target_declares_circuit_pure_and_zero_branch() {
    assert!(
        BOOT_SRC.lines().take(24).any(|line| line.trim() == PURE_HEADER),
        "boot_fsm_op.rs must declare the circuit-pure header"
    );
    assert_eq!(
        count_if_match_tokens(BOOT_SRC),
        0,
        "boot_fsm_op.rs must have zero handwritten if/match tokens"
    );
}

#[test]
fn z3k5_boot_routing_and_storm_gate_preserve_semantics() {
    assert_eq!(
        resolve_wakeup_holder_route("p1:implicit", Some("p1")).as_ref(),
        "p1:explicit"
    );
    assert_eq!(
        resolve_wakeup_holder_route("global:implicit", Some("global")).as_ref(),
        "global:ceo"
    );
    assert_eq!(
        resolve_wakeup_holder_route("p1:explicit", Some("p1")).as_ref(),
        "p1:explicit"
    );
    assert_eq!(
        evaluate_startup_storm_gate(false, 5, 3, true),
        StartupStormGateDecision::TriggerGatePause
    );
    assert_eq!(
        evaluate_startup_storm_gate(true, 5, 3, true),
        StartupStormGateDecision::ProceedNormalBoot
    );
    assert_eq!(
        evaluate_startup_storm_gate(false, 5, 3, false),
        StartupStormGateDecision::ProceedNormalBoot
    );
}
