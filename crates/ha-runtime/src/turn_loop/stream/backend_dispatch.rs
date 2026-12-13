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
                let agy_exec_res = self.run_agy_turn(
                    task_id, snap, holder, resolved_provider_id, &endpoint.model,
                    &agy_prompt_mode, agy_effort.as_deref(), request, abort_rx,
                ).await.map_err(|err| crate::agy_backend::classify_agy_error(&err, *abort_rx.borrow()));
                if *abort_rx.borrow() {
                    return std::ops::ControlFlow::Continue(RetryError {
                        code: "task.aborted".into(), message: "任务已取消".into(), retryable: false,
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
                        let latest_snap = self
                            .store
                            .rebuild_task_snapshot(task_id)
                            .unwrap_or_else(|| snap.clone());
                        let has_live_children = self.read_state().tasks.values().any(|t| {
                            t.parent_task_id.as_deref() == Some(task_id) && t.status.is_live()
                        });
                        if crate::agy_backend::should_auto_close_after_agy_turn(
                            &latest_snap,
                            &holder,
                            has_live_children,
                        ) {
                            let close_verdict = ha_operators::fsm::evaluate_backend_auto_close_table(
                                ha_operators::fsm::BackendAutoCloseFacts {
                                    role: ConsoleAgentRole::from_agent_key(&holder),
                                    has_parent_task: latest_snap.parent_task_id.is_some(),
                                },
                            );
                            if close_verdict == ha_operators::fsm::CrossObjectVerdict::ReturnToCreator {
                                let _ = self.return_ownership_to_creator(
                                    task_id,
                                    &latest_snap,
                                    &holder,
                                    "succeeded",
                                    None,
                                    &agy_out.response_text,
                                );
                            } else {
                                self.ensure_terminal_checkpoint_and_summary(
                                    task_id,
                                    "succeeded",
                                    Some(&agy_out.response_text),
                                    &format!("AGY ({agy_prompt_mode}) 单轮执行完成并收口"),
                                    &turn_file_changes,
                                );
                                if let Err(err) = ha_operators::task_ops::task_close_op(
                                    &self.store,
                                    task_id,
                                    &holder,
                                    &[],
                                    "succeeded",
                                    Some(&agy_out.response_text),
                                ) {
                                    eprintln!("[backend_dispatch] task_close_op failed for {task_id}: {err}");
                                }
                            }
                        }
                        return std::ops::ControlFlow::Break(());
                    }
                    Err(err) => std::ops::ControlFlow::Continue(err),
                }
    }
}
