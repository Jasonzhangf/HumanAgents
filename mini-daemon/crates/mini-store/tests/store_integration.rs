use mini_config::entities::{
    BugKind, BugRecord, BugStatus, CheckpointBranchStatus, CheckpointCompactionStatus,
    CheckpointData, CheckpointKind, EntityKind, TaskCategory, TaskKind, TaskSnapshot, TaskStage,
    TaskStatus,
};
use mini_config::sidecar_proto::{
    PluginEntryState, PluginKind, PluginLifecycleStatus, PluginRegistryState, PluginRiskTier,
    UpgradeInboxEntry, UpgradeInboxState, UpgradeStatus,
};
use mini_store::{
    append_archive_pack_entry, atomic_write_ptr, create_immutable_version_dir,
    stage_declarative_version, stage_plugin_version, EntityRecord, JsonlStore, StoreError,
};
use serde_json::json;
use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

static TEST_SEQ: AtomicUsize = AtomicUsize::new(0);

struct TempStoreDir(PathBuf);

impl TempStoreDir {
    fn new(label: &str) -> Self {
        let seq = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let path = PathBuf::from("/Volumes/extension/tmp/humanagent").join(format!(
            "mini-daemon-store-{label}-{}-{seq}",
            std::process::id()
        ));
        if path.exists() {
            fs::remove_dir_all(&path).unwrap();
        }
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for TempStoreDir {
    fn drop(&mut self) {
        if self.0.exists() {
            if let Err(err) = fs::remove_dir_all(&self.0) {
                eprintln!("cleanup failed {}: {err}", self.0.display());
            }
        }
    }
}

fn sample_task(task_id: &str) -> TaskSnapshot {
    TaskSnapshot {
        task_id: task_id.to_string(),
        title: "Test Task".to_string(),
        directive: "Verify WAL".to_string(),
        project_id: Some("proj-a".to_string()),
        parent_task_id: None,
        ticket_id: None,
        bug_ids: Vec::new(),
        status: TaskStatus::Running,
        stage: TaskStage::Executing,
        category: TaskCategory::Standard,
        kind: TaskKind::Work,
        current_owner: "worker-1".to_string(),
        creator_id: "explicit".to_string(),
        owner_epoch: 1,
        turn_count: 2,
        crash_count: 0,
        retry_count: 0,
        quarantined: false,
        pending_ask: None,
        pending_approval: None,
        last_error: None,
        checkpoints: Vec::new(),
        review_receipts: Vec::new(),
        created_at: "2026-12-31T00:00:00Z".to_string(),
        updated_at: "2026-12-31T00:00:00Z".to_string(),
        extra: BTreeMap::new(),
    }
}

#[test]
fn wal_append_replay_truncated_tail_and_midfile_corruption() {
    let dir = TempStoreDir::new("wal-crash");
    let store = JsonlStore::new(&dir.0);
    let tid = "task-crash-1";

    let e1 = store
        .append_journal_entry(tid, "task.created", BTreeMap::new())
        .unwrap();
    let e2 = store
        .append_journal_entry(tid, "task.started", BTreeMap::new())
        .unwrap();
    assert_eq!(e1.seq, 1);
    assert_eq!(e2.seq, 2);

    // Inject a mid-file corrupt line (terminated by \n) + a healthy line + truncated tail (no \n).
    let jpath = store.journal_path(tid);
    let mut raw = fs::read_to_string(&jpath).unwrap();
    raw.push_str("{corrupt mid line\n");
    raw.push_str(r#"{"seq":3,"ts":"2026-12-31T00:01:00Z","kind":"task.progress","data":{}}"#);
    raw.push('\n');
    raw.push_str(r#"{"seq":4,"ts":"2026-12-31T00:02:00Z","kind":"truncated"#);
    fs::write(&jpath, raw).unwrap();

    let replay = store.read_journal(tid).unwrap();
    assert_eq!(replay.records.len(), 3);
    assert_eq!(replay.records[0].seq, 1);
    assert_eq!(replay.records[1].seq, 2);
    assert_eq!(replay.records[2].seq, 3);
    assert!(replay.skipped_truncated_tail);
    assert_eq!(replay.corrupt_lines.len(), 1);
    assert_eq!(replay.corrupt_lines[0].line_no, 3);

    // Verify original mid-file corrupt line was preserved untouched when reading.
    let after = fs::read_to_string(&jpath).unwrap();
    assert!(after.contains("{corrupt mid line"));
}

#[test]
fn archive_pack_o1_readback_monthly_and_traversal_guard() {
    let dir = TempStoreDir::new("archive");
    let store = JsonlStore::new(&dir.0);
    let tid = "task-cold-99";
    let journal_content =
        "{\"seq\":1,\"ts\":\"2026-11-01T00:00:00Z\",\"kind\":\"task.created\",\"data\":{}}\n";
    let trace_content = "{\"event\":\"done\"}\n";

    let month_dir = store.archive_dir().join("2026-11");
    append_archive_pack_entry(&month_dir, "proj-a", tid, "journal.jsonl", journal_content).unwrap();
    append_archive_pack_entry(&month_dir, "proj-a", tid, "trace.jsonl", trace_content).unwrap();

    // Live task directory does not exist -> transparent O(1) seek fallback.
    assert!(!store.journal_path(tid).exists());
    let journal = store.read_journal(tid).unwrap();
    assert_eq!(journal.records.len(), 1);
    assert_eq!(journal.records[0].kind, "task.created");

    let trace = store.read_trace(tid).unwrap();
    assert_eq!(trace.records.len(), 1);
    assert_eq!(trace.records[0]["event"], "done");

    // Unsafe traversal pack name in idx must be ignored.
    let bad_idx = month_dir.join("bad.pack.jsonl.idx");
    fs::write(
        &bad_idx,
        r#"{"offset":0,"length":20,"taskId":"task-evil","path":"journal.jsonl","pack":"../escape.pack.jsonl"}"#,
    )
    .unwrap();
    store.invalidate_archive_index();
    let evil = store.read_journal("task-evil").unwrap();
    assert!(evil.records.is_empty());
}

#[test]
fn lease_cas_transfers_and_rejects_stale_epoch() {
    let dir = TempStoreDir::new("lease-cas");
    let store = JsonlStore::new(&dir.0);
    let task = sample_task("task-cas-1");
    store.save_task(&task).unwrap();

    let lease = store
        .cas_transfer_task_lease("task-cas-1", 1, "worker-2")
        .unwrap();
    assert_eq!(lease.owner, "worker-2");
    assert_eq!(lease.owner_epoch, 2);

    let err = store
        .cas_transfer_task_lease("task-cas-1", 1, "stale-worker")
        .unwrap_err();
    match err {
        StoreError::LeaseConflict {
            entity_id,
            expected_epoch,
            actual_epoch,
        } => {
            assert_eq!(entity_id, "task-cas-1");
            assert_eq!(expected_epoch, 1);
            assert_eq!(actual_epoch, 2);
        }
        other => panic!("expected LeaseConflict, got {other:?}"),
    }

    let reloaded = store.load_task("task-cas-1").unwrap().unwrap();
    assert_eq!(reloaded.current_owner, "worker-2");
    assert_eq!(reloaded.owner_epoch, 2);
}

#[test]
fn unknown_fields_preserved_roundtrip_and_cow_snapshot_rebuild() {
    let dir = TempStoreDir::new("unknown-fields");
    let store = JsonlStore::new(&dir.0);

    // Forward-schema task with extra fields survives write -> read -> CAS update -> downgrade.
    let mut task = sample_task("task-fwd-1");
    task.extra
        .insert("futureFlag".to_string(), json!(true));
    task.extra.insert(
        "futureMeta".to_string(),
        json!({"nested": [1, 2, 3], "tag": "v9"}),
    );
    store.save_task(&task).unwrap();

    let updated = store
        .cas_update_task("task-fwd-1", 1, |t| {
            t.turn_count = 5;
        })
        .unwrap();
    assert_eq!(updated.extra.get("futureFlag"), Some(&json!(true)));
    assert_eq!(
        updated.extra.get("futureMeta"),
        Some(&json!({"nested": [1, 2, 3], "tag": "v9"}))
    );

    let mut bug = BugRecord {
        bug_id: "BUG-FWD-1".to_string(),
        project_id: "proj-a".to_string(),
        kind: BugKind::Bug,
        title: "Forward schema bug".to_string(),
        description: "Preserves unknown fields".to_string(),
        status: BugStatus::Open,
        severity: Some("high".to_string()),
        source: "test".to_string(),
        reopen_count: 0,
        tags: vec!["compat".to_string()],
        evidence: Vec::new(),
        linked_ticket_ids: Vec::new(),
        resolution: None,
        created_by: "tester".to_string(),
        created_at: "2026-12-31T00:00:00Z".to_string(),
        updated_at: "2026-12-31T00:00:00Z".to_string(),
        extra: BTreeMap::new(),
    };
    bug.extra
        .insert("newerKernelField".to_string(), json!("keep-me"));
    store.put_entity(EntityRecord::Bug(bug)).unwrap();

    // Rebuild snapshot from disk into a fresh JsonlStore instance.
    let store2 = JsonlStore::new(&dir.0);
    let snap = store2.rebuild_snapshot().unwrap();
    assert_eq!(snap.tasks.len(), 1);
    assert_eq!(snap.bugs.len(), 1);

    let got_task = store2
        .get_entity(EntityKind::Task, "task-fwd-1")
        .unwrap()
        .unwrap();
    if let EntityRecord::Task(t) = got_task {
        assert_eq!(t.turn_count, 5);
        assert_eq!(t.extra.get("futureFlag"), Some(&json!(true)));
    } else {
        panic!("expected Task");
    }

    let got_bug = store2
        .get_entity(EntityKind::Bug, "BUG-FWD-1")
        .unwrap()
        .unwrap();
    if let EntityRecord::Bug(b) = got_bug {
        assert_eq!(
            b.extra.get("newerKernelField"),
            Some(&json!("keep-me"))
        );
    } else {
        panic!("expected Bug");
    }

    // Checkpoints and state files round-trip cleanly.
    let cp = CheckpointData {
        checkpoint_id: "cp-1".to_string(),
        summary: "ok".to_string(),
        detail: "d".to_string(),
        created_at: "2026-12-31T00:00:00Z".to_string(),
        turn_count: 5,
        parent_checkpoint_id: None,
        kind: CheckpointKind::TurnTerminal,
        compaction_status: CheckpointCompactionStatus::MechanicalOnly,
        branch_status: CheckpointBranchStatus::Active,
        journal_from_seq: Some(1),
        journal_to_seq: Some(2),
        tags: vec!["smoke".to_string()],
        compressed: None,
        recovery_state: None,
        policy_version: Some("policy-v2".to_string()),
        tool_schema_version: Some("tool-schema-v2".to_string()),
        extra: BTreeMap::from([("cpFuture".to_string(), json!(42))]),
    };
    store2.save_checkpoint("task-fwd-1", &cp).unwrap();
    let loaded_cp = store2.load_latest_checkpoint("task-fwd-1").unwrap().unwrap();
    assert_eq!(loaded_cp.extra.get("cpFuture"), Some(&json!(42)));
    assert_eq!(store2.list_checkpoints("task-fwd-1").unwrap().len(), 1);

    let settings = json!({"theme": "light", "unknownFutureOption": {"a": 1}});
    store2.save_runtime_settings(&settings).unwrap();
    assert_eq!(store2.load_runtime_settings().unwrap(), Some(settings));

    let mut plugins = PluginRegistryState::default();
    plugins.plugins.insert(
        "http-llm".to_string(),
        PluginEntryState {
            plugin_id: "http-llm".to_string(),
            kind: PluginKind::ExecutionBackend,
            risk_tier: PluginRiskTier::Medium,
            active_version: Some("1.0.0".to_string()),
            lkg_version: Some("1.0.0".to_string()),
            staged_versions: vec!["1.0.0".to_string()],
            status: PluginLifecycleStatus::Lkg,
            observation_started_ms: None,
            consecutive_failures: 0,
            last_receipt: None,
            draining_version: None,
            updated_at_ms: 100,
            extra: BTreeMap::from([("pluginFuture".to_string(), json!("ok"))]),
        },
    );
    store2.save_plugin_state(&plugins).unwrap();
    assert_eq!(
        store2.load_plugin_state().unwrap().plugins["http-llm"]
            .extra
            .get("pluginFuture"),
        Some(&json!("ok"))
    );

    let inbox = UpgradeInboxState {
        requests: vec![UpgradeInboxEntry {
            request_id: "upg-1".to_string(),
            dedup_key: "k1".to_string(),
            target_plugin: "http-llm".to_string(),
            category: "backend".to_string(),
            summary: "upgrade".to_string(),
            desired_capability: "stream".to_string(),
            evidence_refs: Vec::new(),
            reporters: vec!["tm".to_string()],
            report_count: 1,
            triage_summary: None,
            status: UpgradeStatus::PendingApproval,
            auto_promote_low_risk: false,
            worktree_hint: None,
            rehearsal_receipt_id: None,
            reject_reason: None,
            created_at_ms: 1,
            updated_at_ms: 1,
            approved_at_ms: None,
            decided_by: None,
            extra: BTreeMap::new(),
        }],
        updated_at_ms: 1,
        extra: BTreeMap::new(),
    };
    store2.save_upgrade_inbox(&inbox).unwrap();
    assert_eq!(store2.load_upgrade_inbox().unwrap().requests.len(), 1);

    store2.save_config_toml("[kernel]\nport = 8080\n").unwrap();
    assert_eq!(
        store2.read_config_toml().unwrap().as_deref(),
        Some("[kernel]\nport = 8080\n")
    );
}

#[test]
fn immutable_version_dirs_reject_overwrite_and_prune_n3_keeping_pins() {
    let dir = TempStoreDir::new("versions");

    // 1. Declarative version overwrite rejection
    let (v1_path, pruned) =
        stage_declarative_version(&dir.0, "v1", &[("bundle.json", b"{}")], 3).unwrap();
    assert!(v1_path.join("bundle.json").is_file());
    assert!(pruned.is_empty());

    let dup_err =
        create_immutable_version_dir(&dir.0.join("declarative/versions"), "v1", &[("bundle.json", b"x")])
            .unwrap_err();
    assert!(matches!(dup_err, StoreError::VersionExists { .. }));

    // 2. Pin v1 as lkg, create v2..v5, verify v1 is ALWAYS preserved and total kept == 3.
    atomic_write_ptr(&dir.0.join("declarative/lkg.ptr"), "v1").unwrap();
    for ver in ["v2", "v3", "v4", "v5"] {
        std::thread::sleep(Duration::from_millis(15));
        stage_declarative_version(&dir.0, ver, &[("bundle.json", ver.as_bytes())], 3).unwrap();
    }
    let versions_dir = dir.0.join("declarative/versions");
    assert!(versions_dir.join("v1").is_dir(), "pinned lkg v1 must survive pruning");
    assert!(versions_dir.join("v4").is_dir());
    assert!(versions_dir.join("v5").is_dir());
    assert!(!versions_dir.join("v2").exists());
    assert!(!versions_dir.join("v3").exists());

    // 3. Plugin version dir immutability + N=3 pruning pinning active & lkg.
    let plugin_dir = dir.0.join("plugins/wasm-op");
    stage_plugin_version(&dir.0, "wasm-op", "1.0.0", &[("op.wasm", b"v1")], 3).unwrap();
    atomic_write_ptr(&plugin_dir.join("lkg.ptr"), "1.0.0").unwrap();
    std::thread::sleep(Duration::from_millis(15));
    stage_plugin_version(&dir.0, "wasm-op", "1.1.0", &[("op.wasm", b"v11")], 3).unwrap();
    atomic_write_ptr(&plugin_dir.join("active.ptr"), "1.1.0").unwrap();
    for ver in ["1.2.0", "1.3.0", "1.4.0"] {
        std::thread::sleep(Duration::from_millis(15));
        stage_plugin_version(&dir.0, "wasm-op", ver, &[("op.wasm", ver.as_bytes())], 3).unwrap();
    }
    let pvers = plugin_dir.join("versions");
    assert!(pvers.join("1.0.0").is_dir(), "lkg pinned");
    assert!(pvers.join("1.1.0").is_dir(), "active pinned");
    assert!(pvers.join("1.4.0").is_dir(), "newest retained");
    assert!(!pvers.join("1.2.0").exists());
    assert!(!pvers.join("1.3.0").exists());

    // Overwrite rejection on plugin dir
    let pdup = stage_plugin_version(&dir.0, "wasm-op", "1.4.0", &[("op.wasm", b"hack")], 3)
        .unwrap_err();
    assert!(matches!(pdup, StoreError::VersionExists { .. }));
}
