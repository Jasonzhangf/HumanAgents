use super::*;

impl KernelRuntime {
    pub(crate) fn execute_turn_output(
        self: &Arc<Self>,
        task_id: &str,
        snap: &TaskSnapshot,
        holder: &str,
        effect: ha_operators::fsm::object_coupling_table::OutputEffect,
        outcome: &str,
        summary: &str,
        display_summary: Option<&str>,
        process: &str,
        changes: &[FileChangeRecord],
    ) -> Result<(), String> {
        use ha_operators::fsm::object_coupling_table::OutputEffect::*;
        match effect {
            RecordOnly => Ok(()),
            RequireExit { .. } => Err("输出出口表要求显式停止或交回。".into()),
            RejectUnverifiedEngineering => {
                self.commit_terminal_summary(task_id, "failed", summary, process, changes)
                    .map_err(|e| e.to_string())?;
                self.report_turn_failure(
                    task_id,
                    "delivery.acceptance_required",
                    "Design 工程任务不能通过普通文本输出验收；需要显式 verified_delivered 与 ReviewReceipt。",
                );
                Ok(())
            }
            WaitForDelegations { display } => {
                self.commit_terminal_summary(task_id, outcome, summary, process, changes)
                    .map_err(|e| e.to_string())?;
                if display {
                    if let Some(text) = display_summary {
                        self.append_chat("assistant", text, Some(holder), Some(task_id), &[]);
                    }
                }
                self.broadcast_update(
                    "task.updated",
                    json!({ "taskId": task_id, "standbyWaitingChildren": true }),
                );
                Ok(())
            }
            WaitForTimer => {
                self.commit_terminal_summary(task_id, outcome, summary, process, changes)
                    .map_err(|e| e.to_string())?;
                self.broadcast_update(
                    "task.updated",
                    json!({ "taskId": task_id, "waitingForTimer": true }),
                );
                Ok(())
            }
            DisplayShared => {
                self.commit_terminal_summary(task_id, outcome, summary, process, changes)
                    .map_err(|e| e.to_string())?;
                if let Some(text) = display_summary {
                    self.append_chat("assistant", text, Some(holder), Some(task_id), &[]);
                }
                Ok(())
            }
            ReturnToCreator => self.finish_delegated_turn(snap, holder, summary, changes),
            CloseAsHolder | CloseAsCoordinator => {
                self.commit_terminal_summary(task_id, outcome, summary, process, changes)
                    .map_err(|e| e.to_string())?;
                self.close_completed_turn(task_id, holder, outcome, summary)
            }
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
                use ha_operators::fsm::object_coupling_table::{
                    OutputContract, OutputEffect, OutputFacts,
                };
                let effect = OutputFacts::from_task(
                    &latest_snap,
                    holder,
                    ha_operators::fsm::lookup_role_policy(
                        ha_types::ConsoleAgentRole::from_agent_key(holder), None,
                        latest_snap.is_design_member(),
                    ).is_control_plane_slot && latest_snap.parent_task_id.is_none(),
                    self.has_inflight_delegations(task_id),
                    false,
                ).resolve(OutputContract::CompletedRun);
                if matches!(effect, OutputEffect::RecordOnly) {
                    return std::ops::ControlFlow::Break(());
                }
                // Keep the original lease as the caller's authority. An obsolete
                // result must not mark a replacement turn failed or complete.
                if let Err(err) = self.turn_return_snapshot(task_id, snap, holder) {
                    self.broadcast_update("task.state_anomaly", json!({
                                "taskId": task_id, "reason": "agy.stale_turn", "message": err.to_string()
                            }));
                    return std::ops::ControlFlow::Break(());
                }
                let summary = &agy_out.response_text;
                let result = self.execute_turn_output(
                    task_id, &latest_snap, holder, effect, "succeeded", summary, None,
                    &format!("AGY ({agy_prompt_mode}) 单轮执行完成"), turn_file_changes,
                );
                if let Err(err) = result {
                    self.report_turn_failure(task_id, "agy.turn_failed", &err);
                }
                return std::ops::ControlFlow::Break(());
            }
            Err(err) => std::ops::ControlFlow::Continue(err),
        }
    }
}
