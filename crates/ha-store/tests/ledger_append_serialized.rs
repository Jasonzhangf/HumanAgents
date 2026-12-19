use ha_store::JsonlStore;
use ha_types::KernelError;
use serde::Serialize;
use tempfile::TempDir;

#[derive(Serialize)]
struct SampleEvent {
    bug_id: &'static str,
    count: u32,
}

#[test]
fn append_serialized_writes_flat_object_payload() {
    let tmp = TempDir::new().unwrap();
    let store = JsonlStore::new(tmp.path());
    let path = tmp.path().join("bugs.jsonl");
    let entry = store
        .append_serialized(
            &path,
            "bug.created",
            &SampleEvent { bug_id: "bug-1", count: 2 },
        )
        .unwrap();
    assert_eq!(entry.kind, "bug.created");
    assert_eq!(entry.data.get("bug_id").and_then(|v| v.as_str()), Some("bug-1"));
    assert_eq!(entry.data.get("count").and_then(|v| v.as_u64()), Some(2));
    let replayed = store.replay(&path);
    assert_eq!(replayed.len(), 1);
    assert_eq!(replayed[0].kind, "bug.created");
}

#[test]
fn append_serialized_rejects_non_object_payload_without_appending() {
    let tmp = TempDir::new().unwrap();
    let store = JsonlStore::new(tmp.path());
    let path = tmp.path().join("tickets.jsonl");
    let err = store.append_serialized(&path, "ticket.created", &vec![1, 2, 3]).unwrap_err();
    assert!(matches!(err, KernelError::Invalid(_)));
    assert!(store.replay(&path).is_empty());
}
