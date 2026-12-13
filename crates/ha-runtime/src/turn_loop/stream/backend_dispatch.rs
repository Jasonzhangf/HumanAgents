use super::*;

impl KernelRuntime {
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
                use crate::agy_backend::AgyTurnAction;
                use ha_operators::fsm::CrossObjectVerdict;
                let action = crate::agy_backend::agy_turn_action(
                    &latest_snap,
                    holder,
                    self.has_inflight_delegations(task_id),
                );
                let verdict = match action {
                    AgyTurnAction::Preserve => return std::ops::ControlFlow::Break(()),
                    AgyTurnAction::FinishDelegated => CrossObjectVerdict::ReturnToCreator,
                    AgyTurnAction::CheckAuthority => {
                        ha_operators::fsm::evaluate_backend_auto_close_table(
                            ha_operators::fsm::BackendAutoCloseFacts {
                                role: ConsoleAgentRole::from_agent_key(holder),
                                has_parent_task: latest_snap.parent_task_id.is_some()
                                    || latest_snap.subagent_role.is_some(),
                            },
                        )
                    }
                };
                // Keep the original lease as the caller's authority. An obsolete
                // result must not mark a replacement turn failed or complete.
                if let Err(err) = self.turn_return_snapshot(task_id, snap, holder) {
                    self.broadcast_update("task.state_anomaly", json!({
                                "taskId": task_id, "reason": "agy.stale_turn", "message": err.to_string()
                            }));
                    return std::ops::ControlFlow::Break(());
                }
                let summary = &agy_out.response_text;
                let result = match verdict {
                    CrossObjectVerdict::ReturnToCreator => {
                        self.finish_delegated_turn(snap, holder, summary, turn_file_changes)
                    }
                    CrossObjectVerdict::Allow => {
                        if let Err(err) = self.commit_terminal_summary(
                            task_id,
                            "succeeded",
                            summary,
                            &format!("AGY ({agy_prompt_mode}) 单轮执行完成"),
                            turn_file_changes,
                        ) {
                            self.report_checkpoint_failure(task_id, &err);
                            return std::ops::ControlFlow::Break(());
                        }
                        self.close_completed_turn(task_id, holder, "succeeded", summary)
                    }
                    CrossObjectVerdict::Deny => Err("AGY 自动收口被拒绝".into()),
                };
                if let Err(err) = result {
                    self.report_turn_failure(task_id, "agy.turn_failed", &err);
                }
                return std::ops::ControlFlow::Break(());
            }
            Err(err) => std::ops::ControlFlow::Continue(err),
        }
    }
}
