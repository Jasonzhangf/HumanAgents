use super::*;

impl KernelRuntime {
    pub(super) async fn run_agy_stream_branch(
        self: &Arc<Self>,
        task_id: &str,
        snap: &TaskSnapshot,
        holder: &String,
        endpoint: ha_types::ModelEndpointConfig,
        resolved_provider_id: String,
        resolved_key_id: String,
        mut used_failover: bool,
        mut tried_providers: std::collections::HashSet<String>,
        mut turn_file_changes: Vec<FileChangeRecord>,
        messages: &[ModelMessage],
        agy_prompt_mode: String,
        agy_effort: Option<String>,
        abort_rx: &mut watch::Receiver<bool>,
    ) -> (
        std::ops::ControlFlow<()>,
        ha_types::ModelEndpointConfig,
        String,
        String,
        bool,
        std::collections::HashSet<String>,
        Vec<FileChangeRecord>,
    ) {
        let mut endpoint = endpoint;
        let mut resolved_provider_id = resolved_provider_id;
        let mut resolved_key_id = resolved_key_id;
        let flow = async {
                let custom_prompt_opt = {
                    let st = self.state.read().unwrap_or_else(|e| e.into_inner());
                    st.provider_pool
                        .get(&resolved_provider_id)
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
                let agy_exec_res = ha_operators::retry_op::run_with_retry_cancelable(
                    10,
                    1_500,
                    Some(abort_rx.clone()),
                    |_attempt| {
                        let rt = Arc::clone(self);
                        let tid = task_id.to_string();
                        let snap_c = snap.clone();
                        let holder_c = holder.clone();
                        let pid_c = resolved_provider_id.clone();
                        let model_c = endpoint.model.clone();
                        let pm_c = agy_prompt_mode.clone();
                        let eff_c = agy_effort.clone();
                        let sys_c = agy_sys.clone();
                        let usr_c = agy_user.clone();
                        let inc_c = agy_incremental_user.clone();
                        let mut rx_c = abort_rx.clone();
                        async move {
                            rt.run_agy_turn(
                                &tid,
                                &snap_c,
                                &holder_c,
                                &pid_c,
                                &model_c,
                                &pm_c,
                                eff_c.as_deref(),
                                &sys_c,
                                &usr_c,
                                inc_c.as_deref(),
                                &mut rx_c,
                            )
                            .await
                            .map_err(|err| {
                                crate::agy_backend::classify_agy_error(&err, *rx_c.borrow())
                            })
                        }
                    },
                    |attempt, delay_ms, err| {
                        let mut rm = BTreeMap::new();
                        rm.insert("backend".into(), Value::String("agy".into()));
                        rm.insert("model".into(), Value::String(endpoint.model.clone()));
                        rm.insert("attempt".into(), Value::from(attempt as u64));
                        rm.insert("maxRetries".into(), Value::from(10u64));
                        rm.insert("delayMs".into(), Value::from(delay_ms));
                        rm.insert("code".into(), Value::String(err.code.clone()));
                        rm.insert("error".into(), Value::String(err.message.clone()));
                        let _ = self.store.append(
                            &self.store.journal_path(task_id),
                            "provider.retry",
                            rm,
                        );
                        self.broadcast_update(
                            "task.updated",
                            json!({ "taskId": task_id, "retryAttempt": attempt }),
                        );
                    },
                )
                .await;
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
                            self.report_turn_failure(task_id, "agy.turn_failed", &ha_types::KernelError::UnknownTask(task_id.into()).to_string());
                            return std::ops::ControlFlow::Break(());
                        };
                        let inflight = self.has_inflight_delegations(task_id);
                        if crate::agy_backend::should_auto_close_after_agy_turn(&latest_snap, holder, inflight) {
                            let close_verdict = ha_operators::fsm::evaluate_backend_auto_close_table(
                                ha_operators::fsm::BackendAutoCloseFacts {
                                    role: ConsoleAgentRole::from_agent_key(holder),
                                    has_parent_task: latest_snap.parent_task_id.is_some() || latest_snap.subagent_role.is_some(),
                                },
                            );
                            let summary = &agy_out.response_text;
                            let result = match close_verdict {
                                ha_operators::fsm::CrossObjectVerdict::ReturnToCreator => {
                                    self.finish_delegated_turn(
                                        &latest_snap, holder, summary, &turn_file_changes,
                                    )
                                }
                                ha_operators::fsm::CrossObjectVerdict::Allow => {
                                    if let Err(err) = self.commit_terminal_summary(
                                        task_id, "succeeded", summary,
                                        &format!("AGY ({agy_prompt_mode}) 单轮执行完成"),
                                        &turn_file_changes,
                                    ) {
                                        self.report_checkpoint_failure(task_id, &err);
                                        return std::ops::ControlFlow::Break(());
                                    }
                                    self.close_completed_turn(task_id, holder, "succeeded", summary)
                                }
                                ha_operators::fsm::CrossObjectVerdict::Deny => Err("AGY 自动收口被拒绝".into()),
                            };
                            if let Err(err) = result {
                                self.report_turn_failure(task_id, "agy.turn_failed", &err);
                            }
                        } else if inflight && crate::agy_backend::should_auto_close_after_agy_turn(
                            &latest_snap, holder, false,
                        ) {
                            if let Err(err) = self.finish_delegated_turn(
                                &latest_snap, holder, &agy_out.response_text, &turn_file_changes,
                            ) {
                                self.report_turn_failure(task_id, "agy.turn_failed", &err);
                            }
                        }
                        return std::ops::ControlFlow::Break(());
                    }
                    Err(e) => {
                        let is_aborted = *abort_rx.borrow() || e.code == "task.aborted";
                        let err_kind = if is_aborted {
                            ha_operators::fsm::ErrorKind::Aborted
                        } else {
                            ha_operators::fsm::classify_error_kind(&e.code, &e.message)
                        };
                        if err_kind == ha_operators::fsm::ErrorKind::Aborted {
                            return std::ops::ControlFlow::Break(());
                        }
                        self.record_provider_outcome(
                            &resolved_provider_id,
                            false,
                            agy_started.elapsed().as_millis() as u64,
                            Some(&endpoint.model),
                            Some(&e.to_string()),
                        );
                        let exclude: Vec<String> = tried_providers.iter().cloned().collect();
                        let fb_candidate = self
                            .resolve_next_healthy_fallback_endpoint(&snap, &exclude)
                            .await
                            .ok()
                            .flatten()
                            .filter(|(_, fb_pid, _)| !tried_providers.contains(fb_pid));
                        match ha_operators::fsm::evaluate_turn_error_transition(
                            err_kind,
                            fb_candidate.is_some(),
                        ) {
                            ha_operators::fsm::TurnErrorDecision::Abort => {
                                return std::ops::ControlFlow::Break(());
                            }
                            ha_operators::fsm::TurnErrorDecision::Failover { .. } => {
                                let (fb_ep, fb_pid, fb_key) = fb_candidate.expect("checked Some");
                                tried_providers.insert(fb_pid.clone());
                                used_failover = true;
                                self.record_provider_failover_event(&resolved_provider_id);
                                let mut fm = BTreeMap::new();
                                fm.insert(
                                    "fromProvider".into(),
                                    Value::String(resolved_provider_id.clone()),
                                );
                                fm.insert(
                                    "fromModel".into(),
                                    Value::String(endpoint.model.clone()),
                                );
                                fm.insert("toProvider".into(), Value::String(fb_pid.clone()));
                                fm.insert("toModel".into(), Value::String(fb_ep.model.clone()));
                                fm.insert("errorKind".into(), json!(err_kind));
                                fm.insert("error".into(), Value::String(e.to_string()));
                                let _ = self.store.append(
                                    &self.store.journal_path(task_id),
                                    "provider.failover",
                                    fm,
                                );
                                endpoint = fb_ep;
                                resolved_provider_id = fb_pid;
                                resolved_key_id = fb_key;
                                return std::ops::ControlFlow::Continue(());
                            }
                            ha_operators::fsm::TurnErrorDecision::FailTerminal => {
                                let err_summary = format!(
                                    "AGY 执行失败（model={} kind={:?}）：{e}",
                                    endpoint.model, err_kind
                                );
                                self.escalate_terminal_task_failure(
                                    task_id,
                                    &snap,
                                    &holder,
                                    &resolved_provider_id,
                                    &resolved_key_id,
                                    &endpoint.model,
                                    "agy.exec_failed",
                                    &err_summary,
                                    &turn_file_changes,
                                    &tried_providers,
                                    Some(json!({ "backend": "agy", "errorKind": err_kind, "directive": snap.directive.chars().take(600).collect::<String>() })),
                                );
                                return std::ops::ControlFlow::Break(());
                            }
                        }
                    }
                }
        }.await;
        (
            flow,
            endpoint,
            resolved_provider_id,
            resolved_key_id,
            used_failover,
            tried_providers,
            turn_file_changes,
        )
    }
}
