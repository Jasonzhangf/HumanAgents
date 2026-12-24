//! Model/property tests for the append-only WAL invariant on the real `JsonlStore`.
//! A deterministic pseudo-random event schedule checks that every accepted append
//! only extends the journal bytes, preserves all prior bytes, and keeps sequence
//! numbers strictly increasing across store handles.

use ha_store::JsonlStore;
use std::collections::BTreeMap;
use std::fs;
use std::sync::Arc;

fn payload(i: u64) -> BTreeMap<String, serde_json::Value> {
    let mut data = BTreeMap::new();
    data.insert("index".to_string(), serde_json::json!(i));
    data
}

#[test]
fn wal_appends_are_prefix_preserving_and_monotonic_across_handles() {
    let root = tempfile::tempdir().expect("temp store root");
    let store_a = JsonlStore::new(root.path());
    let store_b = JsonlStore::new(root.path());
    let path = root.path().join("tasks/model/journal.jsonl");
    let mut previous_bytes = fs::read(&path).unwrap_or_default();
    let mut expected_seq = 0u64;
    let mut rng = 0x9E37_79B9_7F4A_7C15u64;

    for step in 0..64u64 {
        rng = rng.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        let store = if rng & 1 == 0 { &store_a } else { &store_b };
        let entry = store
            .append(&path, format!("kind_{}", step % 5), payload(step))
            .expect("append must succeed");
        expected_seq += 1;
        assert_eq!(entry.seq, expected_seq, "sequence numbers must stay dense and monotonic");

        let current_bytes = fs::read(&path).expect("journal readable after append");
        assert!(
            current_bytes.len() > previous_bytes.len(),
            "append must extend the WAL at step {step}"
        );
        assert!(
            current_bytes.starts_with(&previous_bytes),
            "append must never rewrite bytes already committed (step {step})"
        );
        previous_bytes = current_bytes;
    }

    let replayed = store_a.replay(&path);
    assert_eq!(replayed.len(), 64);
    assert!(replayed.windows(2).all(|w| w[0].seq < w[1].seq), "replay order must be monotonic");
}

#[test]
fn concurrent_appends_to_same_wal_never_corrupt_or_lose_entries() {
    let root = tempfile::tempdir().expect("temp store root");
    let store = Arc::new(JsonlStore::new(root.path()));
    let path = root.path().join("tasks/concurrent/journal.jsonl");
    let mut handles = Vec::new();
    for worker in 0..4u64 {
        let store = Arc::clone(&store);
        let path = path.clone();
        handles.push(std::thread::spawn(move || {
            for i in 0..30u64 {
                store
                    .append(&path, "worker_event", payload(worker * 100 + i))
                    .expect("concurrent append must succeed");
            }
        }));
    }
    for handle in handles {
        handle.join().expect("worker thread");
    }

    let raw = fs::read_to_string(&path).expect("journal readable");
    let lines: Vec<&str> = raw.lines().filter(|line| !line.trim().is_empty()).collect();
    assert_eq!(lines.len(), 120, "every concurrent append must survive as one JSONL line");
    let mut seqs = Vec::new();
    for line in lines {
        let entry: ha_types::JournalEntry = serde_json::from_str(line).expect("intact JSONL line");
        seqs.push(entry.seq);
    }
    seqs.sort_unstable();
    assert_eq!(seqs, (1..=120).collect::<Vec<_>>(), "concurrent WAL seqs must be dense and unique");
}
