//! Blackbox tests for ReadyForReview dead-state convergence (BUG-proj-787818a8-0151).

use chrono::Utc;
use ha_config::{resolve_kernel_config, ConfigOverrides};
use ha_operators::fsm::{format_review_wakeup_marker, MAX_REVIEW_WAKEUP_ATTEMPTS};
use ha_operators::task_ops::{task_create_op, TaskCreateInput};
use ha_runtime::KernelRuntime;
use ha_store::JsonlStore;
use ha_types::{TaskStage, TaskStatus, DEFAULT_CEO_AGENT_KEY};
use serde_json::json;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

fn make_temp_root(label: &str) -> PathBuf {
    let dir = PathBuf::from(format!(
        "/Volumes/extension/tmp/humanagent/rfr-conv-blackbox-{label}-{}",
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(&dir).expect("create isolated extension tmp root");
    dir
}

fn boot_runtime(dir: &PathBuf) -> Arc<KernelRuntime> {
    let cfg = resolve_kernel_config(Some(ConfigOverrides {
        data_root: Some(dir.clone()),
        provider: Some("fake".into()),
        ..Default::default()
    }));
    KernelRuntime::new(cfg, true)
}

fn cleanup_dir(dir: &PathBuf) {
    if dir.exists() {
        std::fs::remove_dir_all(dir).expect("cleanup isolated data_root");
    }
}

#[tokio::test]
async fn closed_owner_that_consumed_checkpoint_is_still_woken_for_rfr() {
    let dir = make_temp_root("consumed-owner");
    let store = JsonlStore::new(&dir);
    let child = task_create_op(
        &store,
        TaskCreateInput {
            title: "implicit delivered child".into(),
            directive: "fix bug".into(),
            project_id: Some("proj-a".into()),
            creator_id: Some("proj-a:explicit".into()),
            initial_owner: Some("proj-a:implicit".into()),
            agent_key: Some("proj-a:implicit".into()),
            ..Default::default()
        },
    )
    .expect("create child");
    store
        .append(
            &store.journal_path(&child.task_id),
            "checkpoint",
            BTreeMap::from([
                ("checkpointId".into(), json!("ckpt-delivered-1")),
                ("outcome".into(), json!("succeeded")),
                ("summary".into(), json!("handed off awaiting acceptance")),
                ("turnCount".into(), json!(1)),
                ("createdAt".into(), json!(Utc::now().to_rfc3339())),
            ]),
        )
        .expect("append checkpoint");
    store
        .append(
            &store.journal_path(&child.task_id),
            "task.handoff",
            BTreeMap::from([
                ("fromOwner".into(), json!("proj-a:implicit")),
                ("toOwner".into(), json!("proj-a:explicit")),
                ("ownerEpoch".into(), json!(2)),
                ("stage".into(), json!("ready_for_review")),
                ("reason".into(), json!("execution_completed_return_to_creator")),
            ]),
        )
        .expect("append handoff");

    let owner = task_create_op(
        &store,
        TaskCreateInput {
            title: "explicit owner closed early".into(),
            directive: "handle user request".into(),
            project_id: Some("proj-a".into()),
            creator_id: Some("user".into()),
            initial_owner: Some("proj-a:explicit".into()),
            agent_key: Some("proj-a:explicit".into()),
            ..Default::default()
        },
    )
    .expect("create owner");
    store
        .append(
            &store.journal_path(&owner.task_id),
            "task.input",
            BTreeMap::from([
                ("text".into(), json!("received child result")),
                ("source".into(), json!("ticket_wakeup")),
                ("deliveryEventId".into(), json!("ckpt-delivered-1")),
            ]),
        )
        .expect("append owner consumed delivery");
    store
        .append(
            &store.journal_path(&owner.task_id),
            "task.closed",
            BTreeMap::from([
                ("outcome".into(), json!("succeeded")),
                ("closedBy".into(), json!("proj-a:explicit")),
                ("summary".into(), json!("closed without settling child")),
            ]),
        )
        .expect("close owner");

    let rt = boot_runtime(&dir);
    let report = rt.inspect_task_anomalies();
    let woken = report["wokenReviewers"]
        .as_array()
        .expect("wokenReviewers array");
    assert!(
        woken.iter().any(|v| v.as_str() == Some(child.task_id.as_str())),
        "expected {} in wokenReviewers, got {report}",
        child.task_id
    );
    let child_events = store.replay(&store.journal_path(&child.task_id));
    assert!(
        child_events.iter().any(|e| e.kind == "task.review_wakeup"),
        "expected task.review_wakeup in child journal"
    );
    cleanup_dir(&dir);
}

#[tokio::test]
async fn exhausted_ceo_rfr_converges_to_failed_with_notice_and_clears_marker() {
    let dir = make_temp_root("ceo-exhausted");
    let store = JsonlStore::new(&dir);
    let child = task_create_op(
        &store,
        TaskCreateInput {
            title: "ceo exhausted rfr".into(),
            directive: "finish PR".into(),
            project_id: Some("proj-b".into()),
            creator_id: Some("proj-b:explicit".into()),
            initial_owner: Some("proj-b:implicit".into()),
            agent_key: Some("proj-b:implicit".into()),
            ..Default::default()
        },
    )
    .expect("create child");
    store
        .append(
            &store.journal_path(&child.task_id),
            "task.handoff",
            BTreeMap::from([
                ("fromOwner".into(), json!("proj-b:implicit")),
                ("toOwner".into(), json!(DEFAULT_CEO_AGENT_KEY)),
                ("ownerEpoch".into(), json!(2)),
                ("stage".into(), json!("ready_for_review")),
                ("reason".into(), json!("execution_completed_return_to_creator")),
            ]),
        )
        .expect("handoff to ceo");

    let sig = format!("review:{}:2", child.task_id);
    let old_ts = Utc::now().timestamp() - 600;
    std::fs::write(
        dir.join("watchdog-woken-state.json"),
        serde_json::to_string_pretty(&json!({
            sig.clone(): format_review_wakeup_marker(MAX_REVIEW_WAKEUP_ATTEMPTS, old_ts)
        }))
        .unwrap(),
    )
    .expect("seed watchdog-woken-state.json");

    let rt = boot_runtime(&dir);
    let report = rt.inspect_task_anomalies();
    let snap = rt.get_task(&child.task_id).expect("child exists").snapshot;
    assert_eq!(snap.status, TaskStatus::Failed, "exhausted CEO RFR must converge to Failed: {report}");
    assert_eq!(snap.stage, Some(TaskStage::Closed));
    let anomalies = report["anomalyIds"].as_array().expect("anomalyIds array");
    assert!(
        anomalies.iter().any(|v| v.as_str() == Some(child.task_id.as_str())),
        "expected {} in anomalyIds, got {report}",
        child.task_id
    );
    let woken_raw = std::fs::read_to_string(dir.join("watchdog-woken-state.json")).unwrap_or_default();
    assert!(
        !woken_raw.contains(&sig),
        "patrol marker {sig} must be removed on convergence: {woken_raw}"
    );
    let ceo_chat = rt.read_chat_history(Some(DEFAULT_CEO_AGENT_KEY));
    assert!(
        ceo_chat.iter().any(|e| {
            e.data.get("role").and_then(|v| v.as_str()) == Some("system")
                && e.data
                    .get("content")
                    .and_then(|v| v.as_str())
                    .is_some_and(|s| s.contains(&child.task_id))
        }),
        "expected explicit system timeout notice in global:ceo chat history"
    );
    cleanup_dir(&dir);
}

#[tokio::test]
async fn non_ceo_rfr_at_attempt_two_stays_on_project_explicit_without_bumping_owner_epoch() {
    let dir = make_temp_root("stay-explicit");
    let store = JsonlStore::new(&dir);
    let child = task_create_op(
        &store,
        TaskCreateInput {
            title: "escalate rfr".into(),
            directive: "check fix".into(),
            project_id: Some("proj-c".into()),
            creator_id: Some("proj-c:explicit".into()),
            initial_owner: Some("proj-c:implicit".into()),
            agent_key: Some("proj-c:implicit".into()),
            ..Default::default()
        },
    )
    .expect("create child");
    store
        .append(
            &store.journal_path(&child.task_id),
            "task.handoff",
            BTreeMap::from([
                ("fromOwner".into(), json!("proj-c:implicit")),
                ("toOwner".into(), json!("proj-c:explicit")),
                ("ownerEpoch".into(), json!(2)),
                ("stage".into(), json!("ready_for_review")),
                ("reason".into(), json!("execution_completed_return_to_creator")),
            ]),
        )
        .expect("handoff to explicit");

    let sig = format!("review:{}:2", child.task_id);
    let old_ts = Utc::now().timestamp() - 600;
    std::fs::write(
        dir.join("watchdog-woken-state.json"),
        serde_json::to_string_pretty(&json!({
            sig.clone(): format_review_wakeup_marker(2, old_ts)
        }))
        .unwrap(),
    )
    .expect("seed watchdog-woken-state.json");

    let rt = boot_runtime(&dir);
    let report = rt.inspect_task_anomalies();
    let woken = report["wokenReviewers"].as_array().expect("wokenReviewers array");
    assert!(
        woken.iter().any(|v| v.as_str() == Some(child.task_id.as_str())),
        "expected {} in wokenReviewers, got {report}",
        child.task_id
    );
    let events = store.replay(&store.journal_path(&child.task_id));
    let wakeup = events
        .iter()
        .rev()
        .find(|e| e.kind == "task.review_wakeup")
        .expect("task.review_wakeup appended");
    assert_eq!(
        wakeup.data.get("owner").and_then(|v| v.as_str()),
        Some("proj-c:explicit"),
        "attempt 3 on non-CEO owner must stay on project explicit, never escalate to global:ceo"
    );
    assert_eq!(
        wakeup.data.get("attempt").and_then(|v| v.as_u64()),
        Some(3),
        "expected attempt == 3"
    );
    let snap = rt.get_task(&child.task_id).expect("child exists").snapshot;
    assert_eq!(
        snap.owner_epoch, 2,
        "CEO escalation wakeup must NOT bump owner_epoch"
    );
    cleanup_dir(&dir);
}

#[tokio::test]
async fn review_wakeup_attempts_survive_boot_hydration_without_resetting_to_zero() {
    let dir = make_temp_root("boot-hydration");
    let store = JsonlStore::new(&dir);
    let child = task_create_op(
        &store,
        TaskCreateInput {
            title: "child with persisted journal wakeup".into(),
            directive: "work".into(),
            project_id: Some("proj-d".into()),
            creator_id: Some("proj-d:explicit".into()),
            initial_owner: Some("proj-d:implicit".into()),
            agent_key: Some("proj-d:implicit".into()),
            ..Default::default()
        },
    )
    .expect("create child");
    store
        .append(
            &store.journal_path(&child.task_id),
            "task.handoff",
            BTreeMap::from([
                ("fromOwner".into(), json!("proj-d:implicit")),
                ("toOwner".into(), json!("proj-d:explicit")),
                ("ownerEpoch".into(), json!(2)),
                ("stage".into(), json!("ready_for_review")),
                ("reason".into(), json!("execution_completed_return_to_creator")),
            ]),
        )
        .expect("handoff to explicit");

    let sig = format!("review:{}:2", child.task_id);
    // Append a journal task.review_wakeup with attempt=2 from an older timestamp (no watchdog-woken-state.json!).
    // Write a raw line with explicit backdated RFC3339 timestamp so cooldown is elapsed.
    let old_rfc3339 = (Utc::now() - chrono::Duration::seconds(600)).to_rfc3339();
    let jpath = store.journal_path(&child.task_id);
    let next_seq = store.replay(&jpath).last().map(|e| e.seq + 1).unwrap_or(1);
    let raw_line = serde_json::to_string(&json!({
        "seq": next_seq,
        "ts": old_rfc3339,
        "kind": "task.review_wakeup",
        "data": {
            "signature": sig,
            "owner": "proj-d:explicit",
            "attempt": 2,
            "deliveryEventId": format!("{sig}:2")
        }
    }))
    .unwrap();
    use std::io::Write;
    let mut f = std::fs::OpenOptions::new().append(true).open(&jpath).unwrap();
    writeln!(f, "{raw_line}").unwrap();
    drop(f);

    // Boot runtime cleanly and run anomaly repair: must resume from attempt=2 -> attempt=3 (CEO escalation), NOT reset to 1!
    let rt = boot_runtime(&dir);
    let _report = rt.inspect_task_anomalies();
    let events = store.replay(&jpath);
    let last_wakeup = events
        .iter()
        .rev()
        .find(|e| e.kind == "task.review_wakeup")
        .expect("task.review_wakeup appended");
    assert_eq!(
        last_wakeup.data.get("attempt").and_then(|v| v.as_u64()),
        Some(3),
        "boot hydration must preserve journal review wakeup attempt=2 and continue at 3"
    );
    assert_eq!(
        last_wakeup.data.get("owner").and_then(|v| v.as_str()),
        Some("proj-d:explicit"),
        "attempt 3 must stay on project explicit, never escalate to global:ceo"
    );
    cleanup_dir(&dir);
}
