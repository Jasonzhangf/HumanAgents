use ha_compile_gate::check_handwritten_string_match;
use ha_operators::subjects::s6_intake_settlement::{
    evaluate_deterministic_intake_fastpath, DeterministicIntakeFastPathDecision,
    DeterministicIntakeFastPathFacts,
};

#[test]
fn g15_catches_matches_macro_if_eq_chains_and_const_closure_scoping() {
    let src = r#"
const SAMPLE_TABLE: &[fn(&str) -> u8] = &[
    |raw| match raw {
        "alpha" => 1,
        "beta" => 2,
        _ => 0,
    },
];

pub fn matches_bypass(raw: &str) -> bool {
    matches!(raw, "p0" | "p1")
}

pub fn if_or_bypass(raw: &str) -> bool {
    if raw == "fake" || raw == "rcc" {
        true
    } else {
        false
    }
}

pub fn if_else_if_chain_bypass(raw: &str) -> u8 {
    if raw == "wt-ship" {
        1
    } else if raw == "wt-clean" {
        2
    } else if raw == "git" {
        3
    } else {
        0
    }
}

pub fn single_comparison_is_allowed(raw: &str, other: &str) -> bool {
    let a = matches!(raw, "only_one");
    let b = if raw == "one" || other == "two" { true } else { false };
    a && b
}

#[cfg(test)]
mod tests {
    pub fn ignored_in_tests(raw: &str) -> bool {
        matches!(raw, "a" | "b" | "c") || (if raw == "x" || raw == "y" { true } else { false })
    }
}
"#;

    let violations = check_handwritten_string_match("sample.rs", src, &[]);
    assert_eq!(
        violations.len(),
        4,
        "expected 4 G15 violations (const match + matches! + if-or + if-else-if), got: {violations:#?}"
    );
    let joined = violations.join("\n");
    assert!(
        joined.contains("sample.rs::SAMPLE_TABLE"),
        "const table closure must scope to SAMPLE_TABLE instead of <toplevel>:\n{joined}"
    );
    assert!(
        joined.contains("sample.rs::matches_bypass"),
        "matches! multi-string macro must be caught by G15:\n{joined}"
    );
    assert!(
        joined.contains("sample.rs::if_or_bypass"),
        "if `||` multi-string comparison must be caught by G15:\n{joined}"
    );
    assert!(
        joined.contains("sample.rs::if_else_if_chain_bypass"),
        "if / else-if multi-string chain must be caught once by G15:\n{joined}"
    );

    let allowed = check_handwritten_string_match(
        "sample.rs",
        src,
        &[
            "sample.rs::SAMPLE_TABLE",
            "sample.rs::matches_bypass",
            "sample.rs::if_or_bypass",
            "sample.rs::if_else_if_chain_bypass",
        ],
    );
    assert!(
        allowed.is_empty(),
        "pinned legacy function keys must suppress exact matches: {allowed:#?}"
    );
}

#[test]
fn deterministic_intake_fastpath_table_only_bypasses_llm_for_explicit_bound_steer() {
    // Unbound single active session-bound root task in default mode falls back to LLM.
    let decision = evaluate_deterministic_intake_fastpath(DeterministicIntakeFastPathFacts {
        has_bound_steerable_task: false,
        competing_active_root_tasks: 1,
        has_session_binding: true,
        is_global_ceo_routing: false,
        explicit_mode_is_steer: false,
    })
    .expect("DETERMINISTIC_INTAKE_FASTPATH_TABLE evaluation");
    assert_eq!(
        decision,
        DeterministicIntakeFastPathDecision::FallbackLlmClassify
    );

    // Unbound explicit steer mode with a single active root task also falls back to LLM.
    let steer_decision = evaluate_deterministic_intake_fastpath(DeterministicIntakeFastPathFacts {
        has_bound_steerable_task: false,
        competing_active_root_tasks: 1,
        has_session_binding: true,
        is_global_ceo_routing: false,
        explicit_mode_is_steer: true,
    })
    .expect("DETERMINISTIC_INTAKE_FASTPATH_TABLE steer evaluation");
    assert_eq!(
        steer_decision,
        DeterministicIntakeFastPathDecision::FallbackLlmClassify
    );

    // Bound steerable root task without explicit steer mode falls back to LLM.
    let bound_default = evaluate_deterministic_intake_fastpath(DeterministicIntakeFastPathFacts {
        has_bound_steerable_task: true,
        competing_active_root_tasks: 1,
        has_session_binding: true,
        is_global_ceo_routing: false,
        explicit_mode_is_steer: false,
    })
    .expect("DETERMINISTIC_INTAKE_FASTPATH_TABLE bound default evaluation");
    assert_eq!(
        bound_default,
        DeterministicIntakeFastPathDecision::FallbackLlmClassify
    );

    // Only explicitly bound steerable root task with explicit steer mode skips LLM.
    let bound_steer = evaluate_deterministic_intake_fastpath(DeterministicIntakeFastPathFacts {
        has_bound_steerable_task: true,
        competing_active_root_tasks: 1,
        has_session_binding: true,
        is_global_ceo_routing: false,
        explicit_mode_is_steer: true,
    })
    .expect("DETERMINISTIC_INTAKE_FASTPATH_TABLE bound steer evaluation");
    assert_eq!(
        bound_steer,
        DeterministicIntakeFastPathDecision::RouteBoundRootTaskSteer
    );

    // Idle session (0 competing active roots) also classifies via LLM under Scheme B.
    let idle_decision = evaluate_deterministic_intake_fastpath(DeterministicIntakeFastPathFacts {
        has_bound_steerable_task: false,
        competing_active_root_tasks: 0,
        has_session_binding: false,
        is_global_ceo_routing: false,
        explicit_mode_is_steer: false,
    })
    .expect("DETERMINISTIC_INTAKE_FASTPATH_TABLE idle evaluation");
    assert_eq!(
        idle_decision,
        DeterministicIntakeFastPathDecision::FallbackLlmClassify
    );
}
