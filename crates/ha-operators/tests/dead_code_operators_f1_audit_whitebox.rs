//! F1 dead-code removal audit (batch operators-20261222).
//!
//! Whitebox source audit: the five enumerated production-only dead wrappers and the
//! duplicate legacy `agent_role_meta` table must be physically absent from the
//! indexed production sources. Behavior that previously went through the removed
//! wrappers is preserved through the real chip / table / public schema entry.

#[test]
fn f1_dead_code_wrappers_and_legacy_table_removed() {
    let base = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let cases: [(&str, &[&str]); 5] = [
        (
            "../ha-config/src/skills.rs",
            &["role_system_prompt"],
        ),
        (
            "src/shared_chips.rs",
            &[
                "evaluate_timer_fire_admission_via_chip",
                "is_ready_dependency_dependent_candidate",
            ],
        ),
        (
            "src/subjects/s11_projection/status_projection_op.rs",
            &[
                "AGENT_ROLE_UI_META_TABLE",
                "AgentRoleUiMetaRow",
                "agent_role_meta",
            ],
        ),
        (
            "src/subjects/s6_escalation_intake/chat_intake_route.rs",
            &["fn evaluate_chat_preemption_for_agent("],
        ),
        (
            "src/subjects/s11_projection/s11_session_live_projection.rs",
            &["select_settled_prose_updates"],
        ),
    ];

    for (rel, needles) in cases {
        let text = std::fs::read_to_string(base.join(rel))
            .unwrap_or_else(|e| panic!("read {rel}: {e}"));
        for needle in needles {
            assert!(
                !text.contains(needle),
                "{rel} still retains removed dead symbol: {needle}"
            );
        }
    }
}
