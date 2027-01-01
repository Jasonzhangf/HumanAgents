//! Behavioral tests for:
//! - 10-attempt transient retry table wiring (does NOT block at 3)
//! - Boot recovery of `Running`, orphan `Waiting`, and recoverable `Blocked` tasks
//!   (preserving `pending_ask` Waiting and non-retryable `TerminalLogic` Blocked)
//! - `projection::fold_legacy_journal_entry` + `project_task_for_ui` emitting `lastError`

use mini_config::{
    ErrorRecoveryClass, PendingAsk, RetryDecisionAction, TaskStage, TaskStatus,
};
use mini_skeleton::projection::{fold_legacy_journal_entry, project_task_for_ui};
use mini_skeleton::{MiniRuntime, MiniRuntimeConfig, ProviderMode};
use serde_json::json;
use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

fn temp_root(tag: &str) -> PathBuf {
    let dir = PathBuf::from("/Volumes/extension/tmp/humanagent").join(format!(
        "mini-recovery-parity-{tag}-{}-{}",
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

#[tokio::test]
async fn boot_recovery_requeues_running_orphan_waiting_and_recoverable_blocked() {
    let root = temp_root("boot-recover");
    let mk_journal = |tid: &str, lines: &str| {
        let d = root.join("tasks").join(tid);
        fs::create_dir_all(&d).expect("mkdir task");
        fs::write(d.join("journal.jsonl"), lines).expect("write journal");
    };

    mk_journal(
        "task-run",
        "{\"seq\":1,\"ts\":\"2027-01-01T00:00:00Z\",\"kind\":\"task.created\",\"data\":{\"title\":\"run\",\"directive\":\"keep going\"}}\n\
         {\"seq\":2,\"ts\":\"2027-01-01T00:01:00Z\",\"kind\":\"task.started\",\"data\":{\"holder\":\"global:ceo\"}}\n",
    );
    mk_journal(
        "task-orphan-wait",
        "{\"seq\":1,\"ts\":\"2027-01-01T00:00:00Z\",\"kind\":\"task.created\",\"data\":{\"title\":\"wait\",\"directive\":\"wake up\"}}\n\
         {\"seq\":2,\"ts\":\"2027-01-01T00:01:00Z\",\"kind\":\"task.waiting\",\"data\":{}}\n",
    );
    mk_journal(
        "task-rec-blocked",
        "{\"seq\":1,\"ts\":\"2027-01-01T00:00:00Z\",\"kind\":\"task.created\",\"data\":{\"title\":\"blk\",\"directive\":\"retry me\"}}\n\
         {\"seq\":2,\"ts\":\"2027-01-01T00:01:00Z\",\"kind\":\"task.blocked\",\"data\":{\"reason\":\"SSE read failed\",\"recoveryClass\":\"recoverable_infra\",\"retryable\":true}}\n",
    );
    mk_journal(
        "task-term-blocked",
        "{\"seq\":1,\"ts\":\"2027-01-01T00:00:00Z\",\"kind\":\"task.created\",\"data\":{\"title\":\"term\",\"directive\":\"do not retry\"}}\n\
         {\"seq\":2,\"ts\":\"2027-01-01T00:01:00Z\",\"kind\":\"task.blocked\",\"data\":{\"reason\":\"bad schema\",\"recoveryClass\":\"terminal_logic\",\"retryable\":false}}\n",
    );

    let rt = MiniRuntime::boot(cfg_for(&root)).await.expect("boot");
    let snap = rt.store.snapshot();
    assert_eq!(snap.tasks["task-run"].status, TaskStatus::Queued);
    assert_eq!(snap.tasks["task-orphan-wait"].status, TaskStatus::Queued);
    assert_eq!(snap.tasks["task-rec-blocked"].status, TaskStatus::Queued);
    assert_eq!(snap.tasks["task-rec-blocked"].retry_count, 0);
    assert_eq!(snap.tasks["task-term-blocked"].status, TaskStatus::Queued);
    assert!(snap.tasks["task-term-blocked"].last_error.is_none());

    let mut ask_task = rt
        .create_task("ask".into(), "waiting human".into(), None, None)
        .expect("ask task");
    ask_task.status = TaskStatus::Waiting;
    ask_task.stage = TaskStage::WaitingUser;
    ask_task.pending_ask = Some(PendingAsk {
        question: "ok?".into(),
        options: vec![],
        asked_by: None,
        multi_select: false,
        extra: BTreeMap::new(),
    });
    assert_eq!(project_task_for_ui(&ask_task)["status"], "waiting");

    rt.shutdown().await;
    fs::remove_dir_all(&root).expect("cleanup");
}

#[test]
fn transient_retry_table_allows_10_attempts_before_blocking() {
    for attempt in 1..=3 {
        assert_eq!(
            mini_operators::eval_transient_retry(attempt).expect("retry 1..=3").action,
            RetryDecisionAction::RetrySameBackend
        );
    }
    for attempt in 4..=10 {
        assert_eq!(
            mini_operators::eval_transient_retry(attempt).expect("retry 4..=10").action,
            RetryDecisionAction::FailoverBackend
        );
    }
    assert_eq!(
        mini_operators::eval_transient_retry(11).expect("retry 11").action,
        RetryDecisionAction::QuarantineTask
    );
}

#[test]
fn fold_blocked_journal_populates_last_error_and_respects_flags() {
    let mut task: mini_config::TaskSnapshot = serde_json::from_value(json!({
        "taskId": "t-blk",
        "title": "t",
        "directive": "run",
        "status": "running",
        "stage": "executing"
    }))
    .expect("task");
    let entry = mini_config::JournalEntry {
        seq: 2,
        ts: "2027-01-01T00:00:00Z".into(),
        kind: "task.blocked".into(),
        data: BTreeMap::from([("reason".into(), json!("HTTP 502 upstream blip"))]),
        extra: BTreeMap::new(),
    };
    fold_legacy_journal_entry(&mut task, &entry);
    assert_eq!(task.status, TaskStatus::Blocked);
    let err = task.last_error.as_ref().expect("last_error populated");
    assert_eq!(err.message, "HTTP 502 upstream blip");
    assert!(err.retryable);
    assert_eq!(err.recovery_class, Some(ErrorRecoveryClass::RecoverableInfra));

    let term_entry = mini_config::JournalEntry {
        seq: 3,
        ts: "2027-01-01T00:01:00Z".into(),
        kind: "task.blocked".into(),
        data: BTreeMap::from([
            ("reason".into(), json!("bad schema")),
            ("recoveryClass".into(), json!("terminal_logic")),
            ("retryable".into(), json!(false)),
        ]),
        extra: BTreeMap::new(),
    };
    fold_legacy_journal_entry(&mut task, &term_entry);
    let proj_term = project_task_for_ui(&task);
    assert_eq!(proj_term["lastError"]["message"], "bad schema");
    assert_eq!(proj_term["lastError"]["retryable"], false);
}
