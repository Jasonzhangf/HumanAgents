use mini_config::entities::{
    CheckpointBranchStatus, CheckpointCompactionStatus, CheckpointData, CheckpointKind,
    TaskCategory, TaskKind, TaskSnapshot, TaskStage, TaskStatus,
};
use mini_store::{
    advance_consolidation_watermark, delete_tagged_memory, is_interactive_chat_filename,
    list_tagged_memory_index, load_consolidation_watermark, normalize_and_validate_memory_tags,
    offload_terminal_task_dir, read_tagged_memory_detail, render_l1_memory_context,
    run_retention_cleanup, upsert_tagged_memory, JsonlStore, MemoryScope, RetentionCleanupOptions,
    TaggedMemoryUpsert,
};
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

static SEQ: AtomicUsize = AtomicUsize::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let p = PathBuf::from("/Volumes/extension/tmp/humanagent").join(format!(
            "mini-store-tier-{label}-{}-{n}",
            std::process::id()
        ));
        if p.exists() {
            fs::remove_dir_all(&p).expect("clean old temp dir");
        }
        fs::create_dir_all(&p).expect("mkdir temp dir");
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

fn set_mtime_epoch_secs(path: &Path, epoch_secs: u64) {
    let time = UNIX_EPOCH + Duration::from_secs(epoch_secs);
    let file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
        .expect("open file for set_modified");
    file.set_modified(time).expect("set_modified");
}

fn sample_task(id: &str, status: TaskStatus) -> TaskSnapshot {
    TaskSnapshot {
        task_id: id.to_string(),
        title: format!("Task {id}"),
        directive: "test".to_string(),
        project_id: Some("proj-a".to_string()),
        parent_task_id: None,
        ticket_id: None,
        bug_ids: Vec::new(),
        status,
        stage: if status == TaskStatus::Succeeded {
            TaskStage::Closed
        } else {
            TaskStage::Executing
        },
        category: TaskCategory::Standard,
        kind: TaskKind::Work,
        current_owner: "explicit".to_string(),
        creator_id: "explicit".to_string(),
        owner_epoch: 1,
        turn_count: 1,
        crash_count: 0,
        retry_count: 0,
        quarantined: false,
        pending_ask: None,
        pending_approval: None,
        last_error: None,
        checkpoints: Vec::new(),
        review_receipts: Vec::new(),
        created_at: "2026-12-01T00:00:00Z".to_string(),
        updated_at: "2026-12-01T00:00:00Z".to_string(),
        extra: BTreeMap::new(),
    }
}

#[test]
fn tagged_memory_l1_l2_crud_filtering_and_context_render() {
    let dir = TempDir::new("mem");
    let root = &dir.0;

    // Tag validation rules
    let norm = normalize_and_validate_memory_tags(&[
        "#Preference".to_string(),
        "  architecture ".to_string(),
        "preference".to_string(),
        "rust_core".to_string(),
        "wal-tier".to_string(),
    ])
    .expect("valid tags");
    assert_eq!(norm, vec!["preference", "architecture", "rust_core", "wal-tier"]);
    assert!(normalize_and_validate_memory_tags(&[]).is_err());
    assert!(
        normalize_and_validate_memory_tags(&[
            "dom1".to_string(),
            "dom2".to_string(),
            "dom3".to_string(),
        ])
        .is_err()
    );
    assert!(normalize_and_validate_memory_tags(&["Bad/Tag".to_string()]).is_err());

    // Upsert global and project entries
    let g_row = upsert_tagged_memory(
        root,
        TaggedMemoryUpsert {
            scope: MemoryScope::Global,
            id: "global-rule-1".to_string(),
            title: "Use ASD-STE100".to_string(),
            tags: vec!["#preference".to_string(), "communication".to_string()],
            summary: "Keep reports concise".to_string(),
            detail: "GLOBAL_L2_SECRET_MARKER\nAlways write short sentences.".to_string(),
        },
    )
    .expect("upsert global");
    assert_eq!(g_row.rel_path, "entries/global-rule-1.md");

    let p_row = upsert_tagged_memory(
        root,
        TaggedMemoryUpsert {
            scope: MemoryScope::Project("proj-a".to_string()),
            id: "proj-arch-1".to_string(),
            title: "Single-Owner WAL".to_string(),
            tags: vec!["architecture".to_string(), "pitfall".to_string()],
            summary: "Keep JSONL authoritative".to_string(),
            detail: "PROJECT_L2_SECRET_MARKER\nNever dual-write.".to_string(),
        },
    )
    .expect("upsert project");
    assert_eq!(p_row.rel_path, "projects/proj-a/entries/proj-arch-1.md");

    // Verify L1 listing and tag filtering
    let all = list_tagged_memory_index(root, Some("proj-a"), None).expect("list all");
    assert_eq!(all.len(), 2);
    let filtered = list_tagged_memory_index(root, Some("proj-a"), Some("#PITFALL")).expect("filter");
    assert_eq!(filtered.len(), 1);
    assert_eq!(filtered[0].id, "proj-arch-1");

    // Verify L1-only context rendering NEVER leaks L2 detail bodies
    fs::write(root.join("memory/memory.md"), "Durable overview line").expect("write memory.md");
    let ctx = render_l1_memory_context(root, Some("proj-a"), 4_000).expect("render l1");
    assert!(ctx.contains("<memory-l1-index>"));
    assert!(ctx.contains("Durable overview line"));
    assert!(ctx.contains("global-rule-1"));
    assert!(ctx.contains("proj-arch-1"));
    assert!(!ctx.contains("GLOBAL_L2_SECRET_MARKER"));
    assert!(!ctx.contains("PROJECT_L2_SECRET_MARKER"));

    // On-demand L2 read checks project first, then global
    let p_detail = read_tagged_memory_detail(root, "proj-arch-1", Some("proj-a"))
        .expect("read proj")
        .expect("some");
    assert!(p_detail.contains("PROJECT_L2_SECRET_MARKER"));
    assert!(p_detail.contains("projectId: proj-a"));

    let g_detail = read_tagged_memory_detail(root, "global-rule-1", Some("proj-a"))
        .expect("read global fallback")
        .expect("some");
    assert!(g_detail.contains("GLOBAL_L2_SECRET_MARKER"));

    // Watermark round-trip
    assert!(load_consolidation_watermark(root).expect("load empty").is_none());
    let wm = advance_consolidation_watermark(root, "distilled 2 items").expect("advance wm");
    assert_eq!(wm.notes, "distilled 2 items");
    assert_eq!(
        load_consolidation_watermark(root)
            .expect("reload wm")
            .expect("some")
            .notes,
        "distilled 2 items"
    );

    // Delete removes both L2 file and L1 row
    assert!(delete_tagged_memory(root, "proj-arch-1", Some("proj-a")).expect("delete proj"));
    assert!(!delete_tagged_memory(root, "proj-arch-1", Some("proj-a")).expect("delete twice"));
    assert!(read_tagged_memory_detail(root, "proj-arch-1", Some("proj-a"))
        .expect("read deleted")
        .is_none());
    assert_eq!(
        list_tagged_memory_index(root, Some("proj-a"), None)
            .expect("list after delete")
            .len(),
        1
    );
}

#[test]
fn retention_cleanup_and_offload_respect_watermark_backstop_and_protections() {
    let dir = TempDir::new("retention");
    let root = dir.0.join("live");
    let cold = dir.0.join("cold_tasks");
    fs::create_dir_all(&root).expect("mkdir live");
    fs::create_dir_all(&cold).expect("mkdir cold");

    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_secs();
    let day = 86_400u64;

    // Advance watermark to `now - 9d`. Tasks older than 9d are consolidated; newer ones are not.
    let wm_secs = now - 9 * day;
    fs::create_dir_all(root.join("memory")).expect("mkdir memory");
    let wm_json = serde_json::json!({
        "lastConsolidatedAt": "2026-12-23T00:00:00Z",
        "lastConsolidatedEpochMs": (wm_secs as i64) * 1000,
        "notes": "watermark"
    });
    fs::write(
        root.join("memory/consolidation-watermark.json"),
        serde_json::to_vec(&wm_json).expect("json"),
    )
    .expect("write wm");

    let store = JsonlStore::new(&root).with_cold_tasks_dir(Some(cold.clone()));

    let write_task = |id: &str, status: TaskStatus, age_days: u64| {
        store.save_task(&sample_task(id, status)).expect("save task");
        let snap_path = store.task_snapshot_path(id);
        set_mtime_epoch_secs(&snap_path, now - age_days * day);
    };

    write_task("t-del-wm", TaskStatus::Succeeded, 10); // >=7d && <=wm -> DELETE
    write_task("t-skip-uncons", TaskStatus::Succeeded, 8); // >=7d && >wm && <30d -> SKIP delete, offload
    write_task("t-del-backstop", TaskStatus::Succeeded, 35); // >=30d -> DELETE
    write_task("t-active-id", TaskStatus::Succeeded, 40); // in active_task_ids -> KEEP
    write_task("t-running", TaskStatus::Running, 40); // non-terminal -> KEEP
    write_task("t-recent-closed", TaskStatus::Succeeded, 2); // <7d -> OFFLOAD to cold

    // Chats: interactive permanent, non-interactive expired deleted
    let chat_dir = root.join("chat");
    fs::create_dir_all(&chat_dir).expect("mkdir chat");
    for name in [
        "proj_explicit.jsonl",
        "global_ceo.jsonl",
        "proj_tech_master_1.jsonl",
        "proj_worker.jsonl",
    ] {
        let p = chat_dir.join(name);
        fs::write(&p, "{}\n").expect("write chat");
        set_mtime_epoch_secs(&p, now - 40 * day);
    }
    assert!(is_interactive_chat_filename("proj_explicit.jsonl"));
    assert!(is_interactive_chat_filename("global_ceo.jsonl"));
    assert!(is_interactive_chat_filename("proj_tech_master_1.jsonl"));
    assert!(!is_interactive_chat_filename("proj_worker.jsonl"));

    // Sessions: protect chat-sessions.json, delete legacy files
    let sessions_dir = root.join("sessions");
    fs::create_dir_all(&sessions_dir).expect("mkdir sessions");
    fs::write(sessions_dir.join("chat-sessions.json"), "{}").expect("write chat-sessions");
    set_mtime_epoch_secs(&sessions_dir.join("chat-sessions.json"), now - 40 * day);
    fs::write(sessions_dir.join("old-legacy.jsonl"), "{}\n").expect("write legacy");
    set_mtime_epoch_secs(&sessions_dir.join("old-legacy.jsonl"), now - 40 * day);

    // Reviews, swarm-boards, rotated idempotency vs active idempotency
    fs::create_dir_all(root.join("reviews")).expect("mkdir reviews");
    fs::write(root.join("reviews/r1.md"), "old").expect("write review");
    set_mtime_epoch_secs(&root.join("reviews/r1.md"), now - 40 * day);

    fs::create_dir_all(root.join("swarm-boards")).expect("mkdir swarm-boards");
    fs::write(root.join("swarm-boards/s1.jsonl"), "{}\n").expect("write swarm-board");
    set_mtime_epoch_secs(&root.join("swarm-boards/s1.jsonl"), now - 40 * day);

    fs::write(root.join("tool-idempotency.jsonl"), "{}\n").expect("write active idem");
    set_mtime_epoch_secs(&root.join("tool-idempotency.jsonl"), now - 40 * day);
    fs::write(root.join("tool-idempotency.jsonl.2026-11"), "{}\n").expect("write rotated idem");
    set_mtime_epoch_secs(&root.join("tool-idempotency.jsonl.2026-11"), now - 40 * day);

    // Permanent files/dirs
    fs::create_dir_all(root.join("board")).expect("mkdir board");
    fs::write(root.join("board/global.jsonl"), "{}\n").expect("write board");
    fs::write(root.join("bugs.jsonl"), "{}\n").expect("write bugs");
    fs::write(root.join("tickets.jsonl"), "{}\n").expect("write tickets");
    fs::write(root.join("active-tasks-index.json"), "[]").expect("write idx");
    fs::write(root.join("workspaces.json"), "[]").expect("write ws");
    fs::write(root.join("config.toml"), "").expect("write config");
    fs::create_dir_all(root.join("artifacts")).expect("mkdir artifacts");
    fs::write(root.join("artifacts/keep.bin"), "keep").expect("write artifact");

    let active_ids = HashSet::from(["t-active-id".to_string()]);
    let report = run_retention_cleanup(
        &root,
        Some(&cold),
        &active_ids,
        RetentionCleanupOptions {
            retention_days: 7,
            backstop_days: 30,
            dry_run: false,
            now_epoch_secs: Some(now),
        },
    )
    .expect("run retention");

    assert_eq!(report.deleted_tasks, 2);
    assert_eq!(report.offloaded_tasks, 2); // t-skip-uncons + t-recent-closed
    assert_eq!(report.skipped_unconsolidated, 1);
    assert_eq!(report.skipped_active, 2); // t-active-id + t-running
    assert_eq!(report.deleted_chats, 1);
    assert_eq!(report.deleted_reviews, 1);
    assert_eq!(report.deleted_swarm_boards, 1);
    assert_eq!(report.deleted_legacy_sessions, 1);
    assert_eq!(report.deleted_idempotency_rotations, 1);
    assert!(report.warnings.is_empty());

    assert!(!root.join("tasks/t-del-wm").exists());
    assert!(!root.join("tasks/t-del-backstop").exists());
    assert!(root.join("tasks/t-active-id").is_dir());
    assert!(root.join("tasks/t-running").is_dir());
    assert!(!root.join("tasks/t-recent-closed").exists());
    assert!(cold.join("t-recent-closed").is_dir());
    assert!(cold.join("t-skip-uncons").is_dir());

    assert!(chat_dir.join("proj_explicit.jsonl").is_file());
    assert!(chat_dir.join("global_ceo.jsonl").is_file());
    assert!(chat_dir.join("proj_tech_master_1.jsonl").is_file());
    assert!(!chat_dir.join("proj_worker.jsonl").exists());

    assert!(sessions_dir.join("chat-sessions.json").is_file());
    assert!(!sessions_dir.join("old-legacy.jsonl").exists());
    assert!(root.join("tool-idempotency.jsonl").is_file());
    assert!(!root.join("tool-idempotency.jsonl.2026-11").exists());
    assert!(root.join("board/global.jsonl").is_file());
    assert!(root.join("bugs.jsonl").is_file());
    assert!(root.join("tickets.jsonl").is_file());
    assert!(root.join("artifacts/keep.bin").is_file());

    // Same-dir and missing-dir offload return Ok(false)
    assert!(!offload_terminal_task_dir(&root.join("tasks"), &root.join("tasks"), "t-running").unwrap());
    assert!(!offload_terminal_task_dir(&root.join("tasks"), &cold, "missing-task").unwrap());
}

#[test]
fn cold_tasks_dir_read_fallback_and_hot_boot_best_effort() {
    let dir = TempDir::new("cold-fallback");
    let root = dir.0.join("live");
    let cold = dir.0.join("cold");
    fs::create_dir_all(&root).expect("mkdir live");
    fs::create_dir_all(&cold).expect("mkdir cold");

    let store = JsonlStore::new(&root).with_cold_tasks_dir(Some(cold.clone()));
    let tid = "task-cold-1";
    store
        .save_task(&sample_task(tid, TaskStatus::Succeeded))
        .expect("save task");
    store
        .append_journal_entry(tid, "task.closed", BTreeMap::new())
        .expect("append journal");
    store
        .save_checkpoint(
            tid,
            &CheckpointData {
                checkpoint_id: "cp-cold".to_string(),
                summary: "cold cp".to_string(),
                detail: "d".to_string(),
                created_at: "2026-12-01T00:00:00Z".to_string(),
                turn_count: 1,
                parent_checkpoint_id: None,
                kind: CheckpointKind::TurnTerminal,
                compaction_status: CheckpointCompactionStatus::MechanicalOnly,
                branch_status: CheckpointBranchStatus::Active,
                journal_from_seq: None,
                journal_to_seq: None,
                tags: Vec::new(),
                compressed: None,
                recovery_state: None,
                policy_version: None,
                tool_schema_version: None,
                extra: BTreeMap::new(),
            },
        )
        .expect("save cp");

    assert!(store.offload_closed_task(tid).expect("offload"));
    assert!(!store.task_dir(tid).exists());
    assert_eq!(store.resolve_task_dir(tid), cold.join(tid));
    assert_eq!(store.load_task(tid).expect("load task").expect("some").status, TaskStatus::Succeeded);
    assert_eq!(store.read_journal(tid).expect("read journal").records.len(), 1);
    assert_eq!(
        store
            .load_latest_checkpoint(tid)
            .expect("load cp")
            .expect("some")
            .checkpoint_id,
        "cp-cold"
    );
    assert_eq!(store.list_checkpoints(tid).expect("list cp").len(), 1);

    let hot = store
        .build_hot_snapshot_from_disk(10, |snap, entry| {
            if entry.kind == "task.closed" {
                snap.status = TaskStatus::Succeeded;
                snap.stage = TaskStage::Closed;
            }
        })
        .expect("hot boot with cold fallback");
    assert!(hot.tasks.contains_key(tid));
}
