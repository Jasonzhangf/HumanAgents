//! Whitebox regression tests for frozen chip fixes:
//! - BUG-proj-787818a8-0176: explicit cannot directly steer implicit-owned leaf Worker
//! - BUG-proj-787818a8-0178: agy-native readonly settings allow exact readonly probe commands

use ha_operators::fsm::dispatch_policy_op::{
    evaluate_swarm_send_task_admission, SwarmSendTaskAction,
};
use ha_operators::stream_fold_op::{
    build_agy_single_turn_args, build_agy_turn_args, AGY_READONLY_SETTINGS_JSON,
};
use ha_types::TaskSnapshot;
use serde_json::json;

fn running_worker_snapshot(
    task_id: &str,
    project_id: &str,
    creator_id: &str,
    parent_task_id: &str,
    owner: &str,
) -> TaskSnapshot {
    serde_json::from_value(json!({
        "taskId": task_id,
        "title": "Worker",
        "directive": "run",
        "projectId": project_id,
        "creatorId": creator_id,
        "parentTaskId": parent_task_id,
        "currentOwner": owner,
        "agentKey": owner,
        "subagentRole": "worker",
        "ownerEpoch": 1,
        "status": "running",
        "createdAt": "2026-12-26T00:00:00Z",
        "updatedAt": "2026-12-26T00:00:00Z"
    }))
    .expect("valid TaskSnapshot fixture")
}

#[test]
fn explicit_cannot_direct_steer_implicit_owned_leaf_worker() {
    let implicit_leaf = running_worker_snapshot(
        "task-leaf-imp",
        "proj-x",
        "proj-x:implicit",
        "task-imp",
        "proj-x:implicit",
    );

    let denied = evaluate_swarm_send_task_admission(
        "proj-x:explicit",
        "task-exp",
        false,
        &implicit_leaf,
        Some("steer"),
        true,
        true,
    );
    let err = denied.expect_err("explicit must NOT directly steer implicit-owned leaf Worker");
    assert!(
        err.contains("taskId=task-imp"),
        "denial must include direct parent implicit taskId, got: {err}"
    );

    // Same leaf steered by its owning implicit parent must succeed.
    let allowed_implicit = evaluate_swarm_send_task_admission(
        "proj-x:implicit",
        "task-imp",
        false,
        &implicit_leaf,
        Some("steer"),
        true,
        true,
    );
    assert_eq!(allowed_implicit, Ok(SwarmSendTaskAction::SteerRunning));

    // A worker directly created by explicit may still be steered by explicit.
    let explicit_owned_by_creator = running_worker_snapshot(
        "task-leaf-exp1",
        "proj-x",
        "proj-x:explicit",
        "task-other",
        "proj-x:implicit",
    );
    assert_eq!(
        evaluate_swarm_send_task_admission(
            "proj-x:explicit",
            "task-exp",
            false,
            &explicit_owned_by_creator,
            Some("steer"),
            true,
            true,
        ),
        Ok(SwarmSendTaskAction::SteerRunning)
    );

    // A worker whose parent_task_id is explicit's caller_task_id may still be steered by explicit.
    let explicit_owned_by_parent = running_worker_snapshot(
        "task-leaf-exp2",
        "proj-x",
        "proj-x:implicit",
        "task-exp",
        "proj-x:implicit",
    );
    assert_eq!(
        evaluate_swarm_send_task_admission(
            "proj-x:explicit",
            "task-exp",
            false,
            &explicit_owned_by_parent,
            Some("steer"),
            true,
            true,
        ),
        Ok(SwarmSendTaskAction::SteerRunning)
    );
}

#[test]
fn agy_readonly_settings_allows_readonly_probe_commands_and_denies_writes() {
    let parsed: serde_json::Value =
        serde_json::from_str(AGY_READONLY_SETTINGS_JSON).expect("valid JSON settings");
    let allow: Vec<&str> = parsed["permissions"]["allow"]
        .as_array()
        .expect("permissions.allow array")
        .iter()
        .map(|v| v.as_str().expect("string allow entry"))
        .collect();
    let deny: Vec<&str> = parsed["permissions"]["deny"]
        .as_array()
        .expect("permissions.deny array")
        .iter()
        .map(|v| v.as_str().expect("string deny entry"))
        .collect();

    assert!(deny.contains(&"write_file(*)"), "deny={deny:?}");
    assert!(deny.contains(&"edit_file(*)"), "deny={deny:?}");
    assert!(
        !deny.contains(&"command(*)"),
        "deny must NOT blanket-block all command(*), deny={deny:?}"
    );

    for expected_allow in [
        "read_file(*)",
        "command(git status)",
        "command(git log)",
        "command(git diff)",
        "command(git show)",
        "command(git rev-parse)",
        "command(ls)",
        "command(find)",
        "command(rg)",
        "command(grep)",
        "command(cat)",
        "command(head)",
        "command(tail)",
        "command(wc)",
        "command(pwd)",
    ] {
        assert!(
            allow.contains(&expected_allow),
            "missing allow rule {expected_allow} in {allow:?}"
        );
    }

    let turn_args =
        build_agy_turn_args("gemini-4-neon-high", None, true, false, "native", None);
    let mode_pos = turn_args
        .iter()
        .position(|a| a == "--mode")
        .expect("readonly turn args must include --mode");
    assert_eq!(turn_args.get(mode_pos + 1).map(String::as_str), Some("accept-edits"));
    let settings_pos = turn_args
        .iter()
        .position(|a| a == "--settings")
        .expect("readonly turn args must include --settings");
    assert_eq!(
        turn_args.get(settings_pos + 1).map(String::as_str),
        Some(AGY_READONLY_SETTINGS_JSON)
    );

    let single_args = build_agy_single_turn_args("gemini-4-neon-high", None, 30);
    let smode_pos = single_args
        .iter()
        .position(|a| a == "--mode")
        .expect("single turn args must include --mode");
    assert_eq!(single_args.get(smode_pos + 1).map(String::as_str), Some("accept-edits"));
    let ssettings_pos = single_args
        .iter()
        .position(|a| a == "--settings")
        .expect("single turn args must include --settings");
    assert_eq!(
        single_args.get(ssettings_pos + 1).map(String::as_str),
        Some(AGY_READONLY_SETTINGS_JSON)
    );
}

#[test]
fn error_storm_tables_and_tracker_enforce_backoff_throttle_breaker_and_bound() {
    use ha_operators::fsm::{
        evaluate_admit_epoch_mismatch, evaluate_error_storm_admission_gate,
        evaluate_error_storm_backoff_ms, evaluate_error_storm_log_throttle,
        AdmitEpochMismatchDisposition, ErrorStormAdmissionDisposition, ErrorStormDomain,
        ErrorStormLogDisposition, ErrorStormTracker, ERROR_STORM_LOG_HEARTBEAT_MS,
        ERROR_STORM_TRACKER_MAX_KEYS,
    };
    use ha_types::{TaskStage, TaskStatus};

    assert_eq!(evaluate_error_storm_backoff_ms(ErrorStormDomain::TaskAdmission, 1), 1_000);
    assert_eq!(evaluate_error_storm_backoff_ms(ErrorStormDomain::TaskAdmission, 2), 2_000);
    assert_eq!(evaluate_error_storm_backoff_ms(ErrorStormDomain::TaskAdmission, 3), 5_000);
    assert_eq!(evaluate_error_storm_backoff_ms(ErrorStormDomain::TaskAdmission, 4), 15_000);
    assert_eq!(evaluate_error_storm_backoff_ms(ErrorStormDomain::TaskAdmission, 5), 30_000);
    assert_eq!(evaluate_error_storm_backoff_ms(ErrorStormDomain::TaskAdmission, 6), 60_000);
    assert_eq!(evaluate_error_storm_backoff_ms(ErrorStormDomain::ClusterRelay, 99), 60_000);

    assert_eq!(evaluate_error_storm_log_throttle(1, 0), ErrorStormLogDisposition::Emit);
    assert_eq!(evaluate_error_storm_log_throttle(2, 100), ErrorStormLogDisposition::Suppress);
    assert_eq!(evaluate_error_storm_log_throttle(3, 100), ErrorStormLogDisposition::Emit);
    assert_eq!(evaluate_error_storm_log_throttle(10, 100), ErrorStormLogDisposition::Emit);
    assert_eq!(evaluate_error_storm_log_throttle(11, 100), ErrorStormLogDisposition::Suppress);
    assert_eq!(evaluate_error_storm_log_throttle(35, 100), ErrorStormLogDisposition::Emit);
    assert_eq!(
        evaluate_error_storm_log_throttle(11, ERROR_STORM_LOG_HEARTBEAT_MS),
        ErrorStormLogDisposition::Emit
    );

    assert_eq!(
        evaluate_error_storm_admission_gate(7),
        ErrorStormAdmissionDisposition::AllowWithBackoff
    );
    assert_eq!(
        evaluate_error_storm_admission_gate(8),
        ErrorStormAdmissionDisposition::TripCircuitBreaker
    );

    assert_eq!(
        evaluate_admit_epoch_mismatch(true, TaskStatus::Queued, None),
        AdmitEpochMismatchDisposition::ProceedWithCurrentEpoch
    );
    for st in [
        TaskStatus::Running,
        TaskStatus::Succeeded,
        TaskStatus::Waiting,
        TaskStatus::Blocked,
        TaskStatus::Stopped,
    ] {
        assert_eq!(
            evaluate_admit_epoch_mismatch(true, st, None),
            AdmitEpochMismatchDisposition::AbsorbStaleWakeup
        );
    }
    assert_eq!(
        evaluate_admit_epoch_mismatch(true, TaskStatus::Queued, Some(TaskStage::Closed)),
        AdmitEpochMismatchDisposition::AbsorbStaleWakeup
    );
    assert_eq!(
        evaluate_admit_epoch_mismatch(false, TaskStatus::Running, None),
        AdmitEpochMismatchDisposition::RejectCasConflict
    );

    let mut tracker = ErrorStormTracker::default();
    for i in 0..(ERROR_STORM_TRACKER_MAX_KEYS + 32) {
        let _ = tracker.record_error(
            ErrorStormDomain::TaskAdmission,
            &format!("task-{i}"),
            1_000 + i as u64,
        );
    }
    assert_eq!(tracker.len(), ERROR_STORM_TRACKER_MAX_KEYS);
}
