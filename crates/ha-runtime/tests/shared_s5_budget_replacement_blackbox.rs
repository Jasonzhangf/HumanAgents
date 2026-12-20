use ha_operators::shared_chips::shared_bound_file_changes_for_persistence;
use ha_types::FileChangeRecord;

#[test]
fn blackbox_shared_file_change_bound_owner_keeps_proving_record() {
    let changes = vec![
        FileChangeRecord {
            path: "other.rs".into(),
            added: 1,
            removed: 0,
            diff: None,
            byte_evidence: None,
        },
        FileChangeRecord {
            path: "proved.rs".into(),
            added: 3,
            removed: 0,
            diff: Some("abcdefgh".into()),
            byte_evidence: Some(ha_types::ByteChangeEvidence { changed: true }),
        },
    ];
    let out = shared_bound_file_changes_for_persistence(&changes, 1, 1, 3);
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].path, "proved.rs");
    assert_eq!(out[0].diff.as_deref(), Some("abc\n... (diff truncated)"));
}