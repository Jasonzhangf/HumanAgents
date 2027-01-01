use mini_config::entities::{BoardEntry, TicketRecord, TicketStatus};
use mini_store::JsonlStore;
use serde_json::json;
use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

static SEQ: AtomicUsize = AtomicUsize::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let p = PathBuf::from("/Volumes/extension/tmp/humanagent").join(format!(
            "mini-daemon-store-bt-{label}-{}-{n}",
            std::process::id()
        ));
        if p.exists() {
            fs::remove_dir_all(&p).unwrap();
        }
        fs::create_dir_all(&p).unwrap();
        Self(p)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        if self.0.exists() {
            if let Err(err) = fs::remove_dir_all(&self.0) {
                eprintln!("cleanup failed {}: {err}", self.0.display());
            }
        }
    }
}

fn board_entry(id: &str, scope: &str, root: &str, kind: &str, body: &str) -> BoardEntry {
    BoardEntry {
        entry_id: id.to_string(),
        scope: scope.to_string(),
        root_task_id: root.to_string(),
        from_task_id: Some("task-src".to_string()),
        from_alias: Some("w1".to_string()),
        author_agent_key: "proj-a:worker".to_string(),
        mentions: vec!["@lead1".to_string()],
        screenshots: vec!["shot.png".to_string()],
        seq: 0,
        kind: kind.to_string(),
        ticket_id: Some("T-1".to_string()),
        body: body.to_string(),
        created_at: "2026-12-31T01:00:00Z".to_string(),
        extra: BTreeMap::from([("boardFuture".to_string(), json!("kept"))]),
    }
}

#[test]
fn scoped_board_monotonic_seq_legacy_merge_and_unknown_fields() {
    let dir = TempDir::new("scoped-board");
    let store = JsonlStore::new(&dir.0);

    // Seed legacy `board.jsonl` and legacy `swarm-boards/proj-a.jsonl`.
    let legacy_flat = BoardEntry {
        entry_id: "leg-flat-1".to_string(),
        scope: String::new(),
        root_task_id: "proj-a".to_string(),
        author_agent_key: "proj-a:explicit".to_string(),
        seq: 1,
        kind: "brief".to_string(),
        body: "legacy flat".to_string(),
        created_at: "2026-12-30T00:00:00Z".to_string(),
        ..BoardEntry::default()
    };
    store.append_board(&legacy_flat).unwrap();

    let legacy_swarm_path = store.legacy_swarm_boards_dir().join("proj-a.jsonl");
    fs::create_dir_all(store.legacy_swarm_boards_dir()).unwrap();
    let legacy_swarm = BoardEntry {
        entry_id: "leg-swarm-2".to_string(),
        scope: "project:proj-a".to_string(),
        root_task_id: "root-1".to_string(),
        author_agent_key: "proj-a:worker".to_string(),
        seq: 2,
        kind: "note".to_string(),
        body: "legacy swarm".to_string(),
        created_at: "2026-12-30T00:01:00Z".to_string(),
        ..BoardEntry::default()
    };
    store
        .append_jsonl_record(&legacy_swarm_path, &legacy_swarm)
        .unwrap();

    // Appending to `project:proj-a` continues seq monotonically past legacy max (2 -> 3 -> 4).
    let b1 = store
        .append_scoped_board_entry(
            "project:proj-a",
            board_entry("new-3", "project:proj-a", "root-1", "done", "finished"),
        )
        .unwrap();
    let b2 = store
        .append_scoped_board_entry(
            "project:proj-a",
            board_entry("new-4", "", "root-1", "assign", "next task"),
        )
        .unwrap();
    assert_eq!(b1.seq, 3);
    assert_eq!(b2.seq, 4);
    assert_eq!(b2.scope, "project:proj-a");

    // Separate `global` scope gets its own sequence independent of `project:proj-a` (legacy flat = 1 -> 2).
    let g1 = store
        .append_scoped_board_entry(
            "global",
            board_entry("glob-1", "global", "global-root", "status", "ok"),
        )
        .unwrap();
    assert_eq!(g1.seq, 2);

    // Inject truncated trailing line into `project:proj-a` file and verify crash tolerance.
    let p_path = store.scoped_board_path("project:proj-a");
    let mut raw = fs::read_to_string(&p_path).unwrap();
    raw.push_str("{\"entryId\":\"trunc");
    fs::write(&p_path, raw).unwrap();

    let entries = store.read_scoped_board("project:proj-a").unwrap();
    assert_eq!(entries.len(), 4);
    assert_eq!(
        entries.iter().map(|e| e.seq).collect::<Vec<_>>(),
        vec![1, 2, 3, 4]
    );
    assert_eq!(entries[2].from_alias.as_deref(), Some("w1"));
    assert_eq!(entries[2].mentions, vec!["@lead1"]);
    assert_eq!(entries[2].screenshots, vec!["shot.png"]);
    assert_eq!(entries[2].ticket_id.as_deref(), Some("T-1"));
    assert_eq!(entries[2].extra.get("boardFuture"), Some(&json!("kept")));

    let keys = store.list_scoped_board_keys().unwrap();
    assert!(keys.contains(&"project_proj-a".to_string()));
    assert!(keys.contains(&"proj-a".to_string()));
    assert!(keys.contains(&"global".to_string()));
}

#[test]
fn tickets_jsonl_upsert_get_list_preserves_new_and_unknown_fields() {
    let dir = TempDir::new("tickets");
    let store = JsonlStore::new(&dir.0);

    let t1 = TicketRecord {
        ticket_id: "T-100".to_string(),
        project_id: "proj-a".to_string(),
        kind: "engineering".to_string(),
        title: "Wire board".to_string(),
        description: "Full parity".to_string(),
        status: TicketStatus::Open,
        assignee_agent_key: "proj-a:worker".to_string(),
        from_agent_key: "proj-a:explicit".to_string(),
        issuer: Some("proj-a:explicit".to_string()),
        assignee: Some("proj-a:worker".to_string()),
        ticket_kind: Some("feature".to_string()),
        linked_bug_ids: vec!["BUG-1".to_string()],
        review_receipt_id: Some("rcpt-9".to_string()),
        advisory: Some("non-blocking hint".to_string()),
        returned_to_issuer_at: None,
        created_at: "2026-12-31T00:00:00Z".to_string(),
        updated_at: "2026-12-31T00:00:00Z".to_string(),
        extra: BTreeMap::from([("ticketFuture".to_string(), json!({"v": 2}))]),
        ..TicketRecord::default()
    };
    store.upsert_ticket(&t1).unwrap();

    // Update status + returned_to_issuer_at via append-only WAL.
    let mut t1_resolved = t1.clone();
    t1_resolved.status = TicketStatus::Resolved;
    t1_resolved.returned_to_issuer_at = Some("2026-12-31T02:00:00Z".to_string());
    t1_resolved.resolution = Some("done".to_string());
    store.upsert_ticket(&t1_resolved).unwrap();

    // Fresh store instance (cold COW snapshot) must still read latest state from `tickets.jsonl`.
    let fresh = JsonlStore::new(&dir.0);
    let got = fresh.get_ticket("T-100").unwrap().unwrap();
    assert_eq!(got.status, TicketStatus::Resolved);
    assert_eq!(got.issuer.as_deref(), Some("proj-a:explicit"));
    assert_eq!(got.assignee.as_deref(), Some("proj-a:worker"));
    assert_eq!(got.ticket_kind.as_deref(), Some("feature"));
    assert_eq!(got.linked_bug_ids, vec!["BUG-1"]);
    assert_eq!(got.review_receipt_id.as_deref(), Some("rcpt-9"));
    assert_eq!(got.advisory.as_deref(), Some("non-blocking hint"));
    assert_eq!(
        got.returned_to_issuer_at.as_deref(),
        Some("2026-12-31T02:00:00Z")
    );
    assert_eq!(got.extra.get("ticketFuture"), Some(&json!({"v": 2})));

    let all = fresh.list_tickets().unwrap();
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].ticket_id, "T-100");
}
