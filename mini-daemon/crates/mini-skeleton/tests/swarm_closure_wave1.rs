//! Behavioral tests for Wave 1 Swarm Closure (`rel-mini-0.2.30`):
//! - Real Board `@mention` wakeup with zero self-wake and zero recursion
//! - Worker with assigned verifier parks in `ReadyForReview` and wakes verifier
//! - Verifier `rework` verdict persists `ReviewReceipt` on both tasks and wakes worker
//! - Verifier `pass` verdict persists `ReviewReceipt` on both tasks and notifies/wakes lead

use mini_config::{BoardEntry, TaskStage, TaskStatus};
use mini_skeleton::board_ticket::post_scoped_board_message;
use mini_skeleton::swarm_closure::normalize_review_verdict;
use mini_skeleton::turn_loop::MultiTurnOutcome;
use mini_skeleton::turn_settlement::settle_dispatched_turn_ok;
use mini_skeleton::{MiniRuntime, MiniRuntimeConfig, ProviderMode, ToolRuntimeHooks};
use serde_json::json;
use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::Mutex;

struct TempRoot(PathBuf);

impl TempRoot {
    fn new(tag: &str) -> Self {
        let dir = PathBuf::from("/Volumes/extension/tmp/humanagent").join(format!(
            "mini-scw1-{tag}-{}-{}",
            std::process::id(),
            uuid::Uuid::new_v4().simple()
        ));
        fs::create_dir_all(&dir).expect("create temp root");
        Self(dir)
    }
}

impl Drop for TempRoot {
    fn drop(&mut self) {
        if self.0.exists() {
            if let Err(err) = fs::remove_dir_all(&self.0) {
                eprintln!("cleanup temp root {} failed: {err}", self.0.display());
            }
        }
    }
}

async fn boot_rt(root: &TempRoot) -> Arc<MiniRuntime> {
    MiniRuntime::boot(MiniRuntimeConfig {
        data_root: root.0.clone(),
        ui_root: None,
        provider_mode: ProviderMode::FakeEcho,
        plugins_search_dir: None,
        auto_load_plugins: false,
        watch_declarative: false,
        enable_queue_pump: false,
    })
    .await
    .expect("boot runtime")
}

fn outcome_ok(task_id: &str, reply: &str, turn_end_status: Option<&str>) -> MultiTurnOutcome {
    MultiTurnOutcome {
        ok: true,
        task_id: task_id.to_string(),
        final_reply: reply.to_string(),
        backend_used: "fake".to_string(),
        steps_executed: 1,
        tool_calls_executed: 1,
        stopped: false,
        awaiting_human: false,
        frozen_for_restart: false,
        hit_step_limit: false,
        turn_end_status: turn_end_status.map(str::to_string),
        compacted_checkpoint_id: None,
        pinned_bundle_version: "1".to_string(),
        pinned_bundle_revision: 1,
        policy_version: "policy-v2".to_string(),
        tool_schema_version: "tool-schema-v2".to_string(),
    }
}

fn set_state(
    rt: &MiniRuntime,
    task_id: &str,
    owner: &str,
    status: TaskStatus,
    stage: TaskStage,
    extra_fn: impl FnOnce(&mut BTreeMap<String, serde_json::Value>),
) {
    let mut task = rt.store.snapshot().tasks[task_id].clone();
    task.current_owner = owner.to_string();
    task.status = status;
    task.stage = stage;
    extra_fn(&mut task.extra);
    rt.store.update_task_in_memory(task);
}

#[tokio::test]
async fn board_post_mention_wakes_target_without_self_wake_or_recursion() {
    for tok in ["pass", "approved", "approve", "ok", "verified", "LGTM"] {
        assert_eq!(normalize_review_verdict(tok), Some(("pass", true)));
    }
    for tok in ["rework", "reject", "rejected", "fail", "failed", "changes_requested"] {
        assert_eq!(normalize_review_verdict(tok), Some(("rework", false)));
    }
    assert_eq!(normalize_review_verdict("maybe"), None);

    let root = TempRoot::new("mention-wake");
    let rt = boot_rt(&root).await;

    let worker = rt
        .create_task(
            "worker".into(),
            "work".into(),
            Some("proj-a".into()),
            Some("proj-a:worker".into()),
        )
        .expect("create worker");
    let verifier = rt
        .create_task(
            "verifier".into(),
            "verify".into(),
            Some("proj-a".into()),
            Some("proj-a:verifier".into()),
        )
        .expect("create verifier");
    let author_task = rt
        .create_task(
            "author".into(),
            "post".into(),
            Some("proj-a".into()),
            Some("proj-a:worker".into()),
        )
        .expect("create author");

    set_state(&rt, &worker.task_id, "proj-a:worker", TaskStatus::Waiting, TaskStage::WaitingUser, |_| {});
    set_state(&rt, &verifier.task_id, "proj-a:verifier", TaskStatus::Waiting, TaskStage::WaitingUser, |_| {});
    set_state(&rt, &author_task.task_id, "proj-a:worker", TaskStatus::Running, TaskStage::Executing, |_| {});

    let entry = BoardEntry {
        root_task_id: verifier.task_id.clone(),
        from_task_id: Some(author_task.task_id.clone()),
        author_agent_key: "proj-a:worker".to_string(),
        kind: "note".to_string(),
        body: "@worker self note, @verifier please check".to_string(),
        ..BoardEntry::default()
    };
    let (saved, woken) =
        post_scoped_board_message(&rt, "project", "proj-a", entry).expect("post board");
    assert!(woken.iter().any(|w| w == "proj-a:verifier"));

    let snap = rt.store.snapshot();
    assert_eq!(snap.tasks[&verifier.task_id].status, TaskStatus::Queued);
    assert_eq!(snap.tasks[&worker.task_id].status, TaskStatus::Waiting);
    assert_eq!(snap.tasks[&author_task.task_id].status, TaskStatus::Running);

    let v_journal = rt.store.read_journal(&verifier.task_id).expect("v journal");
    assert!(v_journal.records.iter().any(|e| {
        e.kind == "task.steered"
            && e.data
                .get("message")
                .and_then(|v| v.as_str())
                .is_some_and(|s| s.contains(&format!("seq={}", saved.seq)))
    }));
    let w_journal = rt.store.read_journal(&worker.task_id).expect("w journal");
    assert!(!w_journal.records.iter().any(|e| e.kind == "task.steered"));

    let board = rt.store.read_scoped_board("proj-a").expect("read board");
    assert_eq!(board.len(), 1, "board wakeup must NOT recurse back onto board");
}

#[tokio::test]
async fn worker_with_assigned_verifier_parks_ready_for_review_and_wakes_verifier() {
    let root = TempRoot::new("park-verifier");
    let rt = boot_rt(&root).await;
    let cooldowns = Mutex::new(BTreeMap::new());

    let lead = rt
        .create_task("lead".into(), "lead".into(), Some("proj-b".into()), Some("proj-b:explicit".into()))
        .expect("lead");
    let worker = rt
        .create_task_with_parent(
            "worker".into(),
            "implement feature".into(),
            Some("proj-b".into()),
            Some("proj-b:worker".into()),
            Some(lead.task_id.clone()),
        )
        .expect("worker");
    let verifier = rt
        .create_task_with_parent(
            "verifier".into(),
            "review feature".into(),
            Some("proj-b".into()),
            Some("proj-b:verifier".into()),
            Some(lead.task_id.clone()),
        )
        .expect("verifier");

    set_state(&rt, &lead.task_id, "proj-b:explicit", TaskStatus::Waiting, TaskStage::WaitingUser, |_| {});
    set_state(&rt, &worker.task_id, "proj-b:worker", TaskStatus::Running, TaskStage::Executing, |e| {
        e.insert("assignedVerifier".to_string(), json!("proj-b:verifier"));
    });
    set_state(&rt, &verifier.task_id, "proj-b:verifier", TaskStatus::Waiting, TaskStage::WaitingUser, |_| {});

    let worker_snap = rt.store.snapshot().tasks[&worker.task_id].clone();
    settle_dispatched_turn_ok(
        &rt,
        worker_snap,
        outcome_ok(&worker.task_id, "implementation ready", Some("done")),
        &cooldowns,
    )
    .await;

    let snap = rt.store.snapshot();
    let worker_after = &snap.tasks[&worker.task_id];
    assert_eq!(worker_after.status, TaskStatus::ReadyForReview);
    assert_eq!(worker_after.stage, TaskStage::ReadyForReview);
    assert_eq!(
        worker_after.extra.get("awaitingVerifier").and_then(|v| v.as_str()),
        Some("proj-b:verifier")
    );
    assert_eq!(snap.tasks[&verifier.task_id].status, TaskStatus::Queued);
    assert_eq!(snap.tasks[&lead.task_id].status, TaskStatus::Waiting);

    let board = rt.store.read_scoped_board("proj-b").expect("read board");
    assert_eq!(board.len(), 1);
    assert_eq!(board[0].kind, "assign");
    assert!(board[0].mentions.iter().any(|m| m.contains("verifier")));
}

#[tokio::test]
async fn verifier_rework_persists_review_receipt_and_wakes_worker() {
    let root = TempRoot::new("verifier-rework");
    let rt = boot_rt(&root).await;
    let cooldowns = Mutex::new(BTreeMap::new());

    let lead = rt
        .create_task("lead".into(), "lead".into(), Some("proj-c".into()), Some("proj-c:explicit".into()))
        .expect("lead");
    let worker = rt
        .create_task_with_parent(
            "worker".into(),
            "build patch".into(),
            Some("proj-c".into()),
            Some("proj-c:worker".into()),
            Some(lead.task_id.clone()),
        )
        .expect("worker");
    let verifier = rt
        .create_task_with_parent(
            "verifier".into(),
            "review patch".into(),
            Some("proj-c".into()),
            Some("proj-c:verifier".into()),
            Some(lead.task_id.clone()),
        )
        .expect("verifier");

    set_state(&rt, &lead.task_id, "proj-c:explicit", TaskStatus::Waiting, TaskStage::WaitingUser, |_| {});
    set_state(&rt, &worker.task_id, "proj-c:worker", TaskStatus::ReadyForReview, TaskStage::ReadyForReview, |e| {
        e.insert("deliveryVersion".to_string(), json!(2));
    });
    set_state(&rt, &verifier.task_id, "proj-c:verifier", TaskStatus::Running, TaskStage::Executing, |e| {
        e.insert("subagentRole".to_string(), json!("verifier"));
        e.insert(
            "lastTurnEndReview".to_string(),
            json!({
                "reviewVerdict": "changes_requested",
                "reviewedTaskId": worker.task_id,
                "reportPath": "/Volumes/extension/tmp/humanagent/rework-report.md",
                "summary": "missing null guard"
            }),
        );
    });

    let verifier_snap = rt.store.snapshot().tasks[&verifier.task_id].clone();
    settle_dispatched_turn_ok(
        &rt,
        verifier_snap,
        outcome_ok(&verifier.task_id, "please fix null guard", Some("done")),
        &cooldowns,
    )
    .await;

    let snap = rt.store.snapshot();
    let v_after = &snap.tasks[&verifier.task_id];
    let w_after = &snap.tasks[&worker.task_id];
    assert_eq!(v_after.status, TaskStatus::Succeeded);
    assert!(!v_after.extra.contains_key("lastTurnEndReview"));
    assert_eq!(v_after.review_receipts.len(), 1);
    assert_eq!(w_after.review_receipts.len(), 1);
    assert_eq!(v_after.review_receipts[0].receipt_id, w_after.review_receipts[0].receipt_id);
    assert_eq!(w_after.review_receipts[0].verdict, "rework");
    assert_eq!(w_after.review_receipts[0].reviewed_task_id.as_deref(), Some(worker.task_id.as_str()));
    assert_eq!(w_after.review_receipts[0].reviewed_delivery_version, Some(2));
    assert_eq!(
        w_after.review_receipts[0].report_path.as_deref(),
        Some("/Volumes/extension/tmp/humanagent/rework-report.md")
    );

    assert!(rt.store.read_journal(&verifier.task_id).expect("v j").records.iter().any(|e| e.kind == "review.receipt"));
    let w_journal = rt.store.read_journal(&worker.task_id).expect("w j");
    assert!(w_journal.records.iter().any(|e| e.kind == "review.receipt"));
    let steered: Vec<_> = w_journal
        .records
        .iter()
        .filter(|e| e.kind == "task.steered")
        .collect();
    assert_eq!(steered.len(), 1, "worker must be woken exactly once (no duplicate rework steer)");
    assert!(
        steered[0]
            .data
            .get("message")
            .and_then(|v| v.as_str())
            .is_some_and(|s| s.contains("null guard") || s.contains("[review-rework]")),
        "missing rework context in steer message: {:?}",
        steered[0].data
    );
    assert_eq!(w_after.status, TaskStatus::Queued);

    let board = rt.store.read_scoped_board("proj-c").expect("read board");
    assert!(board.iter().any(|b| b.kind == "assign" && b.mentions.iter().any(|m| m.contains("worker"))));
}

#[tokio::test]
async fn verifier_pass_persists_review_receipt_and_notifies_lead() {
    let root = TempRoot::new("verifier-pass");
    let rt = boot_rt(&root).await;
    let cooldowns = Mutex::new(BTreeMap::new());

    let lead = rt
        .create_task("lead".into(), "lead".into(), Some("proj-d".into()), Some("proj-d:explicit".into()))
        .expect("lead");
    let worker = rt
        .create_task_with_parent(
            "worker".into(),
            "deliver patch".into(),
            Some("proj-d".into()),
            Some("proj-d:worker".into()),
            Some(lead.task_id.clone()),
        )
        .expect("worker");
    let verifier = rt
        .create_task_with_parent(
            "verifier".into(),
            "audit patch".into(),
            Some("proj-d".into()),
            Some("proj-d:verifier".into()),
            Some(lead.task_id.clone()),
        )
        .expect("verifier");

    set_state(&rt, &lead.task_id, "proj-d:explicit", TaskStatus::Waiting, TaskStage::WaitingUser, |_| {});
    set_state(&rt, &worker.task_id, "proj-d:worker", TaskStatus::ReadyForReview, TaskStage::ReadyForReview, |_| {});
    set_state(&rt, &verifier.task_id, "proj-d:verifier", TaskStatus::Running, TaskStage::Executing, |e| {
        e.insert(
            "lastTurnEndReview".to_string(),
            json!({
                "reviewVerdict": "LGTM",
                "reviewedTaskId": worker.task_id,
                "reportPath": "/Volumes/extension/tmp/humanagent/lgtm.md"
            }),
        );
    });

    let verifier_snap = rt.store.snapshot().tasks[&verifier.task_id].clone();
    settle_dispatched_turn_ok(
        &rt,
        verifier_snap,
        outcome_ok(&verifier.task_id, "all checks verified", Some("done")),
        &cooldowns,
    )
    .await;

    let snap = rt.store.snapshot();
    let v_after = &snap.tasks[&verifier.task_id];
    let w_after = &snap.tasks[&worker.task_id];
    assert_eq!(v_after.status, TaskStatus::Succeeded);
    assert!(!v_after.extra.contains_key("lastTurnEndReview"));
    assert_eq!(v_after.review_receipts.len(), 1);
    assert_eq!(w_after.review_receipts.len(), 1);
    assert_eq!(v_after.review_receipts[0].verdict, "pass");
    assert_eq!(w_after.review_receipts[0].verdict, "pass");
    assert_eq!(
        w_after.review_receipts[0].report_path.as_deref(),
        Some("/Volumes/extension/tmp/humanagent/lgtm.md")
    );
    assert_eq!(snap.tasks[&lead.task_id].status, TaskStatus::Queued);

    let board = rt.store.read_scoped_board("proj-d").expect("read board");
    assert!(board.iter().any(|b| b.kind == "done" && b.mentions.iter().any(|m| m.contains("explicit"))));
}

#[tokio::test]
async fn wal_replay_preserves_review_receipt_and_spawn_verifier_metadata() {
    let root = TempRoot::new("wal-replay");
    let rt = boot_rt(&root).await;

    let lead = rt
        .create_task("lead".into(), "lead".into(), Some("proj-wal".into()), Some("proj-wal:explicit".into()))
        .expect("lead");
    let worker_res = rt
        .spawn_child_task_with_meta(mini_skeleton::SpawnChildRequest {
            parent_task_id: lead.task_id.clone(),
            title: "worker".into(),
            directive: "implement".into(),
            project_id: Some("proj-wal".into()),
            owner: Some("proj-wal:worker".into()),
            subagent_role: Some("worker".into()),
            task_kind: None,
            bug_ids: Vec::new(),
            workspace_cwd: Some(root.0.display().to_string()),
            session_id: None,
            verify_target_task_id: None,
            assigned_verifier: None,
            workspace_mode: Some("worktree".into()),
        })
        .expect("spawn worker");
    let worker_id = worker_res["task"]["taskId"].as_str().expect("worker id").to_string();
    let verifier_res = rt
        .spawn_child_task_with_meta(mini_skeleton::SpawnChildRequest {
            parent_task_id: lead.task_id.clone(),
            title: "verifier".into(),
            directive: "verify".into(),
            project_id: Some("proj-wal".into()),
            owner: Some("proj-wal:verifier".into()),
            subagent_role: Some("verifier".into()),
            task_kind: None,
            bug_ids: Vec::new(),
            workspace_cwd: Some(root.0.display().to_string()),
            session_id: None,
            verify_target_task_id: Some(worker_id.clone()),
            assigned_verifier: None,
            workspace_mode: Some("inherit".into()),
        })
        .expect("spawn verifier");
    let verifier_id = verifier_res["task"]["taskId"].as_str().expect("verifier id").to_string();

    let verifier_snap = rt.store.snapshot().tasks[&verifier_id].clone();
    mini_skeleton::swarm_closure::record_review_receipt(
        &rt,
        &verifier_snap,
        "pass",
        Some(&worker_id),
        "WAL verified",
        Some("/Volumes/extension/tmp/humanagent/wal.md"),
    )
    .expect("record receipt");

    let rebuilt_worker = rt
        .store
        .rebuild_task_snapshot_from_journal(&worker_id, mini_skeleton::projection::fold_legacy_journal_entry)
        .expect("rebuild worker")
        .expect("worker present");
    assert_eq!(rebuilt_worker.extra["workspaceMode"], "worktree");
    assert_eq!(rebuilt_worker.extra["assignedVerifier"], "proj-wal:verifier");
    assert_eq!(rebuilt_worker.extra["assignedVerifierTaskId"], verifier_id);
    assert_eq!(rebuilt_worker.review_receipts.len(), 1);
    assert_eq!(rebuilt_worker.review_receipts[0].verdict, "pass");

    let rebuilt_verifier = rt
        .store
        .rebuild_task_snapshot_from_journal(&verifier_id, mini_skeleton::projection::fold_legacy_journal_entry)
        .expect("rebuild verifier")
        .expect("verifier present");
    assert_eq!(rebuilt_verifier.extra["verifyTargetTaskId"], worker_id);
    assert_eq!(rebuilt_verifier.review_receipts.len(), 1);
}

#[tokio::test]
async fn review_record_rework_then_turn_end_routes_rework_without_duplicate_receipt() {
    let root = TempRoot::new("rec-then-end");
    let rt = boot_rt(&root).await;
    let cooldowns = Mutex::new(BTreeMap::new());

    let lead = rt
        .create_task("lead".into(), "lead".into(), Some("proj-rec".into()), Some("proj-rec:explicit".into()))
        .expect("lead");
    let worker = rt
        .create_task_with_parent("worker".into(), "work".into(), Some("proj-rec".into()), Some("proj-rec:worker".into()), Some(lead.task_id.clone()))
        .expect("worker");
    let verifier = rt
        .create_task_with_parent("verifier".into(), "verify".into(), Some("proj-rec".into()), Some("proj-rec:verifier".into()), Some(lead.task_id.clone()))
        .expect("verifier");

    set_state(&rt, &lead.task_id, "proj-rec:explicit", TaskStatus::Waiting, TaskStage::WaitingUser, |_| {});
    set_state(&rt, &worker.task_id, "proj-rec:worker", TaskStatus::ReadyForReview, TaskStage::ReadyForReview, |_| {});
    set_state(&rt, &verifier.task_id, "proj-rec:verifier", TaskStatus::Running, TaskStage::Executing, |e| {
        e.insert("subagentRole".to_string(), json!("verifier"));
    });

    rt.ledger_op(
        "review.record",
        &json!({
            "reviewerTaskId": verifier.task_id,
            "reviewedTaskId": worker.task_id,
            "verdict": "rework",
            "summary": "fix missing edge case"
        }),
    )
    .expect("review.record");

    let verifier_snap = rt.store.snapshot().tasks[&verifier.task_id].clone();
    settle_dispatched_turn_ok(
        &rt,
        verifier_snap,
        outcome_ok(&verifier.task_id, "sent rework", Some("completed")),
        &cooldowns,
    )
    .await;

    let snap = rt.store.snapshot();
    assert_eq!(snap.tasks[&verifier.task_id].review_receipts.len(), 1, "no duplicate receipt");
    assert_eq!(snap.tasks[&worker.task_id].review_receipts.len(), 1, "no duplicate receipt");
    assert_eq!(snap.tasks[&worker.task_id].status, TaskStatus::Queued, "worker woken for rework");
    let board = rt.store.read_scoped_board("proj-rec").expect("read board");
    assert!(board.iter().any(|b| b.kind == "assign" && b.mentions.iter().any(|m| m.contains("worker"))));
    assert!(!board.iter().any(|b| b.kind == "done" && b.mentions.iter().any(|m| m.contains("explicit"))), "must not route NotifyLeadVerified on rework");
}
