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
                let agy_exec_res = ha_operators::retry_op::run_with_retry_cancelable(
                    10,
                    1_500,
                    Some(abort_rx.clone()),
                    |_attempt| {
                        let rt = Arc::clone(self);
                        let tid = task_id.to_string();
                        let snap_c = snap.clone();
                        let holder_c = holder.clone();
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
                        if !agy_out.file_changes.is_empty() {
                            turn_file_changes.extend(agy_out.file_changes.clone());
                        }
                        let now_utc = chrono::Utc::now();
                        let (agy_agent_cat, agy_work_role) =
                            crate::stats::classify_task_agent_and_role(&holder, &snap);
                        let agy_project_id =
                            ha_types::project_id_from_agent_key(&holder).to_string();
                        self.record_model_usage(&ha_operators::stats_op::UsageLedgerRecord {
                            ts: now_utc.to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
                            ts_ms: now_utc.timestamp_millis(),
                            provider_id: resolved_provider_id.clone(),
                            key_id: "agy-cli".to_string(),
                            model: agy_out.effective_model.clone(),
                            project_id: agy_project_id,
                            agent_key: holder.clone(),
                            agent_category: agy_agent_cat.to_string(),
                            work_role: agy_work_role.to_string(),
                            task_id: Some(task_id.to_string()),
                            ok: true,
                            error_code: None,
                            input_tokens: agy_out.usage.input_tokens,
                            output_tokens: agy_out.usage.output_tokens,
                            cached_input_tokens: agy_out.usage.cached_input_tokens,
                            total_tokens: agy_out.usage.total_tokens,
                            latency_ms: agy_out.latency_ms,
                        });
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
                            let is_sub_or_implicit = latest_snap.parent_task_id.is_some()
                                || ConsoleAgentRole::from_agent_key(&holder)
                                    == ConsoleAgentRole::Implicit;
                            if is_sub_or_implicit {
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
                    Err(e) => {
                        if *abort_rx.borrow() || e.code == "task.aborted" {
                            return std::ops::ControlFlow::Break(());
                        }
                        self.record_provider_outcome(
                            &resolved_provider_id,
                            false,
                            0,
                            Some(&endpoint.model),
                            Some(&e.to_string()),
                        );
                        let exclude: Vec<String> = tried_providers.iter().cloned().collect();
                        if let Ok(Some((fb_ep, fb_pid, fb_key))) = self
                            .resolve_next_healthy_fallback_endpoint(&snap, &exclude)
                            .await
                        {
                            if tried_providers.insert(fb_pid.clone()) {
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
                        }
                        let err_summary = format!("AGY 执行失败（model={}）：{e}", endpoint.model);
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
                            Some(json!({ "backend": "agy", "directive": snap.directive.chars().take(600).collect::<String>() })),
                        );
                        return std::ops::ControlFlow::Break(());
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
