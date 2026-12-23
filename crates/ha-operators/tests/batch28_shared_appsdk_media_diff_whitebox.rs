use ha_operators::checkpoint_tree_op::diff_workspace_fingerprints;
use ha_types::{WorkspaceFileFingerprint, WorkspaceFingerprint};
use pipeline_runtime::operators::{fold, parse_gate};
use std::collections::BTreeMap;

#[test]
fn appsdk_shared_media_and_diff_operators_are_available() {
    assert_eq!(parse_gate::image_mime_for_ext(".PNG"), Some("image/png"));
    assert_eq!(parse_gate::image_mime_for_ext("jpg"), Some("image/jpeg"));
    assert_eq!(parse_gate::image_mime_for_ext("bmp"), None);
    assert_eq!(fold::keyed_diff_status_letter(fold::KeyedDiffKind::Added, false), Ok("A"));
    assert_eq!(fold::keyed_diff_status_letter(fold::KeyedDiffKind::Added, true), Ok("D"));
    assert_eq!(fold::keyed_diff_status_letter(fold::KeyedDiffKind::Modified, false), Ok("M"));
    assert_eq!(fold::keyed_diff_status_letter(fold::KeyedDiffKind::Modified, true), Ok("D"));
    assert_eq!(fold::keyed_diff_status_letter(fold::KeyedDiffKind::Removed, false), Ok("R"));
    assert_eq!(fold::keyed_diff_status_letter(fold::KeyedDiffKind::Removed, true), Ok("R"));
}

#[test]
fn internal_media_module_and_checkpoint_diff_delegate_to_appsdk() {
    let media = include_str!("../src/media_op.rs");
    assert!(media.contains("pipeline_runtime::operators::parse_gate::image_mime_for_ext"));
    assert!(!media.contains("IMAGE_MIME_BY_EXT_TABLE"));
    assert!(!media.contains("@table:decisions"));

    let checkpoint = include_str!("../src/subjects/s5_turn_context_plan/checkpoint_tree_op.rs");
    assert!(checkpoint.contains("keyed_diff_status_letter"));
    assert!(!checkpoint.contains("WORKSPACE_DIFF_STATUS_TABLE"));
    assert!(!checkpoint.contains("@table:decisions object=WorkspaceDiffStatusRule"));

    // Preserve consumer-facing behavior via the shared operators.
    assert_eq!(ha_operators::media_op::image_mime_for_ext(" .WebP "), Some("image/webp"));

    let mut before_files = BTreeMap::new();
    before_files.insert(
        "deleted.rs".to_string(),
        WorkspaceFileFingerprint { status: "M".into(), mtime_ns: 1, size_bytes: 10 },
    );
    let mut after_files = BTreeMap::new();
    after_files.insert(
        "added.rs".to_string(),
        WorkspaceFileFingerprint { status: "D".into(), mtime_ns: 2, size_bytes: 20 },
    );
    let saved = WorkspaceFingerprint { git_head: None, is_git_repo: false, dirty_files: before_files };
    let current = WorkspaceFingerprint { git_head: None, is_git_repo: false, dirty_files: after_files };
    let diff = diff_workspace_fingerprints(Some(&saved), &current, &["added.rs".into()], None);
    assert_eq!(
        diff.in_scope_changes
            .iter()
            .map(|line| (line.status, line.path.as_str()))
            .collect::<Vec<_>>(),
        vec![("D", "added.rs")]
    );
    assert_eq!(
        diff.other_workspace_changes
            .iter()
            .map(|line| (line.status, line.path.as_str()))
            .collect::<Vec<_>>(),
        vec![("R", "deleted.rs")]
    );
}
