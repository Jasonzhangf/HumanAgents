//! Real multi-turn streaming agent reasoning engine wired to:
//! - `mini_operators::turn_loop_step_chip()` for pure control-word adjudication
//! - `mini_store` Reconcile-Before-Act `tool_call_id` WAL dedup + checkpoints + chat history
//! - `RunToYieldScheduler` bounded permits + mid-run `steer`/`stop` watch channels
//! - `SseBroadcaster` (`assistant.delta`, `reasoning.delta`, `tool.started`, `tool.completed`)
//! - `tools::execute_tool_v2` (all 21 real tool primitives)

use crate::turn_loop_backend::invoke_backend_step;
use crate::dag_executor::TurnExecError;
use crate::runtime::MiniRuntime;
use crate::scheduler::{ActiveTaskGuard, SlotPermits, TaskSignal};
use crate::tools::{execute_tool_v2, ToolExecContext};
use crate::context_assembly::{
    assemble_or_resume_turn_context, commit_fold_checkpoint,
    compact_messages_and_commit_checkpoint, finalize_live_turn_context, push_steer_note,
    LiveTurnContext,
};
use crate::turn_telemetry::{
    append_journal_kv, deliver_assistant_chat_message, estimate_messages_tokens, truncate_chars,
    update_task_live_progress, StepUsageTelemetry,
};
use crate::util::{log_warn, now_rfc3339};
use mini_config::{
    EventScope, MessageRole, ModelMessage, ToolIdempotencyRecord,
    CURRENT_POLICY_VERSION, CURRENT_TOOL_SCHEMA_VERSION, TOOL_SCHEMA_V2_MANIFEST,
};
use mini_operators::{
    turn_loop_step_chip, TurnLoopAction, TurnLoopStepRequest, DEFAULT_TURN_LOOP_STEP_POLICY,
};
use pipeline_runtime::ontology::CompositeChip;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use tokio::sync::watch;
use tokio::time::{sleep, Duration};

/// Input payload for executing a full multi-turn reasoning run.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MultiTurnRequest {
    pub task_id: String,
    #[serde(default = "default_agent")]
    pub agent_key: String,
    #[serde(default = "default_session")]
    pub session_id: String,
    #[serde(default = "default_role")]
    pub role: String,
    #[serde(default)]
    pub project_id: Option<String>,
    pub message: String,
    #[serde(default)]
    pub workspace_root: Option<PathBuf>,
    #[serde(default = "default_max_steps")]
    pub max_steps: usize,
    #[serde(default)]
    pub delay_ms: Option<u64>,
    #[serde(default)]
    pub estimated_context_tokens: Option<usize>,
    #[serde(default)]
    pub context_window_tokens: Option<usize>,
    #[serde(default)]
    pub scripted_steps: Vec<Value>,
    #[serde(default)]
    pub record_user_chat: bool,
}

fn default_agent() -> String {
    "global:ceo".to_string()
}
fn default_session() -> String {
    "main".to_string()
}
fn default_role() -> String {
    "explicit".to_string()
}
fn default_max_steps() -> usize {
    12
}

/// Completed multi-turn execution receipt.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MultiTurnOutcome {
    pub ok: bool,
    pub task_id: String,
    pub final_reply: String,
    pub backend_used: String,
    pub steps_executed: usize,
    pub tool_calls_executed: usize,
    pub stopped: bool,
    pub awaiting_human: bool,
    #[serde(default)]
    pub frozen_for_restart: bool,
    #[serde(default)]
    pub hit_step_limit: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_end_status: Option<String>,
    pub compacted_checkpoint_id: Option<String>,
    pub pinned_bundle_version: String,
    pub pinned_bundle_revision: u64,
    pub policy_version: String,
    pub tool_schema_version: String,
}

/// Run a real multi-turn streaming agent loop with Reconcile-Before-Act WAL idempotency.
pub async fn run_multi_turn_agent(
    rt: Arc<MiniRuntime>,
    req: MultiTurnRequest,
) -> Result<MultiTurnOutcome, TurnExecError> {
    run_multi_turn_agent_with_permits(rt, req, None).await
}

/// Variant accepting pre-acquired `(project -> global)` permits and active watch receiver
/// from `queue_pump`, guaranteeing zero zombie-`Running` tasks and RAII cleanup on every exit.
pub async fn run_multi_turn_agent_with_permits(
    rt: Arc<MiniRuntime>,
    req: MultiTurnRequest,
    pre_acquired: Option<(SlotPermits, watch::Receiver<TaskSignal>)>,
) -> Result<MultiTurnOutcome, TurnExecError> {
    let pinned = rt.declarative.snapshot();
    let project_key = req.project_id.as_deref().unwrap_or("global");
    let (permits, mut sig_rx) = match pre_acquired {
        Some(pair) => pair,
        None => {
            let p = rt
                .scheduler
                .acquire_slot(project_key)
                .await
                .map_err(|e| TurnExecError {
                    code: "SCHEDULER_CLOSED",
                    plugin_id: None,
                    message: e,
                })?;
            let rx = rt.scheduler.register_active(
                &req.task_id,
                req.project_id.clone(),
                req.agent_key.clone(),
            );
            (p, rx)
        }
    };
    let active_guard = ActiveTaskGuard::new(Arc::clone(&rt.scheduler), req.task_id.clone(), permits);

    let ws_root = req
        .workspace_root
        .clone()
        .unwrap_or_else(|| rt.data_root().to_path_buf());
    let ctx = ToolExecContext {
        task_id: req.task_id.clone(),
        agent_key: req.agent_key.clone(),
        project_id: req.project_id.clone(),
        workspace_root: ws_root,
        data_root: rt.data_root().to_path_buf(),
        plugins: Arc::clone(&rt.plugins),
        exec_jobs: Arc::clone(&rt.exec_jobs),
        hooks: Arc::clone(&rt) as Arc<dyn crate::tools::ToolRuntimeHooks>,
    };

    let scope = EventScope::from_project_agent(req.project_id.as_deref(), Some(&req.agent_key));
    let normalized_role = crate::g15_tables::normalize_runtime_role(&req.role);
    let role_allowed = pinned
        .bundle
        .role_prompts
        .get(normalized_role)
        .map(|r| r.allowed_tools.clone())
        .unwrap_or_default();
    let assembled = assemble_or_resume_turn_context(
        &rt,
        &pinned,
        &req,
        &ctx.workspace_root,
        &role_allowed,
    );
    let system_prefix = assembled.system.full_text.clone();
    let prompt_cache_key = assembled.prompt_cache_key.clone();
    let mut messages = assembled.messages;
    let canonical_session_id = crate::projection::canonical_chat_session_id(Some(&req.session_id));
    if req.record_user_chat {
        if let Err(err) = rt.store.append_chat_message_envelope(&req.agent_key, &canonical_session_id, "user", &req.message, Some(&req.task_id)) {
            log_warn("append user chat message", err);
        }
    }

    let mut final_reply = String::new();
    let mut backend_used = String::new();
    let mut tool_calls_executed = 0usize;
    let mut steps_executed = 0usize;
    let mut stopped = false;
    let mut frozen_for_restart = false;
    let mut hit_step_limit = false;
    let mut awaiting_human = false;
    let mut delivered_user_reply = false;
    let mut turn_end_status: Option<String> = None;
    let mut compacted_cp_id: Option<String> = None;
    let mut auto_compacted_this_turn = false;
    let mut last_compacted_msg_len: Option<usize> = None;
    let mut ckpt_state = crate::stage_checkpoint::TurnCheckpointState::default();
    let mut usage_stats = StepUsageTelemetry::default();
    let chip = turn_loop_step_chip();
    let step_limit = if req.max_steps == 0 { usize::MAX } else { req.max_steps };

    for step in 0..step_limit {
        if rt.restarting_freeze.load(Ordering::SeqCst)
            || matches!(*sig_rx.borrow(), TaskSignal::Freeze)
        {
            frozen_for_restart = true;
            break;
        }
        rt.scheduler.mark_step(&req.task_id, (step + 1) as u32);
        // Check mid-run stop / freeze / steer signals.
        if sig_rx.has_changed().unwrap_or(false) {
            let sig = sig_rx.borrow_and_update().clone();
            match sig {
                TaskSignal::Freeze => {
                    frozen_for_restart = true;
                    break;
                }
                TaskSignal::Stop(reason) => {
                    if rt.restarting_freeze.load(Ordering::SeqCst) {
                        frozen_for_restart = true;
                    } else {
                        stopped = true;
                        compacted_cp_id = commit_fold_checkpoint(&rt, &req.task_id, &format!("stopped: {reason}"), step as u64);
                    }
                    break;
                }
                TaskSignal::Steer(note) => push_steer_note(rt.data_root(), &mut messages, &note),
                TaskSignal::None => {}
            }
        }
        for note in rt.scheduler.drain_steers(&req.task_id) {
            push_steer_note(rt.data_root(), &mut messages, &note);
        }

        // Pure chip adjudication of context pressure before model call.
        let est_tokens: u32 = req
            .estimated_context_tokens
            .map(|n| n as u32)
            .unwrap_or_else(|| estimate_messages_tokens(&messages, usage_stats.last_input_tokens));
        let win_tokens: u32 = req
            .context_window_tokens
            .unwrap_or_else(|| rt.kernel_config.load().context_window_tokens)
            .max(1) as u32;
        let loop_verdict = chip
            .run(
                &DEFAULT_TURN_LOOP_STEP_POLICY,
                TurnLoopStepRequest {
                    context_window_tokens: win_tokens,
                    used_tokens: est_tokens,
                    requested_output_tokens: pinned.bundle.reasoning_dag.max_output_tokens as u32,
                    prev_prefix_bytes: system_prefix.len() as u32,
                    curr_prefix_bytes: system_prefix.len() as u32,
                    attempt: 1,
                    transient_error: false,
                    dynamic_tail_only: true,
                    stop_requested: false,
                    ask_user_called: false,
                    turn_end_called: false,
                    has_pending_tool_calls: false,
                },
            )
            .map_err(|e| TurnExecError {
                code: "TURN_LOOP_POLICY_ERROR",
                plugin_id: None,
                message: e,
            })?;
        let mut compacted_this_step = false;
        if loop_verdict.action == TurnLoopAction::CompactCheckpoint
            && last_compacted_msg_len != Some(messages.len())
        {
            if let Some(cp_id) = compact_messages_and_commit_checkpoint(&rt, &req.task_id, &mut messages, step as u64, est_tokens, win_tokens) {
                compacted_cp_id = Some(cp_id);
                compacted_this_step = true;
                auto_compacted_this_turn = true;
                usage_stats.last_input_tokens = 0;
                ckpt_state.reset_steps();
            }
            last_compacted_msg_len = Some(messages.len());
        }

        if let Some(d) = req.delay_ms.filter(|d| *d > 0) {
            tokio::select! {
                biased;
                _ = crate::turn_settlement::wait_for_stop_or_freeze(&mut sig_rx) => {
                    crate::turn_settlement::handle_interrupt_signal(&rt, &req.task_id, step, &sig_rx, &mut frozen_for_restart, &mut stopped, &mut compacted_cp_id);
                    break;
                }
                _ = sleep(Duration::from_millis(d.min(30_000))) => {}
            }
        }

        if rt.restarting_freeze.load(Ordering::SeqCst)
            || matches!(*sig_rx.borrow(), TaskSignal::Freeze)
        {
            frozen_for_restart = true;
            break;
        }

        steps_executed += 1;
        crate::context_assembly::track_turn_step_local_kv_prefix(&rt, &req.task_id, &assembled.system, &role_allowed, &messages, &prompt_cache_key, assembled.resumed_warm && step == 0, compacted_this_step || ckpt_state.take_folded_flag());
        let call_started = std::time::Instant::now();
        let res = invoke_backend_step(&rt, &pinned, &req, &messages, &assembled.system, &prompt_cache_key, step, &scope);
        let step_res = tokio::select! {
            biased;
            _ = crate::turn_settlement::wait_for_stop_or_freeze(&mut sig_rx) => {
                crate::turn_settlement::handle_interrupt_signal(&rt, &req.task_id, step, &sig_rx, &mut frozen_for_restart, &mut stopped, &mut compacted_cp_id);
                break;
            }
            out = res => out,
        };
        let (raw_reply_text, reasoning_text, mut tool_calls, used_backend, streamed_live, step_meta) =
            step_res?;
        let known_xml_map = mini_config::build_known_tool_wire_map_from_manifest();
        let xml_ext = mini_config::extract_xml_tool_calls_from_text(&raw_reply_text, &known_xml_map);
        for upd in &xml_ext.goal_updates {
            let eff_title = if upd.title.trim().is_empty() {
                "Updated Goal"
            } else {
                upd.title.as_str()
            };
            if let Err(err) = rt.apply_task_goal_and_session_title(
                &req.task_id,
                &req.agent_key,
                &req.session_id,
                &upd.goal,
                eff_title,
                true,
            ) {
                log_warn("apply inline goal_update slot", err);
            }
        }
        for raw_tc in xml_ext.tool_calls {
            if let Ok(tc) = serde_json::from_value::<mini_config::ModelToolCall>(raw_tc) {
                tool_calls.push(tc);
            }
        }
        let reply_text = xml_ext.cleaned_text;
        // Reset transient retry/recovery state once a step succeeds.
        if let Some(mut cur) = rt.store.snapshot().tasks.get(&req.task_id).cloned() {
            let had_error_state = cur.retry_count > 0
                || cur.last_error.is_some()
                || cur
                    .extra
                    .get("autoRecoveryWaves")
                    .and_then(Value::as_u64)
                    .unwrap_or(0)
                    > 0;
            if had_error_state {
                cur.retry_count = 0;
                cur.last_error = None;
                cur.extra.insert("autoRecoveryWaves".to_string(), json!(0));
                rt.store.update_task_in_memory(cur);
            }
        }
        let call_latency = step_meta
            .latency_ms
            .unwrap_or_else(|| call_started.elapsed().as_millis() as u64);
        usage_stats.model_calls = usage_stats.model_calls.saturating_add(1);
        usage_stats.last_latency_ms = call_latency;
        usage_stats.total_latency_ms = usage_stats.total_latency_ms.saturating_add(call_latency);
        usage_stats.last_input_tokens = step_meta.input_tokens;
        usage_stats.last_output_tokens = step_meta.output_tokens;
        usage_stats.last_cached_tokens = step_meta.cached_input_tokens;
        usage_stats.input_tokens = usage_stats.input_tokens.saturating_add(step_meta.input_tokens);
        usage_stats.output_tokens = usage_stats.output_tokens.saturating_add(step_meta.output_tokens);
        usage_stats.cached_input_tokens = usage_stats.cached_input_tokens.saturating_add(step_meta.cached_input_tokens);
        if step_meta.model.is_some() {
            usage_stats.model = step_meta.model;
        }
        if step_meta.provider_id.is_some() {
            usage_stats.provider_id = step_meta.provider_id;
        }
        backend_used = used_backend;

        if !reasoning_text.is_empty() {
            append_journal_kv(
                &rt,
                &req.task_id,
                "model.reasoning",
                BTreeMap::from([("text".to_string(), json!(reasoning_text))]),
            );
            if !streamed_live {
                if let Err(err) = rt.sse.publish(
                    "model.text",
                    scope.clone(),
                    &json!({ "taskId": req.task_id, "reasoningDelta": reasoning_text }),
                ) {
                    log_warn("publish model.text reasoningDelta", err);
                }
            }
        }

        if !reply_text.is_empty() {
            append_journal_kv(
                &rt,
                &req.task_id,
                "model.text",
                BTreeMap::from([("text".to_string(), json!(reply_text))]),
            );
            if !streamed_live {
                if let Err(err) = rt.sse.publish(
                    "model.text",
                    scope.clone(),
                    &json!({ "taskId": req.task_id, "textDelta": reply_text }),
                ) {
                    log_warn("publish model.text textDelta", err);
                }
            }
            let safe_delta = mini_config::sanitize_user_visible_text(&reply_text);
            if !safe_delta.is_empty() {
                if let Err(err) = rt.sse.publish(
                    "assistant.delta",
                    scope.clone(),
                    &json!({ "taskId": req.task_id, "step": step, "delta": safe_delta }),
                ) {
                    log_warn("publish assistant.delta", err);
                }
            }
            final_reply = reply_text.clone();
        }

        if tool_calls.is_empty() {
            if !final_reply.is_empty() {
                deliver_assistant_chat_message(
                    &rt,
                    &scope,
                    &req.agent_key,
                    &req.session_id,
                    &req.task_id,
                    &final_reply,
                );
            }
            update_task_live_progress(
                &rt,
                &req.task_id,
                &scope,
                step,
                tool_calls_executed,
                Some(&usage_stats),
                if final_reply.is_empty() { None } else { Some(&final_reply) },
            );
            break;
        }

        let mut ended_turn = false;
        let mut last_tool_note: Option<String> = None;
        let batch_start_idx = messages.len();
        let batch_tool_count = tool_calls.len();
        messages.push(ModelMessage {
            role: MessageRole::Assistant,
            content: reply_text.clone(),
            images: Vec::new(),
            tool_calls: tool_calls.clone(),
            tool_call_id: None,
            extra: BTreeMap::new(),
        });
        for tc in tool_calls {
            if rt.restarting_freeze.load(Ordering::SeqCst)
                || matches!(*sig_rx.borrow(), TaskSignal::Freeze)
            {
                frozen_for_restart = true;
                break;
            }
            let known = TOOL_SCHEMA_V2_MANIFEST.iter().any(|t| t.name == tc.name);
            let mask_allowed = known && !role_allowed.is_empty() && role_allowed.contains(&tc.name);
            let perm_matrix_ok = if mask_allowed {
                let has_matrix_row = appsdk_table_engine::find_rule(
                    mini_config::PERMISSION_MATRIX,
                    |row| row.actor == normalized_role && row.channel == "tool" && row.target == tc.name,
                )
                .ok()
                .flatten()
                .is_some();
                if has_matrix_row {
                    let wire = mini_operators::PermissionWire::new(
                        normalized_role,
                        "tool",
                        &tc.name,
                        false,
                        false,
                    );
                    mini_operators::perm_authorize_matrix(
                        &mini_operators::DEFAULT_PERMISSION_POLICY,
                        wire,
                    )
                    .is_ok()
                } else {
                    true
                }
            } else {
                false
            };
            let allowed = mask_allowed && perm_matrix_ok;
            if !allowed {
                messages.push(ModelMessage {
                    role: MessageRole::Tool,
                    content: json!({ "ok": false, "error": "TOOL_MASK_DENIED", "tool": tc.name, "role": normalized_role }).to_string(),
                    images: Vec::new(),
                    tool_calls: Vec::new(),
                    tool_call_id: Some(tc.id.clone()),
                    extra: BTreeMap::new(),
                });
                continue;
            }

            // Reconcile-Before-Act: check `tool-idempotency.jsonl` before executing!
            if let Ok(Some(prev)) = rt.store.find_tool_idempotency(&tc.id) {
                let is_in_flight = prev.status == "in_flight"
                    || prev.outcome.as_ref().and_then(Value::as_str) == Some("in_flight");
                let content = if is_in_flight {
                    json!({
                        "ok": false,
                        "deduplicated": true,
                        "previousOutcome": "in_flight",
                        "advisory": "tool call was interrupted in-flight before crash; verify external state before retrying",
                    })
                } else {
                    json!({ "ok": true, "deduplicated": true, "previousOutcome": prev.outcome })
                };
                messages.push(ModelMessage {
                    role: MessageRole::Tool,
                    content: content.to_string(),
                    images: Vec::new(),
                    tool_calls: Vec::new(),
                    tool_call_id: Some(tc.id.clone()),
                    extra: BTreeMap::new(),
                });
                continue;
            }

            let is_mutating_tool = appsdk_table_engine::find_rule(
                crate::g15_tables::MUTATING_IDEMPOTENT_TOOLS,
                |t| *t == tc.name.as_str(),
            )
            .ok()
            .flatten()
            .is_some();
            let preflight_ts = now_rfc3339();
            if is_mutating_tool {
                if let Err(err) = rt.store.record_tool_idempotency(&ToolIdempotencyRecord {
                    tool_call_id: tc.id.clone(),
                    task_id: req.task_id.clone(),
                    tool_name: tc.name.clone(),
                    status: "in_flight".to_string(),
                    outcome: Some(json!("in_flight")),
                    created_at: preflight_ts.clone(),
                    updated_at: preflight_ts.clone(),
                    extra: BTreeMap::new(),
                }) {
                    log_warn("record pre-flight in_flight tool idempotency", &err);
                    messages.push(ModelMessage {
                        role: MessageRole::Tool,
                        content: json!({
                            "ok": false,
                            "error": "IDEMPOTENCY_PREFLIGHT_WRITE_FAILED",
                            "tool": tc.name,
                            "detail": err.to_string(),
                        })
                        .to_string(),
                        images: Vec::new(),
                        tool_calls: Vec::new(),
                        tool_call_id: Some(tc.id.clone()),
                        extra: BTreeMap::new(),
                    });
                    continue;
                }
            }

            append_journal_kv(
                &rt,
                &req.task_id,
                "tool.call",
                BTreeMap::from([
                    ("callId".to_string(), json!(tc.id)),
                    ("name".to_string(), json!(tc.name)),
                    ("arguments".to_string(), tc.arguments.clone()),
                ]),
            );
            if let Err(err) = rt.sse.publish(
                "tool.call",
                scope.clone(),
                &json!({ "taskId": req.task_id, "callId": tc.id, "name": tc.name }),
            ) {
                log_warn("publish tool.call", err);
            }
            if let Err(err) = rt.sse.publish(
                "tool.started",
                scope.clone(),
                &json!({ "taskId": req.task_id, "toolCallId": tc.id, "tool": tc.name }),
            ) {
                log_warn("publish tool.started", err);
            }

            let started = std::time::Instant::now();
            let res = tokio::select! {
                biased;
                _ = crate::turn_settlement::wait_for_stop_or_freeze(&mut sig_rx) => {
                    crate::turn_settlement::handle_interrupt_signal(&rt, &req.task_id, step, &sig_rx, &mut frozen_for_restart, &mut stopped, &mut compacted_cp_id);
                    break;
                }
                r = execute_tool_v2(&tc.name, &tc.arguments, &ctx) => r,
            };
            let dur_ms = started.elapsed().as_millis() as u64;
            tool_calls_executed += 1;
            last_tool_note = Some(format!("{} ({})", tc.name, if res.ok { "ok" } else { "err" }));

            let (sanitized_output, history_output) =
                crate::turn_telemetry::sanitize_tool_output_for_history(&res.output, 24_000);
            let output_preview = truncate_chars(&history_output, 4096);
            append_journal_kv(
                &rt,
                &req.task_id,
                "tool.result",
                BTreeMap::from([
                    ("callId".to_string(), json!(tc.id)),
                    ("name".to_string(), json!(tc.name)),
                    ("ok".to_string(), json!(res.ok)),
                    ("output".to_string(), json!(output_preview)),
                    ("durationMs".to_string(), json!(dur_ms)),
                ]),
            );

            let ts = now_rfc3339();
            if let Err(err) = rt.store.record_tool_idempotency(&ToolIdempotencyRecord {
                tool_call_id: tc.id.clone(),
                task_id: req.task_id.clone(),
                tool_name: tc.name.clone(),
                status: if res.ok { "succeeded" } else { "failed" }.to_string(),
                outcome: Some(sanitized_output),
                created_at: preflight_ts,
                updated_at: ts,
                extra: BTreeMap::new(),
            }) {
                log_warn("record tool idempotency", err);
            }
            if let Err(err) = rt.sse.publish(
                "tool.result",
                scope.clone(),
                &json!({ "taskId": req.task_id, "callId": tc.id, "name": tc.name, "ok": res.ok, "durationMs": dur_ms }),
            ) {
                log_warn("publish tool.result", err);
            }
            if let Err(err) = rt.sse.publish(
                "tool.completed",
                scope.clone(),
                &json!({ "taskId": req.task_id, "toolCallId": tc.id, "tool": tc.name, "ok": res.ok, "durationMs": dur_ms }),
            ) {
                log_warn("publish tool.completed", err);
            }

            if appsdk_table_engine::find_rule(mini_config::USER_REPLY_TOOL_TABLE, |(n, _)| *n == tc.name)
                .ok()
                .flatten()
                .is_some()
                && res.ok
            {
                delivered_user_reply = true;
            }
            if tc.name == "turn.end" && res.ok {
                turn_end_status = tc
                    .arguments
                    .get("status")
                    .and_then(Value::as_str)
                    .map(|s| s.trim().to_ascii_lowercase())
                    .filter(|s| !s.is_empty());
                crate::swarm_closure::stash_turn_end_review(&rt, &req.task_id, &tc.arguments);
                if let Some(summary) = tc
                    .arguments
                    .get("summary")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    if final_reply.trim().is_empty() {
                        final_reply = summary.to_string();
                    }
                    let role_lower = req.role.to_ascii_lowercase();
                    let is_interactive = appsdk_table_engine::find_rule(
                        crate::g15_tables::TOP_LEVEL_EXTERNAL_ROLES,
                        |r| *r == role_lower.as_str(),
                    )
                    .ok()
                    .flatten()
                    .is_some();
                    if is_interactive && !delivered_user_reply {
                        deliver_assistant_chat_message(
                            &rt,
                            &scope,
                            &req.agent_key,
                            &req.session_id,
                            &req.task_id,
                            summary,
                        );
                        delivered_user_reply = true;
                    }
                }
            }
            if tc.name == "checkpoint.op" && res.ok { ckpt_state.capture_saved(&tc.arguments, &res.output); }
            if tc.name == "ask.user" { awaiting_human = true; }
            if res.ends_turn { ended_turn = true; }
            messages.push(ModelMessage {
                role: MessageRole::Tool,
                content: history_output,
                images: Vec::new(),
                tool_calls: Vec::new(),
                tool_call_id: Some(tc.id.clone()),
                extra: BTreeMap::new(),
            });
        }
        let win_now = req.context_window_tokens.unwrap_or_else(|| rt.kernel_config.load().context_window_tokens).max(1) as u64;
        ckpt_state.after_tool_batch(&mut messages, batch_start_idx, batch_tool_count == 1, win_now, crate::stage_checkpoint::StageFoldTargets { compacted_cp_id: &mut compacted_cp_id, last_input_tokens: &mut usage_stats.last_input_tokens, last_compacted_msg_len: &mut last_compacted_msg_len });
        update_task_live_progress(&rt, &req.task_id, &scope, step, tool_calls_executed, Some(&usage_stats), last_tool_note.as_deref().or((!reply_text.is_empty()).then_some(reply_text.as_str())));
        if frozen_for_restart {
            break;
        }
        if ended_turn {
            break;
        }
        if req.max_steps > 0 && step + 1 == step_limit {
            hit_step_limit = true;
        }
    }

    drop(active_guard);

    if rt.restarting_freeze.load(Ordering::SeqCst) {
        frozen_for_restart = true;
        stopped = false;
    }

    let outcome = MultiTurnOutcome {
        ok: true,
        task_id: req.task_id.clone(),
        final_reply,
        backend_used,
        steps_executed,
        tool_calls_executed,
        stopped,
        awaiting_human,
        frozen_for_restart,
        hit_step_limit,
        turn_end_status,
        compacted_checkpoint_id: compacted_cp_id.clone(),
        pinned_bundle_version: pinned.version.clone(),
        pinned_bundle_revision: pinned.revision,
        policy_version: CURRENT_POLICY_VERSION.to_string(),
        tool_schema_version: CURRENT_TOOL_SCHEMA_VERSION.to_string(),
    };
    let win_tokens_final = req
        .context_window_tokens
        .unwrap_or_else(|| rt.kernel_config.load().context_window_tokens)
        .max(1);
    finalize_live_turn_context(
        &rt,
        &req.task_id,
        &outcome,
        LiveTurnContext {
            system_prefix,
            system_shared_prefix: assembled.system.shared_prefix,
            system_role_suffix: assembled.system.role_suffix,
            messages,
            checkpoint_count: assembled.checkpoint_count,
            seen_journal_len: assembled.seen_journal_len,
            prompt_cache_key,
            role: req.role,
        },
        usage_stats.last_input_tokens,
        win_tokens_final,
        auto_compacted_this_turn,
    );
    Ok(outcome)
}

