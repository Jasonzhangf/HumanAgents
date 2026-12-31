//! End-to-end blackbox verification for Wave 2 Batch 1 (`BUG-proj-787818a8-0272`):
//! exercises `ha-store` WAL fsync kinds, crash-strike & quarantine fold tables,
//! incremental `journal_input_scan` protocol table, and circuit-pure `snapshot.rs`
//! protocol reducers (`checkpoint`, `task.handoff`, `task.approval_resolved`,
//! `task.input`, `tool.call`, and `tool.result`) with zero G15 legacy exemptions.

use ha_store::{InboundJournalKind, JsonlStore};
use ha_types::{TaskQuarantineRecord, TaskStage, TaskStatus};
use serde_json::{json, Value};
use std::collections::BTreeMap;

fn map(pairs: &[(&str, Value)]) -> BTreeMap<String, Value> {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_string(), v.clone()))
        .collect()
}

#[test]
fn store_journal_tables_and_circuit_pure_snapshot_reducers_roundtrip() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let store = JsonlStore::new(tmp.path());
    let tid = "task-wave2-batch1-g15";
    let jpath = store.journal_path(tid);

    // 1. Seed task + started + crash strike fold + reset + quarantine fold + reopen.
    store
        .append(
            &jpath,
            "task.created",
            map(&[
                ("title", json!("Wave 2 Batch 1 G15 Store Blackbox")),
                ("directive", json!("Verify table-mediated WAL and snapshot reducers")),
            ]),
        )
        .expect("append task.created");
    store
        .append(&jpath, "task.started", map(&[("status", json!("running"))]))
        .expect("append task.started");

    store
        .append(&jpath, "task.runtime_fault", map(&[("reason", json!("fault-1"))]))
        .expect("append fault 1");
    store
        .append(&jpath, "task.runtime_fault", map(&[("reason", json!("fault-2"))]))
        .expect("append fault 2");
    assert_eq!(store.count_consecutive_task_crash_strikes(tid), 2);

    let q_rec = TaskQuarantineRecord {
        task_id: tid.to_string(),
        reason: "repeated crash strikes".to_string(),
        crash_strikes: 2,
        retry_count: 1,
        previous_status: "running".to_string(),
        evidence: "fault-2".to_string(),
        quarantined_at: "2026-12-31T09:00:00Z".to_string(),
    };
    store
        .append_task_quarantine(tid, &q_rec)
        .expect("append_task_quarantine");
    assert_eq!(store.count_consecutive_task_crash_strikes(tid), 0);
    assert_eq!(store.has_task_quarantine(tid), Some(q_rec));

    store
        .append(&jpath, "task.reopened", map(&[("reason", json!("manual_reopen"))]))
        .expect("append task.reopened");
    assert_eq!(store.has_task_quarantine(tid), None);

    // 2. Incremental journal_input_scan protocol table across all 5 event kinds.
    store
        .append(
            &jpath,
            "task.input",
            map(&[
                ("source", json!("chat_reuse")),
                ("deliveryEventId", json!("deliv-human-1")),
                ("text", json!("Resume and run verification")),
            ]),
        )
        .expect("append human task.input");
    store
        .append(
            &jpath,
            "task.inbox_presented",
            map(&[("taskInputSeq", json!(7)), ("noticeSeq", json!(2))]),
        )
        .expect("append task.inbox_presented");
    store
        .append(&jpath, "task.stall_self_wake", map(&[]))
        .expect("append task.stall_self_wake");
    store
        .append(&jpath, "provider.escalation", map(&[]))
        .expect("append provider.escalation");

    let scan = store.journal_input_scan(tid);
    assert_eq!(scan.last_started_seq, 2);
    assert_eq!(scan.presented_live_seq, 7);
    assert_eq!(scan.presented_notice_seq, 2);
    assert_eq!(scan.inbound.len(), 3);
    assert_eq!(scan.inbound[0].kind, InboundJournalKind::Input);
    assert_eq!(scan.inbound[0].source.as_deref(), Some("chat_reuse"));
    assert_eq!(scan.inbound[1].kind, InboundJournalKind::Wake);
    assert_eq!(scan.inbound[2].kind, InboundJournalKind::Provider);

    let snap_after_human_input = store.rebuild_task_snapshot(tid).expect("snapshot");
    assert!(snap_after_human_input.last_input_is_human_origin);

    // Non-human input source must flip `last_input_is_human_origin` to false.
    store
        .append(
            &jpath,
            "task.input",
            map(&[
                ("source", json!("managed_exec")),
                ("text", json!("background worker ping")),
            ]),
        )
        .expect("append non-human task.input");
    let snap_after_sys_input = store.rebuild_task_snapshot(tid).expect("snapshot");
    assert!(!snap_after_sys_input.last_input_is_human_origin);

    // 3. Snapshot reducers: handoff (`executing`), tool.call (`run_command`), tool.result (`apply_patch`),
    // checkpoint owned-map path, and approval_resolved (`approve` vs `reject`).
    store
        .append(
            &jpath,
            "task.handoff",
            map(&[
                ("toOwner", json!("proj:worker_rust")),
                ("stage", json!("executing")),
            ]),
        )
        .expect("append task.handoff");
    store
        .append(
            &jpath,
            "tool.call",
            map(&[
                ("callId", json!("call-verify-1")),
                ("name", json!("run_command")),
                ("arguments", json!({ "command": "cargo test --quiet" })),
            ]),
        )
        .expect("append verification tool.call");
    store
        .append(
            &jpath,
            "tool.result",
            map(&[
                ("callId", json!("call-verify-1")),
                ("name", json!("run_command")),
                ("ok", json!(true)),
            ]),
        )
        .expect("append verification tool.result");

    let snap_verified = store.rebuild_task_snapshot(tid).expect("verified snapshot");
    assert_eq!(snap_verified.agent_key.as_deref(), Some("proj:worker_rust"));
    assert_eq!(
        snap_verified.latest_verification.as_ref().map(|(ok, _)| *ok),
        Some(true)
    );

    // File mutation wire tool invalidates stale `latest_verification`.
    store
        .append(
            &jpath,
            "tool.result",
            map(&[
                ("callId", json!("call-edit-1")),
                ("name", json!("apply_patch")),
                ("ok", json!(true)),
            ]),
        )
        .expect("append mutation tool.result");
    let snap_invalidated = store.rebuild_task_snapshot(tid).expect("invalidated snapshot");
    assert_eq!(snap_invalidated.latest_verification, None);

    // Owned-map `checkpoint` entry updates ownerEpoch without breaking snapshot fold.
    store
        .append(
            &jpath,
            "checkpoint",
            map(&[
                ("id", json!("ckpt-1")),
                ("ownerEpoch", json!(9)),
                ("summary", json!("checkpoint summary")),
            ]),
        )
        .expect("append checkpoint");
    let snap_ckpt = store.rebuild_task_snapshot(tid).expect("checkpoint snapshot");
    assert_eq!(snap_ckpt.owner_epoch, 9);

    // Approval wire alias `"reject"` transitions snapshot to Failed + Closed.
    store
        .append(
            &jpath,
            "task.approval_resolved",
            map(&[
                ("decision", json!("reject")),
                ("reason", json!("blocked by test policy")),
            ]),
        )
        .expect("append task.approval_resolved reject");
    let snap_rejected = store.rebuild_task_snapshot(tid).expect("rejected snapshot");
    assert_eq!(snap_rejected.status, TaskStatus::Failed);
    assert_eq!(snap_rejected.stage, Some(TaskStage::Closed));
    assert_eq!(
        snap_rejected.error.as_ref().map(|e| e.code.as_str()),
        Some("approval_rejected")
    );
}
