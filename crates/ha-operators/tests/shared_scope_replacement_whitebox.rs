use ha_operators::shared_chips::{
    shared_project_scope_chip, SharedChipPolicyTable, SharedProjectScopeRequest,
};
use pipeline_runtime::ontology::CompositeChip;

/// Explicit `project_id = "global"` is authoritative: it must NOT silently fall back to
/// actor keys (e.g. a project creator) and attribute a global task into a project scope.
#[test]
fn whitebox_explicit_global_task_never_falls_back_to_actor_project() {
    let out = shared_project_scope_chip()
        .run(
            &SharedChipPolicyTable,
            SharedProjectScopeRequest {
                target_project_id: "proj-a",
                task_project_id: Some("global"),
                actor_keys: vec![Some("proj-a:explicit"), Some("proj-a:implicit")],
            },
        )
        .expect("project scope evaluation");

    assert!(!out.matches_target);
    assert!(out.effective_project_id.is_none());
    assert!(out.is_global_only);
}

/// A task without an explicit project still attributes through actor keys including creator_id.
#[test]
fn whitebox_missing_task_project_attributes_via_creator_actor() {
    let out = shared_project_scope_chip()
        .run(
            &SharedChipPolicyTable,
            SharedProjectScopeRequest {
                target_project_id: "proj-a",
                task_project_id: None,
                actor_keys: vec![None, None, Some("proj-a:implicit")],
            },
        )
        .expect("project scope evaluation");

    assert!(out.matches_target);
    assert_eq!(out.effective_project_id.as_deref(), Some("proj-a"));
    assert!(!out.is_global_only);
}
