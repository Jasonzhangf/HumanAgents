use ha_operators::shared_chips::{
    s5_tool_batch_budget_and_file_change_chip, shared_bound_file_changes_for_persistence,
    S5ToolBatchBudgetRequest, S5ToolBatchPolicyTable,
};
use ha_types::FileChangeRecord;
use pipeline_runtime::ontology::CompositeChip;

#[test]
fn whitebox_s5_budget_chip_owns_denials_without_sandbox_delegation() {
    let policy = S5ToolBatchPolicyTable {
        enforcement_hard: true,
        max_tool_calls: 3,
        max_changed_files: 1,
        max_changes: 10,
        with_diff: 1,
        max_diff_chars: 4,
    };
    let out = s5_tool_batch_budget_and_file_change_chip()
        .run(
            &policy,
            S5ToolBatchBudgetRequest {
                used_calls: 1,
                existing_paths: vec!["a.rs".into()],
                call_write_paths: vec![Some("b.rs".into()), Some("c.rs".into())],
            },
        )
        .expect("budget chip");
    assert_eq!(out.consumed_calls, 2);
    assert_eq!(out.denials.len(), 2);
    assert_eq!(out.denials[0].0, 0);
    assert_eq!(out.denials[1].0, 1);
}

#[test]
fn whitebox_shared_file_change_owner_bounds_and_dedupes() {
    let changes = vec![
        FileChangeRecord {
            path: "a.rs".into(),
            added: 2,
            removed: 1,
            diff: Some("0123456789".into()),
            byte_evidence: Some(ha_types::ByteChangeEvidence { changed: true }),
        },
        FileChangeRecord {
            path: "b.rs".into(),
            added: 1,
            removed: 0,
            diff: Some("abcdef".into()),
            byte_evidence: None,
        },
    ];
    let out = shared_bound_file_changes_for_persistence(&changes, 1, 1, 4);
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].path, "a.rs");
    assert_eq!(out[0].diff.as_deref(), Some("0123\n... (diff truncated)"));
}