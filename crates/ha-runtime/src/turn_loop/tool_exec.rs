use std::sync::Arc;
use super::*;
use ha_operators::context_op::layers::TransientPrompt;
use ha_operators::fsm::turn_fsm_op::ToolExecution;
use ha_operators::fsm::turn_tool_policy_op::{tool_turn_still_running, ToolJournalFailure};
use pipeline_runtime::ontology::CompositeChip;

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

pub(crate) struct TurnToolState {
    pub inbox: crate::inbox::InboxNotices,
    pub messages: Vec<ModelMessage>,
    pub turn_file_changes: Vec<FileChangeRecord>,
    pub turn_tool_calls_used: usize,
    pub turn_tool_trace: Vec<String>,
    pub progress: Vec<ToolExecution>,
    pub last_failed_tool: Option<String>,
    pub consecutive_tool_failures: u8,
    pub repeat_tool_chain: ha_operators::fsm::RepeatToolChain,
    pub consumed_journal_len: usize,
    pub checkpoint_count: usize,
    pub seen_goal_patch_seq: u64,
    pub folded_goal_patch_seq: u64,
}

pub(crate) struct ToolBatchOutcome {
    pub turn_ended: bool,
    pub state: TurnToolState,
    pub prompt: Option<TransientPrompt>,
}

pub(crate) use ha_operators::fsm::{detect_runaway_tool_spin, TurnToolPolicy};

/// Deterministic row describing a high-risk external side-effect tool protected by WAL
/// `tool.side_effect_committed` idempotency deduplication (ADR §5.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct HighRiskIdempotentToolRule {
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

pub(crate) fn match_high_risk_idempotent_external_tool(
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
#[cfg(test)]
pub(crate) async fn execute_with_external_side_effect_idempotency<F, Fut>(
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
}

const MAX_TRACE_TOOL_OUTPUT_CHARS: usize = 64 * 1024;
pub(crate) const MAX_PERSISTED_FILE_CHANGES: usize = 64;
const MAX_PERSISTED_FILE_CHANGES_WITH_DIFF: usize = 16;
const MAX_PERSISTED_FILE_CHANGE_DIFF_CHARS: usize = 4_000;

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

pub(crate) fn bound_file_changes_for_persistence(
    changes: &[FileChangeRecord],
) -> Vec<FileChangeRecord> {
    ha_operators::shared_chips::shared_bound_file_changes_for_persistence(
        changes,
        MAX_PERSISTED_FILE_CHANGES,
        MAX_PERSISTED_FILE_CHANGES_WITH_DIFF,
        MAX_PERSISTED_FILE_CHANGE_DIFF_CHARS,
    )
}

pub(crate) fn merge_bounded_turn_file_changes(
    dst: &mut Vec<FileChangeRecord>,
    incoming: &[FileChangeRecord],
) {
    if incoming.is_empty() {
        return;
    }
    dst.extend(incoming.iter().cloned());
    *dst = bound_file_changes_for_persistence(dst);
}

pub(crate) fn reduce_single_tool_result(
    call: &ToolCall,
    tr: &ha_types::ToolResult,
    duration_ms: u128,
    round_model_timing: &Value,
    trace_path_display: &str,
) -> ReducedToolRecord {
    const MAX_JOURNAL_TOOL_CHARS: usize = 2048;
    let max_tool_model_chars = ha_operators::tool_ops::tool_output_inline_char_limit(&tr.name);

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

    let read_info = if tr.ok && matches!(tr.name.as_str(), "read_file" | "file.read") {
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
        cloned.file_changes = bound_file_changes_for_persistence(&sem.file_changes);
        cloned.diff = cloned
            .file_changes
            .first()
            .and_then(|fc| fc.diff.clone())
            .or_else(|| clip_diff_chars(sem.diff.as_deref(), MAX_PERSISTED_FILE_CHANGE_DIFF_CHARS));
        cloned
    });
    let (bounded_trace_output, trace_output_truncated) = clip_chars(
        &tr.output,
        MAX_TRACE_TOOL_OUTPUT_CHARS,
        "\n... [trace output truncated at 64K chars]",
    );

    let mut trace_entry = BTreeMap::new();
    trace_entry.insert("callId".into(), Value::String(tr.call_id.clone()));
    trace_entry.insert("name".into(), Value::String(tr.name.clone()));
    trace_entry.insert("ok".into(), Value::Bool(tr.ok));
    trace_entry.insert("durationMs".into(), Value::from(duration_ms as u64));
    trace_entry.insert("output".into(), Value::String(bounded_trace_output));
    if trace_output_truncated {
        trace_entry.insert("outputTruncated".into(), Value::Bool(true));
        trace_entry.insert("originalOutputBytes".into(), Value::from(tr.output.len() as u64));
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
    if tr.output.chars().count() > MAX_JOURNAL_TOOL_CHARS {
        let preview: String = tr.output.chars().take(MAX_JOURNAL_TOOL_CHARS).collect();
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
    }
}


impl KernelRuntime {
    fn record_tool_call(
        &self,
        task_id: &str,
        call: &ToolCall,
    ) -> Result<(), ha_types::KernelError> {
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
        Ok(())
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

    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn execute_turn_tools(
        self: &Arc<Self>,
        task_id: &str,
        snap: &TaskSnapshot,
        holder: &str,
        role: ConsoleAgentRole,
        ws_root: &PathBuf,
        tool_policy: &TurnToolPolicy,
        tool_calls: Vec<ToolCall>,
        round_model_timing: &Value,
        abort_rx: &mut watch::Receiver<bool>,
        mut state: TurnToolState,
    ) -> ToolBatchOutcome {
        let save_success_logs = self.save_success_logs_enabled();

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

        // Execute pre-dispatch gate through S5 Subject `S5_TOOL_EXEC_GATE`
        // (`AssembleEffectiveSandbox -> FilterAuthorizedToolCalls -> PlanToolBatchExecution`).
        let mut admitted_batch = admit_tool_exec_gate(
            self,
            task_id,
            snap.turn_count as usize,
            snap,
            holder,
            role,
            ws_root,
            tool_policy,
            tool_calls.clone(),
        )
        .expect("S5_TOOL_EXEC_GATE must admit valid tool gate request");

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

        let tctx = ToolContext {
            task_id,
            agent_key: snap.agent_key.as_deref(),
            workspace_root: ws_root,
            logs_root: if save_success_logs {
                Some(&self.config.logs_root)
            } else {
                None
            },
            sandbox: &effective_sandbox,
            is_runtime_data_root,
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
                if let Err(err) = self.record_tool_call(task_id, call) {
                    return self.stop_tool_batch(
                        snap,
                        ToolJournalFailure::Call,
                        err,
                        &tool_calls,
                        state,
                    );
                }
            }
            if *abort_rx.borrow() {
                turn_ended = true;
            } else {
                let mut set = tokio::task::JoinSet::new();
                for (idx, call) in batch.iter().cloned() {
                    if call.name == "read_image" {
                        let t0 = std::time::Instant::now();
                        let (res, img_opt) = exec_read_image_tool(
                            ws_root,
                            &self.config.data_root,
                            task_id,
                            &call,
                        );
                        if let Some((img, note)) = img_opt {
                            transient_images.push(img);
                            transient_image_notes.push(note);
                        }
                        results_by_idx.insert(idx, (res, t0.elapsed().as_millis()));
                        continue;
                    }
                    if ha_operators::tool_ops::is_fs_native_batch_tool(&call.name) {
                        let tid_owned = task_id.to_string();
                        let akey_owned = snap.agent_key.clone();
                        let ws_owned = ws_root.to_path_buf();
                        let logs_owned = if save_success_logs {
                            Some(self.config.logs_root.clone())
                        } else {
                            None
                        };
                        let sb_owned = effective_sandbox.clone();
                        set.spawn(async move {
                            let t0 = std::time::Instant::now();
                            let ctx = ToolContext {
                                task_id: &tid_owned,
                                agent_key: akey_owned.as_deref(),
                                workspace_root: &ws_owned,
                                logs_root: logs_owned.as_deref(),
                                sandbox: &sb_owned,
                                is_runtime_data_root,
                            };
                            let res =
                                ha_operators::tool_ops::execute_fs_native_batch_tool(&ctx, &call);
                            (idx, res, t0.elapsed().as_millis())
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
                    let logs_owned = if save_success_logs {
                        Some(self.config.logs_root.clone())
                    } else {
                        None
                    };
                    let sb_owned = effective_sandbox.clone();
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
                        };
                        let res = ha_operators::tool_ops::execute_admitted_tool_operator_with_cancel(
                            &ctx,
                            &call,
                            admitted,
                            Some(batch_abort_rx),
                        )
                        .await;
                        (idx, res, t0.elapsed().as_millis())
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
                                Some(Ok((idx, r, ms))) => {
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
                                if let Ok((idx, r, ms)) = joined {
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
                        if let Ok((idx, r, ms)) = joined {
                            results_by_idx.insert(idx, (r, ms));
                        }
                    }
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
        let mut spin_reason = None;
        let mut tool_failure_nudge: Option<String> = None;
        let mut repeat_tool_reminder: Option<String> = None;

        // Only authorized reads may have run ahead. Commit every other slot before starting the next.
        for (idx, call) in tool_calls.iter().enumerate() {
            if !parallel {
                if let Err(err) = self.record_tool_call(task_id, call) {
                    return self.stop_tool_batch(
                        snap,
                        ToolJournalFailure::Call,
                        err,
                        &tool_calls[idx..],
                        state,
                    );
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
                let tr = if let Some(cached_tr) = cached_idempotent {
                    used_kernel_tool = true;
                    cached_tr
                } else if let Some(hot_res) = self.try_execute_hot_tool_override(
                    &call.name,
                    &args_json,
                    task_id,
                    role_label,
                    snap.workspace_cwd.as_deref(),
                ) {
                    used_hot_tool = true;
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
                } else if call.name == "read_image" {
                    let (res, img_opt) = exec_read_image_tool(
                        ws_root,
                        &self.config.data_root,
                        task_id,
                        call,
                    );
                    if let Some((img, note)) = img_opt {
                        transient_images.push(img);
                        transient_image_notes.push(note);
                    }
                    res
                } else if let Some(kernel_tr) = self
                    .handle_kernel_tool(task_id, snap, holder, call, &state.turn_file_changes)
                    .await
                {
                    used_kernel_tool = true;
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
                            ok: kernel_tr.ok,
                            output: kernel_tr.output.clone(),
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
                                    .execute_local_shell_unified(
                                        task_id,
                                        holder,
                                        call,
                                        action,
                                        semantic_meta,
                                        ws_root,
                                        &effective_sandbox,
                                        is_runtime_data_root,
                                        abort_rx,
                                    )
                                    .await;
                                if *abort_rx.borrow() {
                                    turn_ended = true;
                                }
                                res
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
            let reduced = reduce_single_tool_result(
                call,
                &tr,
                duration_ms,
                round_model_timing,
                &trace_path_display,
            );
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
                merge_bounded_turn_file_changes(&mut state.turn_file_changes, &semantic.file_changes);
            }
            state.turn_tool_trace.push(reduced.trace_label);
            if !turn_ended {
                ToolExecution::record(&mut state.progress, ToolExecution::from_call(call, tr.ok));
                spin_reason = detect_runaway_tool_spin(&state.progress);
                turn_ended = spin_reason.is_some();
            }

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
            if let Some(reminder) = ha_operators::fsm::evaluate_repeat_tool_call(
                &mut state.repeat_tool_chain,
                operation,
                &canonical_args,
                tr.ok,
            ) {
                repeat_tool_reminder = Some(reminder);
            }
            let max_tool_model_chars =
                ha_operators::tool_ops::tool_output_inline_char_limit(&tr.name);
            // Normal-run recoverable spill persistence policy (skips read tools to avoid loops).
            let spill_disposition = ha_operators::tool_ops::evaluate_tool_output_spill_policy(
                operation,
                reduced.needs_spill,
            );
            let spill_path = match spill_disposition {
                ha_operators::tool_ops::ToolSpillDisposition::PersistSpillFile => {
                    let spill_dir = self.playground_dir().join(".ha-tmp").join("spills");
                    if let Err(err) = std::fs::create_dir_all(&spill_dir) {
                        eprintln!(
                            "[ha-runtime] spill dir create failed for {task_id}: {err}"
                        );
                        None
                    } else {
                        let safe_call: String = call
                            .call_id
                            .chars()
                            .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
                            .collect();
                        let p = spill_dir.join(format!("{task_id}-{safe_call}.txt"));
                        match std::fs::write(&p, &tr.output) {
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
                    ha_operators::fsm::MAX_CONSECUTIVE_TOOL_FAILURES,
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
        if let Some(spin_reason) = spin_reason {
            if let Err(err) = commit_checkpoint(
                &self.store,
                task_id,
                CommitCheckpointInput {
                    outcome: "failed".into(),
                    summary: spin_reason.clone(),
                    turn_count: snap.turn_count,
                    compressed: Some(CompressedCheckpoint {
                        summary: spin_reason.clone(),
                        purpose: Some(snap.title.clone()),
                        process: Some("触发单轮工具空转熔断器".into()),
                        result: Some(spin_reason.clone()),
                        key_facts: Vec::new(),
                        artifacts: Vec::new(),
                        file_changes: state.turn_file_changes.clone(),
                    }),
                    recovery_state: None,
                },
            ) {
                self.report_checkpoint_failure(task_id, &err);
                return ToolBatchOutcome {
                    turn_ended,
                    state,
                    prompt: None,
                };
            }
            let mut fm = BTreeMap::new();
            fm.insert("code".into(), Value::String("runaway_tool_spin".into()));
            fm.insert("message".into(), Value::String(spin_reason.clone()));
            fm.insert("retryable".into(), Value::Bool(false));
            if let Err(err) = self.store.append(&journal_path, "task.failed", fm) {
                return self.stop_tool_batch(
                    snap,
                    ToolJournalFailure::TaskFailure,
                    err,
                    &[],
                    state,
                );
            }
            self.broadcast_update(
                "task.state_anomaly",
                json!({
                    "taskId": task_id,
                    "reason": "runaway_tool_spin",
                    "message": spin_reason,
                }),
            );
        }
        let prompt = if !turn_ended {
            if let Some(nudge_text) = tool_failure_nudge {
                state.consecutive_tool_failures = 0;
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
        }
        let seen_journal_len =
            self.compute_next_seen_journal_len(task_id, state.consumed_journal_len);
        self.save_live_turn_context_disk_only(
            task_id,
            &state.inbox,
            holder,
            role,
            snap.workspace_cwd.as_deref(),
            state.checkpoint_count,
            seen_journal_len,
            state.seen_goal_patch_seq,
            state.folded_goal_patch_seq,
            &state.messages,
        );
        ToolBatchOutcome {
            turn_ended,
            state,
            prompt,
        }
    }
}


pub(crate) fn exec_read_image_tool(
    ws_root: &std::path::Path,
    data_root: &std::path::Path,
    task_id: &str,
    call: &ha_types::ToolCall,
) -> (ha_types::ToolResult, Option<(ha_types::ImageAttachment, String)>) {
    let raw_path = call
        .arguments
        .get("path")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    match super::context::load_local_image_attachment(ws_root, data_root, task_id, raw_path) {
        Ok((img, display_path, byte_len)) => {
            let mime = img.mime_type.clone();
            let note = format!("{display_path} ({mime}, {byte_len} bytes)");
            let output = format!(
                "[已读取图片：{note}。图片内容仅在本次请求附带一次，后续轮次以占位文本保留；如需再次查看请重新调用 read_image。]"
            );
            (
                ha_types::ToolResult {
                    call_id: call.call_id.clone(),
                    name: call.name.clone(),
                    ok: true,
                    output,
                    semantic: None,
                },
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

#[allow(clippy::too_many_arguments)]
fn admit_tool_exec_gate(
    rt: &crate::KernelRuntime,
    task_id: &str,
    step_index: usize,
    snap: &ha_types::TaskSnapshot,
    holder: &str,
    role: ha_types::ConsoleAgentRole,
    ws_root: &std::path::Path,
    tool_policy: &ha_operators::fsm::TurnToolPolicy,
    tool_calls: Vec<ha_types::ToolCall>,
) -> Result<ha_types::AdmittedToolBatch, String> {
    use ha_operators::subjects::s5_turn_verification::{
        s5_tool_exec_gate, ToolExecGateRequest, DEFAULT_S5_TOOL_EXEC_GATE_POLICY_TABLE,
    };
    use pipeline_runtime::ontology::CompositeChip;
    let view = rt.resolve_effective_permission_view(
        snap.agent_key.as_deref().or(Some(holder)),
        snap.project_id.as_deref(),
        Some(ws_root),
        snap.policy_subagent_role(),
        tool_policy.is_design_agent,
        &snap.write_scope,
        &snap.approved_extra_paths,
    );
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
mod idempotency_tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn make_store(label: &str) -> (std::path::PathBuf, ha_store::JsonlStore) {
        let dir = std::path::PathBuf::from("/Volumes/extension/tmp/humanagent")
            .join(format!("tool-idem-{label}-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).expect("create temp store dir");
        let store = ha_store::JsonlStore::new(&dir);
        (dir, store)
    }

    fn make_call(call_id: &str, name: &str, args: serde_json::Value) -> ToolCall {
        let arguments = args
            .as_object()
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .collect();
        ToolCall {
            call_id: call_id.to_string(),
            name: name.to_string(),
            arguments,
        }
    }

    #[tokio::test]
    async fn high_risk_external_tools_execute_at_most_once_per_tool_call_id() {
        let (dir, store) = make_store("high-risk");
        let task_id = "task-idem-1";
        let cases = [
            (
                "call-qq-1",
                "qqbot.send",
                json!({ "text": "[proj] hello" }),
                "qqbot-sent-ok",
            ),
            (
                "call-remote-1",
                "exec.op",
                json!({ "action": "remote_run", "device": "coder2", "command": "uptime" }),
                "remote-exec-ok",
            ),
            (
                "call-mcp-1",
                "mcp.call",
                json!({ "server": "crm", "tool": "create_issue", "arguments": { "title": "x" } }),
                "mcp-write-ok",
            ),
        ];

        for (call_id, name, args, expected_out) in cases {
            let call = make_call(call_id, name, args);
            let wire_hits = Arc::new(AtomicUsize::new(0));

            let hits1 = Arc::clone(&wire_hits);
            let (r1, dedup1) =
                execute_with_external_side_effect_idempotency(&store, task_id, &call, || async move {
                    hits1.fetch_add(1, Ordering::SeqCst);
                    ha_types::ToolResult {
                        call_id: call_id.to_string(),
                        name: name.to_string(),
                        ok: true,
                        output: expected_out.to_string(),
                        semantic: None,
                    }
                })
                .await
                .expect("first execution succeeds");
            assert!(!dedup1);
            assert!(r1.ok);
            assert_eq!(r1.output, expected_out);
            assert_eq!(wire_hits.load(Ordering::SeqCst), 1);

            // Replay exact same tool_call_id: must skip wire execution and return cached output.
            let hits2 = Arc::clone(&wire_hits);
            let (r2, dedup2) =
                execute_with_external_side_effect_idempotency(&store, task_id, &call, || async move {
                    hits2.fetch_add(1, Ordering::SeqCst);
                    ha_types::ToolResult {
                        call_id: call_id.to_string(),
                        name: name.to_string(),
                        ok: false,
                        output: "MUST_NOT_RUN".to_string(),
                        semantic: None,
                    }
                })
                .await
                .expect("replayed execution deduplicates cleanly");
            assert!(dedup2);
            assert!(r2.ok);
            assert_eq!(r2.output, expected_out);
            assert_eq!(wire_hits.load(Ordering::SeqCst), 1);
        }

        // Cross-representation check: unwrapped `remote.exec` with same call_id as `exec.op(remote_run)`.
        let unwrapped_remote = make_call(
            "call-remote-1",
            "remote.exec",
            json!({ "device": "coder2", "command": "uptime" }),
        );
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_clone = Arc::clone(&hits);
        let (r3, dedup3) = execute_with_external_side_effect_idempotency(
            &store,
            task_id,
            &unwrapped_remote,
            || async move {
                hits_clone.fetch_add(1, Ordering::SeqCst);
                ha_types::ToolResult {
                    call_id: "call-remote-1".into(),
                    name: "remote.exec".into(),
                    ok: false,
                    output: "MUST_NOT_RUN".into(),
                    semantic: None,
                }
            },
        )
        .await
        .expect("unwrapped remote.exec shares idempotency key");
        assert!(dedup3);
        assert_eq!(r3.output, "remote-exec-ok");
        assert_eq!(hits.load(Ordering::SeqCst), 0);

        let entries = store.replay(&store.journal_path(task_id));
        let committed_count = entries
            .iter()
            .filter(|e| e.kind == "tool.side_effect_committed")
            .count();
        assert_eq!(committed_count, 3);

        // Distinct tool_call_id executes independently.
        let second_qq = make_call("call-qq-2", "qqbot.send", json!({ "text": "second" }));
        let (r4, dedup4) =
            execute_with_external_side_effect_idempotency(&store, task_id, &second_qq, || async {
                ha_types::ToolResult {
                    call_id: "call-qq-2".into(),
                    name: "qqbot.send".into(),
                    ok: true,
                    output: "qqbot-second-ok".into(),
                    semantic: None,
                }
            })
            .await
            .expect("new call_id runs wire executor");
        assert!(!dedup4);
        assert_eq!(r4.output, "qqbot-second-ok");

        drop(std::fs::remove_dir_all(&dir));
    }

    #[tokio::test]
    async fn ordinary_local_shell_commands_are_not_intercepted() {
        let (dir, store) = make_store("local-shell");
        let task_id = "task-local-1";
        let local_calls = [
            make_call(
                "call-local-1",
                "exec.op",
                json!({ "action": "run", "command": "echo hi" }),
            ),
            make_call(
                "call-local-2",
                "exec_command",
                json!({ "command": "cargo check" }),
            ),
        ];

        for call in local_calls {
            assert!(
                match_high_risk_idempotent_external_tool(&call).is_none(),
                "local shell `{}` must be excluded from HIGH_RISK_IDEMPOTENT_EXTERNAL_TOOLS",
                call.name
            );
            let wire_hits = Arc::new(AtomicUsize::new(0));
            for attempt in 1..=2 {
                let hits = Arc::clone(&wire_hits);
                let cname = call.name.clone();
                let cid = call.call_id.clone();
                let (res, dedup) =
                    execute_with_external_side_effect_idempotency(&store, task_id, &call, || async move {
                        hits.fetch_add(1, Ordering::SeqCst);
                        ha_types::ToolResult {
                            call_id: cid,
                            name: cname,
                            ok: true,
                            output: format!("run-{attempt}"),
                            semantic: None,
                        }
                    })
                    .await
                    .expect("local shell runs unintercepted");
                assert!(!dedup);
                assert_eq!(res.output, format!("run-{attempt}"));
            }
            assert_eq!(wire_hits.load(Ordering::SeqCst), 2);
        }

        let entries = store.replay(&store.journal_path(task_id));
        assert!(
            entries.iter().all(|e| e.kind != "tool.side_effect_committed"),
            "ordinary local shell must not emit tool.side_effect_committed WAL markers"
        );
        drop(std::fs::remove_dir_all(&dir));
    }
}

