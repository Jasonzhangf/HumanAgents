// @evolution:slow-bedrock
use super::*;
use crate::managed_exec::LocalShellExecutionInput;
use crate::EffectivePermissionInput;
use ha_operators::context_op::layers::TransientPrompt;
use ha_operators::fsm::turn_tool_policy_op::{tool_turn_still_running, ToolJournalFailure};
use pipeline_runtime::ontology::CompositeChip;
use std::sync::Arc;

/// Waits until `abort_rx` observes `true`. If the sender is dropped before signalling `true`,
/// parks cleanly (`pending()`) instead of busy-spinning or falsely cancelling an active tool.
async fn wait_for_abort(abort_rx: &mut watch::Receiver<bool>) {
    loop {
        if *abort_rx.borrow() {
            return;
        }
        if abort_rx.changed().await.is_err() {
            std::future::pending::<()>().await;
        }
    }
}

#[derive(Debug, Clone, Default)]
pub(crate) struct IncrementalResourceLedger {
    pub seeded: bool,
    pub last_seq: u64,
    pub entries: Vec<ha_types::JournalEntry>,
}

impl IncrementalResourceLedger {
    #[inline]
    pub fn is_resource_ledger_tool(name: &str) -> bool {
        ha_operators::runtime_wire_op::is_resource_ledger_tracked_tool(name)
    }

    pub fn observe_journal_entry(&mut self, entry: &ha_types::JournalEntry, tool_name: &str) {
        if !self.seeded || entry.seq <= self.last_seq {
            return;
        }
        self.last_seq = entry.seq;
        if Self::is_resource_ledger_tool(tool_name) {
            self.entries.push(entry.clone());
        }
    }
}

pub(crate) struct TurnToolState {
    pub inbox: crate::inbox::InboxNotices,
    pub messages: Vec<ModelMessage>,
    pub turn_file_changes: Vec<FileChangeRecord>,
    pub turn_tool_calls_used: usize,
    pub turn_tool_trace: Vec<String>,
    pub last_failed_tool: Option<String>,
    pub consecutive_tool_failures: u8,
    pub repeat_tool_chain: ha_operators::fsm::RepeatToolChain,
    pub readonly_exploration_state: ha_operators::fsm::ReadonlyExplorationState,
    pub unsaved_progress_state: ha_operators::fsm::UnsavedProgressPacingState,
    pub resource_ledger: IncrementalResourceLedger,
    pub consumed_journal_len: usize,
    pub checkpoint_count: usize,
    pub seen_goal_patch_seq: u64,
    pub folded_goal_patch_seq: u64,
    pub frozen_len: usize,
    pub cached_tool_tokens: usize,
    pub unanswered_human_steps: Option<u8>,
}

pub(crate) struct ToolBatchOutcome {
    pub turn_ended: bool,
    pub state: TurnToolState,
    pub prompt: Option<TransientPrompt>,
}

pub(crate) use ha_operators::fsm::TurnToolPolicy;

/// Deterministic row describing a high-risk external side-effect tool protected by WAL
/// `tool.side_effect_committed` idempotency deduplication (ADR §5.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[doc(hidden)]
pub struct HighRiskIdempotentToolRule {
    pub tool_name: &'static str,
    pub required_action: Option<&'static str>,
    pub side_effect_domain: &'static str,
}

/// Authoritative allowlist of high-risk external side-effect tools guarded by `tool_call_id`
/// WAL deduplication. Ordinary local shell commands (`exec.op(action="run")` / `exec_command`)
/// are intentionally EXCLUDED.
pub(crate) const HIGH_RISK_IDEMPOTENT_EXTERNAL_TOOLS: &[HighRiskIdempotentToolRule] = &[
    HighRiskIdempotentToolRule {
        tool_name: "qqbot.send",
        required_action: None,
        side_effect_domain: "qqbot_channel",
    },
    HighRiskIdempotentToolRule {
        tool_name: "exec.op",
        required_action: Some("remote_run"),
        side_effect_domain: "zterm_remote_exec",
    },
    HighRiskIdempotentToolRule {
        tool_name: "remote.exec",
        required_action: None,
        side_effect_domain: "zterm_remote_exec",
    },
    HighRiskIdempotentToolRule {
        tool_name: "mcp.call",
        required_action: None,
        side_effect_domain: "mcp_external",
    },
];

#[doc(hidden)]
pub fn match_high_risk_idempotent_external_tool(
    call: &ToolCall,
) -> Option<&'static HighRiskIdempotentToolRule> {
    let action = call
        .arguments
        .get("action")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_ascii_lowercase());
    appsdk_table_engine::find_rule(HIGH_RISK_IDEMPOTENT_EXTERNAL_TOOLS, |rule| {
        rule.tool_name == call.name.as_str()
            && rule
                .required_action
                .is_none_or(|req| action.as_deref() == Some(req))
    })
    .expect("HIGH_RISK_IDEMPOTENT_EXTERNAL_TOOLS must be conflict-free")
}

pub(crate) fn build_external_tool_idempotency_key(
    task_id: &str,
    call: &ToolCall,
    rule: &HighRiskIdempotentToolRule,
) -> String {
    format!(
        "{}:{}:{}",
        rule.side_effect_domain,
        task_id.trim(),
        call.call_id.trim()
    )
}

/// Checks the task WAL for an already-committed `tool.side_effect_committed` entry before
/// running a high-risk external side-effect tool; appends a durable fsynced marker on completion.
/// Returns `(result, was_deduplicated)`.
#[doc(hidden)]
pub async fn execute_with_external_side_effect_idempotency<F, Fut>(
    store: &ha_store::JsonlStore,
    task_id: &str,
    call: &ToolCall,
    wire_exec: F,
) -> Result<(ha_types::ToolResult, bool), ha_types::KernelError>
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = ha_types::ToolResult>,
{
    let Some(rule) = match_high_risk_idempotent_external_tool(call) else {
        return Ok((wire_exec().await, false));
    };
    let call_id = call.call_id.trim();
    if call_id.is_empty() {
        return Ok((wire_exec().await, false));
    }
    let idempotency_key = build_external_tool_idempotency_key(task_id, call, rule);
    if let Some(cached) = store.find_committed_side_effect(task_id, call_id, &idempotency_key) {
        return Ok((
            ha_types::ToolResult {
                call_id: call.call_id.clone(),
                name: call.name.clone(),
                ok: cached.ok,
                output: cached.output,
                semantic: None,
            },
            true,
        ));
    }
    let tr = wire_exec().await;
    let rec = ha_types::ToolSideEffectCommitRecord {
        tool_call_id: call_id.to_string(),
        idempotency_key,
        tool_name: call.name.clone(),
        side_effect_domain: rule.side_effect_domain.to_string(),
        ok: tr.ok,
        output: tr.output.clone(),
        committed_at: chrono::Utc::now().to_rfc3339(),
    };
    store.record_committed_side_effect(task_id, &rec)?;
    Ok((tr, false))
}

/// Pure reduction of a single tool result into trace/journal payloads and failure streak tracking.
pub(crate) struct ReducedToolRecord {
    pub display_tool_name: String,
    pub trace_label: String,
    pub trace_entry: BTreeMap<String, Value>,
    pub journal_entry: BTreeMap<String, Value>,
    pub needs_spill: bool,
    pub needs_trace_blob_spill: bool,
}

fn clip_chars(text: &str, max_chars: usize, suffix: &str) -> (String, bool) {
    if text.chars().count() <= max_chars {
        return (text.to_string(), false);
    }
    let mut cut: String = text.chars().take(max_chars).collect();
    cut.push_str(suffix);
    (cut, true)
}

fn clip_diff_chars(diff: Option<&str>, max_chars: usize) -> Option<String> {
    diff.map(|d| clip_chars(d, max_chars, "\n... (diff truncated)").0)
}

pub(crate) fn bound_file_changes_for_persistence_with_tunables(
    changes: &[FileChangeRecord],
    ctx_tunables: &ha_types::ContextTunables,
) -> Vec<FileChangeRecord> {
    ha_operators::shared_chips::shared_bound_file_changes_for_persistence(
        changes,
        ctx_tunables.persisted_file_changes_max,
        ctx_tunables.persisted_file_changes_with_diff_max,
        ctx_tunables.persisted_file_change_diff_chars,
    )
}

pub(crate) fn merge_bounded_turn_file_changes_with_tunables(
    dst: &mut Vec<FileChangeRecord>,
    incoming: &[FileChangeRecord],
    ctx_tunables: &ha_types::ContextTunables,
) {
    if incoming.is_empty() {
        return;
    }
    dst.extend(incoming.iter().cloned());
    *dst = bound_file_changes_for_persistence_with_tunables(dst, ctx_tunables);
}

pub(crate) fn merge_bounded_turn_file_changes(
    dst: &mut Vec<FileChangeRecord>,
    incoming: &[FileChangeRecord],
) {
    merge_bounded_turn_file_changes_with_tunables(
        dst,
        incoming,
        &ha_types::ContextTunables::default(),
    );
}

fn effective_tool_output_inline_char_limit(
    tool_name: &str,
    ctx_tunables: &ha_types::ContextTunables,
) -> usize {
    let base = ha_operators::tool_ops::tool_output_inline_char_limit(tool_name);
    if base <= ha_operators::tool_ops::HIGH_NOISE_TOOL_OUTPUT_INLINE_CHAR_LIMIT {
        ctx_tunables.tool_output_inline_high_noise_chars
    } else {
        ctx_tunables.tool_output_inline_default_chars
    }
}

pub(crate) fn reduce_single_tool_result_with_tunables(
    call: &ToolCall,
    tr: &ha_types::ToolResult,
    duration_ms: u128,
    round_model_timing: &Value,
    trace_path_display: &str,
    ctx_tunables: &ha_types::ContextTunables,
) -> ReducedToolRecord {
    let max_journal_tool_chars = ctx_tunables.journal_tool_output_preview_chars;
    let max_tool_model_chars = effective_tool_output_inline_char_limit(&tr.name, ctx_tunables);

    let parsed_shell = if let Some(sem) = tr.semantic.as_ref() {
        sem.shell_tool.clone()
    } else {
        parse_shell_tool_call(call)
    };
    let display_tool_name = parsed_shell
        .as_ref()
        .map(|sh| sh.display_name.clone())
        .unwrap_or_else(|| tr.name.clone());
    let purpose_hint = call
        .arguments
        .get("purpose")
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
        .map(|s| format!(":{}", s.chars().take(28).collect::<String>()))
        .unwrap_or_default();
    let trace_label = format!(
        "{}{}({})",
        display_tool_name,
        purpose_hint,
        if tr.ok { "ok" } else { "失败" }
    );

    let read_info = if tr.ok && ha_operators::runtime_wire_op::is_read_file_info_tool(tr.name.as_str()) {
        call.arguments
            .get("path")
            .and_then(|v| v.as_str())
            .map(|p| {
                json!({
                    "path": p,
                    "lines": tr.output.lines().count(),
                    "bytes": tr.output.len(),
                })
            })
    } else {
        None
    };

    let bounded_semantic = tr.semantic.as_ref().map(|sem| {
        let mut cloned = sem.clone();
        cloned.file_changes =
            bound_file_changes_for_persistence_with_tunables(&sem.file_changes, ctx_tunables);
        cloned.diff = cloned
            .file_changes
            .first()
            .and_then(|fc| fc.diff.clone())
            .or_else(|| {
                clip_diff_chars(sem.diff.as_deref(), ctx_tunables.persisted_file_change_diff_chars)
            });
        cloned
    });
    let trace_inline_limit = ctx_tunables.trace_tool_output_inline_chars;
    let orig_chars = tr.output.chars().count();
    let should_spill_trace_blob = ha_operators::fsm::evaluate_lossless_blob_spill_policy(
        orig_chars,
        trace_inline_limit,
    ) == ha_operators::fsm::LosslessBlobSpillAction::SpillLosslessBlobAndPreview;
    let (bounded_trace_output, trace_output_truncated) = if should_spill_trace_blob {
        clip_chars(
            &tr.output,
            trace_inline_limit,
            &format!("\n... [trace preview bounded at {trace_inline_limit} chars]"),
        )
    } else {
        (tr.output.clone(), false)
    };

    let mut trace_entry = BTreeMap::new();
    trace_entry.insert("callId".into(), Value::String(tr.call_id.clone()));
    trace_entry.insert("name".into(), Value::String(tr.name.clone()));
    trace_entry.insert("ok".into(), Value::Bool(tr.ok));
    trace_entry.insert("durationMs".into(), Value::from(duration_ms as u64));
    trace_entry.insert("output".into(), Value::String(bounded_trace_output));
    if trace_output_truncated {
        trace_entry.insert("outputTruncated".into(), Value::Bool(true));
        trace_entry.insert("originalOutputBytes".into(), Value::from(tr.output.len() as u64));
        trace_entry.insert("originalOutputChars".into(), Value::from(orig_chars as u64));
    }
    if let Some(ref sem) = bounded_semantic {
        trace_entry.insert("semantic".into(), json!(sem));
    }
    if let Some(ref sh) = parsed_shell {
        trace_entry.insert("shellTool".into(), json!(sh));
    }
    if let Some(fc) = bounded_semantic.as_ref().and_then(|s| s.file_changes.first()) {
        trace_entry.insert(
            "fileChange".into(),
            json!({
                "path": fc.path,
                "added": fc.added,
                "removed": fc.removed,
                "diff": fc.diff,
            }),
        );
    }
    if let Some(ref ri) = read_info {
        trace_entry.insert("readInfo".into(), ri.clone());
    }
    trace_entry.insert("modelTiming".into(), round_model_timing.clone());

    let mut journal_entry = BTreeMap::new();
    journal_entry.insert("callId".into(), Value::String(tr.call_id.clone()));
    journal_entry.insert("name".into(), Value::String(tr.name.clone()));
    journal_entry.insert("ok".into(), Value::Bool(tr.ok));
    journal_entry.insert("durationMs".into(), Value::from(duration_ms as u64));
    if let Some(ref sem) = bounded_semantic {
        journal_entry.insert("semantic".into(), json!(sem));
    }
    if let Some(ref sh) = parsed_shell {
        journal_entry.insert("shellTool".into(), json!(sh));
    }
    if let Some(fc) = bounded_semantic.as_ref().and_then(|s| s.file_changes.first()) {
        journal_entry.insert(
            "fileChange".into(),
            json!({
                "path": fc.path,
                "added": fc.added,
                "removed": fc.removed,
                "diff": fc.diff,
            }),
        );
    }
    if let Some(ref ri) = read_info {
        journal_entry.insert("readInfo".into(), ri.clone());
    }
    journal_entry.insert("modelTiming".into(), round_model_timing.clone());
    if tr.output.chars().count() > max_journal_tool_chars {
        let preview: String = tr.output.chars().take(max_journal_tool_chars).collect();
        journal_entry.insert("output".into(), Value::String(preview));
        journal_entry.insert("truncated".into(), Value::Bool(true));
        journal_entry.insert(
            "tracePath".into(),
            Value::String(trace_path_display.to_string()),
        );
    } else {
        journal_entry.insert("output".into(), Value::String(tr.output.clone()));
    }

    ReducedToolRecord {
        display_tool_name,
        trace_label,
        trace_entry,
        journal_entry,
        needs_spill: tr.output.chars().count() > max_tool_model_chars,
        needs_trace_blob_spill: should_spill_trace_blob,
    }
}


/// Formats a semantic stage-progress save reminder for the model. The runtime keeps its own
/// automatic compaction policy internal; the model only decides when a stage conclusion or
/// progress is worth saving.
pub(crate) fn stage_progress_save_hint(trigger: &str) -> String {
    format!(
        "<checkpoint-pacing-hint trigger=\"{trigger}\">\n当前已有未保存的阶段进展。阶段结束、用户切换话题，或中途发现新问题/报错准备切入排障/返工前（成功、失败、阻塞、否证均可），立即调用 `checkpoint.op(action=\"save\", title=\"<=50字最小概要\", summary=\"150-500字折叠概要\", detail=\"完整原文与证据\", verifiedFacts=[...], nextGoal=\"...\")` 保存阶段进度（三段式）；记录已知事实与待解问题后继续当前任务（非跨 Agent 交接）。\n</checkpoint-pacing-hint>"
    )
}

pub(crate) fn replace_progress_save_hint(raw: &str) -> String {
    let trigger = raw
        .split("trigger=\"")
        .nth(1)
        .and_then(|s| s.split('"').next())
        .unwrap_or("progress");
    stage_progress_save_hint(trigger)
}

impl KernelRuntime {
    fn record_tool_call(
        &self,
        task_id: &str,
        call: &ToolCall,
    ) -> Result<ha_types::JournalEntry, ha_types::KernelError> {
        let parsed_shell = parse_shell_tool_call(call);
        let mut data = BTreeMap::from([
            ("callId".into(), json!(call.call_id)),
            ("name".into(), json!(call.name)),
            ("arguments".into(), json!(call.arguments)),
        ]);
        if let Some(ref shell) = parsed_shell {
            data.insert("shellTool".into(), json!(shell));
        }
        let entry = self.store
            .append(&self.store.journal_path(task_id), "tool.call", data)?;
        let step_ctx = ha_operators::subjects::s11_session_live_projection::LiveToolStepPlanContext {
            call,
            parsed_shell: parsed_shell.as_ref(),
            semantic: None,
            output: None,
            event_ts: &entry.ts,
        };
        if let Ok(step_out) =
            ha_operators::subjects::s11_session_live_projection::s11_live_tool_step_plan().run(
                &step_ctx,
                ha_operators::subjects::s11_session_live_projection::LiveToolStepPlanRequest {
                    phase: ha_types::LiveToolPhase::Running,
                    duration_ms: None,
                    step_label_max_chars: ha_operators::subjects::s11_runtime_projection_plan::DEFAULT_CALLCHAIN_PROJECTION_POLICY_TABLE.step_label_max_chars,
                },
            )
        {
            self.record_task_live_tool_step(
                task_id,
                "tool.call",
                None,
                &entry.ts,
                step_out.step,
                &step_out.formatted_label,
            );
        } else {
            self.record_task_execution_activity(
                task_id,
                "tool.call",
                &entry.ts,
                Some(&format!("执行工具：{}", call.name)),
            );
        }
        let mut payload = json!({
            "taskId": task_id,
            "callId": call.call_id,
            "name": call.name,
        });
        self.attach_live_activity_fields(task_id, &mut payload);
        self.broadcast_update("tool.started", payload);
        Ok(entry)
    }

    fn stop_tool_batch(
        &self,
        snap: &TaskSnapshot,
        phase: ToolJournalFailure,
        err: ha_types::KernelError,
        pending: &[ToolCall],
        mut state: TurnToolState,
    ) -> ToolBatchOutcome {
        let task_id = &snap.task_id;
        let (code, description, may_fail) = phase.policy();
        let mut message = format!("{description}，本轮已中止：{err}");
        if may_fail {
            let write = self.record_authorized_failure(
                crate::review_gate::TurnFailureAuthority::Running(snap), code, &message,
            );
            match write {
                Ok(true) => {}
                Ok(false) | Err(KernelError::CasConflict { .. }) => {
                    message.push_str("。本轮已无执行权，保留当前任务状态。");
                }
                Err(write_err) => {
                    message.push_str(&format!("。未能登记任务失败，原因是 {write_err}"));
                    eprintln!("task {task_id}: {message}");
                }
            }
        }
        let call_id = pending
            .first()
            .filter(|_| phase == ToolJournalFailure::Result)
            .map(|call| &call.call_id);
        self.broadcast_update(
            "task.state_anomaly",
            json!({
                "taskId": task_id, "reason": code, "message": message,
                "callId": call_id,
            }),
        );
        state
            .messages
            .extend(pending.iter().map(|call| ModelMessage {
                role: MessageRole::Tool,
                content: message.clone(),
                images: Vec::new(),
                tool_calls: Vec::new(),
                tool_call_id: Some(call.call_id.clone()),
            }));
        ToolBatchOutcome {
            turn_ended: true,
            state,
            prompt: None,
        }
    }

    pub(crate) async fn execute_turn_tools(
        self: &Arc<Self>,
        (task_id, snap, holder, role): (&str, &TaskSnapshot, &str, ConsoleAgentRole),
        (ws_root, tool_policy): (&PathBuf, &TurnToolPolicy),
        (tool_calls, round_model_timing): (Vec<ToolCall>, &Value),
        abort_rx: &mut watch::Receiver<bool>,
        mut state: TurnToolState,
    ) -> ToolBatchOutcome {
        let bedrock_tunables = self.bedrock_tunables();
        let max_read_image_bytes = bedrock_tunables.context.max_read_image_bytes as u64;
        let max_consecutive_tool_failures = bedrock_tunables
            .turn_loop
            .max_consecutive_tool_failures
            .clamp(1, u8::MAX as usize) as u8;

        // Unwrap any Layer-2 `tool.call(name, arguments)` envelopes BEFORE role budget,
        // authorization, and sandbox gates run so cold tools share 100% identical enforcement.
        let mut meta_denials: Vec<(usize, ha_types::ToolResult)> = Vec::new();
        let tool_calls: Vec<ToolCall> = tool_calls
            .into_iter()
            .enumerate()
            .map(|(idx, call)| match ha_operators::fsm::turn_tool_policy_op::unwrap_meta_tool_call(&call) {
                Ok(unwrapped) => unwrapped,
                Err(denied) => {
                    meta_denials.push((idx, denied));
                    call
                }
            })
            .collect();

        // Count tool calls strictly for telemetry observability; zero artificial request/call caps.
        state.turn_tool_calls_used = state.turn_tool_calls_used.saturating_add(tool_calls.len());

        // Non-blocking human-reply reminder for user-facing interactive roles:
        // Driven by pure policy table `SILENT_EXEC_REMINDER_POLICY_TABLE`; never hard-skips tools.
        let role_can_chat = ha_operators::fsm::lookup_role_policy_for_key(
            holder,
            snap.policy_subagent_role(),
            snap.is_design_member(),
        )
        .can_emit_user_chat;
        let batch_has_user_reply = tool_calls
            .iter()
            .any(ha_operators::fsm::is_user_reply_tool_call);
        let reply_reminder = ha_operators::fsm::evaluate_silent_exec_reminder(
            role_can_chat,
            batch_has_user_reply,
            state.unanswered_human_steps,
        );
        state.unanswered_human_steps = reply_reminder.next_unanswered_steps;
        let emit_unanswered_human_reminder = reply_reminder.emit_non_blocking_reminder;

        // Execute pre-dispatch gate through S5 Subject `S5_TOOL_EXEC_GATE`
        // (`AssembleEffectiveSandbox -> FilterAuthorizedToolCalls -> PlanToolBatchExecution`).
        let mut admitted_batch = admit_tool_exec_gate(
            self,
            (task_id, snap.turn_count as usize, snap),
            (holder, role, ws_root),
            tool_policy,
            tool_calls.clone(),
        )
        .expect("S5_TOOL_EXEC_GATE must admit valid tool gate request")
        .into_parts();

        let effective_sandbox = admitted_batch.effective_sandbox;
        let mut results_by_idx: std::collections::HashMap<usize, (ha_types::ToolResult, u128)> =
            admitted_batch
                .denied_results
                .into_iter()
                .map(|(idx, tr)| (idx, (tr, 0)))
                .collect();
        if !meta_denials.is_empty() {
            let meta_denied_indices: std::collections::BTreeSet<usize> =
                meta_denials.iter().map(|(idx, _)| *idx).collect();
            admitted_batch
                .authorized_calls
                .retain(|(idx, _)| !meta_denied_indices.contains(idx));
        }
        for (idx, tr) in meta_denials {
            results_by_idx.insert(idx, (tr, 0));
        }
        let parallel = admitted_batch.mode == ha_types::ToolBatchExecutionMode::ParallelReadonly;
        let parallel_batch = parallel.then_some(admitted_batch.authorized_calls);
        let ws_canon = std::fs::canonicalize(ws_root).unwrap_or_else(|_| ws_root.to_path_buf());
        let ws_canon_str = ws_canon.display().to_string();
        let is_runtime_data_root = {
            let data_canon = std::fs::canonicalize(&self.config.data_root)
                .unwrap_or_else(|_| self.config.data_root.clone());
            ws_canon == data_canon
        };

        let android_storage_policy_owned =
            match ha_operators::tool_ops::load_android_storage_policy_if_active(
                &self.config.data_root,
            ) {
                Ok(p) => p,
                Err(err) => {
                    eprintln!(
                        "[ha-runtime][tool_exec] android storage policy load failed; enforcing Fail-Closed default: {err}"
                    );
                    Some(ha_operators::android_storage_policy_op::AndroidStoragePolicyConfig::default())
                }
            };
        let tctx = ToolContext {
            task_id,
            agent_key: snap.agent_key.as_deref(),
            workspace_root: ws_root,
            logs_root: Some(&self.config.logs_root),
            sandbox: &effective_sandbox,
            is_runtime_data_root,
            android_storage_policy: android_storage_policy_owned
                .as_ref()
                .map(|p| (self.config.data_root.as_path(), p)),
        };
        self.note_task_live_tool_calls(task_id, tool_calls.len() as u64);
        if let Some(first_tool) = tool_calls.first() {
            let parsed_first = parse_shell_tool_call(first_tool);
            let now_ts = chrono::Utc::now().to_rfc3339();
            let first_ctx = ha_operators::subjects::s11_session_live_projection::LiveToolStepPlanContext {
                call: first_tool,
                parsed_shell: parsed_first.as_ref(),
                semantic: None,
                output: None,
                event_ts: &now_ts,
            };
            let res = ha_operators::subjects::s11_session_live_projection::s11_live_tool_step_plan().run(
                &first_ctx,
                ha_operators::subjects::s11_session_live_projection::LiveToolStepPlanRequest {
                    phase: ha_types::LiveToolPhase::Running,
                    duration_ms: None,
                    step_label_max_chars: ha_operators::subjects::s11_runtime_projection_plan::DEFAULT_CALLCHAIN_PROJECTION_POLICY_TABLE.step_label_max_chars,
                },
            );
            if let Ok(step_out) = res {
                self.note_task_live_step_label(task_id, &step_out.formatted_label);
            } else {
                let label = if tool_calls.len() > 1 {
                    format!("执行工具：{} 等 {} 项", first_tool.name, tool_calls.len())
                } else {
                    format!("执行工具：{}", first_tool.name)
                };
                self.note_task_live_step_label(task_id, &label);
            }
        }
        let mut turn_ended = false;
        let mut transient_images: Vec<ha_types::ImageAttachment> = Vec::new();
        let mut transient_image_notes: Vec<String> = Vec::new();

        if let Some(batch) = parallel_batch {
            for call in &tool_calls {
                match self.record_tool_call(task_id, call) {
                    Ok(entry) => state.resource_ledger.observe_journal_entry(&entry, &call.name),
                    Err(err) => {
                        return self.stop_tool_batch(
                            snap,
                            ToolJournalFailure::Call,
                            err,
                            &tool_calls,
                            state,
                        );
                    }
                }
            }
            if *abort_rx.borrow() {
                turn_ended = true;
            } else {
                let mut set = tokio::task::JoinSet::new();
                let mut images_by_idx: std::collections::BTreeMap<
                    usize,
                    (ha_types::ImageAttachment, String),
                > = std::collections::BTreeMap::new();
                for (idx, call) in batch.iter().cloned() {
                    if ha_operators::tool_ops::is_fs_native_batch_tool(&call.name) {
                        let tid_owned = task_id.to_string();
                        let akey_owned = snap.agent_key.clone();
                        let ws_owned = ws_root.to_path_buf();
                        let logs_owned = Some(self.config.logs_root.clone());
                        let sb_owned = effective_sandbox.clone();
                        let data_root_owned = self.config.data_root.clone();
                        let android_policy_owned = android_storage_policy_owned.clone();
                        set.spawn(async move {
                            let t0 = std::time::Instant::now();
                            let ctx = ToolContext {
                                task_id: &tid_owned,
                                agent_key: akey_owned.as_deref(),
                                workspace_root: &ws_owned,
                                logs_root: logs_owned.as_deref(),
                                sandbox: &sb_owned,
                                is_runtime_data_root,
                                android_storage_policy: android_policy_owned
                                    .as_ref()
                                    .map(|p| (data_root_owned.as_path(), p)),
                            };
                            let res =
                                ha_operators::tool_ops::execute_fs_native_batch_tool(&ctx, &call);
                            (idx, res, None, t0.elapsed().as_millis())
                        });
                        continue;
                    }
                    let admitted = match plan_tool_sandbox_execution_with_canonical_repo(
                        ws_root,
                        ws_canon_str.clone(),
                        &effective_sandbox,
                        None,
                        &call,
                        idx,
                    ) {
                        Ok(ha_operators::subjects::s5_turn_verification::AdmittedToolExecution::ImmediateResult(res)) => {
                            results_by_idx.insert(idx, (res, 0));
                            continue;
                        }
                        Ok(admitted) => admitted,
                        Err(err) => {
                            results_by_idx.insert(
                                idx,
                                (
                                    ha_types::ToolResult {
                                        call_id: call.call_id.clone(),
                                        name: call.name.clone(),
                                        ok: false,
                                        output: err,
                                        semantic: None,
                                    },
                                    0,
                                ),
                            );
                            continue;
                        }
                    };
                    let tid_owned = task_id.to_string();
                    let akey_owned = snap.agent_key.clone();
                    let ws_owned = ws_root.to_path_buf();
                    let logs_owned = Some(self.config.logs_root.clone());
                    let sb_owned = effective_sandbox.clone();
                    let data_root_owned = self.config.data_root.clone();
                    let android_policy_owned = android_storage_policy_owned.clone();
                    let batch_abort_rx = abort_rx.clone();
                    set.spawn(async move {
                        let t0 = std::time::Instant::now();
                        let ctx = ToolContext {
                            task_id: &tid_owned,
                            agent_key: akey_owned.as_deref(),
                            workspace_root: &ws_owned,
                            logs_root: logs_owned.as_deref(),
                            sandbox: &sb_owned,
                            is_runtime_data_root,
                            android_storage_policy: android_policy_owned
                                .as_ref()
                                .map(|p| (data_root_owned.as_path(), p)),
                        };
                        let (res, img_opt) = match (&call.name, admitted) {
                            (
                                name,
                                ha_operators::subjects::s5_turn_verification::AdmittedToolExecution::Execute {
                                    action:
                                        ha_operators::subjects::s5_turn_verification::AdmittedToolAction::ReadFile {
                                            resolved_path,
                                        },
                                    semantic_meta,
                                },
                            ) if ha_operators::fsm::is_read_image_tool(name) => {
                                exec_admitted_read_image_tool(
                                    &ctx,
                                    &call,
                                    &resolved_path,
                                    semantic_meta,
                                    max_read_image_bytes,
                                )
                            }
                            (_, admitted) => (
                                ha_operators::tool_ops::execute_admitted_tool_operator_with_cancel(
                                    &ctx,
                                    &call,
                                    admitted,
                                    Some(batch_abort_rx),
                                )
                                .await,
                                None,
                            ),
                        };
                        (idx, res, img_opt, t0.elapsed().as_millis())
                    });
                }
                let mut aborted_mid_batch = false;
                loop {
                    tokio::select! {
                        biased;
                        _ = wait_for_abort(abort_rx) => {
                            aborted_mid_batch = true;
                            turn_ended = true;
                            set.abort_all();
                            break;
                        }
                        joined = set.join_next() => {
                            match joined {
                                Some(Ok((idx, r, img_opt, ms))) => {
                                    if let Some(img) = img_opt {
                                        images_by_idx.insert(idx, img);
                                    }
                                    results_by_idx.insert(idx, (r, ms));
                                }
                                Some(Err(err)) => eprintln!("readonly tool failed for {task_id}: {err}"),
                                None => break,
                            }
                        }
                    }
                }
                if aborted_mid_batch {
                    if tokio::time::timeout(
                        std::time::Duration::from_millis(200),
                        async {
                            while let Some(joined) = set.join_next().await {
                                if let Ok((idx, r, img_opt, ms)) = joined {
                                    if let Some(img) = img_opt {
                                        images_by_idx.insert(idx, img);
                                    }
                                    results_by_idx.insert(idx, (r, ms));
                                }
                            }
                        },
                    )
                    .await
                    .is_err()
                    {
                        eprintln!(
                            "readonly tool batch drain timed out after abort for {task_id}"
                        );
                    }
                } else {
                    while let Some(joined) = set.join_next().await {
                        if let Ok((idx, r, img_opt, ms)) = joined {
                            if let Some(img) = img_opt {
                                images_by_idx.insert(idx, img);
                            }
                            results_by_idx.insert(idx, (r, ms));
                        }
                    }
                }
                for (_idx, (img, note)) in images_by_idx {
                    transient_images.push(img);
                    transient_image_notes.push(note);
                }
                // Guarantee 1:1 ToolResult for every authorized parallel call even on abort or panic
                for (idx, call) in batch {
                    results_by_idx.entry(idx).or_insert_with(|| {
                        let output = if aborted_mid_batch {
                            "[tool skipped: task aborted or steered during parallel execution]"
                                .to_string()
                        } else {
                            format!(
                                "readonly tool {} aborted or panicked before returning",
                                call.name
                            )
                        };
                        let fallback = ha_types::ToolResult {
                            call_id: call.call_id.clone(),
                            name: call.name.clone(),
                            ok: false,
                            output,
                            semantic: None,
                        };
                        (fallback, 0)
                    });
                }
            }
        }

        let trace_path = self.store.trace_path(task_id);
        let trace_path_display = trace_path.display().to_string();
        let journal_path = self.store.journal_path(task_id);
        let mut tool_failure_nudge: Option<String> = None;
        let mut repeat_tool_reminder: Option<String> = None;
        let can_proactive_save = tool_policy.allowed_names.contains(&"checkpoint.save");
        let provider_est_tokens = self
            .latest_task_usage_input_tokens(task_id, holder)
            .map(|v| v as usize)
            .unwrap_or(0);
        let mut pacing_hint_for_batch: Option<String> = None;
        let messages_len_before_batch = state.messages.len();
        let prev_tool_calls_used = state.turn_tool_calls_used.saturating_sub(tool_calls.len());
        let mut batch_had_durable_mutation = !parallel;

        // Only authorized reads may have run ahead. Commit every other slot before starting the next.
        for (idx, call) in tool_calls.iter().enumerate() {
            if !parallel {
                match self.record_tool_call(task_id, call) {
                    Ok(entry) => state.resource_ledger.observe_journal_entry(&entry, &call.name),
                    Err(err) => {
                        return self.stop_tool_batch(
                            snap,
                            ToolJournalFailure::Call,
                            err,
                            &tool_calls[idx..],
                            state,
                        );
                    }
                }
            }
            let skipped = |output: &str| ha_types::ToolResult {
                call_id: call.call_id.clone(),
                name: call.name.clone(),
                ok: false,
                output: output.into(),
                semantic: None,
            };
            let (mut tr, duration_ms) = if let Some(result) = results_by_idx.remove(&idx) {
                result
            } else if turn_ended || *abort_rx.borrow() {
                turn_ended = true;
                let reason = if *abort_rx.borrow() {
                    "[tool skipped: task aborted or steered before execution]"
                } else {
                    "[tool skipped: earlier tool paused or ended this turn]"
                };
                (skipped(reason), 0)
            } else {
                assert!(!parallel, "every parallel call must have a result");
                let t0 = std::time::Instant::now();
                let role_label = ConsoleAgentRole::from_agent_key(holder).as_str();
                let args_json = serde_json::to_value(&call.arguments).unwrap_or(Value::Null);
                let mut used_kernel_tool = false;
                let mut used_hot_tool = false;
                let mut was_deduplicated = false;
                let mut executed_side_effect_eligible = false;
                let cached_idempotent = match_high_risk_idempotent_external_tool(call)
                    .filter(|_| !call.call_id.trim().is_empty())
                    .and_then(|rule| {
                        let idem_key = build_external_tool_idempotency_key(task_id, call, rule);
                        self.store
                            .find_committed_side_effect(task_id, call.call_id.trim(), &idem_key)
                            .map(|cached| ha_types::ToolResult {
                                call_id: call.call_id.clone(),
                                name: call.name.clone(),
                                ok: cached.ok,
                                output: cached.output,
                                semantic: None,
                            })
                    });
                let task_project_id = snap
                    .project_id
                    .as_deref()
                    .unwrap_or(ha_types::DEFAULT_GLOBAL_PROJECT_ID);
                let tr = if let Some(cached_tr) = cached_idempotent {
                    used_kernel_tool = true;
                    was_deduplicated = true;
                    cached_tr
                } else if let Some(plugin_res) = self
                    .plugin_host
                    .try_execute_tool_for_project(
                        task_project_id,
                        &call.name,
                        &args_json,
                        task_id,
                        role_label,
                        snap.workspace_cwd.as_deref(),
                    )
                    .await
                {
                    used_hot_tool = true;
                    executed_side_effect_eligible = true;
                    let (ok, output) = match plugin_res {
                        Ok(out) => (true, out),
                        Err(msg) => (false, msg),
                    };
                    ha_types::ToolResult {
                        call_id: call.call_id.clone(),
                        name: call.name.clone(),
                        ok,
                        output,
                        semantic: None,
                    }
                } else if let Some(hot_res) = self.try_execute_hot_tool_override(
                    &call.name,
                    &args_json,
                    task_id,
                    role_label,
                    snap.workspace_cwd.as_deref(),
                ) {
                    used_hot_tool = true;
                    executed_side_effect_eligible = true;
                    let (ok, output) = match hot_res {
                        Ok(out) => (true, out),
                        Err(msg) => (false, msg),
                    };
                    ha_types::ToolResult {
                        call_id: call.call_id.clone(),
                        name: call.name.clone(),
                        ok,
                        output,
                        semantic: None,
                    }
                } else if let Some(kernel_tr) = {
                    let is_checkpoint_save =
                        ha_operators::fsm::is_checkpoint_save_tool_call(call);
                    let pre_save_messages = is_checkpoint_save.then(|| {
                        let start = state.frozen_len.min(state.messages.len());
                        let mut end = messages_len_before_batch.min(state.messages.len()).max(start);
                        if end > start
                            && state.messages[end - 1].role == ha_types::MessageRole::Assistant
                        {
                            end -= 1;
                        }
                        state.messages[start..end].to_vec()
                    });
                    self.handle_kernel_tool_in_live_turn(
                        task_id,
                        snap,
                        holder,
                        call,
                        &state.turn_file_changes,
                        pre_save_messages,
                    )
                    .await
                } {
                    used_kernel_tool = true;
                    executed_side_effect_eligible = true;
                    let target_is_self = call
                        .arguments
                        .get("taskId")
                        .and_then(|v| v.as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or(task_id)
                        == task_id;
                    let turn_no_longer_running = !self
                        .turn_return_snapshot(task_id, snap)
                        .is_ok_and(|current| tool_turn_still_running(&current));
                    if ha_config::should_tool_end_turn(&call.name, target_is_self) {
                        turn_ended = kernel_tr.ok || turn_no_longer_running;
                    } else if turn_no_longer_running {
                        turn_ended = true;
                    }
                    kernel_tr
                } else if ha_operators::tool_ops::is_fs_native_batch_tool(&call.name) {
                    ha_operators::tool_ops::execute_fs_native_batch_tool(&tctx, call)
                } else {
                    match plan_tool_sandbox_execution_with_canonical_repo(
                        ws_root,
                        ws_canon_str.clone(),
                        &effective_sandbox,
                        None,
                        call,
                        idx,
                    ) {
                        Ok(ha_operators::subjects::s5_turn_verification::AdmittedToolExecution::ImmediateResult(res)) => res,
                        Ok(
                            ha_operators::subjects::s5_turn_verification::AdmittedToolExecution::Execute {
                                action,
                                semantic_meta,
                            },
                        ) => {
                            let is_shell_action = matches!(
                                action,
                                ha_operators::subjects::s5_turn_verification::AdmittedToolAction::ExecBashShell { .. }
                                    | ha_operators::subjects::s5_turn_verification::AdmittedToolAction::ExecReadonlyPlan { .. }
                            );
                            if is_shell_action {
                                let res = self
                                    .execute_local_shell_unified(LocalShellExecutionInput { task_id: task_id, holder: holder, call: call, action: action, semantic_meta: semantic_meta, ws_root: ws_root, sandbox: &effective_sandbox, is_runtime_data_root: is_runtime_data_root, turn_abort_rx: abort_rx })
                                    .await;
                                if *abort_rx.borrow() {
                                    turn_ended = true;
                                }
                                res
                            } else if ha_operators::fsm::is_read_image_tool(&call.name) {
                                match action {
                                    ha_operators::subjects::s5_turn_verification::AdmittedToolAction::ReadFile {
                                        resolved_path,
                                    } => {
                                        let (res, img_opt) = exec_admitted_read_image_tool(
                                            &tctx,
                                            call,
                                            &resolved_path,
                                            semantic_meta,
                                            max_read_image_bytes,
                                        );
                                        if let Some((img, note)) = img_opt {
                                            transient_images.push(img);
                                            transient_image_notes.push(note);
                                        }
                                        res
                                    }
                                    _ => ha_types::ToolResult {
                                        call_id: call.call_id.clone(),
                                        name: call.name.clone(),
                                        ok: false,
                                        output: "unexpected sandbox admission for read_image".to_string(),
                                        semantic: None,
                                    },
                                }
                            } else {
                                let admitted =
                                    ha_operators::subjects::s5_turn_verification::AdmittedToolExecution::Execute {
                                        action,
                                        semantic_meta,
                                    };
                                let tool_abort_rx = abort_rx.clone();
                                tokio::select! {
                                    biased;
                                    _ = wait_for_abort(abort_rx) => {
                                        turn_ended = true;
                                        skipped("[tool skipped: task aborted or steered during execution]")
                                    }
                                    r = ha_operators::tool_ops::execute_admitted_tool_operator_with_cancel(&tctx, call, admitted, Some(tool_abort_rx)) => r,
                                }
                            }
                        }
                        Err(err) => ha_types::ToolResult {
                            call_id: call.call_id.clone(),
                            name: call.name.clone(),
                            ok: false,
                            output: err,
                            semantic: None,
                        },
                    }
                };
                if !was_deduplicated && executed_side_effect_eligible {
                    if let Some(rule) = match_high_risk_idempotent_external_tool(call)
                        .filter(|_| !call.call_id.trim().is_empty())
                    {
                        let rec = ha_types::ToolSideEffectCommitRecord {
                            tool_call_id: call.call_id.trim().to_string(),
                            idempotency_key: build_external_tool_idempotency_key(
                                task_id, call, rule,
                            ),
                            tool_name: call.name.clone(),
                            side_effect_domain: rule.side_effect_domain.to_string(),
                            ok: tr.ok,
                            output: tr.output.clone(),
                            committed_at: chrono::Utc::now().to_rfc3339(),
                        };
                        if let Err(err) = self.store.record_committed_side_effect(task_id, &rec) {
                            return self.stop_tool_batch(
                                snap,
                                ToolJournalFailure::Result,
                                err,
                                &tool_calls[idx..],
                                state,
                            );
                        }
                    }
                }
                let elapsed_ms = t0.elapsed().as_millis();
                if !used_hot_tool && !used_kernel_tool {
                    self.record_tool_telemetry_if_observed(
                        &call.name,
                        "builtin",
                        Some(task_id),
                        Some(role_label),
                        tr.ok,
                        elapsed_ms as u64,
                        (!tr.ok).then_some(tr.output.as_str()),
                    );
                }
                self.observe_workspace_tool_for_skill_telemetry(
                    call,
                    tr.ok,
                    elapsed_ms as u64,
                    &tr.output,
                    task_id,
                    role_label,
                );
                (tr, elapsed_ms)
            };
            // Write-time registration. The evidence rule is not decided here: it asks the one
            // shared predicate, so a call that cannot prove an admitted-path byte change
            // registers nothing and the version does not move. The process exit status is not
            // part of the rule: a command that exits non-zero can still have rewritten the
            // bytes, and the predicate already proves or refuses that from the evidence. Gating
            // on `tr.ok` here would make this point stricter than the checkpoint reduction and
            // split one rule into two.
            let proved = tr.semantic.as_ref().is_some_and(|s| {
                ha_types::file_changes_prove_delivery(
                    &s.file_changes,
                    ha_types::DeliveryPolicyVersion::Current,
                )
            });
            if proved {
                let source = format!("self:write:{}", tr.call_id);
                let update = BTreeMap::from([(
                    "accountedDeliverySources".into(),
                    Value::Array(vec![Value::String(source)]),
                )]);
                if let Err(err) = self.store.append(&journal_path, "task.updated", update) {
                    tr.ok = false;
                    tr.output = format!(
                        "文件已写入，但交付版本事实无法持久化：{err}。Reviewer 派发已阻止。"
                    );
                } else if let Some(current) = self.store.rebuild_task_snapshot(task_id) {
                    self.cache_task_snapshot(task_id, current);
                }
            }
            let mut reduced = reduce_single_tool_result_with_tunables(
                call,
                &tr,
                duration_ms,
                round_model_timing,
                &trace_path_display,
                &bedrock_tunables.context,
            );
            if reduced.needs_trace_blob_spill
            {
                let safe_call_id: String = ha_types::sanitize_agent_dir_key(&tr.call_id)
                    .chars()
                    .take(64)
                    .collect();
                let blob_name = format!("trace-{safe_call_id}.txt");
                match self.store.persist_task_blob(task_id, &blob_name, &tr.output) {
                    Ok(blob_path) => {
                        let blob_str = blob_path.display().to_string();
                        reduced
                            .trace_entry
                            .insert("fullOutputPath".into(), Value::String(blob_str.clone()));
                        reduced
                            .journal_entry
                            .insert("fullOutputPath".into(), Value::String(blob_str));
                    }
                    Err(err) => {
                        eprintln!(
                            "[ha-runtime] lossless trace blob write failed for {task_id}/{blob_name}: {err}"
                        );
                    }
                }
            }
            let receipt = {
                self.store
                    .append(&journal_path, "tool.result", reduced.journal_entry)
            };
            let result_entry = match receipt {
                Ok(entry) => entry,
                Err(err) => {
                    return self.stop_tool_batch(
                        snap,
                        ToolJournalFailure::Result,
                        err,
                        &tool_calls[idx..],
                        state,
                    );
                }
            };
            state
                .resource_ledger
                .observe_journal_entry(&result_entry, &tr.name);
            let parsed_for_step = tr
                .semantic
                .as_ref()
                .and_then(|s| s.shell_tool.as_ref())
                .cloned()
                .or_else(|| parse_shell_tool_call(call));
            let done_ctx = ha_operators::subjects::s11_session_live_projection::LiveToolStepPlanContext {
                call,
                parsed_shell: parsed_for_step.as_ref(),
                semantic: tr.semantic.as_ref(),
                output: Some(&tr.output),
                event_ts: &result_entry.ts,
            };
            if let Ok(done_out) =
                ha_operators::subjects::s11_session_live_projection::s11_live_tool_step_plan().run(
                    &done_ctx,
                    ha_operators::subjects::s11_session_live_projection::LiveToolStepPlanRequest {
                        phase: if tr.ok {
                            ha_types::LiveToolPhase::Ok
                        } else {
                            ha_types::LiveToolPhase::Failed
                        },
                        duration_ms: Some(duration_ms as u64),
                        step_label_max_chars: ha_operators::subjects::s11_runtime_projection_plan::DEFAULT_CALLCHAIN_PROJECTION_POLICY_TABLE.step_label_max_chars,
                    },
                )
            {
                self.record_task_live_tool_step(
                    task_id,
                    "tool.result",
                    Some(tr.ok),
                    &result_entry.ts,
                    done_out.step,
                    &done_out.formatted_label,
                );
            } else {
                let done_label = format!("完成工具：{}", reduced.display_tool_name);
                self.record_task_real_progress(
                    task_id,
                    "tool.result",
                    Some(tr.ok),
                    &result_entry.ts,
                    Some(&done_label),
                );
            }
            if let Some(semantic) = tr.semantic.as_ref() {
                merge_bounded_turn_file_changes_with_tunables(
                    &mut state.turn_file_changes,
                    &semantic.file_changes,
                    &bedrock_tunables.context,
                );
            }
            state.turn_tool_trace.push(reduced.trace_label);

            // Diagnostic write: log explicit warning on failure without breaking main commit.
            if let Err(err) = self
                .store
                .append(&trace_path, "tool.completed", reduced.trace_entry)
            {
                eprintln!("[ha-runtime] diagnostic trace write failed for {task_id}: {err}");
            }
            let mut completed_payload = json!({
                "taskId": task_id,
                "name": reduced.display_tool_name,
            });
            self.attach_live_activity_fields(task_id, &mut completed_payload);
            self.broadcast_update("tool.completed", completed_payload);

            let operation = ha_config::lookup_op_contract(&call.name)
                .map_or(call.name.as_str(), |row| row.name);
            let canonical_args = ha_operators::fsm::canonicalize_tool_arguments(&call.arguments);
            let persistence_role =
                ha_operators::fsm::repeat_tool_guard_op::resolve_goal_persistence_role(
                    role,
                    snap.policy_subagent_role(),
                );
            if let Some(reminder) =
                ha_operators::fsm::repeat_tool_guard_op::evaluate_repeat_tool_call_for_role_with_thresholds(
                    &mut state.repeat_tool_chain,
                    operation,
                    &canonical_args,
                    tr.ok,
                    bedrock_tunables
                        .turn_loop
                        .repeat_tool_gentle_threshold
                        .min(u32::MAX as usize) as u32,
                    bedrock_tunables
                        .turn_loop
                        .repeat_tool_detailed_threshold
                        .min(u32::MAX as usize) as u32,
                    persistence_role,
                )
            {
                repeat_tool_reminder = Some(reminder);
            }
            if let Some(explore_reminder) =
                ha_operators::fsm::repeat_tool_guard_op::evaluate_worker_readonly_exploration_streak_with_thresholds(
                    &mut state.readonly_exploration_state,
                    snap.policy_subagent_role(),
                    snap.is_design_member(),
                    operation,
                    tr.ok,
                    bedrock_tunables
                        .turn_loop
                        .worker_readonly_gentle_threshold
                        .min(u32::MAX as usize) as u32,
                    bedrock_tunables
                        .turn_loop
                        .worker_readonly_detailed_threshold
                        .min(u32::MAX as usize) as u32,
                )
            {
                repeat_tool_reminder = Some(match repeat_tool_reminder {
                    Some(existing) => format!("{existing}\n\n{explore_reminder}"),
                    None => explore_reminder,
                });
            }
            let action_arg = call.arguments.get("action").and_then(Value::as_str);
            let local_est_tokens = ha_operators::wasm_chips::budget::estimate_messages_tokens_wasm(
                state.cached_tool_tokens,
                &state.messages,
                None,
            )
            .unwrap_or(state.cached_tool_tokens)
            .max(provider_est_tokens);
            let was_save_reset = ha_operators::fsm::is_checkpoint_save_tool_call(call) && tr.ok;
            if let Some(raw_pacing_hint) =
                ha_operators::fsm::repeat_tool_guard_op::evaluate_unsaved_progress_pacing_hint(
                    &mut state.unsaved_progress_state,
                    ha_operators::fsm::repeat_tool_guard_op::UnsavedProgressPacingInput {
                        operation,
                        action: action_arg,
                        tool_ok: tr.ok,
                        output_chars: tr.output.chars().count(),
                        can_proactive_save,
                        estimated_tokens: local_est_tokens,
                    },
                )
            {
                pacing_hint_for_batch = Some(replace_progress_save_hint(&raw_pacing_hint));
            } else if was_save_reset {
                pacing_hint_for_batch = None;
            }
            let max_tool_model_chars =
                effective_tool_output_inline_char_limit(&tr.name, &bedrock_tunables.context);
            // Normal-run recoverable spill persistence policy (skips read tools to avoid loops).
            let spill_disposition = ha_operators::tool_ops::evaluate_tool_output_spill_policy(
                operation,
                reduced.needs_spill,
            );
            let spill_path = match spill_disposition {
                ha_operators::tool_ops::ToolSpillDisposition::PersistSpillFile => {
                    let spill_dir = self.playground_dir().join(".ha-tmp").join("spills");
                    if let Err(err) = ha_store::ensure_dir_exists(&spill_dir) {
                        eprintln!(
                            "[ha-runtime] spill dir create failed for {task_id}: {err}"
                        );
                        None
                    } else {
                        let safe_task = super::tool_fold::safe_file_segment(task_id, 0);
                        let safe_call = super::tool_fold::safe_file_segment(&call.call_id, idx);
                        let p = spill_dir.join(format!("{safe_task}-{safe_call}.txt"));
                        match ha_store::write_file_atomic(&p, &tr.output) {
                            Ok(()) => Some(p.display().to_string()),
                            Err(err) => {
                                eprintln!(
                                    "[ha-runtime] spill write failed for {task_id} ({}): {err}",
                                    p.display()
                                );
                                None
                            }
                        }
                    }
                }
                ha_operators::tool_ops::ToolSpillDisposition::NoSpillNeeded
                | ha_operators::tool_ops::ToolSpillDisposition::SkipReadTool => None,
            };
            {
                use ha_operators::wasm_chips::hygiene::{
                    reduce_tool_batch_wasm, to_model_message, ToolBatchItem,
                };

                let batch = match reduce_tool_batch_wasm(
                    vec![ToolBatchItem {
                        index: idx,
                        call_id: tr.call_id.clone(),
                        name: operation.to_owned(),
                        ok: tr.ok,
                        output: tr.output.clone(),
                        duration_ms,
                        spill_path,
                    }],
                    state.last_failed_tool.take(),
                    state.consecutive_tool_failures,
                    max_tool_model_chars,
                    max_consecutive_tool_failures,
                ) {
                    Ok(batch) => batch,
                    Err(err) => {
                        return self.stop_tool_batch(
                            snap,
                            ToolJournalFailure::Result,
                            KernelError::Invalid(format!(
                                "inference-hygiene-chip failed: {err}"
                            )),
                            &tool_calls[idx..],
                            state,
                        );
                    }
                };
                state.last_failed_tool = batch.last_failed_tool;
                state.consecutive_tool_failures = batch.consecutive_failures;
                tool_failure_nudge = batch.runaway_spin_reason;
                for msg in batch.paired_messages {
                    state.messages.push(to_model_message(msg, Vec::new()));
                }
            }
        }
        if !turn_ended && state.messages.len() > messages_len_before_batch {
            let slot_name = ha_operators::fsm::format_execution_slot_name(
                holder,
                snap.policy_subagent_role(),
            );
            let now_local =
                chrono::Local::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, false);
            let now_utc = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
            let is_interactive_tech_master = snap.subagent_role.is_none()
                && snap.interactive_mode == Some(ha_types::InteractiveMode::TechMaster);
            let footer_role = if is_interactive_tech_master {
                ConsoleAgentRole::TechMaster
            } else {
                role
            };
            let footer_subagent_role = if is_interactive_tech_master {
                None
            } else {
                snap.policy_subagent_role()
            };
            let swarm_slot_tag = (matches!(
                footer_role,
                ConsoleAgentRole::Implicit | ConsoleAgentRole::Explicit | ConsoleAgentRole::TechMaster
            ) && snap.subagent_role.is_none()
                && !snap.is_design_member())
            .then(|| {
                let (facts, _) = self.compute_project_online_concurrency(
                    snap.project_id
                        .as_deref()
                        .unwrap_or(ha_types::DEFAULT_GLOBAL_PROJECT_ID),
                );
                let base = ha_operators::fsm::format_project_online_concurrency_tag(facts);
                let mut live_ids = self.live_child_ids(task_id);
                if live_ids.is_empty() {
                    base
                } else {
                    live_ids.sort();
                    let shown: Vec<String> = live_ids
                        .iter()
                        .take(6)
                        .cloned()
                        .collect();
                    let suffix = if live_ids.len() > 6 {
                        format!(",+{}", live_ids.len() - 6)
                    } else {
                        String::new()
                    };
                    format!("{base} 在途=[{}{suffix}]", shown.join(","))
                }
            });
            let footer = ha_operators::fsm::repeat_tool_guard_op::format_tool_round_execution_footer_from_params(
                &ha_operators::fsm::repeat_tool_guard_op::ToolRoundFooterParams {
                    slot_name: &slot_name,
                    local_rfc3339: &now_local,
                    utc_rfc3339: &now_utc,
                    role: footer_role,
                    subagent_role: footer_subagent_role,
                    is_design_agent: snap.is_design_member(),
                    turn_steps_used: state.turn_tool_calls_used,
                    swarm_slot_tag: swarm_slot_tag.as_deref(),
                    watermark: None,
                    suggest_offset_percent: 0,
                    urgent_offset_percent: 0,
                    role_step_reminder_threshold: bedrock_tunables
                        .turn_loop
                        .role_step_reminder_threshold,
                },
            );
            if let Some(last_msg) = state.messages.last_mut() {
                last_msg.content.push_str("\n\n");
                last_msg.content.push_str(&footer);
                if emit_unanswered_human_reminder {
                    last_msg.content.push_str(
                        "\n[交互提醒] 用户刚发来新消息且尚未收到任何可见回复：下一跳必须先调用 user.reply（或 ask.user / task.close）回应用户，告知已收到并说明当前核查/处置状态，禁止继续静默调用执行工具。",
                    );
                }
                if !state.resource_ledger.seeded {
                    let mut max_seq = 0u64;
                    let seeded_entries = self.store.replay_fold(&journal_path, Vec::new(), |acc, entry| {
                        max_seq = max_seq.max(entry.seq);
                        if ha_operators::runtime_wire_op::is_tool_invocation_journal_kind(entry.kind.as_str())
                            && entry
                                .data
                                .get("name")
                                .and_then(Value::as_str)
                                .is_some_and(IncrementalResourceLedger::is_resource_ledger_tool)
                        {
                            acc.push(entry);
                        }
                    });
                    state.resource_ledger.entries = seeded_entries;
                    state.resource_ledger.last_seq = max_seq;
                    state.resource_ledger.seeded = true;
                }
                let ledger = ha_operators::closeout_checklist_op::derive_task_resource_ledger(
                    &state.resource_ledger.entries,
                );
                if let Some(reminder) =
                    ha_operators::closeout_checklist_op::format_in_use_resource_reminder(&ledger)
                {
                    last_msg.content.push('\n');
                    last_msg.content.push_str(&reminder);
                }
            }
        }
        if let Some(pacing_hint) = pacing_hint_for_batch {
            repeat_tool_reminder = Some(match repeat_tool_reminder {
                Some(existing) => format!("{existing}\n\n{pacing_hint}"),
                None => pacing_hint,
            });
        }
        let prompt = if !turn_ended {
            if let Some(mut nudge_text) = tool_failure_nudge {
                state.consecutive_tool_failures = 0;
                // Never drop pacing/repeat hints when mid-task tool failures trigger.
                if let Some(reminder) = repeat_tool_reminder {
                    nudge_text.push_str("\n\n");
                    nudge_text.push_str(&reminder);
                }
                Some(TransientPrompt::ToolFailure(nudge_text))
            } else if !transient_images.is_empty() {
                let mut text = format!(
                    "[按需读取图片（仅本次请求附带一次，后续轮次以占位文本保留）：{}]",
                    transient_image_notes.join("、")
                );
                if let Some(reminder) = repeat_tool_reminder {
                    text.push_str("\n\n");
                    text.push_str(&reminder);
                }
                Some(TransientPrompt::Images {
                    text,
                    images: transient_images,
                })
            } else if let Some(reminder) = repeat_tool_reminder {
                Some(TransientPrompt::RepeatToolReminder(reminder))
            } else {
                None
            }
        } else {
            None
        };
        if !turn_ended {
            self.append_inbox_notices(holder, tool_policy.allowed_names, &mut state.inbox, &mut state.messages);
            if let Some(latest_snap) = self
                .read_scheduler()
                .tasks
                .get(task_id)
                .cloned()
                .map(|a| (*a).clone())
                .or_else(|| self.store.rebuild_task_snapshot(task_id))
            {
                if latest_snap.active_goal_patch_seq > state.seen_goal_patch_seq {
                    if let Some(ptr) =
                        ha_operators::goal_patch_op::format_warm_tail_goal_patch_pointer(
                            task_id,
                            state.folded_goal_patch_seq,
                            latest_snap.active_goal_patch_seq,
                            &latest_snap.goal_patches,
                            state.seen_goal_patch_seq,
                        )
                    {
                        state.messages.push(ha_types::ModelMessage {
                            role: ha_types::MessageRole::User,
                            content: ptr,
                            images: Vec::new(),
                            tool_calls: Vec::new(),
                            tool_call_id: None,
                        });
                    }
                    state.seen_goal_patch_seq = latest_snap.active_goal_patch_seq;
                }
            }
        }
        let seen_journal_len =
            self.compute_next_seen_journal_len(task_id, state.consumed_journal_len);
        batch_had_durable_mutation |= !state.turn_file_changes.is_empty();
        let flush_to_disk = turn_ended
            || batch_has_user_reply
            || batch_had_durable_mutation
            || prev_tool_calls_used == 0
            || (state.turn_tool_calls_used / 4) != (prev_tool_calls_used / 4);
        if !self.read_scheduler().pending_context_resets.contains_key(task_id) {
            self.save_live_turn_context_step(
                task_id,
                &state.inbox,
                (holder, role, snap.interactive_mode, snap.workspace_cwd.as_deref()),
                (
                    state.checkpoint_count,
                    seen_journal_len,
                    state.seen_goal_patch_seq,
                    state.folded_goal_patch_seq,
                ),
                &state.messages,
                flush_to_disk,
            );
        }
        ToolBatchOutcome {
            turn_ended,
            state,
            prompt,
        }
    }

    /// Socket-free in-process turn-tool-batch driver for blackbox regression tests:
    /// executes real `execute_turn_tools` + `take_pending_context_reset` + `rebuild_context_after_checkpoint_branch`
    /// step-by-step and returns `(messages_plus_transient_reminder, transient_reminder_text, turn_ended)` per batch.
    #[doc(hidden)]
    pub async fn simulate_turn_tool_sequence_for_test(
        self: &Arc<Self>,
        task_id: &str,
        holder: &str,
        role: ConsoleAgentRole,
        ws_root: &PathBuf,
        batches: Vec<Vec<ToolCall>>,
    ) -> Vec<(Vec<ModelMessage>, Option<String>, bool)> {
        let snap0 = self
            .store
            .rebuild_task_snapshot(task_id)
            .expect("task snapshot exists");
        let holder_owned = holder.to_string();
        let (mut messages, mut layout, _) = self
            .assemble_turn_context(task_id, &snap0, &holder_owned, role)
            .expect("assemble_turn_context");
        let tool_policy = self.turn_tool_policy(role, Some(&snap0));
        let cached_tool_tokens = ha_operators::context_op::budget::tool_tokens(&tool_policy.tools);
        let (_tx, mut abort_rx) = tokio::sync::watch::channel(false);

        let mut turn_file_changes: Vec<FileChangeRecord> = Vec::new();
        let mut turn_tool_calls_used: usize = 0;
        let mut turn_tool_trace: Vec<String> = Vec::new();
        let mut last_failed_tool: Option<String> = None;
        let mut consecutive_tool_failures: u8 = 0;
        let mut repeat_tool_chain = ha_operators::fsm::RepeatToolChain::default();
        let mut readonly_exploration_state = ha_operators::fsm::ReadonlyExplorationState::default();
        let mut unsaved_progress_state = ha_operators::fsm::UnsavedProgressPacingState::default();
        let mut resource_ledger = IncrementalResourceLedger::default();

        let mut steps_out = Vec::with_capacity(batches.len());
        for (bidx, calls) in batches.into_iter().enumerate() {
            let snap = self
                .store
                .rebuild_task_snapshot(task_id)
                .unwrap_or_else(|| snap0.clone());
            messages.push(ModelMessage {
                role: MessageRole::Assistant,
                content: format!("batch-{bidx}"),
                images: Vec::new(),
                tool_calls: calls.clone(),
                tool_call_id: None,
            });
            let outcome = self
                .execute_turn_tools(
                    (task_id, &snap, holder, role),
                    (ws_root, &tool_policy),
                    (calls, &json!({})),
                    &mut abort_rx,
                    TurnToolState {
                        inbox: std::mem::take(&mut layout.inbox),
                        messages: std::mem::take(&mut messages),
                        turn_file_changes: std::mem::take(&mut turn_file_changes),
                        turn_tool_calls_used,
                        turn_tool_trace: std::mem::take(&mut turn_tool_trace),
                        last_failed_tool: last_failed_tool.take(),
                        consecutive_tool_failures,
                        repeat_tool_chain: std::mem::take(&mut repeat_tool_chain),
                        readonly_exploration_state: std::mem::take(&mut readonly_exploration_state),
                        unsaved_progress_state: std::mem::take(&mut unsaved_progress_state),
                        resource_ledger: std::mem::take(&mut resource_ledger),
                        consumed_journal_len: layout.journal_len,
                        checkpoint_count: layout.checkpoint_count,
                        seen_goal_patch_seq: layout.seen_goal_patch_seq,
                        folded_goal_patch_seq: layout.folded_goal_patch_seq,
                        frozen_len: layout.frozen_len,
                        cached_tool_tokens,
                        unanswered_human_steps: None,
                    },
                )
                .await;
            layout.inbox = outcome.state.inbox;
            messages = outcome.state.messages;
            turn_file_changes = outcome.state.turn_file_changes;
            turn_tool_calls_used = outcome.state.turn_tool_calls_used;
            turn_tool_trace = outcome.state.turn_tool_trace;
            last_failed_tool = outcome.state.last_failed_tool;
            consecutive_tool_failures = outcome.state.consecutive_tool_failures;
            repeat_tool_chain = outcome.state.repeat_tool_chain;
            readonly_exploration_state = outcome.state.readonly_exploration_state;
            unsaved_progress_state = outcome.state.unsaved_progress_state;
            resource_ledger = outcome.state.resource_ledger;
            layout.seen_goal_patch_seq = outcome.state.seen_goal_patch_seq;

            let mut prompt_opt = outcome.prompt;
            if outcome.turn_ended {
                if self.take_pending_context_reset(task_id).is_some() {
                    self.clear_live_turn_context(task_id);
                }
            } else {
                if let Some(reset) = self.take_pending_context_reset(task_id) {
                    let (new_msgs, new_layout) = self
                        .rebuild_context_after_checkpoint_branch(
                            task_id,
                            &holder_owned,
                            role,
                            &tool_policy.tools,
                            &reset,
                        )
                        .expect("rebuild_context_after_checkpoint_branch");
                    messages = new_msgs;
                    layout = new_layout;
                    repeat_tool_chain.clear();
                    readonly_exploration_state.clear();
                    unsaved_progress_state.clear();
                    resource_ledger = Default::default();
                    prompt_opt = None;
                }
            }
            let mut observed_messages = messages.clone();
            let reminder_text = prompt_opt.as_ref().map(|p| {
                let m = p.message();
                let txt = m.content.clone();
                observed_messages.push(m);
                txt
            });
            steps_out.push((observed_messages, reminder_text, outcome.turn_ended));
            if outcome.turn_ended {
                break;
            }
        }
        steps_out
    }
}


pub(crate) fn exec_admitted_read_image_tool(
    ctx: &ToolContext<'_>,
    call: &ha_types::ToolCall,
    resolved_path: &std::path::Path,
    semantic_meta: ha_operators::subjects::s5_tool_sandbox::AdmittedToolSemanticMeta,
    max_read_image_bytes: u64,
) -> (ha_types::ToolResult, Option<(ha_types::ImageAttachment, String)>) {
    let raw_path = call
        .arguments
        .get("path")
        .and_then(|v| v.as_str())
        .map(std::path::Path::new)
        .unwrap_or(resolved_path);
    if let Err(denied) =
        ha_operators::tool_ops::check_android_read_access(ctx, call, raw_path, resolved_path)
    {
        return (denied, None);
    }
    match super::context::load_admitted_image_attachment_with_max_bytes(
        resolved_path,
        max_read_image_bytes,
    ) {
        Ok((img, display_path, byte_len)) => {
            let mime = img.mime_type.clone();
            let note = format!("{display_path} ({mime}, {byte_len} bytes)");
            let output = format!(
                "[已读取图片：{note}。图片内容仅在本次请求附带一次，后续轮次以占位文本保留；如需再次查看请重新调用 read_image。]"
            );
            (
                semantic_meta.into_succeeded_result(call, output, Vec::new()),
                Some((img, note)),
            )
        }
        Err(err) => (
            ha_types::ToolResult {
                call_id: call.call_id.clone(),
                name: call.name.clone(),
                ok: false,
                output: err,
                semantic: None,
            },
            None,
        ),
    }
}

pub(crate) fn exec_read_image_tool_in_sandbox(
    ctx: &ToolContext<'_>,
    call: &ha_types::ToolCall,
    max_read_image_bytes: u64,
) -> (ha_types::ToolResult, Option<(ha_types::ImageAttachment, String)>) {
    let ws_canon_str = std::fs::canonicalize(ctx.workspace_root)
        .unwrap_or_else(|_| ctx.workspace_root.to_path_buf())
        .display()
        .to_string();
    match plan_tool_sandbox_execution_with_canonical_repo(
        ctx.workspace_root,
        ws_canon_str,
        ctx.sandbox,
        None,
        call,
        0,
    ) {
        Ok(ha_operators::subjects::s5_turn_verification::AdmittedToolExecution::ImmediateResult(
            res,
        )) => (res, None),
        Ok(ha_operators::subjects::s5_turn_verification::AdmittedToolExecution::Execute {
            action:
                ha_operators::subjects::s5_turn_verification::AdmittedToolAction::ReadFile {
                    resolved_path,
                },
            semantic_meta,
        }) => exec_admitted_read_image_tool(ctx, call, &resolved_path, semantic_meta, max_read_image_bytes),
        Ok(_) => (
            ha_types::ToolResult {
                call_id: call.call_id.clone(),
                name: call.name.clone(),
                ok: false,
                output: "unexpected sandbox admission for read_image".to_string(),
                semantic: None,
            },
            None,
        ),
        Err(err) => (
            ha_types::ToolResult {
                call_id: call.call_id.clone(),
                name: call.name.clone(),
                ok: false,
                output: err,
                semantic: None,
            },
            None,
        ),
    }
}

fn admit_tool_exec_gate(
    rt: &crate::KernelRuntime,
    (task_id, step_index, snap): (&str, usize, &ha_types::TaskSnapshot),
    (holder, role, ws_root): (&str, ha_types::ConsoleAgentRole, &std::path::Path),
    tool_policy: &ha_operators::fsm::TurnToolPolicy,
    tool_calls: Vec<ha_types::ToolCall>,
) -> Result<ha_types::AdmittedToolBatch, String> {
    use ha_operators::subjects::s5_turn_verification::{
        s5_tool_exec_gate, ToolExecGateRequest, DEFAULT_S5_TOOL_EXEC_GATE_POLICY_TABLE,
    };
    use pipeline_runtime::ontology::CompositeChip;
    let view = rt.resolve_effective_permission_view(EffectivePermissionInput {
        agent_key: snap.agent_key.as_deref().or(Some(holder)),
        project_id: snap.project_id.as_deref(),
        workspace_cwd_override: Some(ws_root),
        subagent_role: snap.policy_subagent_role(),
        is_design_agent: tool_policy.is_design_agent,
        write_scope: &snap.write_scope,
        approved_extra_paths: &snap.approved_extra_paths,
    });
    s5_tool_exec_gate().run(
        &DEFAULT_S5_TOOL_EXEC_GATE_POLICY_TABLE,
        ToolExecGateRequest {
            turn_step: ha_types::TurnStepRef::new(task_id, step_index)?,
            role,
            project_id: ha_types::ProjectScopeId::parse_optional(snap.project_id.as_deref()),
            base_sandbox: Box::new(view.effective_sandbox),
            policy_overrides: Box::new(rt.get_runtime_policy_overrides()),
            tool_policy: Box::new(tool_policy.clone()),
            write_scope: Box::new(snap.write_scope.clone()),
            tool_calls,
        },
    )
}

pub(crate) fn plan_tool_sandbox_execution_with_canonical_repo(
    ws_root: &std::path::Path,
    canonical_ws_repo: String,
    sandbox: &ha_types::SandboxConfig,
    shell_timeout_ms: Option<u64>,
    call: &ha_types::ToolCall,
    call_index: usize,
) -> Result<ha_operators::subjects::s5_turn_verification::AdmittedToolExecution, String> {
    use ha_operators::subjects::s5_turn_verification::{
        s5_tool_sandbox_plan, ToolSandboxContext, ToolSandboxRequest,
    };
    use pipeline_runtime::ontology::CompositeChip;
    let ctx = ToolSandboxContext::from_runtime_with_canonical_repo(
        ws_root,
        canonical_ws_repo,
        sandbox,
        shell_timeout_ms,
        call,
    );
    s5_tool_sandbox_plan().run(&ctx, ToolSandboxRequest { call_index })
}

#[cfg(test)]
mod code_intel_telemetry_tests {
    use super::*;
    use ha_config::{resolve_kernel_config, ConfigOverrides};
    use ha_operators::task_ops::TaskCreateInput;
    use ha_types::{agent_key_for_project, ConsoleAgentRole};
    use std::path::PathBuf;

    fn fresh_state() -> TurnToolState {
        TurnToolState {
            inbox: ha_types::InboxNotices::default(),
            messages: Vec::new(),
            turn_file_changes: Vec::new(),
            turn_tool_calls_used: 0,
            turn_tool_trace: Vec::new(),
            last_failed_tool: None,
            consecutive_tool_failures: 0,
            repeat_tool_chain: ha_operators::fsm::RepeatToolChain::default(),
            readonly_exploration_state: ha_operators::fsm::ReadonlyExplorationState {
                consecutive_readonly_steps: 0,
                has_any_write: false,
            },
            unsaved_progress_state: ha_operators::fsm::UnsavedProgressPacingState::default(),
            resource_ledger: IncrementalResourceLedger::default(),
            consumed_journal_len: 0,
            checkpoint_count: 0,
            seen_goal_patch_seq: 0,
            folded_goal_patch_seq: 0,
            frozen_len: 0,
            cached_tool_tokens: 0,
            unanswered_human_steps: None,
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn code_op_telemetry_written_when_save_success_logs_disabled() {
        if ha_operators::code_intel::nncode::resolve_binary().is_err() {
            eprintln!("skipping: nn-code binary not installed");
            return;
        }
        let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .canonicalize()
            .expect("repo root");
        let dir = PathBuf::from(ha_types::test_tmp_root())
            .join(format!("code_intel_telemetry_{}", uuid::Uuid::new_v4().simple()));
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = std::sync::Arc::new(crate::KernelRuntime::new(cfg, true));
        assert!(
            !rt.save_success_logs_enabled(),
            "test must run with save_success_logs disabled"
        );
        let ws = rt.create_workspace_with_machine(
            "CodeIntelTelemetry",
            repo.to_str().expect("repo path"),
            None,
            None,
        );
        let proj_id = ws.projects[0].id.clone();
        let explicit_key = agent_key_for_project(&proj_id, ConsoleAgentRole::Explicit);
        let snap = rt
            .create_task(
                TaskCreateInput {
                    title: "code.op telemetry".into(),
                    directive: "search".into(),
                    agent_key: Some(explicit_key.clone()),
                    project_id: Some(proj_id),
                    workspace_cwd: Some(repo.to_str().unwrap().into()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .expect("create task")
            .snapshot;
        let policy = rt.turn_tool_policy(ConsoleAgentRole::Explicit, Some(&snap));
        let (_tx, mut rx) = tokio::sync::watch::channel(false);
        let mut arguments = std::collections::BTreeMap::new();
        arguments.insert("action".to_string(), serde_json::json!("search"));
        arguments.insert("query".to_string(), serde_json::json!("normalize_hit"));
        arguments.insert(
            "scope".to_string(),
            serde_json::json!("crates/ha-operators/src/code_intel"),
        );
        let call = ha_types::ToolCall {
            call_id: "c-code-telemetry".into(),
            name: "code.op".into(),
            arguments,
        };
        let _outcome = rt
            .execute_turn_tools(
                (&snap.task_id, &snap, &explicit_key, ConsoleAgentRole::Explicit),
                (&repo, &policy),
                (vec![call], &serde_json::json!({})),
                &mut rx,
                fresh_state(),
            )
            .await;
        let log = dir.join("logs").join("code-intel.jsonl");
        let content = std::fs::read_to_string(&log)
            .unwrap_or_else(|e| panic!("code-intel.jsonl must be written at {}: {e}", log.display()));
        assert_eq!(content.lines().count(), 1, "expected one telemetry line:\n{content}");
        let record: serde_json::Value =
            serde_json::from_str(content.lines().next().unwrap()).expect("valid telemetry json");
        assert_eq!(record["tool"], "code.search", "tool label: {record}");
        assert_eq!(record["taskId"], snap.task_id.as_str(), "task attribution: {record}");
        let last_line = content.lines().last().expect("non-empty telemetry log");
        eprintln!("code-intel.jsonl path: {}", log.display());
        eprintln!("tail -1: {last_line}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn make_minimal_png() -> Vec<u8> {
        vec![
            0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a,
            0x00, 0x00, 0x00, 0x0d, b'I', b'H', b'D', b'R',
            0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01,
            0x08, 0x02, 0x00, 0x00, 0x00, 0x90, 0x77, 0x53,
            0xde, 0x00, 0x00, 0x00, 0x00, b'I', b'E', b'N',
            b'D', 0xae, 0x42, 0x60, 0x82,
        ]
    }

    struct TempDirGuard(PathBuf);
    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn read_image_allows_outside_workspace_evidence_dir_via_unified_sandbox() {
        let base = TempDirGuard(
            PathBuf::from(ha_types::test_tmp_root())
                .join(format!("read_img_unified_{}", uuid::Uuid::new_v4().simple())),
        );
        let ws = base.0.join("ws");
        let evidence = base.0.join("evidence");
        std::fs::create_dir_all(&ws).expect("mkdir ws");
        std::fs::create_dir_all(&evidence).expect("mkdir evidence");
        let png_path = evidence.join("resume-1131-isolated.png");
        std::fs::write(&png_path, make_minimal_png()).expect("write png");

        let sandbox = ha_types::SandboxConfig {
            mode: ha_types::SandboxMode::WorkspaceWrite,
            restricted_write_dirs: vec![evidence.display().to_string()],
            ..Default::default()
        };
        let ctx = ToolContext {
            task_id: "task-bbe80961",
            agent_key: None,
            workspace_root: &ws,
            logs_root: None,
            sandbox: &sandbox,
            is_runtime_data_root: false,
            android_storage_policy: None,
        };
        let call = ha_types::ToolCall {
            call_id: "c-img-ok".into(),
            name: "read_image".into(),
            arguments: std::collections::BTreeMap::from([(
                "path".to_string(),
                serde_json::json!(png_path.display().to_string()),
            )]),
        };
        let (res, img_opt) = exec_read_image_tool_in_sandbox(&ctx, &call, 1024 * 1024);
        assert!(res.ok, "expected unified sandbox to allow evidence PNG, got: {}", res.output);
        let (img, _note) = img_opt.expect("image attachment returned");
        assert!(img.data_url.starts_with("data:image/png;base64,"));
    }

    #[test]
    fn read_image_blocks_sensitive_credential_paths_like_read_file() {
        let base = TempDirGuard(
            PathBuf::from(ha_types::test_tmp_root())
                .join(format!("read_img_cred_{}", uuid::Uuid::new_v4().simple())),
        );
        let ws = base.0.join("ws");
        std::fs::create_dir_all(&ws).expect("mkdir ws");
        let secret_png = "~/.ssh/secret.png";

        let sandbox = ha_types::SandboxConfig {
            mode: ha_types::SandboxMode::WorkspaceWrite,
            ..Default::default()
        };
        let ctx = ToolContext {
            task_id: "task-cred",
            agent_key: None,
            workspace_root: &ws,
            logs_root: None,
            sandbox: &sandbox,
            is_runtime_data_root: false,
            android_storage_policy: None,
        };
        let img_call = ha_types::ToolCall {
            call_id: "c-img-cred".into(),
            name: "read_image".into(),
            arguments: std::collections::BTreeMap::from([(
                "path".to_string(),
                serde_json::json!(secret_png),
            )]),
        };
        let (img_res, img_opt) = exec_read_image_tool_in_sandbox(&ctx, &img_call, 1024 * 1024);
        assert!(!img_res.ok, "read_image must deny sensitive ~/.ssh path");
        assert!(img_opt.is_none());

        let file_call = ha_types::ToolCall {
            call_id: "c-file-cred".into(),
            name: "read_file".into(),
            arguments: std::collections::BTreeMap::from([(
                "path".to_string(),
                serde_json::json!(secret_png),
            )]),
        };
        let file_admission = plan_tool_sandbox_execution_with_canonical_repo(
            &ws,
            ws.canonicalize().unwrap_or_else(|_| ws.clone()).display().to_string(),
            &sandbox,
            None,
            &file_call,
            0,
        );
        let file_output = match &file_admission {
            Ok(ha_operators::subjects::s5_turn_verification::AdmittedToolExecution::ImmediateResult(r)) => {
                assert!(!r.ok, "read_file must deny sensitive ~/.ssh path");
                r.output.clone()
            }
            Err(e) => e.clone(),
            Ok(_) => panic!("read_file must deny sensitive ~/.ssh path"),
        };
        assert_eq!(img_res.output, file_output, "read_image and read_file must share identical denial");
    }

    #[test]
    fn read_image_rejects_oversized_and_unsupported_extensions() {
        let base = TempDirGuard(
            PathBuf::from(ha_types::test_tmp_root())
                .join(format!("read_img_limits_{}", uuid::Uuid::new_v4().simple())),
        );
        std::fs::create_dir_all(&base.0).expect("mkdir base");
        let png_path = base.0.join("big.png");
        std::fs::write(&png_path, make_minimal_png()).expect("write png");
        let txt_path = base.0.join("note.txt");
        std::fs::write(&txt_path, "not an image").expect("write txt");

        let sandbox = ha_types::SandboxConfig {
            mode: ha_types::SandboxMode::WorkspaceWrite,
            ..Default::default()
        };
        let ctx = ToolContext {
            task_id: "task-limits",
            agent_key: None,
            workspace_root: &base.0,
            logs_root: None,
            sandbox: &sandbox,
            is_runtime_data_root: false,
            android_storage_policy: None,
        };
        let big_call = ha_types::ToolCall {
            call_id: "c-img-big".into(),
            name: "read_image".into(),
            arguments: std::collections::BTreeMap::from([(
                "path".to_string(),
                serde_json::json!(png_path.display().to_string()),
            )]),
        };
        let (big_res, big_img) = exec_read_image_tool_in_sandbox(&ctx, &big_call, 8);
        assert!(!big_res.ok, "expected size cap error");
        assert!(big_res.output.contains("图片文件过大"), "got: {}", big_res.output);
        assert!(big_img.is_none());

        let txt_call = ha_types::ToolCall {
            call_id: "c-img-txt".into(),
            name: "read_image".into(),
            arguments: std::collections::BTreeMap::from([(
                "path".to_string(),
                serde_json::json!(txt_path.display().to_string()),
            )]),
        };
        let (txt_res, txt_img) = exec_read_image_tool_in_sandbox(&ctx, &txt_call, 1024 * 1024);
        assert!(!txt_res.ok, "expected unsupported extension error");
        assert!(txt_res.output.contains("不支持的图片格式"), "got: {}", txt_res.output);
        assert!(txt_img.is_none());
    }
}
