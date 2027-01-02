//! Behavioral tests for Wave 3B Swarm stall watchdog diagnosis and paused-freeze helper.

use mini_config::{TaskSnapshot, TaskStage, TaskStatus};
use mini_skeleton::queue_pump::reconcile_stalled_tasks;
use mini_skeleton::watchdog_policy::{
    evaluate_swarm_stall_cause, is_paused_freeze_task, SwarmStallCause, SwarmStallInput,
    SWARM_STALL_CAUSE_TABLE,
};
use mini_skeleton::{MiniRuntime, MiniRuntimeConfig, ProviderMode};
use serde_json::{json, Value};
use std::fs;
use std::path::PathBuf;

fn temp_root(tag: &str) -> PathBuf {
    let dir = PathBuf::from("/Volumes/extension/tmp/humanagent").join(format!(
        "mini-watchdog-wave3-{tag}-{}-{}",
        std::process::id(),
        uuid::Uuid::new_v4().simple()
    ));
    fs::create_dir_all(&dir).expect("mkdir temp root");
    dir
}

fn cfg_for(root: &PathBuf) -> MiniRuntimeConfig {
    MiniRuntimeConfig {
        data_root: root.clone(),
        ui_root: None,
        provider_mode: ProviderMode::FakeEcho,
        plugins_search_dir: None,
        auto_load_plugins: false,
        watch_declarative: false,
        enable_queue_pump: false,
    }
}

fn mk_task(id: &str, status: &str, stage: &str, extra: Value) -> TaskSnapshot {
    let mut obj = json!({
        "taskId": id,
        "title": id,
        "directive": "run",
        "projectId": "proj-w3",
        "currentOwner": "proj-w3:explicit",
        "status": status,
        "stage": stage
    });
    if let (Some(map), Some(extra_map)) = (obj.as_object_mut(), extra.as_object()) {
        for (k, v) in extra_map {
            map.insert(k.clone(), v.clone());
        }
    }
    serde_json::from_value(obj).expect("decode task")
}

#[tokio::test]
async fn unconsumed_handoff_wakes_fast_at_15s_for_ready_for_review_child() {
    assert_eq!(SwarmStallCause::UnconsumedHandoff.as_str(), "unconsumed_handoff");
    assert_eq!(
        evaluate_swarm_stall_cause(SwarmStallInput {
            has_ready_for_review: true,
            all_children_inactive: false,
            waiting_age_secs: 14,
            max_child_idle_secs: 14,
            since_last_check_secs: 14,
        }),
        None
    );
    assert_eq!(
        evaluate_swarm_stall_cause(SwarmStallInput {
            has_ready_for_review: true,
            all_children_inactive: false,
            waiting_age_secs: 15,
            max_child_idle_secs: 0,
            since_last_check_secs: 15,
        }),
        Some(SwarmStallCause::UnconsumedHandoff)
    );
    assert_eq!(
        evaluate_swarm_stall_cause(SwarmStallInput {
            has_ready_for_review: true,
            all_children_inactive: true,
            waiting_age_secs: 120,
            max_child_idle_secs: 120,
            since_last_check_secs: 14,
        }),
        None
    );

    let root = temp_root("handoff");
    let rt = MiniRuntime::boot(cfg_for(&root)).await.expect("boot");
    let ts_20s = (chrono::Utc::now() - chrono::Duration::seconds(20)).to_rfc3339();

    let mut leader = rt
        .create_task("leader".into(), "coordinate".into(), Some("proj-w3".into()), None)
        .expect("leader");
    leader.status = TaskStatus::Waiting;
    leader.stage = TaskStage::WaitingUser;
    leader.updated_at = ts_20s.clone();
    rt.store.update_task_in_memory(leader.clone());

    let mut child = rt
        .create_task("child".into(), "deliver".into(), Some("proj-w3".into()), None)
        .expect("child");
    child.parent_task_id = Some(leader.task_id.clone());
    child.status = TaskStatus::ReadyForReview;
    child.stage = TaskStage::ReadyForReview;
    child.updated_at = ts_20s;
    rt.store.update_task_in_memory(child.clone());

    reconcile_stalled_tasks(&rt);

    let snap = rt.store.snapshot();
    assert_eq!(snap.tasks[&leader.task_id].status, TaskStatus::Queued);
    assert_eq!(snap.tasks[&child.task_id].status, TaskStatus::ReadyForReview);

    let journal = rt.store.read_journal(&leader.task_id).expect("journal");
    assert!(
        journal.records.iter().any(|e| {
            e.kind == "task.steered"
                && e.data.get("message").and_then(Value::as_str).is_some_and(|m| {
                    m.contains("[Downstream Watchdog Snapshot]")
                        && m.contains("stallCause=unconsumed_handoff")
                })
        }),
        "expected watchdog snapshot with stallCause=unconsumed_handoff"
    );

    rt.shutdown().await;
    fs::remove_dir_all(&root).expect("cleanup");
}

#[tokio::test]
async fn actively_running_child_does_not_false_trigger_stall_before_180s() {
    assert_eq!(SwarmStallCause::ChildStalledCheck.as_str(), "child_stalled_check");
    assert_eq!(
        evaluate_swarm_stall_cause(SwarmStallInput {
            has_ready_for_review: false,
            all_children_inactive: false,
            waiting_age_secs: 179,
            max_child_idle_secs: 179,
            since_last_check_secs: 179,
        }),
        None
    );
    assert_eq!(
        evaluate_swarm_stall_cause(SwarmStallInput {
            has_ready_for_review: false,
            all_children_inactive: false,
            waiting_age_secs: 200,
            max_child_idle_secs: 180,
            since_last_check_secs: 179,
        }),
        None
    );
    assert_eq!(
        evaluate_swarm_stall_cause(SwarmStallInput {
            has_ready_for_review: false,
            all_children_inactive: false,
            waiting_age_secs: 200,
            max_child_idle_secs: 180,
            since_last_check_secs: 180,
        }),
        Some(SwarmStallCause::ChildStalledCheck)
    );

    let root = temp_root("active-child");
    let rt = MiniRuntime::boot(cfg_for(&root)).await.expect("boot");
    let ts_90s = (chrono::Utc::now() - chrono::Duration::seconds(90)).to_rfc3339();

    let mut leader = rt
        .create_task("leader".into(), "coordinate".into(), Some("proj-w3".into()), None)
        .expect("leader");
    leader.status = TaskStatus::Waiting;
    leader.stage = TaskStage::WaitingUser;
    leader.updated_at = ts_90s.clone();
    rt.store.update_task_in_memory(leader.clone());

    let mut child = rt
        .create_task("child".into(), "build".into(), Some("proj-w3".into()), None)
        .expect("child");
    child.parent_task_id = Some(leader.task_id.clone());
    child.status = TaskStatus::Running;
    child.stage = TaskStage::Executing;
    child.updated_at = ts_90s;
    rt.store.update_task_in_memory(child.clone());
    let _rx = rt
        .scheduler
        .register_active(&child.task_id, Some("proj-w3".into()), "proj-w3:worker".into());

    reconcile_stalled_tasks(&rt);

    let snap = rt.store.snapshot();
    assert_eq!(snap.tasks[&leader.task_id].status, TaskStatus::Waiting);
    assert_eq!(snap.tasks[&child.task_id].status, TaskStatus::Running);

    rt.shutdown().await;
    fs::remove_dir_all(&root).expect("cleanup");
}

#[test]
fn all_idle_unfinished_triggers_at_60s_and_periodic_at_300s() {
    assert_eq!(SwarmStallCause::AllIdleUnfinished.as_str(), "all_idle_unfinished");
    assert_eq!(SwarmStallCause::PeriodicCheck.as_str(), "periodic_check");
    assert_eq!(SWARM_STALL_CAUSE_TABLE.len(), 4);

    assert_eq!(
        evaluate_swarm_stall_cause(SwarmStallInput {
            has_ready_for_review: false,
            all_children_inactive: true,
            waiting_age_secs: 59,
            max_child_idle_secs: 59,
            since_last_check_secs: 59,
        }),
        None
    );
    assert_eq!(
        evaluate_swarm_stall_cause(SwarmStallInput {
            has_ready_for_review: false,
            all_children_inactive: true,
            waiting_age_secs: 60,
            max_child_idle_secs: 0,
            since_last_check_secs: 60,
        }),
        Some(SwarmStallCause::AllIdleUnfinished)
    );

    assert_eq!(
        evaluate_swarm_stall_cause(SwarmStallInput {
            has_ready_for_review: false,
            all_children_inactive: false,
            waiting_age_secs: 299,
            max_child_idle_secs: 30,
            since_last_check_secs: 299,
        }),
        None
    );
    assert_eq!(
        evaluate_swarm_stall_cause(SwarmStallInput {
            has_ready_for_review: false,
            all_children_inactive: false,
            waiting_age_secs: 300,
            max_child_idle_secs: 30,
            since_last_check_secs: 300,
        }),
        Some(SwarmStallCause::PeriodicCheck)
    );
    // Mutual exclusion: max_child_idle_secs >= 180 hits ChildStalledCheck, never PeriodicCheck.
    let stalled = SwarmStallInput {
        has_ready_for_review: false,
        all_children_inactive: false,
        waiting_age_secs: 300,
        max_child_idle_secs: 180,
        since_last_check_secs: 300,
    };
    let matches: Vec<SwarmStallCause> = SWARM_STALL_CAUSE_TABLE
        .iter()
        .filter(|r| r.matches(stalled))
        .map(|r| r.cause)
        .collect();
    assert_eq!(matches, vec![SwarmStallCause::ChildStalledCheck]);
}

#[test]
fn is_paused_freeze_task_recognizes_explicit_flag_and_legacy_stopped_dispatching() {
    let explicit_flag = mk_task("t-flag", "waiting", "waiting_user", json!({ "pausedFreeze": true }));
    assert!(is_paused_freeze_task(&explicit_flag));

    let explicit_false = mk_task("t-false", "stopped", "closed", json!({ "pausedFreeze": false }));
    assert!(!is_paused_freeze_task(&explicit_false));

    let legacy = mk_task("t-legacy", "stopped", "dispatching", json!({}));
    assert!(is_paused_freeze_task(&legacy));

    let stopped_closed = mk_task("t-closed", "stopped", "closed", json!({}));
    assert!(!is_paused_freeze_task(&stopped_closed));

    let running = mk_task("t-run", "running", "executing", json!({}));
    assert!(!is_paused_freeze_task(&running));
}
