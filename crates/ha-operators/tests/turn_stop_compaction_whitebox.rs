use ha_operators::checkpoint_op::{
    commit_checkpoint, evaluate_turn_stop_compaction_policy,
    merge_checkpoint_facts_and_artifacts_from_spine, prepare_checkpoint,
    synthesize_checkpoint_state_facts_and_artifacts, CommitCheckpointInput,
    TurnStopCompactionExecution, TurnStopTrigger, TURN_STOP_COMPACTION_POLICY_TABLE,
};
use ha_types::{
    CheckpointCompactionStatus, CheckpointData, CheckpointKind, CompressedCheckpoint,
    JournalEntry, JournalSink, KernelError, TaskSnapshot, TaskStage, TaskStatus,
};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::Mutex;

fn sample_ckpt(
    id: &str,
    kind: CheckpointKind,
    compaction_status: CheckpointCompactionStatus,
    facts: &[&str],
    artifacts: &[&str],
) -> CheckpointData {
    CheckpointData {
        checkpoint_id: id.into(),
        outcome: "continued".into(),
        title: id.into(),
        summary: format!("summary-{id}"),
        detail: format!("detail-{id}"),
        created_at: "2026-12-30T15:00:00Z".into(),
        turn_count: 1,
        kind,
        compaction_status,
        compressed: Some(CompressedCheckpoint {
            summary: format!("summary-{id}"),
            purpose: Some(id.into()),
            process: None,
            result: Some(format!("result-{id}")),
            key_facts: facts.iter().map(|s| (*s).to_string()).collect(),
            artifacts: artifacts.iter().map(|s| (*s).to_string()).collect(),
            file_changes: Vec::new(),
        }),
        ..Default::default()
    }
}

#[test]
fn semantic_compaction_floor_prevents_stale_artifact_resurrection() {
    let old_stale = sample_ckpt(
        "ckpt-old-stale",
        CheckpointKind::TurnTerminal,
        CheckpointCompactionStatus::MechanicalOnly,
        &["stale fact 1", "stale fact 2"],
        &["部分候选提交8174233e-stale"],
    );
    let compacted = sample_ckpt(
        "ckpt-compacted-boundary",
        CheckpointKind::AgentSave,
        CheckpointCompactionStatus::Compacted,
        &["current verified fact"],
        &["final-pr-merged"],
    );
    let post_terminal = sample_ckpt(
        "ckpt-post-terminal",
        CheckpointKind::TurnTerminal,
        CheckpointCompactionStatus::MechanicalOnly,
        &["post turn note"],
        &[],
    );
    let spine = [&old_stale, &compacted, &post_terminal];

    let (facts, artifacts) = merge_checkpoint_facts_and_artifacts_from_spine(&spine, &[], &[]);
    assert!(
        !artifacts.iter().any(|a| a.contains("8174233e-stale")),
        "stale pre-compaction artifact must not be resurrected, got: {artifacts:?}"
    );
    assert!(
        !facts.iter().any(|f| f.contains("stale fact")),
        "stale pre-compaction fact must not be resurrected, got: {facts:?}"
    );
    assert!(artifacts.contains(&"final-pr-merged".to_string()));
    assert!(facts.contains(&"current verified fact".to_string()));

    // Verify floor also holds for synthesize_checkpoint_state_facts_and_artifacts
    let compacted_pruned = sample_ckpt(
        "ckpt-compacted-pruned",
        CheckpointKind::AgentSave,
        CheckpointCompactionStatus::Compacted,
        &["fresh fact only"],
        &[],
    );
    let spine_pruned = [&old_stale, &compacted_pruned, &post_terminal];
    let (syn_facts, syn_artifacts) =
        synthesize_checkpoint_state_facts_and_artifacts(&spine_pruned, &[], false, &[], false);
    assert!(
        !syn_artifacts.iter().any(|a| a.contains("8174233e-stale")),
        "synthesize must not resurrect stale artifact past Compacted floor: {syn_artifacts:?}"
    );
    assert!(
        !syn_facts.iter().any(|f| f.contains("stale fact")),
        "synthesize must not resurrect stale fact past Compacted floor: {syn_facts:?}"
    );
    // Nearest non-empty ancestor above the Compacted floor is `post_terminal`.
    assert!(syn_facts.contains(&"post turn note".to_string()));
}

#[test]
fn turn_stop_compaction_policy_table_is_total_and_disjoint() {
    assert_eq!(TURN_STOP_COMPACTION_POLICY_TABLE.len(), 20);
    let triggers = [
        TurnStopTrigger::PendingAtomicSave,
        TurnStopTrigger::UiStop,
        TurnStopTrigger::TaskClose,
        TurnStopTrigger::TurnEnd,
        TurnStopTrigger::Steered,
    ];
    for trigger in triggers {
        for close_tasks in [false, true] {
            for needs in [false, true] {
                let row = evaluate_turn_stop_compaction_policy(trigger, close_tasks, needs);
                match (trigger, close_tasks, needs) {
                    (TurnStopTrigger::PendingAtomicSave, _, _) => {
                        assert_eq!(row.execution, TurnStopCompactionExecution::SyncBeforeFinalize);
                        assert_eq!(row.initial_status, CheckpointCompactionStatus::Pending);
                        assert!(row.clear_live_turn_context);
                        assert!(row.enforce_pre_reopen_barrier);
                    }
                    (TurnStopTrigger::UiStop, _, _) => {
                        assert_eq!(row.execution, TurnStopCompactionExecution::PersistPendingThenAsync);
                        assert_eq!(row.initial_status, CheckpointCompactionStatus::Pending);
                        assert!(row.clear_live_turn_context);
                        assert!(row.enforce_pre_reopen_barrier);
                    }
                    (TurnStopTrigger::TaskClose, _, true) => {
                        assert_eq!(row.execution, TurnStopCompactionExecution::PersistPendingThenAsync);
                        assert_eq!(row.initial_status, CheckpointCompactionStatus::Pending);
                        assert!(row.clear_live_turn_context);
                    }
                    (TurnStopTrigger::TaskClose, _, false) => {
                        assert_eq!(
                            row.execution,
                            TurnStopCompactionExecution::SkipPreserveLiveBelowWatermark
                        );
                        assert_eq!(row.initial_status, CheckpointCompactionStatus::MechanicalOnly);
                        assert!(row.clear_live_turn_context);
                        assert!(!row.enforce_pre_reopen_barrier);
                    }
                    (TurnStopTrigger::TurnEnd, _, true) => {
                        assert_eq!(row.execution, TurnStopCompactionExecution::PersistPendingThenAsync);
                        assert_eq!(row.initial_status, CheckpointCompactionStatus::Pending);
                        assert!(row.clear_live_turn_context);
                    }
                    (TurnStopTrigger::TurnEnd, _, false) => {
                        assert_eq!(
                            row.execution,
                            TurnStopCompactionExecution::SkipPreserveLiveBelowWatermark
                        );
                        assert_eq!(row.initial_status, CheckpointCompactionStatus::MechanicalOnly);
                        assert!(!row.clear_live_turn_context);
                        assert!(!row.enforce_pre_reopen_barrier);
                    }
                    (TurnStopTrigger::Steered, false, _) => {
                        assert_eq!(
                            row.execution,
                            TurnStopCompactionExecution::SkipPreserveLiveBelowWatermark
                        );
                        assert_eq!(row.initial_status, CheckpointCompactionStatus::MechanicalOnly);
                        assert!(!row.clear_live_turn_context);
                    }
                    (TurnStopTrigger::Steered, true, _) => {
                        assert_eq!(row.execution, TurnStopCompactionExecution::PersistPendingThenAsync);
                        assert_eq!(row.initial_status, CheckpointCompactionStatus::Pending);
                        assert!(row.clear_live_turn_context);
                    }
                }
            }
        }
    }
}

struct ClosedTaskSink {
    snap: Mutex<TaskSnapshot>,
    appended: Mutex<Vec<(String, BTreeMap<String, Value>)>>,
}

impl JournalSink for ClosedTaskSink {
    fn journal_path(&self, task_id: &str) -> std::path::PathBuf {
        std::path::PathBuf::from(format!("{task_id}.jsonl"))
    }

    fn append(
        &self,
        _path: &std::path::Path,
        kind: &str,
        data: BTreeMap<String, Value>,
    ) -> Result<JournalEntry, KernelError> {
        let mut guard = self.appended.lock().expect("lock");
        let seq = (guard.len() + 1) as u64;
        guard.push((kind.to_string(), data.clone()));
        if kind == "checkpoint" {
            let ckpt: CheckpointData =
                serde_json::from_value(Value::Object(data.clone().into_iter().collect()))?;
            let mut snap = self.snap.lock().expect("snap lock");
            snap.active_checkpoint_id = Some(ckpt.checkpoint_id.clone());
            snap.checkpoint = Some(ckpt.clone());
            snap.checkpoints.push(ckpt);
        }
        Ok(JournalEntry {
            seq,
            ts: "2026-12-30T16:00:00Z".into(),
            kind: kind.to_string(),
            data,
        })
    }

    fn rebuild_task_snapshot(&self, _task_id: &str) -> Option<TaskSnapshot> {
        Some(self.snap.lock().expect("snap lock").clone())
    }

    fn cas_task_transition_box(
        &self,
        _task_id: &str,
        _expected_epoch: u64,
        _kind: &str,
        _build_data: ha_types::TaskSnapshotBuilder<'_>,
    ) -> Result<(JournalEntry, TaskSnapshot), KernelError> {
        Err(KernelError::Invalid("unsupported".into()))
    }
}

#[test]
fn commit_with_outcomes_promotes_closed_pending_checkpoint_to_compacted() {
    let mut snap: TaskSnapshot = serde_json::from_value(json!({
        "taskId": "task-stopped-closed",
        "title": "Stopped task",
        "directive": "test promotion",
        "currentOwner": "proj:explicit",
        "ownerEpoch": 1,
        "status": "stopped",
        "stage": "closed",
        "createdAt": "2026-12-30T15:00:00Z",
        "updatedAt": "2026-12-30T15:01:00Z"
    }))
    .expect("snapshot");
    let pending_ckpt = CheckpointData {
        checkpoint_id: "ckpt-pending-stop".into(),
        outcome: "stopped".into(),
        title: "Stopped pending".into(),
        summary: "Stopped pending semantic compaction".into(),
        compaction_status: CheckpointCompactionStatus::Pending,
        ..Default::default()
    };
    snap.stage = Some(TaskStage::Closed);
    snap.status = TaskStatus::Stopped;
    snap.active_checkpoint_id = Some(pending_ckpt.checkpoint_id.clone());
    snap.checkpoint = Some(pending_ckpt.clone());
    snap.checkpoints = vec![pending_ckpt];

    let sink = ClosedTaskSink {
        snap: Mutex::new(snap),
        appended: Mutex::new(Vec::new()),
    };

    let mut prepared = prepare_checkpoint(CommitCheckpointInput {
        outcome: "stopped".into(),
        summary: "Semantically compacted stop summary".into(),
        turn_count: 2,
        compressed: Some(CompressedCheckpoint {
            summary: "Semantically compacted stop summary".into(),
            purpose: Some("Stopped task".into()),
            process: None,
            result: Some("clean".into()),
            key_facts: vec!["dedup fact".into()],
            artifacts: vec!["fresh-art".into()],
            file_changes: Vec::new(),
        }),
        recovery_state: None,
    });
    prepared.set_compaction_status(CheckpointCompactionStatus::Compacted);
    let committed = prepared
        .commit(&sink, "task-stopped-closed", None)
        .expect("promotion must append instead of reusing Pending");

    assert_eq!(committed.compaction_status, CheckpointCompactionStatus::Compacted);
    assert_ne!(committed.checkpoint_id, "ckpt-pending-stop");
    {
        let after_snap = sink.snap.lock().expect("snap lock");
        assert_eq!(after_snap.checkpoints.len(), 2);
        assert_eq!(
            after_snap.active_checkpoint_id.as_deref(),
            Some(committed.checkpoint_id.as_str())
        );
    }
    // Keep commit_checkpoint import active for backward-compat smoke check
    let _ = commit_checkpoint(
        &sink,
        "task-stopped-closed",
        CommitCheckpointInput {
            outcome: "stopped".into(),
            summary: "Semantically compacted stop summary".into(),
            turn_count: 2,
            compressed: None,
            recovery_state: None,
        },
    )
    .expect("idempotent reuse after compacted");
    assert_eq!(sink.snap.lock().expect("snap lock").checkpoints.len(), 2);
}
