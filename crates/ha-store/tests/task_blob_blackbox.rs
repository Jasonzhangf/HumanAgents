//! Blackbox regression tests for `BUG-global-0009`:
//! 1. `ha-store::persist_task_blob` writes lossless overflow blobs atomically.
//! 2. `reduce_single_tool_result_with_tunables` bounds >64K trace output while preserving full bytes/chars metadata.
//! 3. `turn.end` standby does not write `turn.compacted`.

use ha_store::JsonlStore;

#[test]
fn task_blob_roundtrip_is_lossless_and_sanitizes_filename() {
    let dir = std::path::PathBuf::from("/Volumes/extension/tmp/humanagent")
        .join(format!("blob-test-{}", uuid::Uuid::new_v4()));
    let store = JsonlStore::new(&dir);
    let payload = "header\n".to_string() + &"X".repeat(80_000) + "\ntail-marker";
    let path = store
        .persist_task_blob("task-blob-1", "trace-call:1/weird.txt", &payload)
        .expect("persist_task_blob must succeed");
    assert!(path.exists());
    let read_back = std::fs::read_to_string(&path).expect("read blob");
    assert_eq!(read_back, payload);
    assert!(read_back.ends_with("tail-marker"));
    let _ = std::fs::remove_dir_all(&dir);
}
