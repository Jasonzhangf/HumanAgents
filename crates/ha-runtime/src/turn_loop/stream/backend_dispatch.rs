// @evolution:slow-bedrock
use std::sync::Arc;
use super::*;

impl KernelRuntime {
    pub(crate) fn execute_turn_output_for_plugin(
        self: &Arc<Self>,
        snap: &TaskSnapshot,
        holder: &str,
        effect: ha_operators::fsm::object_coupling_table::OutputEffect,
        text: &str,
        process: &str,
        changes: &[FileChangeRecord],
    ) {
        self.execute_turn_output(snap, holder, effect, text, process, changes);
    }

    pub(super) fn execute_turn_output(
        self: &Arc<Self>,
        snap: &TaskSnapshot,
        holder: &str,
        effect: ha_operators::fsm::object_coupling_table::OutputEffect,
        text: &str,
        process: &str,
        changes: &[FileChangeRecord],
    ) {
        use crate::review_gate::TurnFailureAuthority::{Checkpoint, Running};
        use ha_operators::fsm::object_coupling_table::OutputEffect::*;
        let id = &snap.task_id;
        if effect == RecordOnly {
            return;
        }
        let authorized = match self.turn_return_snapshot(id, snap) {
            Ok(current) => current,
            Err(err) => {
                self.broadcast_update(
                    "task.state_anomaly",
                    json!({
                        "taskId": id, "reason": "stale_turn", "message": err.to_string()
                    }),
                );
                return;
            }
        };
        let report = |authority, code: &str, message: &str| {
            let detail = match self.record_authorized_failure(authority, code, message) {
                Ok(true) => message.to_owned(),
                Ok(false) => format!("{message}。原轮次已结束，保留当前状态。"),
                Err(err) => format!("{message}。无法登记原轮次失败，原因是 {err}"),
            };
            self.broadcast_update(
                "task.state_anomaly",
                json!({
                    "taskId": id, "reason": code, "message": detail,
                }),
            );
        };
        let summary: String = text.chars().take(240).collect();
        let effective_effect = if effect == DisplayShared
            && authorized.parent_task_id.is_none()
            && authorized.pending_approval.is_none()
            && authorized.pending_ask.is_none()
            && authorized.waiting_question.is_none()
            && authorized
                .creator_id
                .as_deref()
                .is_none_or(|c| c == "user" || c == holder)
            && !self.has_inflight_delegations(id)
        {
            CloseAsHolder
        } else {
            effect
        };
        let close_actor = match effective_effect {
            ReturnToCreator => {
                if let Err(err) = self.finish_delegated_turn(
                    &authorized,
                    holder,
                    &summary,
                    text,
                    process,
                    changes,
                ) {
                    report(Running(&authorized), "turn.return_failed", &err);
                }
                return;
            }
            RequireExit { .. } => {
                report(
                    Running(&authorized),
                    "missing_exit_contract",
                    "输出缺少执行权接收方。",
                );
                return;
            }
            CloseAsHolder => Some(holder),
            CloseAsCoordinator => Some("admin"),
            RecordOnly | WaitForDelegations { .. } | DisplayShared | WaitForTimer => None,
        };
        let admission = close_actor
            .map(|_| {
                self.admit_task_close(
                    &authorized,
                    true,
                    "succeeded",
                    authorized.delivery_outcome,
                    !changes.is_empty(),
                )
            })
            .transpose();
        let settlement = ha_operators::fsm::object_coupling_table::output_effect_settlement_policy(
            effective_effect,
            admission.is_ok(),
        );
        if settlement.skip_checkpoint {
            return;
        }
        let outcome = settlement.checkpoint_outcome;
        let (extra_file_changes, extra_changed_paths, extra_lookups) =
            self.collect_subtree_checkpoint_evidence(id, &authorized);
        let replay_entries = self.store.replay(&self.store.journal_path(id));
        let result = self
            .store
            .with_task_journal(id, |journal| {
                let mut prepared = ha_operators::checkpoint_op::prepare_checkpoint(
                    CommitCheckpointInput {
                        outcome: outcome.into(),
                        summary: summary.clone(),
                        turn_count: authorized.turn_count,
                        compressed: Some(CompressedCheckpoint {
                            summary: summary.clone(),
                            purpose: Some(authorized.title.clone()),
                            process: Some(process.into()),
                            result: Some(text.into()),
                            key_facts: Vec::new(),
                            artifacts: Vec::new(),
                            file_changes: changes.to_vec(),
                        }),
                        recovery_state: None,
                    },
                );
                ha_operators::checkpoint_op::enrich_checkpoint_with_subtree_evidence(
                    &mut prepared,
                    &authorized,
                    &replay_entries,
                    ha_types::CheckpointKind::TurnTerminal,
                    None,
                    &extra_file_changes,
                    &extra_changed_paths,
                    &extra_lookups,
                );
                prepared.commit(journal, id, settlement.task_status_override)?;
                journal
                    .rebuild_task_snapshot(id)
                    .ok_or_else(|| ha_types::KernelError::UnknownTask(id.clone()))
            })
            .and_then(|result| result);
        let committed = match result {
            Ok(value) => value,
            Err(err) => {
                report(
                    Running(&authorized),
                    "checkpoint.write_failed",
                    &err.to_string(),
                );
                return;
            }
        };
        let ckpt_batch_size = self
            .bedrock_tunables()
            .storage_and_boot
            .checkpoint_index_batch_size;
        if let Err(err) = self.store.ensure_hierarchical_checkpoint_index_with_tunables(
            id,
            0,
            self.config.context_window_tokens,
            ckpt_batch_size,
            self.config.compact_threshold_percent as u8,
        ) {
            eprintln!("checkpoint index {id}: {err}");
        }
        if let Err(err) = admission {
            report(Checkpoint(&committed), "task.close_failed", &err);
            return;
        }
        if let Some(actor) = close_actor {
            if let Err(err) = self.commit_admitted_close(&committed, actor, outcome, &summary) {
                report(Checkpoint(&committed), "task.close_failed", &err);
                return;
            }
            self.emit_explicit_session_conclusion_if_top_level(id, outcome, &summary, text);
            return;
        }
        if matches!(effect, WaitForDelegations { .. } | WaitForTimer)
            && ha_operators::subjects::s5_turn_settlement::s5_close_turn_execution_plan::should_fold_context_on_turn_end(
                ha_types::CloseTurnEffectKind::Wait,
                ha_operators::stats_op::is_user_facing_role(
                    ha_types::ConsoleAgentRole::from_agent_key(holder),
                ),
            )
        {
            if let Err(err) = self.fold_task_standby_checkpoint(id, holder, &committed) {
                eprintln!("[backend_dispatch] standby context fold failed for {id}: {err}");
            }
        }
        self.cache_task_snapshot(id, committed);
        if matches!(effect, DisplayShared | WaitForDelegations { display: true }) {
            self.append_chat("assistant", text, Some(holder), Some(id), &[]);
        }
        match effect {
            WaitForDelegations { .. } => self.broadcast_update(
                "task.updated",
                json!({ "taskId": id, "standbyWaitingChildren": true }),
            ),
            WaitForTimer => self.broadcast_update(
                "task.updated",
                json!({ "taskId": id, "waitingForTimer": true }),
            ),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checkpoint_index_batch_size_tunable_controls_layer_creation() {
        let temp_root = if std::path::Path::new("/Volumes/extension/tmp").exists() {
            std::path::PathBuf::from(ha_types::test_tmp_root())
        } else {
            std::env::temp_dir()
        };
        let tmp = tempfile::Builder::new()
            .prefix("ha-ckpt-batch-")
            .tempdir_in(temp_root)
            .expect("create tempdir");
        let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
            data_root: Some(tmp.path().to_path_buf()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);
        let created = rt
            .create_task(
                ha_operators::task_ops::TaskCreateInput {
                    title: "Batch Tunable Test".into(),
                    directive: "Verify batch_size tunable".into(),
                    project_id: None,
                    creator_id: Some("user".into()),
                    initial_owner: Some(DEFAULT_CEO_AGENT_KEY.into()),
                    agent_key: Some(DEFAULT_CEO_AGENT_KEY.into()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .expect("create task");
        let tid_real = created.snapshot.task_id;
        for i in 0..3u32 {
            commit_checkpoint(
                &rt.store,
                &tid_real,
                CommitCheckpointInput {
                    outcome: "progress".into(),
                    summary: format!("ckpt-{i}"),
                    turn_count: (i + 1) as u64,
                    compressed: Some(CompressedCheckpoint {
                        summary: format!("ckpt-{i}"),
                        purpose: Some("test".into()),
                        process: Some("step".into()),
                        result: Some("ok".into()),
                        key_facts: Vec::new(),
                        artifacts: Vec::new(),
                        file_changes: Vec::new(),
                    }),
                    recovery_state: None,
                },
            )
            .expect("commit checkpoint");
        }
        assert_eq!(
            rt.store.rebuild_task_snapshot(&tid_real).unwrap().checkpoints.len(),
            3
        );

        let layers_default = rt
            .store
            .ensure_hierarchical_checkpoint_index_with_tunables(&tid_real, 0, 100_000, 100, 75)
            .expect("default batch size");
        assert!(layers_default.is_empty(), "3 checkpoints < batch_size 100");

        let layers_small = rt
            .store
            .ensure_hierarchical_checkpoint_index_with_tunables(&tid_real, 0, 100_000, 2, 75)
            .expect("small batch size");
        assert_eq!(layers_small.len(), 1, "3 checkpoints with batch_size 2 creates 1 layer");
        assert_eq!(layers_small[0].checkpoint_ids.len(), 2);
    }

    #[test]
    fn wait_for_delegations_sets_waiting_not_succeeded_and_record_only_skips_checkpoint() {
        let temp_root = if std::path::Path::new("/Volumes/extension/tmp").exists() {
            std::path::PathBuf::from(ha_types::test_tmp_root())
        } else {
            std::env::temp_dir()
        };
        let tmp = tempfile::Builder::new()
            .prefix("ha-output-effect-")
            .tempdir_in(temp_root)
            .expect("create tempdir");
        let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
            data_root: Some(tmp.path().to_path_buf()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = Arc::new(KernelRuntime::new(cfg, true));
        let created = rt
            .create_task(
                ha_operators::task_ops::TaskCreateInput {
                    title: "Wait Effect Test".into(),
                    directive: "Wait for child".into(),
                    project_id: None,
                    creator_id: Some("user".into()),
                    initial_owner: Some(DEFAULT_CEO_AGENT_KEY.into()),
                    agent_key: Some(DEFAULT_CEO_AGENT_KEY.into()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .expect("create task");
        let tid = created.snapshot.task_id.clone();
        rt.execute_turn_output(
            &created.snapshot,
            DEFAULT_CEO_AGENT_KEY,
            ha_operators::fsm::object_coupling_table::OutputEffect::WaitForDelegations {
                display: false,
            },
            "Waiting for child",
            "AGY (native) 单轮执行完成",
            &[],
        );
        let after_wait = rt.store.rebuild_task_snapshot(&tid).expect("snapshot");
        assert_eq!(after_wait.status, ha_types::TaskStatus::Waiting);
        assert_eq!(after_wait.checkpoints.len(), 1);
        assert_eq!(after_wait.checkpoints[0].outcome, "progress");

        rt.execute_turn_output(
            &after_wait,
            DEFAULT_CEO_AGENT_KEY,
            ha_operators::fsm::object_coupling_table::OutputEffect::RecordOnly,
            "Duplicate output",
            "AGY (native) 单轮执行完成",
            &[],
        );
        let after_record_only = rt.store.rebuild_task_snapshot(&tid).expect("snapshot");
        assert_eq!(after_record_only.checkpoints.len(), 1);
    }

    #[test]
    fn display_shared_closes_zero_delegation_root_and_waits_with_live_child() {
        let temp_root = if std::path::Path::new("/Volumes/extension/tmp").exists() {
            std::path::PathBuf::from(ha_types::test_tmp_root())
        } else {
            std::env::temp_dir()
        };
        let tmp = tempfile::Builder::new()
            .prefix("ha-display-shared-")
            .tempdir_in(temp_root)
            .expect("create tempdir");
        let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
            data_root: Some(tmp.path().to_path_buf()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);
        let explicit_key = "proj-demo:explicit";

        // Case 1: root explicit task with 0 inflight delegations settles to Succeeded.
        let solo = rt
            .create_task(
                ha_operators::task_ops::TaskCreateInput {
                    title: "Direct Answer Root".into(),
                    directive: "Just answer".into(),
                    project_id: Some("proj-demo".into()),
                    creator_id: Some("user".into()),
                    initial_owner: Some(explicit_key.into()),
                    agent_key: Some(explicit_key.into()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .expect("create solo task");
        rt.execute_turn_output(
            &solo.snapshot,
            explicit_key,
            ha_operators::fsm::object_coupling_table::OutputEffect::DisplayShared,
            "直接答复已完成",
            "直接模型推理并输出结论",
            &[],
        );
        let after_solo = rt
            .store
            .rebuild_task_snapshot(&solo.snapshot.task_id)
            .expect("solo snapshot");
        assert_eq!(after_solo.status, ha_types::TaskStatus::Succeeded);
        assert_eq!(after_solo.stage, Some(ha_types::TaskStage::Closed));

        // Case 2: root explicit task with a live child stays Waiting.
        let parent = rt
            .create_task(
                ha_operators::task_ops::TaskCreateInput {
                    title: "Parent With Live Child".into(),
                    directive: "Delegate".into(),
                    project_id: Some("proj-demo".into()),
                    creator_id: Some("user".into()),
                    initial_owner: Some(explicit_key.into()),
                    agent_key: Some(explicit_key.into()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .expect("create parent task");
        let _child = rt
            .create_task(
                ha_operators::task_ops::TaskCreateInput {
                    title: "Live Child".into(),
                    directive: "Do work".into(),
                    project_id: Some("proj-demo".into()),
                    creator_id: Some(explicit_key.into()),
                    initial_owner: Some("proj-demo:implicit".into()),
                    agent_key: Some("proj-demo:implicit".into()),
                    parent_task_id: Some(parent.snapshot.task_id.clone()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .expect("create child task");
        rt.execute_turn_output(
            &parent.snapshot,
            explicit_key,
            ha_operators::fsm::object_coupling_table::OutputEffect::DisplayShared,
            "已派发，等待子任务完成",
            "直接模型推理并输出结论",
            &[],
        );
        let after_parent = rt
            .store
            .rebuild_task_snapshot(&parent.snapshot.task_id)
            .expect("parent snapshot");
        assert_eq!(after_parent.status, ha_types::TaskStatus::Waiting);
        assert_ne!(after_parent.stage, Some(ha_types::TaskStage::Closed));
    }
}
