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
use crate::util::{log_warn, now_ms, now_rfc3339};
use mini_config::{
    CheckpointBranchStatus, CheckpointCompactionStatus, CheckpointData, CheckpointKind,
    CompressedCheckpoint, EventScope, MessageRole, ModelMessage, ModelToolCall,
    ToolIdempotencyRecord, CURRENT_POLICY_VERSION, CURRENT_TOOL_SCHEMA_VERSION,
    TOOL_SCHEMA_V2_MANIFEST,
};
use mini_operators::{
    turn_loop_step_chip, TurnLoopAction, TurnLoopStepRequest, DEFAULT_TURN_LOOP_STEP_POLICY,
};
use pipeline_runtime::ontology::CompositeChip;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;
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

fn truncate_chars(raw: &str, max_chars: usize) -> String {
    let mut chars = raw.chars();
    let head: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{head}…")
    } else {
        head
    }
}

fn build_resumed_tail_recap(rt: &MiniRuntime, task_id: &str) -> Option<String> {
    let (entries, _, _) = rt.store.read_journal_tail(task_id, 16, 48 * 1024).ok()?;
    let mut lines = Vec::new();
    for e in entries {
        match e.kind.as_str() {
            "checkpoint" => {
                if let Some(s) = e.data.get("summary").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                    lines.push(format!("[checkpoint] {}", truncate_chars(s, 800)));
                }
            }
            "model.text" => {
                if let Some(s) = e.data.get("text").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                    lines.push(format!("[assistant] {}", truncate_chars(s, 400)));
                }
            }
            "tool.call" => {
                if let Some(name) = e.data.get("name").and_then(Value::as_str) {
                    lines.push(format!("[tool.call] {name}"));
                }
            }
            "tool.result" => {
                let name = e.data.get("name").and_then(Value::as_str).unwrap_or("tool");
                let ok = e.data.get("ok").and_then(Value::as_bool).unwrap_or(true);
                let out = e
                    .data
                    .get("output")
                    .and_then(|v| v.as_str().map(str::to_string).or_else(|| Some(v.to_string())))
                    .unwrap_or_default();
                lines.push(format!("[tool.result {name} ok={ok}] {}", truncate_chars(&out, 400)));
            }
            _ => {}
        }
    }
    if lines.is_empty() {
        return None;
    }
    let joined = lines.join("\n");
    Some(truncate_chars(&joined, 6000))
}

fn append_journal_kv(rt: &MiniRuntime, task_id: &str, kind: &str, data: BTreeMap<String, Value>) {
    if let Err(err) = rt.store.append_journal_entry(task_id, kind, data) {
        log_warn(&format!("append journal {kind} for {task_id}"), err);
    }
}

fn update_task_live_progress(
    rt: &MiniRuntime,
    task_id: &str,
    scope: &EventScope,
    step: usize,
    tool_calls: usize,
    note: Option<&str>,
) {
    let mut updated_opt = None;
    if let Some(mut task) = rt.store.snapshot().tasks.get(task_id).cloned() {
        task.updated_at = now_rfc3339();
        task.turn_count = task.turn_count.max((step + 1) as u64);
        task.extra.insert(
            "liveStats".to_string(),
            json!({ "step": step + 1, "toolCalls": tool_calls }),
        );
        if let Some(n) = note.filter(|s| !s.is_empty()) {
            task.extra
                .insert("progressNote".to_string(), Value::String(truncate_chars(n, 240)));
        }
        updated_opt = Some(task.clone());
        rt.store.update_task_in_memory(task);
    }
    if let Some(t) = updated_opt {
        let ver = rt.bump_tasks_version();
        if let Err(err) = rt.sse.publish(
            "task.updated",
            scope.clone(),
            &json!({
                "taskId": t.task_id,
                "status": t.status,
                "stage": t.stage,
                "ownerEpoch": t.owner_epoch,
                "turnCount": t.turn_count,
                "tasksVersion": ver,
            }),
        ) {
            log_warn("publish step task.updated", err);
        }
    }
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
    let system_prefix = pinned
        .bundle
        .role_prompts
        .get(&req.role)
        .map(|r| r.system_prefix.clone())
        .unwrap_or_else(|| "Default coordinator prefix.".to_string());
    let role_allowed = pinned
        .bundle
        .role_prompts
        .get(&req.role)
        .map(|r| r.allowed_tools.clone())
        .unwrap_or_default();

    let user_prompt = if !req.record_user_chat && req.scripted_steps.is_empty() {
        match build_resumed_tail_recap(&rt, &req.task_id) {
            Some(recap) => format!("{}\n\n[Prior Progress Recap]\n{}", req.message, recap),
            None => req.message.clone(),
        }
    } else {
        req.message.clone()
    };

    let mut messages = vec![
        ModelMessage {
            role: MessageRole::System,
            content: system_prefix.clone(),
            images: Vec::new(),
            tool_calls: Vec::new(),
            tool_call_id: None,
            extra: BTreeMap::new(),
        },
        ModelMessage {
            role: MessageRole::User,
            content: user_prompt,
            images: Vec::new(),
            tool_calls: Vec::new(),
            tool_call_id: None,
            extra: BTreeMap::new(),
        },
    ];
    if req.record_user_chat {
        if let Err(err) = rt.store.append_chat_message_envelope(
            &req.agent_key,
            &req.session_id,
            "user",
            &req.message,
            Some(&req.task_id),
        ) {
            log_warn("append user chat message", err);
        }
    }

    let mut final_reply = String::new();
    let mut backend_used = String::new();
    let mut tool_calls_executed = 0usize;
    let mut steps_executed = 0usize;
    let mut stopped = false;
    let mut awaiting_human = false;
    let mut compacted_cp_id: Option<String> = None;
    let chip = turn_loop_step_chip();

    for step in 0..req.max_steps.max(1) {
        rt.scheduler.mark_step(&req.task_id, (step + 1) as u32);
        // Check mid-run stop / steer signals.
        if sig_rx.has_changed().unwrap_or(false) {
            let sig = sig_rx.borrow_and_update().clone();
            match sig {
                TaskSignal::Stop(reason) => {
                    stopped = true;
                    compacted_cp_id = commit_fold_checkpoint(&rt, &req.task_id, &format!("stopped: {reason}"), step as u64);
                    break;
                }
                TaskSignal::Steer(note) => {
                    messages.push(ModelMessage {
                        role: MessageRole::User,
                        content: note,
                        images: Vec::new(),
                        tool_calls: Vec::new(),
                        tool_call_id: None,
                        extra: BTreeMap::new(),
                    });
                }
                TaskSignal::None => {}
            }
        }
        for note in rt.scheduler.drain_steers(&req.task_id) {
            messages.push(ModelMessage {
                role: MessageRole::User,
                content: note,
                images: Vec::new(),
                tool_calls: Vec::new(),
                tool_call_id: None,
                extra: BTreeMap::new(),
            });
        }

        // Pure chip adjudication of context pressure before model call.
        let est_tokens: u32 = req
            .estimated_context_tokens
            .map(|n| n as u32)
            .unwrap_or_else(|| messages.iter().map(|m| (m.content.len() / 4) as u32).sum::<u32>().max(64));
        let win_tokens: u32 = req.context_window_tokens.unwrap_or(128_000).max(1) as u32;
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
        if loop_verdict.action == TurnLoopAction::CompactCheckpoint {
            compacted_cp_id = commit_fold_checkpoint(&rt, &req.task_id, "auto context compaction", step as u64);
        }

        if let Some(d) = req.delay_ms.filter(|d| *d > 0) {
            sleep(Duration::from_millis(d.min(30_000))).await;
        }

        steps_executed += 1;
        let (reply_text, reasoning_text, tool_calls, used_backend) =
            invoke_backend_step(&rt, &pinned, &req, &messages, &system_prefix, step, &scope).await?;
        backend_used = used_backend;

        if !reasoning_text.is_empty() {
            append_journal_kv(
                &rt,
                &req.task_id,
                "model.reasoning",
                BTreeMap::from([("text".to_string(), json!(reasoning_text))]),
            );
            if let Err(err) = rt.sse.publish(
                "model.text",
                scope.clone(),
                &json!({
                    "taskId": req.task_id,
                    "data": { "taskId": req.task_id, "reasoningDelta": reasoning_text },
                }),
            ) {
                log_warn("publish model.text reasoningDelta", err);
            }
        }

        if !reply_text.is_empty() {
            append_journal_kv(
                &rt,
                &req.task_id,
                "model.text",
                BTreeMap::from([("text".to_string(), json!(reply_text))]),
            );
            if let Err(err) = rt.sse.publish(
                "model.text",
                scope.clone(),
                &json!({
                    "taskId": req.task_id,
                    "data": { "taskId": req.task_id, "textDelta": reply_text },
                }),
            ) {
                log_warn("publish model.text textDelta", err);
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
                if let Err(err) = rt.store.append_chat_message_envelope(
                    &req.agent_key,
                    &req.session_id,
                    "assistant",
                    &final_reply,
                    Some(&req.task_id),
                ) {
                    log_warn("append final assistant chat message", err);
                }
            }
            update_task_live_progress(
                &rt,
                &req.task_id,
                &scope,
                step,
                tool_calls_executed,
                if final_reply.is_empty() { None } else { Some(&final_reply) },
            );
            break;
        }

        let mut ended_turn = false;
        let mut last_tool_note: Option<String> = None;
        // Record assistant tool_calls turn so OpenAI/Anthropic history and plugin-http-llm
        // `scriptedSteps` assistant-count indexing stay strictly synchronized.
        messages.push(ModelMessage {
            role: MessageRole::Assistant,
            content: reply_text.clone(),
            images: Vec::new(),
            tool_calls: tool_calls.clone(),
            tool_call_id: None,
            extra: BTreeMap::new(),
        });
        for tc in tool_calls {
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
            let res = execute_tool_v2(&tc.name, &tc.arguments, &ctx).await;
            let dur_ms = started.elapsed().as_millis() as u64;
            tool_calls_executed += 1;
            last_tool_note = Some(format!("{} ({})", tc.name, if res.ok { "ok" } else { "err" }));

            let output_preview = truncate_chars(&res.output.to_string(), 4096);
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
                outcome: Some(res.output.clone()),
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

            if tc.name == "ask.user" {
                awaiting_human = true;
            }
            if res.ends_turn {
                ended_turn = true;
            }
            messages.push(ModelMessage {
                role: MessageRole::Tool,
                content: res.output.to_string(),
                images: Vec::new(),
                tool_calls: Vec::new(),
                tool_call_id: Some(tc.id.clone()),
                extra: BTreeMap::new(),
            });
        }
        update_task_live_progress(
            &rt,
            &req.task_id,
            &scope,
            step,
            tool_calls_executed,
            last_tool_note.as_deref().or(if reply_text.is_empty() { None } else { Some(&reply_text) }),
        );
        if ended_turn {
            break;
        }
    }

    drop(active_guard);

    // Wire `ScopedBoardRouteChip` completion auto-mention routing when task exists in store.
    if !stopped && !awaiting_human {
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

    Ok(MultiTurnOutcome {
        ok: true,
        task_id: req.task_id,
        final_reply,
        backend_used,
        steps_executed,
        tool_calls_executed,
        stopped,
        awaiting_human,
        compacted_checkpoint_id: compacted_cp_id,
        pinned_bundle_version: pinned.version.clone(),
        pinned_bundle_revision: pinned.revision,
        policy_version: CURRENT_POLICY_VERSION.to_string(),
        tool_schema_version: CURRENT_TOOL_SCHEMA_VERSION.to_string(),
    })
}

fn normalize_wire_protocol(raw: Option<&str>) -> &'static str {
    let lower = raw.unwrap_or("").trim().to_ascii_lowercase();
    if lower.contains("anthropic") {
        "anthropic-messages"
    } else if lower.contains("responses") {
        "openai-responses"
    } else {
        "openai-chat-completions"
    }
}

struct ResolvedHttpProvider {
    provider_id: String,
    protocol: &'static str,
    base_url: String,
    api_key: String,
    model: String,
    headers: BTreeMap<String, String>,
    timeout_ms: u64,
}

fn resolve_http_provider_from_config(
    rt: &MiniRuntime,
    project_id: Option<&str>,
    role: &str,
) -> Option<ResolvedHttpProvider> {
    let cfg = rt.kernel_config.load();
    let proj_ov = project_id.and_then(|p| cfg.project_provider_overrides.get(p));
    let proj_role = proj_ov.and_then(|p| p.subagent_defaults.get(role));
    let role_def = cfg.subagent_defaults.get(role);

    let mut provider_candidates: Vec<(String, Option<String>)> = Vec::new();
    let mut push_cand = |pid: Option<&String>, model: Option<&String>| {
        if let Some(id) = pid.filter(|s| !s.is_empty()) {
            provider_candidates.push((id.clone(), model.cloned()));
        }
    };
    if let Some(pr) = proj_role {
        push_cand(pr.provider.as_ref(), pr.model.as_ref());
        push_cand(pr.fallback_provider.as_ref(), pr.fallback_model.as_ref());
    }
    if let Some(rd) = role_def {
        push_cand(rd.provider.as_ref(), rd.model.as_ref());
        push_cand(rd.fallback_provider.as_ref(), rd.fallback_model.as_ref());
    }
    if let Some(po) = proj_ov {
        push_cand(po.default_provider.as_ref(), po.default_model.as_ref());
        push_cand(
            po.default_fallback_provider.as_ref(),
            po.default_fallback_model.as_ref(),
        );
    }
    push_cand(cfg.default_provider_id.as_ref(), cfg.default_model_id.as_ref());
    push_cand(
        cfg.default_fallback_provider_id.as_ref(),
        cfg.default_fallback_model_id.as_ref(),
    );

    for (pid, model_hint) in provider_candidates {
        let Some(entry) = cfg.provider_pool.get(&pid) else {
            continue;
        };
        if !entry.enabled || !matches!(entry.kind.as_str(), "http" | "openai" | "anthropic" | "") {
            continue;
        }
        let Some(base_url) = entry.base_url.as_ref().filter(|s| !s.is_empty()) else {
            continue;
        };
        let model = model_hint
            .filter(|s| !s.is_empty())
            .or_else(|| entry.model.clone().filter(|s| !s.is_empty()))
            .unwrap_or_else(|| "auto".to_string());
        return Some(ResolvedHttpProvider {
            provider_id: pid,
            protocol: normalize_wire_protocol(entry.protocol.as_deref()),
            base_url: base_url.clone(),
            api_key: entry.api_key.clone().unwrap_or_default(),
            model,
            headers: entry.headers.clone(),
            timeout_ms: entry
                .timeout_ms
                .unwrap_or(entry.first_response_timeout_ms)
                .max(30_000),
        });
    }
    None
}

async fn invoke_backend_step(
    rt: &MiniRuntime,
    pinned: &Arc<crate::declarative_host::DeclarativeSnapshot>,
    req: &MultiTurnRequest,
    messages: &[ModelMessage],
    system_prefix: &str,
    step: usize,
    scope: &EventScope,
) -> Result<(String, String, Vec<ModelToolCall>, String), TurnExecError> {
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
    let configured_http = if !use_echo {
        resolve_http_provider_from_config(rt, req.project_id.as_deref(), &req.role)
    } else {
        None
    };

    // Never fall back to `plugin-pi`/`plugin-agy` when the role/project resolves to an HTTP provider.
    let routed_pid = if configured_http.is_some() {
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
        let resolved_http = if pid == "plugin-http-llm" && !use_echo {
            configured_http
        } else {
            None
        };
        let role_allowed = pinned
            .bundle
            .role_prompts
            .get(&req.role)
            .map(|r| r.allowed_tools.as_slice())
            .unwrap_or(&[]);
        let tools_json: Vec<Value> = TOOL_SCHEMA_V2_MANIFEST
            .iter()
            .filter(|t| role_allowed.is_empty() || role_allowed.iter().any(|a| a == t.name))
            .map(|t| {
                json!({
                    "name": t.name,
                    "description": t.summary,
                    "parameters": { "type": "object", "properties": {}, "additionalProperties": true },
                })
            })
            .collect();

        let mut params = json!({
            "taskId": req.task_id,
            "prompt": req.message,
            "messages": messages,
            "systemPrefix": system_prefix,
            "maxTokens": pinned.bundle.reasoning_dag.max_output_tokens,
            "bundleVersion": pinned.version,
            "bundleRevision": pinned.revision,
            "scriptedSteps": req.scripted_steps,
            "step": step,
        });
        let mut rpc_timeout = Duration::from_secs(30);
        if let Some(hp) = resolved_http {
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
            rpc_timeout = Duration::from_millis(hp.timeout_ms.max(90_000));
        } else if pid == "plugin-http-llm" && use_echo {
            if let Some(obj) = params.as_object_mut() {
                obj.insert("provider".to_string(), json!("echo"));
            }
        }
        match rt.plugins.call_rpc(&pid, method, params, rpc_timeout).await {
            Ok(val) => {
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
                let mut reasoning_acc = val
                    .get("reasoning")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                if let Some(events) = val.get("events").and_then(Value::as_array) {
                    for ev in events {
                        let ev_type = ev.get("type").and_then(Value::as_str);
                        if matches!(ev_type, Some("reasoning.delta" | "reasoning_delta")) {
                            if let Some(d) = ev.get("delta").and_then(Value::as_str) {
                                reasoning_acc.push_str(d);
                            }
                            if let Err(err) = rt.sse.publish(
                                "reasoning.delta",
                                scope.clone(),
                                &json!({ "taskId": req.task_id, "delta": ev["delta"] }),
                            ) {
                                log_warn("publish reasoning.delta", err);
                            }
                        }
                    }
                }
                return Ok((text, reasoning_acc, calls, pid));
            }
            Err(err) if rt.config.provider_mode == ProviderMode::FakeEcho => {
                log_warn("plugin backend error, using fake echo fallback", err);
            }
            Err(err) => {
                return Err(TurnExecError {
                    code: "BACKEND_RPC_FAILED",
                    plugin_id: Some(pid),
                    message: err,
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
            return Ok((text, String::new(), calls, "kernel-echo".to_string()));
        }
        return Ok((
            format!("[echo rev={} step={}] {}", pinned.revision, step, req.message),
            String::new(),
            Vec::new(),
            "kernel-echo".to_string(),
        ));
    }
    Err(TurnExecError {
        code: "PLUGIN_UNAVAILABLE",
        plugin_id: Some(pinned.bundle.reasoning_dag.default_backend_plugin.clone()),
        message: "no ExecutionBackend plugin loaded".to_string(),
    })
}

fn commit_fold_checkpoint(
    rt: &MiniRuntime,
    task_id: &str,
    summary: &str,
    turn_count: u64,
) -> Option<String> {
    let cp_id = format!("cp-{}-{}", now_ms(), turn_count);
    let cp = CheckpointData {
        checkpoint_id: cp_id.clone(),
        summary: summary.to_string(),
        detail: String::new(),
        created_at: now_rfc3339(),
        turn_count,
        parent_checkpoint_id: None,
        kind: CheckpointKind::AutoRotation,
        compaction_status: CheckpointCompactionStatus::MechanicalOnly,
        branch_status: CheckpointBranchStatus::Active,
        journal_from_seq: None,
        journal_to_seq: None,
        tags: vec!["auto".to_string()],
        compressed: Some(CompressedCheckpoint {
            summary: summary.to_string(),
            purpose: None,
            process: None,
            result: None,
            key_facts: Vec::new(),
            artifacts: Vec::new(),
            extra: BTreeMap::new(),
        }),
        recovery_state: None,
        policy_version: Some(CURRENT_POLICY_VERSION.to_string()),
        tool_schema_version: Some(CURRENT_TOOL_SCHEMA_VERSION.to_string()),
        extra: BTreeMap::new(),
    };
    match rt.store.save_checkpoint(task_id, &cp) {
        Ok(_path) => Some(cp_id),
        Err(err) => {
            log_warn("save fold checkpoint", err);
            None
        }
    }
}
