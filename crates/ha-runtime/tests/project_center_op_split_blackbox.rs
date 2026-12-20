use ha_operators::project_center_op::{
    graph_status::is_upstream_dependency_failure_error_code,
    project_scope::normalize_project_center_pid,
    requirements_goal::requirements_doc_candidate_count,
    ui_schema::export_project_center_ui_schema_json,
};

#[test]
fn blackbox_project_center_op_split_preserves_public_exports() {
    assert!(export_project_center_ui_schema_json().is_object());
    assert_eq!(requirements_doc_candidate_count(), 3);
    assert_eq!(normalize_project_center_pid(" proj-1 "), "proj-1");
    assert!(is_upstream_dependency_failure_error_code(
        "upstream_dependency_unrecoverable_no_producer"
    ));
}
