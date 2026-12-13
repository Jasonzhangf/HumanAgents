use super::*;

impl KernelRuntime {
    pub(super) async fn run_agy_stream_branch(
        self: &Arc<Self>,
        task_id: &str,
        snap: &TaskSnapshot,
        holder: &String,
        endpoint: &ha_types::ModelEndpointConfig,
        resolved_provider_id: &String,
        turn_file_changes: &mut Vec<FileChangeRecord>,
        messages: &[ModelMessage],
        agy_prompt_mode: String,
        agy_effort: Option<String>,
        abort_rx: &mut watch::Receiver<bool>,
    ) -> std::ops::ControlFlow<(), RetryError> {
                let custom_prompt_opt = {
                    let st = self.state.read().unwrap_or_else(|e| e.into_inner());
                    st.provider_pool
                        .get(resolved_provider_id)
                        .and_then(|e| e.custom_system_prompt.clone())
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty())
                };
                let mut agy_sys = messages
                    .iter()
                    .filter(|m| m.role == MessageRole::System)
                    .map(|m| m.content.as_str())
                    .collect::<Vec<_>>()
                    .join("\n\n");
                let mut agy_user = messages
                    .iter()
                    .filter(|m| m.role != MessageRole::System)
                    .map(|m| m.content.as_str())
                    .collect::<Vec<_>>()
                    .join("\n\n");
                let agy_incremental_user = messages
                    .iter()
                    .rev()
                    .find(|m| m.role == MessageRole::User && !m.content.trim().is_empty())
                    .map(|m| m.content.clone());
                if let Some(ref csp) = custom_prompt_opt {
                    if agy_prompt_mode == "native" {
                        agy_user = format!("[深度客制化提示词]\n{csp}\n\n{agy_user}");
                    } else if agy_sys.is_empty() {
                        agy_sys = format!("[深度客制化提示词]\n{csp}");
                    } else {
                        agy_sys = format!("{agy_sys}\n\n[深度客制化提示词]\n{csp}");
                    }
                }
                let agy_started = std::time::Instant::now();
                let agy_exec_res = self.run_agy_turn(
                    task_id, snap, holder, &resolved_provider_id, &endpoint.model,
                    &agy_prompt_mode, agy_effort.as_deref(), &agy_sys, &agy_user,
                    agy_incremental_user.as_deref(), abort_rx,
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
