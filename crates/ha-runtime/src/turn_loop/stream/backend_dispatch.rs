use super::*;

impl KernelRuntime {
    pub(super) fn execute_turn_output(
        self: &Arc<Self>,
        snap: &TaskSnapshot,
        holder: &str,
        effect: ha_operators::fsm::object_coupling_table::OutputEffect,
        text: &str,
        process: &str,
        changes: &[FileChangeRecord],
    ) {
        use ha_operators::fsm::object_coupling_table::OutputEffect::*;
        let id = &snap.task_id;
        if effect == RecordOnly {
            return;
        }
        let authorized = match self.turn_return_snapshot(id, snap, holder) {
            Ok(current) => current,
            Err(err) => {
                self.broadcast_update("task.state_anomaly", json!({
                    "taskId": id, "reason": "stale_turn", "message": err.to_string()
                }));
                return;
            }
        };
        let summary: String = text.chars().take(240).collect();
        let close_actor = match effect {
            ReturnToCreator => {
                if let Err(err) = self.finish_delegated_turn(
                    &authorized, holder, &summary, text, process, changes,
                ) {
                    self.report_turn_failure(id, "turn.return_failed", &err);
                }
                return;
            }
            RequireExit { .. } => {
                self.report_turn_failure(id, "missing_exit_contract", "输出缺少执行权接收方。");
                return;
            }
            CloseAsHolder => Some(holder),
            CloseAsCoordinator => Some("admin"),
            RecordOnly | WaitForDelegations { .. } | DisplayShared | WaitForTimer => None,
        };
        let admission = close_actor.map(|_| self.admit_task_close(
            &authorized, true, "succeeded", authorized.delivery_outcome,
        )).transpose();
        let outcome = if admission.is_ok() { "succeeded" } else { "failed" };
        let result = self.store.with_task_journal(id, |journal| {
            let current = self.turn_return_snapshot(id, &authorized, holder)?;
            commit_checkpoint(journal, id, CommitCheckpointInput {
                outcome: outcome.into(),
                summary: summary.clone(),
                turn_count: current.turn_count,
                compressed: Some(CompressedCheckpoint {
                    summary: summary.clone(),
                    purpose: Some(current.title),
                    process: Some(process.into()),
                    result: Some(text.into()),
                    key_facts: Vec::new(),
                    artifacts: Vec::new(),
                    file_changes: changes.to_vec(),
                }),
                recovery_state: None,
            })?;
            journal.rebuild_task_snapshot(id)
                .ok_or_else(|| ha_types::KernelError::UnknownTask(id.clone()))
        }).and_then(|result| result);
        let committed = match result {
            Ok(value) => value,
            Err(err @ ha_types::KernelError::CasConflict { .. }) => {
                self.broadcast_update("task.state_anomaly", json!({
                    "taskId": id, "reason": "stale_turn", "message": err.to_string()
                }));
                return;
            }
            Err(err) => {
                self.report_checkpoint_failure(id, &err);
                return;
            }
        };
        if let Err(err) = self.store.ensure_hierarchical_checkpoint_index(
            id, 0, self.config.context_window_tokens,
        ) {
            eprintln!("checkpoint index {id}: {err}");
        }
        if let Err(err) = admission {
            self.report_turn_failure(id, "task.close_failed", &err);
            return;
        }
        if let Some(actor) = close_actor {
            if let Err(err) = self.commit_admitted_close(&committed, actor, outcome, &summary) {
                self.report_turn_failure(id, "task.close_failed", &err);
            }
            return;
        }
        if matches!(effect, DisplayShared | WaitForDelegations { display: true }) {
            self.append_chat("assistant", text, Some(holder), Some(id), &[]);
        }
        match effect {
            WaitForDelegations { .. } => self.broadcast_update(
                "task.updated", json!({ "taskId": id, "standbyWaitingChildren": true }),
            ),
            WaitForTimer => self.broadcast_update(
                "task.updated", json!({ "taskId": id, "waitingForTimer": true }),
            ),
            _ => {}
        }
    }

    pub(super) async fn run_agy_stream_branch(
        self: &Arc<Self>,
        task_id: &str,
        snap: &TaskSnapshot,
        holder: &String,
        endpoint: &ha_types::ModelEndpointConfig,
        resolved_provider_id: &str,
        turn_file_changes: &mut Vec<FileChangeRecord>,
        request: &crate::agy_backend::AgyRequest,
        agy_prompt_mode: String,
        agy_effort: Option<String>,
        abort_rx: &mut watch::Receiver<bool>,
    ) -> std::ops::ControlFlow<(), RetryError> {
        let agy_started = std::time::Instant::now();
        let agy_exec_res = self
            .run_agy_turn(
                task_id,
                snap,
                holder,
                resolved_provider_id,
                &endpoint.model,
                &agy_prompt_mode,
                agy_effort.as_deref(),
                request,
                abort_rx,
            )
            .await
            .map_err(|err| crate::agy_backend::classify_agy_error(&err, *abort_rx.borrow()));
        if *abort_rx.borrow() {
            return std::ops::ControlFlow::Continue(RetryError {
                code: "task.aborted".into(),
                message: "任务已取消".into(),
                retryable: false,
            });
        }
        match agy_exec_res {
            Ok(agy_out) => {
                self.record_provider_outcome(
                    &resolved_provider_id,
                    true,
                    agy_started.elapsed().as_millis() as u64,
                    Some(&endpoint.model),
                    None,
                );
                if !agy_out.file_changes.is_empty() {
                    turn_file_changes.extend(agy_out.file_changes.clone());
                }
                let Some(latest_snap) = self.store.rebuild_task_snapshot(task_id) else {
                    self.report_turn_failure(
                        task_id,
                        "agy.turn_failed",
                        &ha_types::KernelError::UnknownTask(task_id.into()).to_string(),
                    );
                    return std::ops::ControlFlow::Break(());
                };
                use ha_operators::fsm::object_coupling_table::{OutputContract, OutputFacts};
                let effect = OutputFacts::from_task(
                    &latest_snap,
                    holder,
                    Self::is_shared_main_session_task(&latest_snap),
                    self.has_inflight_delegations(task_id),
                    self.has_pending_timer(task_id),
                ).resolve(OutputContract::CompletedRun);
                self.execute_turn_output(
                    snap, holder, effect, &agy_out.response_text,
                    &format!("AGY ({agy_prompt_mode}) 单轮执行完成"), turn_file_changes,
                );
                return std::ops::ControlFlow::Break(());
            }
            Err(err) => std::ops::ControlFlow::Continue(err),
        }
    }
}
