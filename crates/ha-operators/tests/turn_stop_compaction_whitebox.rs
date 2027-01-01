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

    // The complete replayed message chain must obey the same floor as the active handoff,
    // including when a previously committed budget fold covers superseded checkpoints.
    let checkpoints = [old_stale.clone(), compacted.clone(), post_terminal.clone()];
    for boundary in [0, 1, 2] {
        let messages = ha_operators::context_op::render_append_only_checkpoint_messages(
            &checkpoints,
            Some(&post_terminal.checkpoint_id),
            boundary,
            &[],
            &ha_operators::context_op::layers::HISTORY,
        );
        let input = messages.iter().map(|m| m.content.as_str()).collect::<String>();
        assert!(!input.contains("stale fact") && !input.contains("8174233e-stale"),
            "superseded checkpoint body replayed with fold boundary {boundary}: {input}");
        assert!(input.contains("ckpt-compacted-boundary"));
        assert!(input.contains("post turn note"));
    }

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

#[test]
fn synthetic_wrapper_prefix_table_strips_stacked_wrappers_from_retained_tail() {
    use ha_operators::checkpoint_op::{
        is_dynamic_tail_wrapper, is_strip_from_retained_tail_wrapper,
        slice_agent_save_retained_tail, SYNTHETIC_WRAPPER_PREFIX_TABLE,
    };
    use ha_types::{MessageRole, ModelMessage, ToolCall};

    for prefix in [
        "<checkpoint-pointer active=\"ckpt-1\">",
        "<project-swarm-concurrency mode=\"parallel\">",
        "<task-execution-scope sandboxMode=\"turbo\">",
        "<manager-scope-diagnosis anomalies=\"0\">",
        "<checkpoint-resume checkpointId=\"ckpt-1\" retainedSteps=\"2\">",
        "<boot-recovery-notice restartKind=\"planned_ota\">",
    ] {
        assert!(is_dynamic_tail_wrapper(prefix), "must stop warm lock: {prefix}");
        assert!(is_strip_from_retained_tail_wrapper(prefix), "must strip from tail: {prefix}");
    }
    assert!(!SYNTHETIC_WRAPPER_PREFIX_TABLE.is_empty());
    assert!(!is_dynamic_tail_wrapper("<active-goal-anchor>\ngoal\n</active-goal-anchor>"));
    assert!(is_strip_from_retained_tail_wrapper("<active-goal-anchor>\ngoal\n</active-goal-anchor>"));

    let messages = vec![
        ModelMessage { role: MessageRole::System, content: "sys".into(), images: vec![], tool_calls: vec![], tool_call_id: None },
        ModelMessage { role: MessageRole::User, content: "<checkpoint-pointer active=\"old\">old</checkpoint-pointer>".into(), images: vec![], tool_calls: vec![], tool_call_id: None },
        ModelMessage { role: MessageRole::User, content: "<project-swarm-concurrency mode=\"parallel\">old</project-swarm-concurrency>".into(), images: vec![], tool_calls: vec![], tool_call_id: None },
        ModelMessage { role: MessageRole::User, content: "<task-execution-scope sandboxMode=\"turbo\">old</task-execution-scope>".into(), images: vec![], tool_calls: vec![], tool_call_id: None },
        ModelMessage { role: MessageRole::User, content: "<manager-scope-diagnosis anomalies=\"0\">old</manager-scope-diagnosis>".into(), images: vec![], tool_calls: vec![], tool_call_id: None },
        ModelMessage { role: MessageRole::User, content: "<boot-recovery-notice restartKind=\"planned_ota\">old</boot-recovery-notice>".into(), images: vec![], tool_calls: vec![], tool_call_id: None },
        ModelMessage { role: MessageRole::User, content: "real user task".into(), images: vec![], tool_calls: vec![], tool_call_id: None },
        ModelMessage {
            role: MessageRole::Assistant,
            content: String::new(),
            images: vec![],
            tool_calls: vec![ToolCall { call_id: "c1".into(), name: "read_file".into(), arguments: BTreeMap::new() }],
            tool_call_id: None,
        },
        ModelMessage { role: MessageRole::Tool, content: "file body".into(), images: vec![], tool_calls: vec![], tool_call_id: Some("c1".into()) },
    ];
    let retained = slice_agent_save_retained_tail(&messages, 1, messages.len(), 3, 10_000, None, "real user task");
    assert_eq!(retained.messages.len(), 3, "only real user+assistant+tool kept: {:?}", retained.messages);
    assert_eq!(retained.messages[0].content, "real user task");
    assert!(retained.messages.iter().all(|m| !is_strip_from_retained_tail_wrapper(&m.content)));
}

#[test]
fn checkpoint_compaction_lifecycle_table_is_total_and_prevents_self_fold() {
    use ha_operators::checkpoint_op::{
        evaluate_compaction_lifecycle_policy, evaluate_reopen_handoff_kind,
        resolve_previous_checkpoint_id_before, CompactionFoldBoundaryPolicy,
        CompactionLifecycleTrigger, CompactionTailRetention, ReopenHandoffKind,
        CHECKPOINT_COMPACTION_LIFECYCLE_TABLE,
    };

    assert_eq!(CHECKPOINT_COMPACTION_LIFECYCLE_TABLE.len(), 28);
    let triggers = [
        CompactionLifecycleTrigger::AgentSave,
        CompactionLifecycleTrigger::AutoRotation,
        CompactionLifecycleTrigger::PendingAtomicSave,
        CompactionLifecycleTrigger::UiStop,
        CompactionLifecycleTrigger::Steered,
        CompactionLifecycleTrigger::TurnEnd,
        CompactionLifecycleTrigger::TaskClose,
    ];
    for trigger in triggers {
        for outcome in ["continued", "stopped", "failed", "succeeded"] {
            let row = evaluate_compaction_lifecycle_policy(trigger, outcome);
            if matches!(trigger, CompactionLifecycleTrigger::TaskClose) && outcome == "succeeded" {
                assert_eq!(row.tail_retention, CompactionTailRetention::DropOnCompletedClose);
            } else {
                assert_eq!(row.tail_retention, CompactionTailRetention::KeepRecentLiveSteps);
            }
            assert_eq!(
                row.fold_boundary,
                CompactionFoldBoundaryPolicy::KeepUnchanged,
                "ordinary lifecycle trigger {trigger:?}/{outcome} must preserve prior KV-cache prefix"
            );
        }
    }

    assert_eq!(evaluate_reopen_handoff_kind("continued"), ReopenHandoffKind::ActiveContinuation);
    assert_eq!(evaluate_reopen_handoff_kind("stopped"), ReopenHandoffKind::InterruptedResume);
    assert_eq!(evaluate_reopen_handoff_kind("failed"), ReopenHandoffKind::InterruptedResume);
    assert_eq!(evaluate_reopen_handoff_kind("succeeded"), ReopenHandoffKind::CompletedDeliveryReference);

    let c1 = sample_ckpt("ckpt-1", CheckpointKind::TurnTerminal, CheckpointCompactionStatus::MechanicalOnly, &[], &[]);
    let mut c2 = sample_ckpt("ckpt-2", CheckpointKind::AgentSave, CheckpointCompactionStatus::Compacted, &[], &[]);
    c2.parent_checkpoint_id = Some("ckpt-1".into());
    assert_eq!(resolve_previous_checkpoint_id_before(&[c1.clone()], "ckpt-1"), None);
    assert_eq!(resolve_previous_checkpoint_id_before(&[c1, c2], "ckpt-2"), Some("ckpt-1"));
}

#[test]
fn boot_recovery_notice_and_interrupted_resume_tables_behave_once_per_restart() {
    use ha_operators::checkpoint_op::ReopenHandoffKind;
    use ha_operators::context_op::{
        build_boot_recovery_notice, build_compaction_resume_instruction_with_kind,
        unconsumed_boot_recovery_check, BootRecoveryResumeMode, BOOT_RECOVERY_NOTICE_PRESENTED_EVENT,
        BOOT_RECOVERY_NOTICE_TABLE,
    };

    assert_eq!(BOOT_RECOVERY_NOTICE_TABLE.len(), 4);
    let cold_ota = build_boot_recovery_notice(true, true, BootRecoveryResumeMode::ColdCheckpointResume, 42)
        .expect("notice for planned cold resume");
    assert!(cold_ota.contains("restartKind=\"planned_ota\""));
    assert!(cold_ota.contains("resumeMode=\"cold_checkpoint\""));
    assert!(cold_ota.contains("计划内 OTA 重启"));
    assert!(build_boot_recovery_notice(false, true, BootRecoveryResumeMode::WarmLivePreserved, 42).is_none());

    let startup = JournalEntry {
        seq: 42,
        ts: "2026-12-30T16:40:00Z".into(),
        kind: "task.startup_self_check".into(),
        data: BTreeMap::from([("plannedRestart".into(), Value::Bool(true))]),
    };
    assert_eq!(unconsumed_boot_recovery_check(&[startup.clone()]), Some((42, true)));
    let ack = JournalEntry {
        seq: 43,
        ts: "2026-12-30T16:40:05Z".into(),
        kind: BOOT_RECOVERY_NOTICE_PRESENTED_EVENT.into(),
        data: BTreeMap::from([("startupSeq".into(), Value::from(42))]),
    };
    assert_eq!(unconsumed_boot_recovery_check(&[startup, ack]), None);

    let interrupted_resume = build_compaction_resume_instruction_with_kind(
        "ckpt-stop",
        4,
        ReopenHandoffKind::InterruptedResume,
    );
    assert!(interrupted_resume.contains("原始主干目标尚未完成"));
    assert!(interrupted_resume.contains("阶段完成不等于任务完成"));
    assert!(interrupted_resume.contains("严格按原始总目标继续推进"));
    assert!(!interrupted_resume.contains("无关则忽略"));
}

#[test]
fn goal_persistence_policy_and_runtime_nudges_contain_zero_surrender_guidance() {
    use ha_operators::fsm::error_catalog::{format_agent_error, AgentErrorCode};
    use ha_operators::fsm::repeat_tool_guard_op::{
        evaluate_goal_persistence_policy, evaluate_worker_readonly_exploration_streak,
        GoalPersistenceRole, ObstacleClass, ReadonlyExplorationState,
        GOAL_PERSISTENCE_POLICY_TABLE, ROLE_STEP_REMINDER_POLICY_TABLE,
    };
    use ha_operators::wasm_chips::hygiene::HA_SPIN_REASON_TEMPLATE;
    use ha_types::SubagentRole;

    let forbidden = [
        "turn.end(outcome=\"failed\"",
        "停止继续扫盘并明确返回阻塞",
        "请直接改用 task.close",
        "不要继续原地拉长",
        "不要原地单线程长跑",
    ];
    assert_eq!(GOAL_PERSISTENCE_POLICY_TABLE.len(), 15);
    for obstacle in [
        ObstacleClass::SidePolishOrUnrequestedDetail,
        ObstacleClass::SameRouteRepeatedFailure,
        ObstacleClass::CoreGoalTechnicalObstacle,
    ] {
        for role in [
            GoalPersistenceRole::Explicit,
            GoalPersistenceRole::Implicit,
            GoalPersistenceRole::Ceo,
            GoalPersistenceRole::TechMaster,
            GoalPersistenceRole::Worker,
        ] {
            let row = evaluate_goal_persistence_policy(obstacle, role);
            for pat in forbidden {
                assert!(!row.guidance.contains(pat), "surrender guidance leaked: {}", row.guidance);
            }
        }
    }
    for (_, _, msg) in ROLE_STEP_REMINDER_POLICY_TABLE {
        for pat in forbidden {
            assert!(!msg.contains(pat), "surrender role reminder leaked: {msg}");
        }
    }
    for pat in forbidden {
        assert!(!HA_SPIN_REASON_TEMPLATE.contains(pat), "surrender spin template leaked");
    }
    let gate_err = format_agent_error(AgentErrorCode::DeliveryOutcomeNotDelivered, "test");
    for pat in forbidden {
        assert!(!gate_err.contains(pat), "surrender error catalog leaked: {gate_err}");
    }

    let mut state = ReadonlyExplorationState::default();
    let mut nudges = Vec::new();
    for _ in 0..30 {
        if let Some(n) = evaluate_worker_readonly_exploration_streak(
            &mut state,
            Some(SubagentRole::Worker),
            false,
            "read_file",
            true,
        ) {
            nudges.push(n);
        }
    }
    assert!(!nudges.is_empty());
    for n in nudges {
        for pat in forbidden {
            assert!(!n.contains(pat), "surrender readonly nudge leaked: {n}");
        }
    }
}

#[test]
fn resolve_turn_end_checkpoint_outcome_downgrades_handoff_and_incomplete_goals() {
    use ha_operators::checkpoint_op::{outcome_status_auto_tag, resolve_turn_end_checkpoint_outcome};
    use ha_types::DeliveryOutcome;

    let handed_off = resolve_turn_end_checkpoint_outcome(
        "succeeded",
        Some(DeliveryOutcome::HandedOff),
        Some(false),
    );
    assert_eq!(handed_off, "continued");
    assert_eq!(outcome_status_auto_tag(&handed_off), None);

    assert_eq!(
        resolve_turn_end_checkpoint_outcome("succeeded", Some(DeliveryOutcome::HandedOff), None),
        "continued"
    );
    assert_eq!(
        resolve_turn_end_checkpoint_outcome("succeeded", None, Some(false)),
        "continued"
    );
    assert_eq!(
        resolve_turn_end_checkpoint_outcome(
            "succeeded",
            Some(DeliveryOutcome::VerifiedDelivered),
            Some(false),
        ),
        "succeeded"
    );
    assert_eq!(
        resolve_turn_end_checkpoint_outcome(
            "succeeded",
            Some(DeliveryOutcome::VerifiedDelivered),
            Some(true),
        ),
        "succeeded"
    );
    assert_eq!(
        resolve_turn_end_checkpoint_outcome("failed", Some(DeliveryOutcome::HandedOff), Some(false)),
        "failed"
    );
}

#[test]
fn pending_terminal_commit_cannot_be_reused_or_edited_away() {
    for summary in ["Stopped pending semantic compaction", "different summary"] {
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
            compaction_status: CheckpointCompactionStatus::Compacted,
            ..Default::default()
        };
        snap.stage = None;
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
            summary: summary.into(),
            turn_count: 0,
            compressed: None,
            recovery_state: None,
        });
        prepared.set_compaction_status(CheckpointCompactionStatus::Pending);
        let saved = prepared.commit(&sink, "task-stopped-closed", None).unwrap();
        assert_eq!(saved.compaction_status, CheckpointCompactionStatus::Pending);
        assert_ne!(saved.checkpoint_id, "ckpt-pending-stop");
        assert_eq!(sink.appended.lock().unwrap()[0].0, "checkpoint");
    }
}

#[test]
fn retained_tail_pairs_work_without_replaying_checkpoint_arguments_or_results() {
    use ha_operators::checkpoint_op::slice_agent_save_retained_tail;
    use ha_types::{MessageRole, ModelMessage, ToolCall};
    let call = |id: &str, name: &str| ToolCall {
        call_id: id.into(),
        name: name.into(),
        arguments: Default::default(),
    };
    let result = |id: &str, text: &str| ModelMessage {
        role: MessageRole::Tool,
        content: text.into(),
        images: vec![],
        tool_calls: vec![],
        tool_call_id: Some(id.into()),
    };
    let messages = vec![
        ModelMessage {
            role: MessageRole::Assistant,
            content: String::new(),
            images: vec![],
            tool_calls: vec![call("old", "checkpoint__op"), call("work", "read_file")],
            tool_call_id: None,
        },
        result("old", "obsolete"),
        result("work", "fresh"),
        ModelMessage {
            role: MessageRole::Assistant,
            content: String::new(),
            images: vec![],
            tool_calls: vec![call("again", "checkpoint.op")],
            tool_call_id: None,
        },
        result("again", "obsolete"),
    ];
    let tail = slice_agent_save_retained_tail(&messages, 0, messages.len(), 10, 4096, None, "");
    assert_eq!(tail.messages.len(), 2);
    assert_eq!(tail.messages[0].tool_calls, vec![call("work", "read_file")]);
    assert_eq!(tail.messages[1], result("work", "fresh"));
}

#[test]
fn derive_checkpoint_detail_enforces_char_cap_and_preserves_trace_footer() {
    use ha_operators::checkpoint_op::{derive_checkpoint_detail, MAX_CHECKPOINT_DETAIL_CHARS};

    let huge_result = format!("核验输出：\n{}", "x".repeat(40_000));
    let facts: Vec<String> = (0..12)
        .map(|i| format!("已核验事实 {i}：{}", "证据".repeat(40)))
        .collect();
    let lookups: Vec<String> = (0..20)
        .map(|i| format!("seq={} read_file crates/ha-runtime/src/file_{i}.rs", 10 + i))
        .collect();
    let comp = CompressedCheckpoint {
        summary: "大体积详情预算截断测试".into(),
        purpose: Some("验证详版截断与回查指引保留".into()),
        process: Some("继续下一步核验".into()),
        result: Some(huge_result),
        key_facts: facts,
        artifacts: vec!["artifact-alpha.rs".into()],
        file_changes: Vec::new(),
    };

    let detail = derive_checkpoint_detail(
        "大体积详情预算截断测试",
        Some(&comp),
        &lookups,
        "ckpt-budget-001",
        Some(10),
        Some(99),
    );
    assert!(
        detail.chars().count() <= MAX_CHECKPOINT_DETAIL_CHARS,
        "detail length {} exceeded cap {}",
        detail.chars().count(),
        MAX_CHECKPOINT_DETAIL_CHARS
    );
    assert!(detail.contains("### 回查指引"));
    assert!(detail.contains("checkpoint.read(checkpointId=\"ckpt-budget-001\", includeTrace=true"));
    assert!(detail.contains("seq=10..99"));
    assert!(detail.contains("详版正文已按展示预算截断"));
}
