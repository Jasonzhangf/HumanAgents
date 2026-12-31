// @evolution:slow-bedrock
//! Owns live-turn context setup, provider selection, streaming, and failure coordination.
//! `run_live_turn` composes `backend_dispatch` and `http_sse` for backend execution.
//! Returns turn context to the parent loop; protocol decoding stays in `ha-operators`
//! and task finalization stays in the parent turn lifecycle.
use super::*;
use std::sync::Arc;

mod backend_dispatch;
mod http_sse;

/// Inputs for one non-loop single-turn model invocation.
pub struct SingleTurnOptionsInput<'a> {
    pub req: &'a ModelRequest,
    pub provider_id: &'a str,
    pub purpose: &'a str,
    pub bypass_startup_gate: bool,
    pub budget_stage: Option<ha_operators::context_op::budget::Stage>,
    pub record_health: bool,
    pub retry_budget: Option<&'a mut RetryBudget>,
    pub on_text_delta: &'a mut (dyn FnMut(&str) + Send),
}

/// Inputs for one cancellable non-loop single-turn model invocation.
pub struct SingleTurnCancellableInput<'a> {
    pub req: &'a ModelRequest,
    pub provider_id: &'a str,
    pub purpose: &'a str,
    pub bypass_startup_gate: bool,
    pub budget_stage: Option<ha_operators::context_op::budget::Stage>,
    pub record_health: bool,
    pub retry_budget: Option<&'a mut RetryBudget>,
    pub abort_rx: Option<&'a mut watch::Receiver<bool>>,
    pub on_text_delta: &'a mut (dyn FnMut(&str) + Send),
}

impl KernelRuntime {
    fn record_turn_retry(
        &self,
        task_id: &str,
        attempt: usize,
        delay_ms: u64,
        err: &RetryError,
    ) -> Result<(), RetryError> {
        let mut receipt = BTreeMap::from([
            ("attempt".to_string(), json!(attempt)),
            ("maxRetries".into(), json!(self.bedrock_tunables().turn_loop.max_transient_retries)),
            ("delayMs".into(), json!(delay_ms)),
            ("errorCode".into(), json!(err.code)),
            ("errorKind".into(), json!(ha_operators::fsm::classify_turn_error_kind(&err.code, &err.message))),
            ("error".into(), json!(err.message)),
        ]);
        let ts = match self.store.append(&self.store.journal_path(task_id), "task.retry", receipt.clone()) {
            Ok(entry) => entry.ts,
            Err(e) => {
                eprintln!(
                    "[ha-runtime][turn_loop] record_turn_retry journal append failed for {task_id} (attempt {attempt}, continuing backoff): {e}"
                );
                chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
            }
        };
        self.record_task_execution_activity(
            task_id,
            "task.retry",
            &ts,
            Some(&format!("退避重试第 {attempt} 次")),
        );
        receipt.insert("taskId".into(), json!(task_id));
        let mut payload = json!(receipt);
        self.attach_live_activity_fields(task_id, &mut payload);
        self.broadcast_update("task.retry", payload);
        Ok(())
    }

    /// Standalone single-turn gateway (e.g. `boot_graph`) with startup gate,
    /// auxiliary context budget check, default transient retries, and health recording.
    pub async fn invoke_model_single_turn(
        &self,
        req: &ModelRequest,
        provider_id: &str,
        purpose: &str,
    ) -> Result<(String, Option<ModelUsage>), RetryError> {
        let mut retries = RetryBudget::default();
        self.invoke_model_single_turn_with_options(SingleTurnOptionsInput {
            req: req,
            provider_id: provider_id,
            purpose: purpose,
            bypass_startup_gate: purpose == "intake",
            budget_stage: Some(ha_operators::context_op::budget::Stage::Auxiliary),
            record_health: true,
            retry_budget: Some(&mut retries),
            on_text_delta: &mut |_| {},
        })
        .await
    }

    async fn invoke_model_codec_once(
        client: &reqwest::Client,
        req: &ModelRequest,
        on_text_delta: &mut (dyn FnMut(&str) + Send),
    ) -> Result<(String, Option<ModelUsage>), RetryError> {
        use ha_operators::subjects::s5_stream_step_adjudicator::{
            s5_stream_attempt_adjudicator, StreamAttemptEventFold, StreamAttemptSettlementContext,
            StreamAttemptSettlementOutcome, StreamAttemptSettlementRequest,
        };
        use pipeline_runtime::ontology::CompositeChip;

        let started = std::time::Instant::now();
        let mut fold = StreamAttemptEventFold::default();
        invoke_model_codec(client, req, |evt| {
            if let ModelEvent::TextDelta { delta } = &evt {
                on_text_delta(delta);
            }
            fold.observe(evt, started.elapsed().as_millis() as u64);
        })
        .await;
        let duration_ms = started.elapsed().as_millis() as u64;
        let settled = s5_stream_attempt_adjudicator().run(
            &StreamAttemptSettlementContext { fold: &fold },
            StreamAttemptSettlementRequest { duration_ms },
        );
        match settled {
            Ok(StreamAttemptSettlementOutcome::Settled { text, usage, .. }) => Ok((text, usage)),
            Ok(StreamAttemptSettlementOutcome::Failed {
                code,
                message,
                retryable,
            }) => Err(RetryError {
                code,
                message,
                retryable,
            }),
            Err(chip_err) => Err(RetryError {
                code: "stream.adjudicator".into(),
                message: chip_err,
                retryable: false,
            }),
        }
    }

    /// Unified non-loop model gateway on `KernelRuntime` supporting cancellation.
    /// All standalone/single-turn model calls (`boot_graph`, `intake`, `codex_oauth` probe)
    /// route here so startup gate, transport dispatch (`agy://` vs HTTP), budget enforcement,
    /// SSE/delta accumulation, retry budget, and `provider_health` recording share one owner.
    pub async fn invoke_model_single_turn_with_options(
        &self,
        input: SingleTurnOptionsInput<'_>,
    ) -> Result<(String, Option<ModelUsage>), RetryError> {
        let SingleTurnOptionsInput {
            req,
            provider_id,
            purpose,
            bypass_startup_gate,
            budget_stage,
            record_health,
            retry_budget,
            on_text_delta,
        } = input;
        self.invoke_model_single_turn_cancellable(SingleTurnCancellableInput {
            req,
            provider_id,
            purpose,
            bypass_startup_gate,
            budget_stage,
            record_health,
            retry_budget,
            abort_rx: None,
            on_text_delta,
        })
        .await
    }

    pub async fn invoke_model_single_turn_cancellable(
        &self,
        input: SingleTurnCancellableInput<'_>,
    ) -> Result<(String, Option<ModelUsage>), RetryError> {
        let SingleTurnCancellableInput {
            req,
            provider_id,
            purpose,
            bypass_startup_gate,
            budget_stage,
            record_health,
            retry_budget,
            abort_rx,
            on_text_delta,
        } = input;
        use ha_operators::subjects::s10_provider_routing::{
            resolve_single_turn_transport, SingleTurnTransportRoute,
        };

        if abort_rx.as_deref().is_some_and(|rx| *rx.borrow()) {
            return Err(RetryError {
                code: "task.aborted".into(),
                message: "请求已取消".into(),
                retryable: false,
            });
        }
        if !bypass_startup_gate && self.get_startup_inference_gate().paused {
            return Err(RetryError {
                code: "startup_gate_paused".into(),
                message: "启动风暴保护门禁已暂停推理".into(),
                retryable: false,
            });
        }
        if let Some(stage) = budget_stage {
            use ha_operators::context_op::budget::{Action, Budget};
            let budget = Budget::new(self.config.context_window_tokens, &req.endpoint, &req.tools);
            let cost = budget.tokens(&req.messages);
            if budget.decide(stage, cost) == Action::Reject {
                return Err(RetryError {
                    code: "context.budget".into(),
                    message: format!("{purpose} 预计输入 {cost} tokens，超过可用预算 {}", budget.limit),
                    retryable: false,
                });
            }
        }
        let t0 = std::time::Instant::now();
        let res = if let Some(resolved) = self.resolve_execution_backend(&req.endpoint.base_url) {
            resolved
                .plugin
                .invoke_single_turn(
                    self,
                    req,
                    &resolved.prompt_mode,
                    resolved.effort.as_deref(),
                    abort_rx,
                    on_text_delta,
                )
                .await
        } else {
            let route = resolve_single_turn_transport(&req.endpoint.base_url).map_err(|err| {
                RetryError {
                    code: "provider.invalid_url".into(),
                    message: err,
                    retryable: false,
                }
            })?;
            match route {
                SingleTurnTransportRoute::RejectInvalidEndpoint { reason } => Err(RetryError {
                    code: "provider.invalid_url".into(),
                    message: reason,
                    retryable: false,
                }),
                SingleTurnTransportRoute::AgyCli { .. }
                | SingleTurnTransportRoute::PiCli { .. } => Err(RetryError {
                    code: "provider.plugin_not_loaded".into(),
                    message: format!(
                        "外部执行后端插件未加载（endpoint={}）",
                        req.endpoint.base_url
                    ),
                    retryable: false,
                }),
                SingleTurnTransportRoute::HttpCodec => match retry_budget {
                    Some(retries) => {
                        let client = self.client.clone();
                        let delta_sink = std::sync::Mutex::new(on_text_delta);
                        let sink_ref = &delta_sink;
                        run_with_retry_budget(
                            retries,
                            2_000,
                            abort_rx.as_ref().map(|rx| (*rx).clone()),
                            |_| {
                                let c = client.clone();
                                let r = req.clone();
                                async move {
                                    Self::invoke_model_codec_once(&c, &r, &mut |delta| {
                                        if let Ok(mut cb) = sink_ref.lock() {
                                            cb(delta);
                                        }
                                    })
                                    .await
                                }
                            },
                            |_, _, _| Ok(()),
                        )
                        .await
                    }
                    None => match abort_rx {
                        Some(rx) => {
                            tokio::select! {
                                biased;
                                _ = rx.wait_for(|v| *v) => Err(RetryError {
                                    code: "task.aborted".into(),
                                    message: "请求已取消".into(),
                                    retryable: false,
                                }),
                                out = Self::invoke_model_codec_once(&self.client, req, on_text_delta) => out,
                            }
                        }
                        None => Self::invoke_model_codec_once(&self.client, req, on_text_delta).await,
                    },
                },
            }
        };
        let elapsed_ms = t0.elapsed().as_millis() as u64;
        if record_health {
            let error = res.as_ref().err();
            if !error.is_some_and(|err| err.code == "task.aborted") {
                self.record_provider_outcome(
                    provider_id,
                    res.is_ok(),
                    elapsed_ms,
                    Some(&req.endpoint.model),
                    error.map(|err| err.message.as_str()),
                );
            }
        }
        res
    }

    pub(in crate::turn_loop) async fn run_live_turn(
        self: &Arc<Self>,
        task_id: &str,
        snap: &TaskSnapshot,
        holder: &String,
        ws_root: &PathBuf,
        carried_atomic_save: Option<crate::PendingAtomicCheckpointSave>,
        abort_rx: &mut watch::Receiver<bool>,
    ) -> Option<crate::LiveTurnContext> {
        let effective_snap = match self
            .ensure_pre_reopen_compaction_barrier(task_id, snap, carried_atomic_save, abort_rx)
            .await
        {
            Ok(s) => s,
            Err(err) => {
                if !*abort_rx.borrow() {
                    self.report_turn_failure_with_retryability(
                        task_id,
                        &err.code,
                        &err.message,
                        err.retryable,
                    );
                }
                return None;
            }
        };
        if *abort_rx.borrow() {
            return None;
        }
        let snap = &effective_snap;
        let role = ConsoleAgentRole::from_agent_key(holder);
        // Single-owner Turn Tool Policy computed ONCE at turn entry so the `tools` prefix sent
        // to upstream LLMs stays byte-stable across steps (preserving Prompt KV Cache!).
        let tool_policy = self.turn_tool_policy(role, Some(snap));

        let (mut messages, mut layout, initial_prompt) = match self.assemble_turn_context(task_id, snap, holder, role) {
            Ok(context) => context,
            Err(err) => {
                self.report_turn_failure(task_id, "context.input_source", &err.to_string());
                return None;
            }
        };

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
            if let Err(err) = self
                .store
                .append(&self.store.journal_path(task_id), "task.retry", bm)
            {
                eprintln!(
                    "[ha-runtime][turn] failed to append task.retry backoff event for {task_id}: {err}"
                );
            }
            let aborted_during_backoff = tokio::select! {
                biased;
                _ = abort_rx.changed() => *abort_rx.borrow(),
                _ = tokio::time::sleep(wait_dur) => false,
            };
            if aborted_during_backoff {
                // Return `None` so caller's unified `finalize_turn` performs snapshot rebuild,
                // active/abort_tx cleanup, and SSE broadcast in one place.
                return None;
            }
        }

        let is_ceo_emergency_pool = ha_operators::fsm::lookup_role_policy_for_key(
            holder,
            snap.policy_subagent_role(),
            snap.is_design_member(),
        )
        .can_manage_global_workspace;
        let is_design_pinned_model = snap.is_design_member();
        let used_failover;
        let mut tried_providers: std::collections::HashSet<String> =
            std::collections::HashSet::new();
        let primary_res = crate::provider_router::resolve_live_task_endpoint_via_chip(self, snap).await;
        let entry_action = {
            use ha_operators::subjects::s10_provider_routing::{
                evaluate_primary_turn_entry_policy, PrimaryTurnEntryRequest,
            };
            evaluate_primary_turn_entry_policy(PrimaryTurnEntryRequest {
                primary_resolved_ok: primary_res.is_ok(),
                is_design_pinned: is_design_pinned_model,
            })
            .map_err(|e| format!("primary turn entry policy error: {e}"))
        };
        let endpoint_opt = match (entry_action, primary_res) {
            (
                Ok(ha_operators::subjects::s10_provider_routing::PrimaryTurnEntryAction::UseResolvedPrimary),
                Ok(ep_meta),
            ) => {
                // Always enter each turn on the resolved primary provider; transient failover
                // happens strictly on actual in-turn failure and is never persisted/sticky.
                used_failover = false;
                tried_providers.insert(ep_meta.1.clone());
                Some(ep_meta)
            }
            (
                Ok(ha_operators::subjects::s10_provider_routing::PrimaryTurnEntryAction::FallbackOnPrimaryUnavailable),
                Err(err_msg),
            ) => {
                if let Ok(Some(fb_meta)) = crate::provider_router::resolve_next_fallback_via_chip(self, snap, &mut tried_providers)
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
                    if let Err(err) = self.store.append(
                        &self.store.journal_path(task_id),
                        "provider.failover",
                        fm,
                    ) {
                        eprintln!(
                            "[ha-runtime][turn] failed to append provider.failover for {task_id}: {err}"
                        );
                    }
                    Some(fb_meta)
                } else {
                    used_failover = false;
                    let fail_summary = format!(
                        "任务「{}」因 Provider 解析失败而终止：{err_msg}",
                        snap.title
                    );
                    self.escalate_terminal_task_failure(
                        (task_id, snap, holder),
                        (snap.provider_id.as_deref().unwrap_or("default"), "no-key", ""),
                        ("provider.resolve_failed", &fail_summary),
                        (&[], &tried_providers),
                        None,
                    );
                    None
                }
            }
            (
                Ok(ha_operators::subjects::s10_provider_routing::PrimaryTurnEntryAction::FailDesignPinnedUnavailable),
                Err(err_msg),
            ) => {
                used_failover = false;
                let fail_summary = format!(
                    "Design 固定模型任务「{}」指定 Provider 不可用（禁止静默切换全局默认模型）：{err_msg}",
                    snap.title
                );
                self.escalate_terminal_task_failure(
                    (task_id, snap, holder),
                    (
                        snap.provider_id.as_deref().unwrap_or("default"),
                        "no-key",
                        snap.model_override.as_deref().unwrap_or(""),
                    ),
                    ("provider.design_pinned_unavailable", &fail_summary),
                    (&[], &tried_providers),
                    None,
                );
                None
            }
            (Err(policy_err), _) => {
                used_failover = false;
                self.escalate_terminal_task_failure(
                    (task_id, snap, holder),
                    (
                        snap.provider_id.as_deref().unwrap_or("default"),
                        "no-key",
                        snap.model_override.as_deref().unwrap_or(""),
                    ),
                    ("provider.policy_error", &policy_err),
                    (&[], &tried_providers),
                    None,
                );
                None
            }
            _ => {
                used_failover = false;
                self.escalate_terminal_task_failure(
                    (task_id, snap, holder),
                    (
                        snap.provider_id.as_deref().unwrap_or("default"),
                        "no-key",
                        snap.model_override.as_deref().unwrap_or(""),
                    ),
                    ("provider.policy_mismatch", "Provider 入口策略分支与端点解析结果不一致"),
                    (&[], &tried_providers),
                    None,
                );
                None
            }
        };
        let Some((endpoint, resolved_provider_id, resolved_key_id)) = endpoint_opt else {
            // Return `None` to fall through to the single unified `finalize_turn` exit funnel.
            return None;
        };

        self.note_task_live_endpoint(task_id, &resolved_provider_id, &endpoint.model);
        self.append_inbox_notices(holder, tool_policy.allowed_names, &mut layout.inbox, &mut messages);
        self.broadcast_update("task.updated", json!({ "taskId": task_id }));

        // Layered three-ID KV-cache strategy:
        // - `conversation_id`: root task tree lineage (`ha-conv-<root_task_id>`)
        // - `session_id`: single task instance (`ha-task-<task_id>`)
        // - `cache_key`: dynamic lease slot (`ha-slot-<proj>-<role>-s<k>`)
        let policy_subagent_role = snap.policy_subagent_role();
        let profile = ha_config::prompt_profile(role, policy_subagent_role);
        let force_global_static_scope =
            ha_operators::memory_lifecycle_op::lookup_memory_persona_role_policy(role)
                .force_global_static_prefix_and_cache_slot;
        let project_scope = if force_global_static_scope {
            ha_types::DEFAULT_GLOBAL_PROJECT_ID
        } else {
            snap.project_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(ha_types::DEFAULT_GLOBAL_PROJECT_ID)
        };
        let root_task_id = self.resolve_swarm_root_task_id(task_id);
        let conversation_id = Some(ha_operators::cache_slot_op::build_conversation_id(
            &root_task_id,
        ));
        let session_id = Some(ha_operators::cache_slot_op::build_task_session_id(task_id));
        let slot_now_ms = chrono::Utc::now().timestamp_millis().max(0) as u64;
        let slot_receipt = self
            .cache_slot_pool
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .acquire_or_renew(task_id, project_scope, profile.id, slot_now_ms);
        let cache_key = Some(slot_receipt.cache_key);
        let debug_path = self.agent_debug_trace_path(holder);
        messages = self
            .run_stream_loop(
                (task_id, snap, holder, ws_root, role),
                abort_rx,
                (messages, &tool_policy, &mut layout, initial_prompt),
                (endpoint, resolved_provider_id, resolved_key_id, used_failover, tried_providers, is_ceo_emergency_pool),
                (cache_key, session_id, conversation_id, debug_path),
            )
            .await;
        if let Some(rebuilt) = self.store.rebuild_task_snapshot(task_id) {
            self.release_cache_slot_if_terminal(task_id, &rebuilt);
        }
        Some(crate::LiveTurnContext {
            inbox: Some(layout.inbox),
            holder: holder.clone(),
            role,
            interactive_mode: snap.interactive_mode,
            workspace_cwd: snap.workspace_cwd.clone(),
            checkpoint_count: layout.checkpoint_count,
            seen_journal_len: layout.journal_len,
            seen_goal_patch_seq: layout.seen_goal_patch_seq,
            folded_goal_patch_seq: layout.folded_goal_patch_seq,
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
            ConsoleAgentRole::Patrol => "patrol",
            ConsoleAgentRole::Auditor => "auditor",
            ConsoleAgentRole::TechMaster => "tech_master",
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

#[cfg(test)]
mod tests {
    use super::*;
    use ha_config::{resolve_kernel_config, ConfigOverrides};

    #[test]
    fn record_turn_retry_degrades_gracefully_on_journal_io_error() {
        let dir = PathBuf::from(ha_types::test_tmp_root())
            .join(format!("ha-retry-journal-io-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);

        let task_id = "task-retry-io-conflict";
        let jpath = rt.store.journal_path(task_id);
        std::fs::create_dir_all(&jpath).unwrap();

        let err = RetryError {
            code: "provider.network".into(),
            message: "connection reset by peer".into(),
            retryable: true,
        };
        let res = rt.record_turn_retry(task_id, 2, 1500, &err);
        assert!(res.is_ok(), "record_turn_retry must not abort backoff on journal I/O error: {res:?}");

        let activity = rt
            .task_live_stats
            .read()
            .unwrap()
            .get(task_id)
            .cloned();
        assert!(
            activity.is_some(),
            "expected in-memory live activity to be recorded even when journal append failed"
        );

        drop(std::fs::remove_dir_all(&dir));
    }
}

