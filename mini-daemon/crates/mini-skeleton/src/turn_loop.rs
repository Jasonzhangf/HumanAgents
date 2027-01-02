//! Real multi-turn streaming agent reasoning engine wired to:
//! - `mini_operators::turn_loop_step_chip()` for pure control-word adjudication
//! - `mini_store` Reconcile-Before-Act `tool_call_id` WAL dedup + checkpoints + chat history
//! - `RunToYieldScheduler` bounded permits + mid-run `steer`/`stop` watch channels
//! - `SseBroadcaster` (`assistant.delta`, `reasoning.delta`, `tool.started`, `tool.completed`)
//! - `tools::execute_tool_v2` (all 21 real tool primitives)

use crate::dag_executor::{ProviderMode, TurnExecError};
use crate::runtime::MiniRuntime;
use crate::scheduler::{ActiveTaskGuard, SlotPermits, TaskSignal};
use crate::tools::{execute_tool_v2, ToolExecContext};
use crate::context_assembly::{
    assemble_or_resume_turn_context, commit_fold_checkpoint,
    compact_messages_and_commit_checkpoint, finalize_live_turn_context, push_steer_note,
    LiveTurnContext,
};
use crate::turn_telemetry::{
    append_journal_kv, deliver_assistant_chat_message, ensure_sidecar_plugin_loaded,
    estimate_messages_tokens, is_recoverable_provider_error, merge_reasoning_events,
    resolve_backend_route_from_config, truncate_chars, update_task_live_progress, BackendStepMeta,
    ResolvedBackendRoute, StepUsageTelemetry,
};
use crate::util::{log_warn, now_rfc3339};
use mini_config::{
    EventScope, MessageRole, ModelMessage, ModelToolCall, ToolIdempotencyRecord,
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
    let role_allowed = pinned
        .bundle
        .role_prompts
        .get(&req.role)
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
        let (reply_text, reasoning_text, tool_calls, used_backend, streamed_live, step_meta) =
            step_res?;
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
            if let Err(err) = rt.sse.publish(
                "assistant.delta",
                scope.clone(),
                &json!({ "taskId": req.task_id, "step": step, "delta": reply_text }),
            ) {
                log_warn("publish assistant.delta", err);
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
            let allowed = known && (role_allowed.is_empty() || role_allowed.contains(&tc.name));
            if !allowed {
                messages.push(ModelMessage {
                    role: MessageRole::Tool,
                    content: json!({ "ok": false, "error": "TOOL_MASK_DENIED", "tool": tc.name }).to_string(),
                    images: Vec::new(),
                    tool_calls: Vec::new(),
                    tool_call_id: Some(tc.id.clone()),
                    extra: BTreeMap::new(),
                });
                continue;
            }

            // Reconcile-Before-Act: check `tool-idempotency.jsonl` before executing!
            if let Ok(Some(prev)) = rt.store.find_tool_idempotency(&tc.id) {
                messages.push(ModelMessage {
                    role: MessageRole::Tool,
                    content: json!({ "ok": true, "deduplicated": true, "previousOutcome": prev.outcome }).to_string(),
                    images: Vec::new(),
                    tool_calls: Vec::new(),
                    tool_call_id: Some(tc.id.clone()),
                    extra: BTreeMap::new(),
                });
                continue;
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
                created_at: ts.clone(),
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

            if (tc.name == "user.reply" || tc.name == "user.present") && res.ok {
                delivered_user_reply = true;
            }
            if tc.name == "turn.end" && res.ok {
                turn_end_status = tc
                    .arguments
                    .get("status")
                    .and_then(Value::as_str)
                    .map(|s| s.trim().to_ascii_lowercase())
                    .filter(|s| !s.is_empty());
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
                    let is_interactive = req.role.eq_ignore_ascii_case("explicit")
                        || req.role.eq_ignore_ascii_case("ceo");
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

    // Skip auto-`done` routing on blocked/failed candidates; `turn_settlement` posts `blocker`.
    let is_blk = turn_end_status.as_deref().is_some_and(|s| s.starts_with("blocked") || matches!(s, "needs_human" | "paused" | "failed" | "error"));
    if !stopped && !awaiting_human && !frozen_for_restart && !is_blk {
        if let Some(task_snap) = rt.store.snapshot().tasks.get(&req.task_id).cloned() {
            if let Err(err) = crate::board_ticket::route_swarm_completion(
                &rt,
                &task_snap,
                req.role.eq_ignore_ascii_case("reviewer"),
                None,
                None,
                true,
                if final_reply.is_empty() {
                    "turn completed"
                } else {
                    &final_reply
                },
            ) {
                log_warn("route_swarm_completion", err);
            }
        }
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

async fn invoke_backend_step(
    rt: &MiniRuntime,
    pinned: &Arc<crate::declarative_host::DeclarativeSnapshot>,
    req: &MultiTurnRequest,
    messages: &[ModelMessage],
    sys: &crate::prompt_builder::AssembledSystemPrompt,
    prompt_cache_key: &str,
    step: usize,
    scope: &EventScope,
) -> Result<(String, String, Vec<ModelToolCall>, String, bool, BackendStepMeta), TurnExecError> {
    let mut preferred = vec![pinned.bundle.reasoning_dag.default_backend_plugin.clone()];
    for fb in &pinned.bundle.reasoning_dag.fallback_backend_plugins {
        if !preferred.contains(fb) {
            preferred.push(fb.clone());
        }
    }
    let mut candidates = Vec::with_capacity(preferred.len());
    for pid in &preferred {
        let enabled = rt.plugins.has_active_sidecar(pid).await;
        candidates.push(mini_operators::ProviderCandidate {
            provider_id: pid.as_str(),
            model: "default",
            enabled,
            breaker_phase: pipeline_runtime::operators::timer::CircuitState::Closed,
            failure_streak: 0,
        });
    }
    let use_echo = rt.config.provider_mode == ProviderMode::FakeEcho
        || !req.scripted_steps.is_empty();
    let (agy_target, provider_chain) = if !use_echo {
        match resolve_backend_route_from_config(rt, req.project_id.as_deref(), &req.role) {
            ResolvedBackendRoute::Agy(agy) => (Some(agy), Vec::new()),
            ResolvedBackendRoute::HttpChain(chain) => (None, chain),
        }
    } else {
        (None, Vec::new())
    };

    // Route `kind == "agy"` directly to `plugin-agy`; never fall back to HTTP or fake.
    let routed_pid = if agy_target.is_some() {
        if !ensure_sidecar_plugin_loaded(rt, "plugin-agy").await {
            return Err(TurnExecError {
                code: "PLUGIN_AGY_UNAVAILABLE",
                plugin_id: Some("plugin-agy".to_string()),
                message: "plugin-agy is not active for configured AGY provider".to_string(),
            });
        }
        Some("plugin-agy".to_string())
    } else if !provider_chain.is_empty() {
        if !rt.plugins.has_active_sidecar("plugin-http-llm").await {
            if !rt.ensure_http_llm_loaded().await {
                return Err(TurnExecError {
                    code: "PLUGIN_HTTP_LLM_UNAVAILABLE",
                    plugin_id: Some("plugin-http-llm".to_string()),
                    message: "plugin-http-llm is not active for configured HTTP provider".to_string(),
                });
            }
        }
        Some("plugin-http-llm".to_string())
    } else {
        mini_operators::select_provider_route(
            &mini_operators::DEFAULT_PROVIDER_ROUTE_POLICY,
            &candidates,
            0,
            1,
        )
        .ok()
        .map(|o| o.provider_id.to_string())
    };

    if let Some(pid) = routed_pid {
        let method = if pid == "plugin-http-llm" {
            "llm.stream"
        } else {
            "backend.complete"
        };
        let role_allowed = pinned
            .bundle
            .role_prompts
            .get(&req.role)
            .map(|r| r.allowed_tools.as_slice())
            .unwrap_or(&[]);
        let tools_json = crate::tool_schemas::build_tool_defs_for_role(role_allowed);

        let system_blocks: Vec<&str> = [sys.shared_prefix.as_str(), sys.role_suffix.as_str()]
            .into_iter()
            .filter(|s| !s.trim().is_empty())
            .collect();
        let base_params = json!({
            "taskId": req.task_id,
            "prompt": req.message,
            "messages": messages,
            "system": sys.full_text,
            "systemPrefix": sys.full_text,
            "systemBlocks": system_blocks,
            "promptCacheKey": prompt_cache_key,
            "maxTokens": pinned.bundle.reasoning_dag.max_output_tokens,
            "bundleVersion": pinned.version,
            "bundleRevision": pinned.revision,
            "scriptedSteps": req.scripted_steps,
            "step": step,
        });
        let attempts: Vec<Option<crate::turn_telemetry::ResolvedHttpProvider>> =
            if pid == "plugin-http-llm" && !use_echo && !provider_chain.is_empty() {
                provider_chain.into_iter().map(Some).collect()
            } else {
                vec![None]
            };
        let total_attempts = attempts.len();
        let mut last_err: Option<String> = None;
        let mut call_outcome: Option<(Value, bool, BackendStepMeta)> = None;

        for (idx, hp_opt) in attempts.into_iter().enumerate() {
            let mut params = base_params.clone();
            let mut rpc_timeout = Duration::from_secs(30);
            let mut step_meta = BackendStepMeta::default();
            let current_provider_label = hp_opt
                .as_ref()
                .map(|h| h.provider_id.clone())
                .unwrap_or_else(|| if pid == "plugin-http-llm" && use_echo { "echo".to_string() } else { pid.clone() });
            if let Some(ref hp) = hp_opt {
                step_meta.model = Some(hp.model.clone());
                step_meta.provider_id = Some(hp.provider_id.clone());
                if let Some(obj) = params.as_object_mut() {
                    obj.insert("provider".to_string(), json!(hp.provider_id));
                    obj.insert("protocol".to_string(), json!(hp.protocol));
                    obj.insert("baseUrl".to_string(), json!(hp.base_url));
                    obj.insert("apiKey".to_string(), json!(hp.api_key));
                    obj.insert("model".to_string(), json!(hp.model));
                    obj.insert("timeoutMs".to_string(), json!(hp.timeout_ms));
                    obj.insert("tools".to_string(), json!(tools_json));
                    if !hp.headers.is_empty() {
                        obj.insert("headers".to_string(), json!(hp.headers));
                    }
                }
                rpc_timeout = Duration::from_millis(hp.timeout_ms.max(90_000).saturating_add(30_000));
            } else if let Some(ref agy) = agy_target {
                step_meta.provider_id = Some(agy.provider_id.clone());
                step_meta.model = Some(agy.model.clone());
                if let Some(obj) = params.as_object_mut() {
                    obj.insert("provider".to_string(), json!(agy.provider_id));
                    obj.insert("model".to_string(), json!(agy.model));
                    if let Some(ref ws) = req.workspace_root {
                        obj.insert("cwd".to_string(), json!(ws.display().to_string()));
                    }
                }
                rpc_timeout = Duration::from_secs(180);
            } else if pid == "plugin-http-llm" && use_echo {
                step_meta.provider_id = Some("echo".to_string());
                if let Some(obj) = params.as_object_mut() {
                    obj.insert("provider".to_string(), json!("echo"));
                }
            }
            let mut streamed_live = false;
            let sse_clone = rt.sse.clone();
            let scope_clone = scope.clone();
            let tid_clone = req.task_id.clone();
            let call_res = rt
                .plugins
                .call_rpc_stream(&pid, method, params, rpc_timeout, |ev| {
                    let kind = ev.get("kind").and_then(Value::as_str).unwrap_or("");
                    let Some(delta) = ev.get("delta").and_then(Value::as_str).filter(|s| !s.is_empty()) else {
                        return;
                    };
                    let payload = if kind == "reasoning" {
                        json!({ "taskId": tid_clone, "reasoningDelta": delta })
                    } else if kind == "text" {
                        json!({ "taskId": tid_clone, "textDelta": delta })
                    } else {
                        return;
                    };
                    streamed_live = true;
                    if let Err(err) = sse_clone.publish("model.text", scope_clone.clone(), &payload) {
                        log_warn("publish streamed model.text", err);
                    }
                })
                .await;
            match call_res {
                Ok(val) => {
                    call_outcome = Some((val, streamed_live, step_meta));
                    break;
                }
                Err(err) => {
                    let has_next = idx + 1 < total_attempts;
                    if has_next && is_recoverable_provider_error(&err) {
                        let ev_data = BTreeMap::from([
                            ("attempt".to_string(), json!(idx + 1)),
                            ("action".to_string(), json!("failover_backend")),
                            ("failedProvider".to_string(), json!(current_provider_label)),
                            ("error".to_string(), json!(err)),
                        ]);
                        append_journal_kv(&rt, &req.task_id, "task.retry", ev_data.clone());
                        if let Err(pub_err) = rt.sse.publish(
                            "task.retry",
                            scope.clone(),
                            &json!({
                                "taskId": req.task_id,
                                "attempt": idx + 1,
                                "action": "failover_backend",
                                "failedProvider": current_provider_label,
                                "error": err,
                            }),
                        ) {
                            log_warn("publish failover task.retry sse", pub_err);
                        }
                        last_err = Some(format!("{current_provider_label}: {err}"));
                        continue;
                    }
                    last_err = Some(match last_err {
                        Some(prev) => format!("{prev} | {current_provider_label}: {err}"),
                        None => err,
                    });
                    break;
                }
            }
        }

        match call_outcome {
            Some((val, streamed_live, mut step_meta)) => {
                let text = val
                    .get("text")
                    .or_else(|| val.get("reply"))
                    .or_else(|| val.get("content"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let calls: Vec<ModelToolCall> = val
                    .get("toolCalls")
                    .cloned()
                    .and_then(|v| serde_json::from_value(v).ok())
                    .unwrap_or_default();
                let initial_reasoning = val
                    .get("reasoning")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let (reasoning_acc, legacy_deltas) = merge_reasoning_events(
                    initial_reasoning,
                    val.get("events").and_then(Value::as_array).map(Vec::as_slice),
                    streamed_live,
                );
                if let Some(usage) = val.get("usage") {
                    step_meta.input_tokens = usage.get("inputTokens").and_then(Value::as_u64).unwrap_or(0);
                    step_meta.output_tokens = usage.get("outputTokens").and_then(Value::as_u64).unwrap_or(0);
                    step_meta.cached_input_tokens = usage.get("cacheReadTokens").or_else(|| usage.get("cachedInputTokens")).and_then(Value::as_u64).unwrap_or(0);
                }
                step_meta.latency_ms = val.get("durationMs").and_then(Value::as_u64);
                for delta in legacy_deltas {
                    if let Err(err) = rt.sse.publish(
                        "reasoning.delta",
                        scope.clone(),
                        &json!({ "taskId": req.task_id, "delta": delta }),
                    ) {
                        log_warn("publish reasoning.delta", err);
                    }
                }
                return Ok((text, reasoning_acc, calls, pid, streamed_live, step_meta));
            }
            None if rt.config.provider_mode == ProviderMode::FakeEcho => {
                log_warn("plugin backend error, using fake echo fallback", last_err.unwrap_or_default());
            }
            None => {
                return Err(TurnExecError {
                    code: "BACKEND_RPC_FAILED",
                    plugin_id: Some(pid),
                    message: last_err.unwrap_or_else(|| "all providers failed".to_string()),
                });
            }
        }
    }
    if rt.config.provider_mode == ProviderMode::FakeEcho {
        // Deterministic multi-turn echo scripting if scriptedSteps provided.
        if let Some(script) = req.scripted_steps.get(step) {
            let text = script.get("text").and_then(Value::as_str).unwrap_or("").to_string();
            let calls: Vec<ModelToolCall> = script
                .get("toolCalls")
                .cloned()
                .and_then(|v| serde_json::from_value(v).ok())
                .unwrap_or_default();
            return Ok((text, String::new(), calls, "kernel-echo".to_string(), false, BackendStepMeta::default()));
        }
        return Ok((
            format!("[echo rev={} step={}] {}", pinned.revision, step, req.message),
            String::new(),
            Vec::new(),
            "kernel-echo".to_string(),
            false,
            BackendStepMeta::default(),
        ));
    }
    Err(TurnExecError {
        code: "PLUGIN_UNAVAILABLE",
        plugin_id: Some(pinned.bundle.reasoning_dag.default_backend_plugin.clone()),
        message: "no ExecutionBackend plugin loaded".to_string(),
    })
}
