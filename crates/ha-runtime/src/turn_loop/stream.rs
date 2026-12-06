use super::*;

impl KernelRuntime {
    pub(super) async fn run_live_turn(
        self: &Arc<Self>,
        task_id: &str,
        snap: &TaskSnapshot,
        holder: &String,
        ws_root: &PathBuf,
        abort_rx: &mut watch::Receiver<bool>,
    ) -> Result<crate::LiveTurnContext, ()> {
        let role = ConsoleAgentRole::from_agent_key(&holder);
        let allowed = snap
            .subagent_role
            .and_then(ha_config::read_only_subagent_tools)
            .unwrap_or_else(|| default_allowed_tools(role));
        let is_reviewer_subagent = snap.subagent_role == Some(ha_types::SubagentRole::Reviewer);
        let tools: Vec<ToolDefinition> = core_tool_definitions_for_role(role)
            .into_iter()
            .filter(|t| allowed.contains(&t.name.as_str()))
            // Standard Framework Flow: read-only independent Reviewer subagents return verdicts
            // directly to their parent via `turn.end` and NEVER receive approval/ask tools.
            .filter(|t| {
                !is_reviewer_subagent
                    || !matches!(
                        t.name.as_str(),
                        "ask.agent" | "ask.user" | "permission.request"
                    )
            })
            .collect();

        let (mut messages, journal_len_at_start) =
            self.assemble_turn_context(task_id, snap, holder, role);

        // Honor task-level exponential error backoff before hitting providers again
        // (prevents back-to-back retry storms when child escalations or patrol wakeups re-enqueue a failing task).
        if let Some((err_count, wait_dur)) = self.remaining_task_error_backoff(task_id) {
            let mut bm = BTreeMap::new();
            bm.insert("attempt".into(), Value::from(err_count as u64));
            bm.insert("delayMs".into(), Value::from(wait_dur.as_millis() as u64));
            bm.insert(
                "error".into(),
                Value::String("consecutive_error_backoff".into()),
            );
            let _ = self
                .store
                .append(&self.store.journal_path(task_id), "task.retry", bm);
            let aborted_during_backoff = tokio::select! {
                biased;
                _ = abort_rx.changed() => *abort_rx.borrow(),
                _ = tokio::time::sleep(wait_dur) => false,
            };
            if aborted_during_backoff {
                if let Some(rebuilt) = self.store.rebuild_task_snapshot(task_id) {
                    self.write_state()
                        .tasks
                        .insert(task_id.to_string(), rebuilt);
                }
                {
                    let mut st = self.write_state();
                    st.active.remove(task_id);
                    st.abort_txs.remove(task_id);
                }
                self.broadcast_update("task.updated", json!({ "taskId": task_id }));
                return Err(());
            }
        }

        let is_ceo_emergency_pool =
            ha_types::ConsoleAgentRole::from_agent_key(&holder) == ha_types::ConsoleAgentRole::Ceo;
        let mut used_failover = false;
        let mut tried_providers: std::collections::HashSet<String> =
            std::collections::HashSet::new();
        let endpoint_opt = match self.resolve_live_endpoint_with_meta_for_task(&snap).await {
            Ok(ep_meta) => {
                if self.is_provider_circuit_open(&ep_meta.1) {
                    tried_providers.insert(ep_meta.1.clone());
                    let exclude: Vec<String> = tried_providers.iter().cloned().collect();
                    if let Ok(Some(fb_meta)) = self
                        .resolve_next_healthy_fallback_endpoint(&snap, &exclude)
                        .await
                    {
                        used_failover = true;
                        tried_providers.insert(fb_meta.1.clone());
                        self.record_provider_failover_event(&ep_meta.1);
                        let mut fm = BTreeMap::new();
                        fm.insert(
                            "reason".into(),
                            Value::String("circuit_open_preflight".into()),
                        );
                        fm.insert("fromProvider".into(), Value::String(ep_meta.1.clone()));
                        fm.insert("fallbackProvider".into(), Value::String(fb_meta.1.clone()));
                        fm.insert(
                            "fallbackModel".into(),
                            Value::String(fb_meta.0.model.clone()),
                        );
                        let _ = self.store.append(
                            &self.store.journal_path(task_id),
                            "provider.failover",
                            fm,
                        );
                        Some(fb_meta)
                    } else {
                        Some(ep_meta)
                    }
                } else {
                    tried_providers.insert(ep_meta.1.clone());
                    Some(ep_meta)
                }
            }
            Err(err_msg) => {
                if let Ok(Some(fb_meta)) = self
                    .resolve_next_fallback_endpoint_with_meta_for_task(&snap, &mut tried_providers)
                    .await
                {
                    used_failover = true;
                    tried_providers.insert(fb_meta.1.clone());
                    let mut fm = BTreeMap::new();
                    fm.insert("reason".into(), Value::String(err_msg));
                    fm.insert("fallbackProvider".into(), Value::String(fb_meta.1.clone()));
                    fm.insert(
                        "fallbackModel".into(),
                        Value::String(fb_meta.0.model.clone()),
                    );
                    let _ = self.store.append(
                        &self.store.journal_path(task_id),
                        "provider.failover",
                        fm,
                    );
                    Some(fb_meta)
                } else {
                    let fail_summary = format!(
                        "任务「{}」因 Provider 解析失败而终止：{err_msg}",
                        snap.title
                    );
                    self.escalate_terminal_task_failure(
                        task_id,
                        &snap,
                        &holder,
                        snap.provider_id.as_deref().unwrap_or("default"),
                        "no-key",
                        "",
                        "provider.resolve_failed",
                        &fail_summary,
                        &[],
                        &tried_providers,
                        None,
                    );
                    None
                }
            }
        };
        let Some((mut endpoint, mut resolved_provider_id, mut resolved_key_id)) = endpoint_opt
        else {
            // Fall through to unified post-turn snapshot rebuild and active-lease cleanup below.
            if let Some(rebuilt) = self.store.rebuild_task_snapshot(task_id) {
                self.write_state()
                    .tasks
                    .insert(task_id.to_string(), rebuilt);
            }
            {
                let mut st = self.write_state();
                st.active.remove(task_id);
                st.abort_txs.remove(task_id);
            }
            self.broadcast_update("task.updated", json!({ "taskId": task_id }));
            return Err(());
        };

        let cache_key = Some(ha_operators::context_op::build_prompt_cache_key(
            snap.project_id.as_deref(),
            role,
            snap.subagent_role,
            "turn",
        ));
        let session_id = Some(format!("ha-task-{task_id}"));
        let debug_path = self.agent_debug_trace_path(&holder);
        let mut turn_file_changes: Vec<FileChangeRecord> = Vec::new();
        let mut turn_tool_trace: Vec<String> = Vec::new();
        let mut step_index: usize = 0;
        let mut last_clock_at = std::time::Instant::now();
        let mut empty_nudge_count: u8 = 0;
        let mut authority_nudge_count: u8 = 0;
        let mut live_compactions: u8 = 0;
        let mut last_failed_tool: Option<String> = None;
        let mut consecutive_tool_failures: u8 = 0;

        loop {
            if *abort_rx.borrow() {
                break;
            }
            // Managed AGY CLI Execution Branch (`base_url = "agy://<prompt_mode>?effort=<effort>"`):
            // Reuses the task's persisted `--conversation` ID with incremental user input so
            // AGY prompt KV caches stay warm across turns, rotating cleanly at the token limit.
            if let Some((agy_prompt_mode, agy_effort)) =
                crate::agy_backend::parse_agy_endpoint_marker(&endpoint.base_url)
            {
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
                                let _ = ha_operators::task_ops::task_close_op(
                                    &self.store,
                                    task_id,
                                    &holder,
                                    &[],
                                    "succeeded",
                                    Some(&agy_out.response_text),
                                );
                            }
                        }
                        break;
                    }
                    Err(e) => {
                        if *abort_rx.borrow() || e.code == "task.aborted" {
                            break;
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
                                continue;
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
                        break;
                    }
                }
            }
            step_index += 1;
            const MAX_TURN_STEPS: usize = 80;
            if step_index > MAX_TURN_STEPS {
                let loop_err = format!(
                    "任务「{}」单轮步数已达到安全熔断上限（{} 步），为防止死循环已自动终止并上报派发方。",
                    snap.title, MAX_TURN_STEPS
                );
                self.escalate_terminal_task_failure(
                    task_id,
                    &snap,
                    &holder,
                    &resolved_provider_id,
                    &resolved_key_id,
                    &endpoint.model,
                    "runtime.max_steps_exceeded",
                    &loop_err,
                    &turn_file_changes,
                    &tried_providers,
                    None,
                );
                break;
            }
            if step_index > 1 && last_clock_at.elapsed().as_secs() >= 600 {
                let step_iso =
                    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
                let anchor = ha_operators::context_op::build_step_clock_anchor(
                    snap.turn_count + 1,
                    step_index,
                    &step_iso,
                    Some(last_clock_at.elapsed().as_secs()),
                );
                messages.push(ModelMessage {
                    role: MessageRole::User,
                    content: anchor,
                    images: Vec::new(),
                    tool_calls: Vec::new(),
                    tool_call_id: None,
                });
                last_clock_at = std::time::Instant::now();
            }

            (messages, live_compactions) = self
                .compact_turn_context(
                    task_id,
                    snap,
                    &endpoint,
                    &tools,
                    &cache_key,
                    &session_id,
                    messages,
                    live_compactions,
                )
                .await;
            let req = ModelRequest {
                endpoint: endpoint.clone(),
                messages: messages.clone(),
                tools: tools.clone(),
                stream: true,
                cache_key: cache_key.clone(),
                session_id: session_id.clone(),
            };
            let client = self.client.clone();
            // Non-retryable errors (e.g. 400/401/403) halt immediately in `run_with_retry` and trigger
            // instant backup-provider failover. For transient errors (429/502/503/504), retry primary
            // up to 3 times before failing over to backup; once on backup (or no backup), retry up to 10 times.
            let transient_retry_limit = if !used_failover { 3 } else { 10 };
            let retry_fut = run_with_retry(
                transient_retry_limit,
                2_000,
                |_| {
                    let c = client.clone();
                    let r = req.clone();
                    async move {
                        let attempt_started = std::time::Instant::now();
                        let mut first_token_ms: Option<u64> = None;
                        let mut text = String::new();
                        let mut calls: Vec<ToolCall> = Vec::new();
                        let mut usage: Option<ModelUsage> = None;
                        let mut err_opt: Option<RetryError> = None;
                        invoke_model_codec(&c, &r, |evt| match evt {
                            ModelEvent::FirstToken
                            | ModelEvent::TextDelta { .. }
                            | ModelEvent::ToolCall { .. } => {
                                if first_token_ms.is_none() {
                                    first_token_ms =
                                        Some(attempt_started.elapsed().as_millis() as u64);
                                }
                            }
                            ModelEvent::Completed {
                                text: t,
                                tool_calls,
                                usage: u,
                            } => {
                                if first_token_ms.is_none() {
                                    first_token_ms =
                                        Some(attempt_started.elapsed().as_millis() as u64);
                                }
                                text = t;
                                calls = tool_calls;
                                usage = u;
                            }
                            ModelEvent::Error {
                                code,
                                message,
                                retryable,
                            } => {
                                err_opt = Some(RetryError {
                                    code,
                                    message,
                                    retryable,
                                });
                            }
                        })
                        .await;
                        let attempt_duration_ms = attempt_started.elapsed().as_millis() as u64;
                        if let Some(e) = err_opt {
                            Err(e)
                        } else {
                            Ok((text, calls, usage, attempt_duration_ms, first_token_ms))
                        }
                    }
                },
                |attempt, delay_ms, err| {
                    let mut rm = BTreeMap::new();
                    rm.insert("attempt".into(), Value::from(attempt as u64));
                    rm.insert("delayMs".into(), Value::from(delay_ms));
                    rm.insert("error".into(), Value::String(err.message.clone()));
                    let _ = self
                        .store
                        .append(&self.store.journal_path(task_id), "task.retry", rm);
                },
            );
            let call_started = std::time::Instant::now();
            let res = tokio::select! {
                _ = abort_rx.changed() => {
                    if *abort_rx.borrow() {
                        break;
                    }
                    continue;
                }
                r = retry_fut => r,
            };
            let call_latency_ms = call_started.elapsed().as_millis() as u64;
            let (stat_agent_cat, stat_work_role) =
                crate::stats::classify_task_agent_and_role(&holder, &snap);
            let stat_project_id = ha_types::project_id_from_agent_key(&holder).to_string();

            match res {
                Ok((text, tool_calls, usage, model_duration_ms, first_token_ms)) => {
                    self.clear_task_error_backoff(task_id);
                    let now_utc = chrono::Utc::now();
                    let u_in = usage.as_ref().and_then(|u| u.input_tokens).unwrap_or(0);
                    let u_out = usage.as_ref().and_then(|u| u.output_tokens).unwrap_or(0);
                    let u_cached = usage
                        .as_ref()
                        .and_then(|u| u.cached_input_tokens)
                        .unwrap_or(0);
                    let u_tot = usage
                        .as_ref()
                        .and_then(|u| u.total_tokens)
                        .unwrap_or(u_in + u_out);
                    let round_model_timing = ha_operators::stats_op::compute_round_model_timing(
                        &endpoint.model,
                        &text,
                        &tool_calls,
                        usage.as_ref(),
                        model_duration_ms,
                        first_token_ms,
                    );
                    self.record_model_usage(&ha_operators::stats_op::UsageLedgerRecord {
                        ts: now_utc.to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
                        ts_ms: now_utc.timestamp_millis(),
                        provider_id: resolved_provider_id.clone(),
                        key_id: resolved_key_id.clone(),
                        model: endpoint.model.clone(),
                        project_id: stat_project_id.clone(),
                        agent_key: holder.clone(),
                        agent_category: stat_agent_cat.to_string(),
                        work_role: stat_work_role.to_string(),
                        task_id: Some(task_id.to_string()),
                        ok: true,
                        error_code: None,
                        input_tokens: u_in,
                        output_tokens: u_out,
                        cached_input_tokens: u_cached,
                        total_tokens: u_tot,
                        latency_ms: call_latency_ms,
                    });
                    if self.save_success_logs_enabled() {
                        let req_id = self.next_hierarchical_request_id(
                            &holder,
                            snap.ticket_id.as_deref().or(Some(task_id)),
                        );
                        let cache_hit = usage.as_ref().and_then(|u| {
                            match (u.input_tokens, u.cached_input_tokens) {
                                (Some(i), Some(c)) if i > 0 => {
                                    Some(((c as f64 / i as f64) * 1000.0).round() / 10.0)
                                }
                                _ => None,
                            }
                        });
                        let mut dbg_data = BTreeMap::new();
                        dbg_data.insert("requestId".into(), Value::String(req_id));
                        dbg_data.insert("taskId".into(), Value::String(task_id.to_string()));
                        dbg_data.insert("agentKey".into(), Value::String(holder.clone()));
                        dbg_data.insert("phase".into(), Value::String("execution".into()));
                        dbg_data.insert("model".into(), Value::String(endpoint.model.clone()));
                        dbg_data.insert(
                            "request".into(),
                            json!({ "messages": messages, "tools": tools }),
                        );
                        dbg_data.insert(
                            "response".into(),
                            json!({ "text": text, "toolCalls": tool_calls, "usage": usage, "cacheHitRate": cache_hit, "timing": round_model_timing }),
                        );
                        let _ = self.store.append(&debug_path, "debug.exchange", dbg_data);
                    }

                    if !text.is_empty() {
                        let mut tm = BTreeMap::new();
                        tm.insert("text".into(), Value::String(text.clone()));
                        tm.insert("modelTiming".into(), round_model_timing.clone());
                        let _ =
                            self.store
                                .append(&self.store.journal_path(task_id), "model.text", tm);
                    }

                    if tool_calls.is_empty() && text.trim().is_empty() {
                        const MAX_EMPTY_RETRIES: u8 = 5;
                        // If primary provider repeatedly returns empty responses (>=2), immediately fail over
                        // to the backup provider instead of wasting retries on a broken primary.
                        if empty_nudge_count >= 2
                            && (!used_failover
                                || (is_ceo_emergency_pool && tried_providers.len() < 16))
                        {
                            if let Ok(Some((fb_ep, fb_pid, fb_key))) = self
                                .resolve_next_fallback_endpoint_with_meta_for_task(
                                    &snap,
                                    &mut tried_providers,
                                )
                                .await
                            {
                                if tried_providers.insert(fb_pid.clone()) {
                                    used_failover = true;
                                    empty_nudge_count = 0;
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
                                    fm.insert(
                                        "error".into(),
                                        Value::String("consecutive_empty_responses".into()),
                                    );
                                    let _ = self.store.append(
                                        &self.store.journal_path(task_id),
                                        "provider.failover",
                                        fm,
                                    );
                                    endpoint = fb_ep;
                                    resolved_provider_id = fb_pid;
                                    resolved_key_id = fb_key;
                                    continue;
                                }
                            }
                        }
                        if empty_nudge_count < MAX_EMPTY_RETRIES {
                            empty_nudge_count += 1;
                            let delay_secs = match empty_nudge_count {
                                1 => 1,
                                2 => 2,
                                3 => 4,
                                4 => 6,
                                _ => 8,
                            };
                            let mut rm = BTreeMap::new();
                            rm.insert("attempt".into(), Value::from(empty_nudge_count as u64));
                            rm.insert("delaySecs".into(), Value::from(delay_secs));
                            rm.insert(
                                "reason".into(),
                                Value::String("upstream_empty_response".into()),
                            );
                            let _ = self.store.append(
                                &self.store.journal_path(task_id),
                                "task.empty_response_retry",
                                rm,
                            );
                            tokio::select! {
                                _ = abort_rx.changed() => {
                                    if *abort_rx.borrow() {
                                        break;
                                    }
                                }
                                _ = tokio::time::sleep(std::time::Duration::from_secs(delay_secs)) => {}
                            }
                            // Do NOT push an empty assistant message into `messages`, as empty assistant turns
                            // cause upstream models to keep repeating empty responses.
                            if empty_nudge_count == 1 || empty_nudge_count == 3 {
                                let nudge_text = "你上一轮返回了空响应（无正文且无工具调用），严禁在未完成目标时静默停止。请立即继续调用工具完成本轮任务，或调用 turn.end / task.close / ask.user 合法收口。".to_string();
                                messages.push(ModelMessage {
                                    role: MessageRole::User,
                                    content: nudge_text,
                                    images: Vec::new(),
                                    tool_calls: Vec::new(),
                                    tool_call_id: None,
                                });
                            }
                            continue;
                        }
                        let empty_err = format!(
                            "上游模型连续 {} 次返回空响应（无正文且无工具调用），任务未完成且拒绝伪装成功收口（已执行 {} 次工具调用）。",
                            MAX_EMPTY_RETRIES,
                            turn_tool_trace.len()
                        );
                        self.escalate_terminal_task_failure(
                            task_id,
                            &snap,
                            &holder,
                            &resolved_provider_id,
                            &resolved_key_id,
                            &endpoint.model,
                            "UPSTREAM_EMPTY_RESPONSE",
                            &empty_err,
                            &turn_file_changes,
                            &tried_providers,
                            Some(json!({
                                "messageCount": messages.len(),
                                "toolNames": tools.iter().map(|t| t.name.clone()).collect::<Vec<_>>(),
                                "stepIndex": step_index,
                            })),
                        );
                        break;
                    }
                    // Keep live-turn `messages` strictly append-only (matching DSH's KV-cache
                    // discipline): do not mutate or prune earlier messages mid-turn.
                    messages.push(ModelMessage {
                        role: MessageRole::Assistant,
                        content: text.clone(),
                        images: Vec::new(),
                        tool_calls: tool_calls.clone(),
                        tool_call_id: None,
                    });
                    if tool_calls.is_empty() {
                        let has_agent_creator = snap
                            .creator_id
                            .as_deref()
                            .map(|c| !c.trim().is_empty() && c != holder && c != "user")
                            .unwrap_or(false);
                        let is_already_closed = self
                            .get_task(task_id)
                            .map(|t| t.snapshot.stage == Some(ha_types::TaskStage::Closed))
                            .unwrap_or(false);
                        let is_non_explicit_worker = matches!(
                            ConsoleAgentRole::from_agent_key(&holder),
                            ConsoleAgentRole::Implicit
                        );
                        // Strict No-Wait / No-Silent-Stop Law for Non-Explicit Agents (Implicit & Sub-Agents):
                        // They may ONLY pause inference when they have an active anchor guaranteed to wake them:
                        // either in-flight delegated children (`has_inflight_delegations`) OR an active built-in
                        // timer (`has_pending_timer`). Otherwise every turn MUST pass work down or report upward.
                        if is_non_explicit_worker
                            && !is_already_closed
                            && !self.has_inflight_delegations(task_id)
                            && !self.has_pending_timer(task_id)
                        {
                            if authority_nudge_count < 2 {
                                authority_nudge_count += 1;
                                let nudge_text = "严禁静默停机或原地等待：非显式 Agent / Sub-Agent 遇到任何情况只能「往下传」或「往上传」，不能纯文本停下来！请立即调用合同工具：1) 继续拆派子单用 task.create；2) 已完成用 turn.end(outcome=\"succeeded\", summary=\"<必填结果与证据>\") 交还派发者；3) 遇阻塞/需补充信息用 ask.agent(question=\"<阻塞原因与需补充信息>\") 或 permission.request(reason=\"<阻塞原因>\") 向上游派发者提交问题报告。".to_string();
                                messages.push(ModelMessage {
                                    role: MessageRole::User,
                                    content: nudge_text,
                                    images: Vec::new(),
                                    tool_calls: Vec::new(),
                                    tool_call_id: None,
                                });
                                continue;
                            }
                            let issue_report = if !text.trim().is_empty() {
                                format!(
                                    "执行方未调用停机合同工具已强制上报派发者处理：{}",
                                    text.trim()
                                )
                            } else {
                                "执行方未调用停机合同工具且无输出，已强制上报派发者介入处理。"
                                    .to_string()
                            };
                            let _ = self.escalate_task_blocked(
                                task_id,
                                ha_types::ApprovalKind::Permission,
                                &issue_report,
                                &holder,
                            );
                            break;
                        }
                        if !has_agent_creator
                            && !is_already_closed
                            && !self.has_inflight_delegations(task_id)
                        {
                            if authority_nudge_count < 2 {
                                authority_nudge_count += 1;
                                let nudge_text = "执行权守恒约束：当前任务尚未关闭且没有任何在途子任务或接收方，执行权仍在你手中，你不能仅靠纯文本停下来。请立即选择合法出口之一：1) 调用 task.create / task.handoff 移交执行权；2) 若需用户确认/验收/授权，调用 ask.user(question, options=[...]) 移交执行权给用户；3) 若已完全收口无需确认，调用 task.close 正式关闭任务。".to_string();
                                messages.push(ModelMessage {
                                    role: MessageRole::User,
                                    content: nudge_text,
                                    images: Vec::new(),
                                    tool_calls: Vec::new(),
                                    tool_call_id: None,
                                });
                                continue;
                            }
                            // Escape hatch after 2 nudges: transfer authority cleanly to user with clickable options
                            let fallback_q = if !text.trim().is_empty() {
                                format!("{}\n\n请确认是否验收关闭或指示下一步：", text.trim())
                            } else {
                                "任务已执行完毕但尚未正式收口，请确认下一步：".to_string()
                            };
                            let _ = self.escalate_task_blocked_with_options(
                                task_id,
                                ha_types::ApprovalKind::Feedback,
                                &fallback_q,
                                &["确认验收并关闭".to_string(), "需要补充修改".to_string()],
                                &holder,
                            );
                            break;
                        }
                        let process_text = if turn_tool_trace.is_empty() {
                            "直接模型推理并输出结论".to_string()
                        } else {
                            format!(
                                "执行 {} 次工具调用：{}",
                                turn_tool_trace.len(),
                                turn_tool_trace
                                    .iter()
                                    .take(10)
                                    .cloned()
                                    .collect::<Vec<_>>()
                                    .join(" → ")
                            )
                        };
                        let final_text = text.clone();
                        let summary: String = final_text.chars().take(240).collect();
                        let _ = commit_checkpoint(
                            &self.store,
                            task_id,
                            CommitCheckpointInput {
                                outcome: "succeeded".into(),
                                summary: summary.clone(),
                                turn_count: snap.turn_count + 1,
                                compressed: Some(CompressedCheckpoint {
                                    summary: summary.clone(),
                                    purpose: Some(snap.title.clone()),
                                    process: Some(process_text),
                                    result: Some(final_text.clone()),
                                    key_facts: Vec::new(),
                                    artifacts: Vec::new(),
                                    file_changes: turn_file_changes.clone(),
                                }),
                                recovery_state: None,
                            },
                        );
                        let est_tokens = messages.iter().map(|m| m.content.len() / 4).sum();
                        let _ = self.store.ensure_hierarchical_checkpoint_index(
                            task_id,
                            est_tokens,
                            self.config.context_window_tokens,
                        );
                        let _ = self.return_ownership_to_creator(
                            task_id,
                            &snap,
                            &holder,
                            "succeeded",
                            None,
                            &summary,
                        );
                        // Strict Issuer-Only User Display Law: ONLY Explicit / CEO agents
                        // present final text directly as "assistant" to the user. Non-explicit
                        // agents (Implicit / Sub-agents) return `summary` to their issuer via
                        // `return_ownership_to_creator` and NEVER impersonate "assistant" in
                        // the Explicit/CEO user chat.
                        if matches!(
                            ConsoleAgentRole::from_agent_key(&holder),
                            ConsoleAgentRole::Ceo | ConsoleAgentRole::Explicit
                        ) {
                            self.append_chat(
                                "assistant",
                                &final_text,
                                Some(&holder),
                                Some(task_id),
                                &[],
                            );
                        }
                        break;
                    }
                    let turn_ended;
                    (
                        turn_ended,
                        messages,
                        turn_file_changes,
                        turn_tool_trace,
                        last_failed_tool,
                        consecutive_tool_failures,
                    ) = self
                        .execute_turn_tools(
                            task_id,
                            snap,
                            holder,
                            role,
                            ws_root,
                            allowed,
                            is_reviewer_subagent,
                            tool_calls,
                            &round_model_timing,
                            abort_rx,
                            messages,
                            turn_file_changes,
                            turn_tool_trace,
                            last_failed_tool,
                            consecutive_tool_failures,
                        )
                        .await;
                    if turn_ended {
                        break;
                    }
                }
                Err(err) => {
                    self.record_provider_outcome(
                        &resolved_provider_id,
                        false,
                        0,
                        Some(&endpoint.model),
                        Some(&err.message),
                    );
                    let exclude: Vec<String> = tried_providers.iter().cloned().collect();
                    if let Ok(Some((fb_ep, fb_pid, fb_key))) = self
                        .resolve_next_healthy_fallback_endpoint(&snap, &exclude)
                        .await
                    {
                        if tried_providers.insert(fb_pid.clone()) {
                            self.record_provider_failover_event(&resolved_provider_id);
                            let now_utc = chrono::Utc::now();
                            let _ = ha_operators::error_sample_op::save_error_sample(
                                &self.config.data_root,
                                ha_operators::error_sample_op::ErrorSampleRecord {
                                    sample_id: format!(
                                        "err-{}-{}",
                                        now_utc.timestamp_millis(),
                                        &uuid::Uuid::new_v4().simple().to_string()[..6]
                                    ),
                                    ts: now_utc.to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
                                    ts_ms: now_utc.timestamp_millis(),
                                    phase: "execution.failover".into(),
                                    code: err.code.clone(),
                                    message: err.message.clone(),
                                    retryable: err.retryable,
                                    provider_id: resolved_provider_id.clone(),
                                    key_id: resolved_key_id.clone(),
                                    model: endpoint.model.clone(),
                                    task_id: Some(task_id.to_string()),
                                    agent_key: Some(holder.clone()),
                                    project_id: Some(stat_project_id.clone()),
                                    tried_providers: tried_providers.iter().cloned().collect(),
                                    request_context: Some(json!({
                                        "messageCount": messages.len(),
                                        "toolNames": tools.iter().map(|t| t.name.clone()).collect::<Vec<_>>(),
                                        "stepIndex": step_index,
                                        "baseUrl": endpoint.base_url,
                                    })),
                                    raw_response_tail: Vec::new(),
                                },
                            );
                            self.record_model_usage(&ha_operators::stats_op::UsageLedgerRecord {
                                ts: now_utc.to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
                                ts_ms: now_utc.timestamp_millis(),
                                provider_id: resolved_provider_id.clone(),
                                key_id: resolved_key_id.clone(),
                                model: endpoint.model.clone(),
                                project_id: stat_project_id.clone(),
                                agent_key: holder.clone(),
                                agent_category: stat_agent_cat.to_string(),
                                work_role: stat_work_role.to_string(),
                                task_id: Some(task_id.to_string()),
                                ok: false,
                                error_code: Some(err.code.clone()),
                                input_tokens: 0,
                                output_tokens: 0,
                                cached_input_tokens: 0,
                                total_tokens: 0,
                                latency_ms: call_latency_ms,
                            });
                            used_failover = true;
                            let mut fm = BTreeMap::new();
                            fm.insert(
                                "fromProvider".into(),
                                Value::String(resolved_provider_id.clone()),
                            );
                            fm.insert("fromModel".into(), Value::String(endpoint.model.clone()));
                            fm.insert("toProvider".into(), Value::String(fb_pid.clone()));
                            fm.insert("toModel".into(), Value::String(fb_ep.model.clone()));
                            fm.insert("error".into(), Value::String(err.message.clone()));
                            let _ = self.store.append(
                                &self.store.journal_path(task_id),
                                "provider.failover",
                                fm,
                            );
                            endpoint = fb_ep;
                            resolved_provider_id = fb_pid;
                            resolved_key_id = fb_key;
                            let failover_wait = std::time::Duration::from_secs(2);
                            tokio::select! {
                                biased;
                                _ = abort_rx.changed() => {
                                    if *abort_rx.borrow() {
                                        break;
                                    }
                                }
                                _ = tokio::time::sleep(failover_wait) => {}
                            }
                            continue;
                        }
                    }
                    let err_summary = format!(
                        "Provider 执行失败（provider={} model={} code={}）：{}",
                        resolved_provider_id, endpoint.model, err.code, err.message
                    );
                    let now_utc = chrono::Utc::now();
                    self.record_model_usage(&ha_operators::stats_op::UsageLedgerRecord {
                        ts: now_utc.to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
                        ts_ms: now_utc.timestamp_millis(),
                        provider_id: resolved_provider_id.clone(),
                        key_id: resolved_key_id.clone(),
                        model: endpoint.model.clone(),
                        project_id: stat_project_id.clone(),
                        agent_key: holder.clone(),
                        agent_category: stat_agent_cat.to_string(),
                        work_role: stat_work_role.to_string(),
                        task_id: Some(task_id.to_string()),
                        ok: false,
                        error_code: Some(err.code.clone()),
                        input_tokens: 0,
                        output_tokens: 0,
                        cached_input_tokens: 0,
                        total_tokens: 0,
                        latency_ms: call_latency_ms,
                    });
                    self.escalate_terminal_task_failure(
                        task_id,
                        &snap,
                        &holder,
                        &resolved_provider_id,
                        &resolved_key_id,
                        &endpoint.model,
                        &err.code,
                        &err_summary,
                        &turn_file_changes,
                        &tried_providers,
                        Some(json!({
                            "messageCount": messages.len(),
                            "toolNames": tools.iter().map(|t| t.name.clone()).collect::<Vec<_>>(),
                            "stepIndex": step_index,
                            "baseUrl": endpoint.base_url,
                        })),
                    );
                    break;
                }
            }
        }
        Ok(crate::LiveTurnContext {
            holder: holder.clone(),
            role,
            workspace_cwd: snap.workspace_cwd.clone(),
            checkpoint_count: snap.checkpoints.len(),
            seen_journal_len: journal_len_at_start,
            messages,
        })
    }

    /// Generates a strictly sequential, hierarchical, monotonically increasing request ID
    /// for the immutable bottom-layer debug ledger:
    /// `<projectId>.<role>.<sessionOrTicket>.req-<0001..>`
    pub fn next_hierarchical_request_id(
        &self,
        agent_key: &str,
        ticket_or_session: Option<&str>,
    ) -> String {
        let proj = ha_types::project_id_from_agent_key(agent_key);
        let proj_seg = if proj.is_empty() {
            ha_types::DEFAULT_GLOBAL_PROJECT_ID
        } else {
            proj
        };
        let role_seg = match ConsoleAgentRole::from_agent_key(agent_key) {
            ConsoleAgentRole::Ceo => "ceo",
            ConsoleAgentRole::Explicit => "explicit",
            ConsoleAgentRole::Implicit => "implicit",
            ConsoleAgentRole::Memory => "memory",
        };
        let session_seg = ticket_or_session
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("s0");
        let trace_path = self.agent_debug_trace_path(agent_key);
        let req_seq = self.store.next_seq_for_path(&trace_path);
        format!("{proj_seg}.{role_seg}.{session_seg}.req-{:04}", req_seq)
    }

    pub fn agent_debug_trace_path(&self, agent_key: &str) -> PathBuf {
        let safe: String = agent_key
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || matches!(c, '_' | '-') {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        self.config
            .data_root
            .join("debug")
            .join(format!("{safe}.trace.jsonl"))
    }
}
