use ha_operators::project_center_op::{
    board_column::{evaluate_project_center_board_column, ProjectCenterBoardColumnFacts},
    dead_upstream::DEAD_UPSTREAM_CLEANUP_MARKER_PREFIX,
    failed_task_visibility::{
        evaluate_failed_task_overview_visibility, FailedTaskOverviewVisibilityFacts,
    },
    graph_status::is_upstream_dependency_failure_error_code,
    goal_attention::evaluate_project_goal_stage,
    member_status::MEMBER_BUSINESS_STATUS_TABLE,
    overview_priority::OVERVIEW_PRIORITY_TIER_TABLE,
    project_scope::normalize_project_center_pid,
    requirements_goal::{
        extract_requirements_goal_from_doc, requirements_doc_candidate_count,
        RequirementsDocFormat,
    },
    swarm_handoff::HYBRID_BOARD_HANDOFF_TABLE,
    swarm_wake::is_board_interrupt_kind,
    ui_schema::export_project_center_ui_schema_json,
    urgent_guidance::URGENT_ACTION_GUIDANCE_TABLE,
};

#[test]
fn whitebox_project_center_op_is_split_into_owned_submodules() {
    assert!(export_project_center_ui_schema_json().is_object());
    assert!(!MEMBER_BUSINESS_STATUS_TABLE.is_empty());
    assert!(!OVERVIEW_PRIORITY_TIER_TABLE.is_empty());
    assert!(!URGENT_ACTION_GUIDANCE_TABLE.is_empty());
    assert!(!HYBRID_BOARD_HANDOFF_TABLE.is_empty());
    assert_eq!(DEAD_UPSTREAM_CLEANUP_MARKER_PREFIX, "dead-upstream-cleanup:");
    assert!(is_board_interrupt_kind("question"));
    assert!(is_upstream_dependency_failure_error_code("upstream_dependency_failed"));
    assert_eq!(normalize_project_center_pid(" proj-1 "), "proj-1");
    assert_eq!(requirements_doc_candidate_count(), 3);
    assert_eq!(
        extract_requirements_goal_from_doc(RequirementsDocFormat::MarkdownHeading, "# Main Goal\n")
            .as_deref(),
        Some("Main Goal")
    );
    assert!(evaluate_project_goal_stage(
        ha_operators::project_center_op::goal_attention::ProjectGoalStageFacts {
            has_needs_attention: false,
            has_in_progress: false,
            has_pending_review: false,
            has_waiting: false,
            has_done: false,
        }
    )
    .is_ok());
    let col = evaluate_project_center_board_column(ProjectCenterBoardColumnFacts {
        is_closed: false,
        status: ha_types::TaskStatus::Running,
        awaits_review: false,
    });
    assert!(col.is_ok());
    let vis = evaluate_failed_task_overview_visibility(FailedTaskOverviewVisibilityFacts {
        is_failed_or_stopped_unclosed: false,
        has_dead_ancestor: false,
        superseded_by_newer_sibling: false,
        parent_is_actively_handling: false,
    });
    assert!(vis.is_ok());
}
