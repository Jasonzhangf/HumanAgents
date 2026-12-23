use ha_operators::context_op::{
    classify_skill_scope_kind, evaluate_skill_scope_admission, is_external_orchestration_skill,
    SkillAdmissionDecision, SkillScopeAdmissionFacts, SkillScopeKind,
    SKILL_SCOPE_ADMISSION_TABLE,
};
use ha_operators::fsm::board_fsm_op::lane_matches_status_group;
use ha_operators::fsm::{
    classify_board_lane_for_state, format_agent_error, AgentErrorCode, BoardLane,
};

fn source(rel: &str) -> String {
    std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(rel))
        .expect("read source")
}

#[test]
fn z2v_target_files_declare_circuit_pure_headers() {
    for rel in [
        "src/subjects/s5_turn_context_plan/context_op/skills.rs",
        "src/fsm/board_fsm_op.rs",
        "src/fsm/dispatch_policy_op/task_create_plan.rs",
        "src/fsm/error_catalog.rs",
    ] {
        assert!(
            source(rel).lines().next().unwrap_or("") == "// @chip:circuit-pure",
            "{rel} must declare // @chip:circuit-pure"
        );
    }
}

#[test]
fn z2v_skill_scope_and_error_catalog_behaviors_preserved() {
    assert!(is_external_orchestration_skill(" Codex-Orchestrator "));
    assert!(is_external_orchestration_skill("RUN-WORKFLOW"));
    assert!(!is_external_orchestration_skill("custom-skill"));
    assert_eq!(
        classify_skill_scope_kind("workspace").unwrap(),
        SkillScopeKind::Workspace
    );
    assert_eq!(
        classify_skill_scope_kind("global").unwrap(),
        SkillScopeKind::Global
    );
    assert_eq!(
        classify_skill_scope_kind("unknown").unwrap(),
        SkillScopeKind::Other
    );
    let decision = evaluate_skill_scope_admission(
        SKILL_SCOPE_ADMISSION_TABLE,
        SkillScopeAdmissionFacts {
            scope_kind: SkillScopeKind::Humanagent,
            has_routed_skills: true,
            in_routed_skills: false,
            filter_global_skills_by_routed: false,
            disable_model_invocation: false,
        },
    )
    .unwrap();
    assert_eq!(decision, SkillAdmissionDecision::Drop);

    let empty = format_agent_error(AgentErrorCode::InvalidInput, "   ");
    assert!(empty.contains("HA-ERR-INPUT-002"));
    assert!(!empty.contains("（详情："));
    let detailed = format_agent_error(AgentErrorCode::InvalidInput, "missing field");
    assert!(detailed.contains("（详情：missing field）"));
}

#[test]
fn z2v_board_lane_status_group_behaviors_preserved() {
    assert_eq!(
        classify_board_lane_for_state(ha_operators::fsm::task_fsm_op::TaskLifecycleState::Running),
        BoardLane::Running
    );
    assert!(lane_matches_status_group(BoardLane::Running, None));
    assert!(lane_matches_status_group(
        BoardLane::Completed,
        Some("COMPLETED")
    ));
    assert!(!lane_matches_status_group(
        BoardLane::Completed,
        Some("active")
    ));
    assert!(lane_matches_status_group(
        BoardLane::Archived,
        Some("unknown-group")
    ));
}
