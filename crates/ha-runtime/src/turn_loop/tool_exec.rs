use super::*;
use ha_operators::context_op::layers::TransientPrompt;
use ha_operators::fsm::turn_fsm_op::ToolExecution;
use ha_operators::fsm::turn_tool_policy_op::{tool_turn_still_running, ToolJournalFailure};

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
    pub turn_tool_trace: Vec<String>,
    pub progress: Vec<ToolExecution>,
    pub last_failed_tool: Option<String>,
    pub consecutive_tool_failures: u8,
    pub consumed_journal_len: usize,
    pub checkpoint_count: usize,
}

pub(crate) struct ToolBatchOutcome {
    pub turn_ended: bool,
    pub state: TurnToolState,
    pub prompt: Option<TransientPrompt>,
}

pub(crate) use ha_operators::fsm::{detect_runaway_tool_spin, TurnToolPolicy};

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
    if changes.is_empty() {
        return Vec::new();
    }
    let mut by_path: BTreeMap<String, FileChangeRecord> = BTreeMap::new();
    let mut order: Vec<String> = Vec::new();
    for rec in changes {
        if let Some(existing) = by_path.get_mut(&rec.path) {
            let proved_before = existing
                .byte_evidence
                .as_ref()
                .is_some_and(|e| e.proves_change());
            let mut next = rec.clone();
            if proved_before && !next.byte_evidence.as_ref().is_some_and(|e| e.proves_change()) {
                next.byte_evidence = existing.byte_evidence.clone();
            }
            *existing = next;
        } else {
            order.push(rec.path.clone());
            by_path.insert(rec.path.clone(), rec.clone());
        }
    }
    let mut proving = Vec::new();
    let mut others = Vec::new();
    for path in order {
        if let Some(rec) = by_path.remove(&path) {
            let is_proving = ha_types::file_changes_prove_delivery(
                std::slice::from_ref(&rec),
                ha_types::DeliveryPolicyVersion::Current,
            );
            if is_proving {
                proving.push(rec);
            } else {
                others.push(rec);
            }
        }
    }
    let mut out = Vec::with_capacity((proving.len() + others.len()).min(MAX_PERSISTED_FILE_CHANGES));
    for (idx, mut rec) in proving
        .into_iter()
        .chain(others)
        .take(MAX_PERSISTED_FILE_CHANGES)
        .enumerate()
    {
        rec.diff = if idx < MAX_PERSISTED_FILE_CHANGES_WITH_DIFF {
            clip_diff_chars(rec.diff.as_deref(), MAX_PERSISTED_FILE_CHANGE_DIFF_CHARS)
        } else {
            None
        };
        out.push(rec);
    }
    out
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

#[cfg(test)]
fn record_escalation_failure(
    res: &mut ha_types::ToolResult,
    hint: &str,
    err: &ha_types::KernelError,
) {
    res.ok = false;
    res.output.push_str(&format!(
        "\n（{hint}失败：{err}。本任务未进入待审批状态，请立即调用 turn.end(outcome=\"failed\", summary=\"审批升级失败：{err}\") 把该阻塞交回责任人，不要重试该命令。）"
    ));
}

impl KernelRuntime {
    fn record_tool_call(
        &self,
        task_id: &str,
        call: &ToolCall,
    ) -> Result<(), ha_types::KernelError> {
        let mut data = BTreeMap::from([
            ("callId".into(), json!(call.call_id)),
            ("name".into(), json!(call.name)),
            ("arguments".into(), json!(call.arguments)),
        ]);
        if let Some(shell) = parse_shell_tool_call(call) {
            data.insert("shellTool".into(), json!(shell));
        }
        let entry = self.store
            .append(&self.store.journal_path(task_id), "tool.call", data)?;
        self.record_task_execution_activity(
            task_id,
            "tool.call",
            &entry.ts,
            Some(&format!("执行工具：{}", call.name)),
        );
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

    pub(super) async fn execute_turn_tools(
        self: &Arc<Self>,
        task_id: &str,
        snap: &TaskSnapshot,
        holder: &String,
        role: ConsoleAgentRole,
        ws_root: &PathBuf,
        tool_policy: &TurnToolPolicy,
        tool_calls: Vec<ToolCall>,
        round_model_timing: &Value,
        abort_rx: &mut watch::Receiver<bool>,
        mut state: TurnToolState,
    ) -> ToolBatchOutcome {
        let save_success_logs = self.save_success_logs_enabled();

        // Execute pre-dispatch gate through S5 Subject `S5_TOOL_EXEC_GATE`
        // (`AssembleEffectiveSandbox -> FilterAuthorizedToolCalls -> PlanToolBatchExecution`).
        let admitted_batch = admit_tool_exec_gate(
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
            workspace_root: &ws_root,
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
            let label = if tool_calls.len() > 1 {
                format!("执行工具：{} 等 {} 项", first_tool.name, tool_calls.len())
            } else {
                format!("执行工具：{}", first_tool.name)
            };
            self.note_task_live_step_label(task_id, &label);
        }
        let mut turn_ended = false;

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
                            None,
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
                while let Some(joined) = set.join_next().await {
                    if let Ok((idx, r, ms)) = joined {
                        results_by_idx.insert(idx, (r, ms));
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
                let tr = if let Some(kernel_tr) = self
                    .handle_kernel_tool(task_id, snap, holder, call, &state.turn_file_changes)
                    .await
                {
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
                        Ok(admitted) => {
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
                        Err(err) => ha_types::ToolResult {
                            call_id: call.call_id.clone(),
                            name: call.name.clone(),
                            ok: false,
                            output: err,
                            semantic: None,
                        },
                    }
                };
                (tr, t0.elapsed().as_millis())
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
                #[cfg(test)]
                let _fault = tests::fail_result_once(&journal_path);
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
            let done_label = format!("完成工具：{}", reduced.display_tool_name);
            self.record_task_real_progress(
                task_id,
                "tool.result",
                Some(tr.ok),
                &result_entry.ts,
                Some(&done_label),
            );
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

            let max_tool_model_chars =
                ha_operators::tool_ops::tool_output_inline_char_limit(&tr.name);
            // Debug-Only Artifacts Law: only write diagnostic spill files to disk when debug /
            // `save_success_logs` mode is enabled; normal runs write ZERO spill artifacts.
            let spill_path = if save_success_logs && reduced.needs_spill {
                let spill_dir = self.playground_dir().join(".ha-tmp").join("spills");
                if let Err(err) = std::fs::create_dir_all(&spill_dir) {
                    eprintln!(
                        "[ha-runtime] diagnostic spill dir create failed for {task_id}: {err}"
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
                                "[ha-runtime] diagnostic spill write failed for {task_id} ({}): {err}",
                                p.display()
                            );
                            None
                        }
                    }
                }
            } else {
                None
            };
            {
                use ha_operators::wasm_chips::hygiene::{
                    reduce_tool_batch_wasm, to_model_message, ToolBatchItem,
                };

                let operation = ha_config::lookup_op_contract(&call.name)
                    .map_or(call.name.as_str(), |row| row.name);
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
            } else {
                None
            }
        } else {
            None
        };
        if !turn_ended {
            self.append_inbox_notices(holder, &tool_policy.tools, &mut state.inbox, &mut state.messages);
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
            &state.messages,
        );
        ToolBatchOutcome {
            turn_ended,
            state,
            prompt,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::CreateTrustLevel;
    use ha_config::{resolve_kernel_config, ConfigOverrides};
    use ha_types::{TaskStage, TaskStatus};
    use std::fs;

    // The fixture runs enqueue on a current-thread runtime. Only the selected
    // task's next receipt is read-only, including when other tests run in parallel.
    thread_local! {
        static FAIL_RESULT: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
    }

    pub(super) struct RestoreWrite(PathBuf, fs::Permissions);
    impl Drop for RestoreWrite {
        fn drop(&mut self) {
            fs::set_permissions(&self.0, self.1.clone()).unwrap();
        }
    }

    pub(super) fn fail_result_once(path: &PathBuf) -> Option<RestoreWrite> {
        FAIL_RESULT.with_borrow_mut(|target| {
            if target.as_ref() != Some(path) {
                return None;
            }
            let restore = RestoreWrite(
                target.take().unwrap(),
                fs::metadata(path).unwrap().permissions(),
            );
            let mut mode = restore.1.clone();
            mode.set_readonly(true);
            fs::set_permissions(path, mode).unwrap();
            Some(restore)
        })
    }

    async fn lost_receipt(name: &str) {
        use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
        struct Root(PathBuf);
        impl Drop for Root {
            fn drop(&mut self) {
                fs::remove_dir_all(&self.0).unwrap();
            }
        }
        let root = Root(std::env::temp_dir().join(format!("ha-receipt-{}", uuid::Uuid::new_v4())));
        fs::create_dir(&root.0).unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let rt = KernelRuntime::new(
            resolve_kernel_config(Some(ConfigOverrides {
                data_root: Some(root.0.clone()),
                provider: Some("rcc".into()),
                rcc_base_url: Some(format!("http://{}", listener.local_addr().unwrap())),
                model: Some("gpt-test-scripted".into()),
                ..Default::default()
            })),
            true,
        );
        let ws = rt.create_workspace("receipt", root.0.to_str().unwrap());
        let project = &ws.projects[0].id;
        let receiver = ha_types::default_explicit_agent_for_project(project);
        let owner = if name == "task.close" {
            receiver.clone()
        } else {
            ha_types::default_implicit_agent_for_project(project)
        };
        let task = rt
            .create_task(
                ha_operators::task_ops::TaskCreateInput {
                    title: "receipt".into(),
                    directive: "check receipt".into(),
                    project_id: Some(project.clone()),
                    creator_id: Some(receiver.clone()),
                    initial_owner: Some(owner.clone()),
                    agent_key: Some(owner.clone()),
                    workspace_cwd: Some(root.0.display().to_string()),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .unwrap();
        let id = &task.snapshot.task_id;
        let path = rt.store.journal_path(id);
        let marker = root.0.join("must-not-run");
        let mut events = rt.subscribe_events();
        FAIL_RESULT.set(Some(path.clone()));
        rt.enqueue(id).unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(12), async {
            let (socket, _) = listener.accept().await.unwrap();
            let mut stream = BufReader::new(socket);
            let mut size = None;
            loop {
                let mut line = String::new();
                assert_ne!(stream.read_line(&mut line).await.unwrap(), 0);
                if line == "\r\n" { break; }
                if let Some(n) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    size = Some(n.trim().parse::<usize>().unwrap());
                }
            }
            stream.read_exact(&mut vec![0; size.unwrap()]).await.unwrap();
            let call = |id: &str, tool: &str, args: Value| json!({
                "type":"function_call","call_id":id,"name":tool,"arguments":args.to_string()
            });
            let args = match name {
                "task.handoff" => json!({"toOwner":receiver}),
                "read_file" => json!({"path":"missing"}),
                "task.close" => json!({"summary":"done","userReply":"### 结论摘要\n已完成。"}),
                _ => json!({"summary":"done"}),
            };
            let body = json!({"status":"completed","output":[
                call("first", name, args),
                call("later", "exec_command", json!({"command":format!("touch '{}'", marker.display())}))
            ]}).to_string();
            let reply = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            stream.write_all(reply.as_bytes()).await.unwrap();
            let mut anomaly = false;
            loop {
                let event = events.recv().await.unwrap();
                if event["data"]["taskId"] != *id { continue; }
                if event["kind"] == "task.state_anomaly" && event["data"]["reason"] == "tool.result.write_failed" {
                    assert_eq!(event["data"]["callId"], "first");
                    anomaly = true;
                }
                if anomaly && event["kind"] == "task.updated" { break; }
            }
        }).await.unwrap();
        let entries = rt.store.replay(&path);
        assert_eq!(entries.iter().filter(|e| e.kind == "tool.call").count(), 1);
        assert!(!fs::metadata(&path).unwrap().permissions().readonly());
        assert!(!entries.iter().any(|e| e.kind == "tool.result"));
        assert!(!marker.exists());
        let snap = rt.store.rebuild_task_snapshot(id).unwrap();
        if name == "read_file" {
            assert_eq!(snap.status, TaskStatus::Failed);
            assert_eq!(snap.error.unwrap().code, "tool.result.write_failed");
            return;
        }
        let (event, status, stage) = if name == "task.close" {
            ("task.closed", TaskStatus::Succeeded, TaskStage::Closed)
        } else {
            (
                "task.handoff",
                TaskStatus::ReadyForReview,
                TaskStage::ReadyForReview,
            )
        };
        let committed = entries
            .iter()
            .find(|e| e.kind == event)
            .expect("lifecycle operation committed");
        assert_eq!(snap.current_owner.as_ref(), Some(&receiver));
        assert_eq!(snap.owner_epoch, committed.data["ownerEpoch"]);
        assert_eq!(snap.stage, Some(stage));
        assert_eq!(snap.status, status, "{name} overwritten after lost receipt");
        assert!(!entries.iter().any(|e| e.kind == "task.failed"));
    }

    #[tokio::test]
    async fn lost_receipt_after_handoff() {
        lost_receipt("task.handoff").await;
    }
    #[tokio::test]
    async fn lost_receipt_after_return() {
        lost_receipt("turn.end").await;
    }
    #[tokio::test]
    async fn lost_receipt_after_close() {
        lost_receipt("task.close").await;
    }
    #[tokio::test]
    async fn lost_receipt_with_failed_tool_journal() {
        lost_receipt("read_file").await;
    }

    #[test]
    fn detect_runaway_tool_spin_trips_on_create_close_pingpong_and_allows_normal_fanout() {
        let event = |name: &str, target: &str| {
            ToolExecution::from_call(
                &ToolCall {
                    call_id: "id".into(),
                    name: name.into(),
                    arguments: [("taskId".into(), json!(target))].into(),
                },
                true,
            )
            .unwrap()
        };
        let create = event("task.create", "a");
        let close = event("task.close", "a");
        let mut normal_fanout = vec![create.clone(); 3];
        normal_fanout.extend(vec![close.clone(); 3]);
        assert!(
            detect_runaway_tool_spin(&normal_fanout).is_none(),
            "legitimate parallel fanout followed by batch close must not trip spin breaker"
        );

        let mut pingpong = vec![event("scope.status", "a")];
        for _ in 0..3 {
            pingpong.extend([create.clone(), close.clone()]);
        }
        let mut interleaved_work = pingpong.clone();
        interleaved_work[3] = event("read_file", "a");
        assert!(detect_runaway_tool_spin(&interleaved_work).is_none());
        let mut progress = pingpong.clone();
        progress[6] = event("task.close", "b");
        assert!(detect_runaway_tool_spin(&progress).is_none());
        pingpong[3] = event("swarm.spawn", "a");
        assert!(
            detect_runaway_tool_spin(&pingpong).is_some(),
            "3 consecutive task.create <-> task.close cycles must trip spin breaker"
        );
    }

    /// A failed escalation must surface on the tool result, never be dropped into `turn_ended`.
    ///
    /// The failure is injected for real: the task journal is made read-only so the escalation's
    /// authoritative `journal append` fails, proving the `Err` branch is reachable — then the
    /// handler is asserted to flip `ok=false` and carry the error plus the required next step.
    #[tokio::test]
    async fn failed_capability_escalation_is_surfaced_not_swallowed() {
        let dir =
            std::env::temp_dir().join(format!("ha-esc-fail-{}", uuid::Uuid::new_v4().simple()));
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, false);
        let task = rt
            .create_task(
                ha_operators::task_ops::TaskCreateInput {
                    title: "esc-failure".into(),
                    directive: "clean dir".into(),
                    project_id: Some("p1".into()),
                    agent_key: Some("p1:implicit".into()),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .unwrap();
        let tid = task.snapshot.task_id.clone();

        let journal = rt.store.journal_path(&tid);
        let readonly = std::fs::metadata(&journal).unwrap().permissions();
        let mut locked = readonly.clone();
        locked.set_readonly(true);
        std::fs::set_permissions(&journal, locked).unwrap();

        let resolved = rt.escalate_task_blocked_with_options_ex(&tid, ha_types::ApprovalKind::Permission, "工具 exec_command 权限受阻：sandbox: bulk delete requires prior permission approval", &[], "p1:implicit", false, Some(ha_types::BlockedCapability::BulkDelete),
        );
        std::fs::set_permissions(&journal, readonly).unwrap();
        let err = resolved.expect_err(
            "a journal append failure must surface as Err — otherwise the block is lost silently",
        );

        let mut res = ha_types::ToolResult {
            call_id: "c-esc".into(),
            name: "exec_command".into(),
            ok: false,
            output: "sandbox: bulk delete requires prior permission approval".into(),
            semantic: None,
        };
        record_escalation_failure(&mut res, "升级人类审批", &err);
        assert!(
            !res.ok,
            "an escalation failure must never look like a successful block"
        );
        assert!(
            res.output.contains("升级人类审批失败"),
            "the real error must reach the model: {}",
            res.output
        );
        assert!(
            res.output.contains(&err.to_string()),
            "the error text must be preserved verbatim: {}",
            res.output
        );
        assert!(
            res.output.contains("turn.end(outcome=\"failed\""),
            "the model must be told to hand the block back, not to stop: {}",
            res.output
        );
        assert!(
            res.output.contains("本任务未进入待审批状态"),
            "the failure must state no approver is waiting: {}",
            res.output
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    async fn shell_delivery_case(command: &str, path: &str, before: Option<&str>, expected_bytes: &[u8]) {
        delivery_tool_case(ToolCall { call_id: "inline".into(), name: "exec_command".into(),
            arguments: BTreeMap::from([("command".into(), json!(command))]) }, path, before, expected_bytes, true).await;
    }

    #[tokio::test]
    async fn delivery_unregistered_write_stays_local() {
        for (path, initial, content) in [("empty", Some(""), ""), ("target/excluded", None, "excluded")] {
            delivery_tool_case(ToolCall { call_id: "write".into(), name: "write_file".into(),
                arguments: BTreeMap::from([("path".into(), json!(path)), ("content".into(), json!(content))]) },
                path, initial, content.as_bytes(), false).await;
        }
    }

    #[tokio::test]
    async fn shell_delivery_failed_process() {
        shell_delivery_case("printf changed > failed.txt; exit 7", "failed.txt", None, b"changed").await;
    }

    async fn delivery_tool_case(call: ToolCall, path: &str, before: Option<&str>, expected_bytes: &[u8], registered: bool) {
        use ha_operators::task_ops::TaskCreateInput;
        let call_id = call.call_id.clone();
        struct Fixture(PathBuf);
        impl Drop for Fixture {
            fn drop(&mut self) { fs::remove_dir_all(&self.0).unwrap(); }
        }
        let root = Fixture(std::env::temp_dir().join(format!("ha-delivery-{}", uuid::Uuid::new_v4())));
        fs::create_dir(&root.0).unwrap();
        let workspace = Fixture(std::env::current_dir().unwrap().join(format!("ha-ws-{}", uuid::Uuid::new_v4())));
        let ws = workspace.0.clone();
        assert!(std::process::Command::new("git")
            .args(["clone", "--shared", "--quiet", "--sparse", concat!(env!("CARGO_MANIFEST_DIR"), "/../..")])
            .arg(&ws).status().unwrap().success());
        assert_eq!(ws.join(path).exists(), path == "README.md");
        if let Some(text) = before { fs::write(ws.join(path), text).unwrap(); }
        let boot = || KernelRuntime::new(resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(root.0.join("data")), provider: Some("fake".into()), ..Default::default()
        })), false);
        let rt = boot();
        let project = rt.create_workspace("delivery", ws.to_str().unwrap()).projects[0].id.clone();
        let creator = ha_types::default_explicit_agent_for_project(&project);
        let holder = ha_types::default_implicit_agent_for_project(&project);
        let parent = rt.create_task(TaskCreateInput {
            title: "delivery parent".into(), directive: "receive".into(),
            project_id: Some(project.clone()), creator_id: Some("user".into()),
            initial_owner: Some(creator.clone()), agent_key: Some(creator.clone()),
            ..Default::default()
        }, false, CreateTrustLevel::Internal).unwrap().snapshot.task_id;
        let task = rt.create_task(TaskCreateInput {
            title: "delivery child".into(), directive: "change source".into(),
            project_id: Some(project), creator_id: Some(creator), parent_task_id: Some(parent.clone()),
            initial_owner: Some(holder.clone()), agent_key: Some(holder.clone()),
            workspace_cwd: Some(ws.display().to_string()), write_scope: vec![ws.display().to_string()],
            ..Default::default()
        }, false, CreateTrustLevel::Internal).unwrap().snapshot;
        let id = &task.task_id;
        assert_eq!((task.accounted_delivery_sources.len(), task.delivery_version), (0, 0));
        let calls = vec![
            call,
            ToolCall { call_id: "end".into(), name: "turn.end".into(),
                arguments: BTreeMap::from([("summary".into(), json!("delivery regression")),
                    ("outcome".into(), json!("succeeded"))]) },
        ];
        let (_tx, mut rx) = watch::channel(false);
        let outcome = rt.execute_turn_tools(id, &task, &holder, ConsoleAgentRole::Implicit, &ws,
            &test_tool_policy(&["exec_command", "write_file", "turn.end"]), calls, &json!({}), &mut rx,
            TurnToolState { messages: vec![], turn_file_changes: vec![], turn_tool_trace: vec![],
                inbox: Default::default(),
                progress: vec![], last_failed_tool: None, consecutive_tool_failures: 0, consumed_journal_len: 0, checkpoint_count: 0 }
        ).await;
        assert!(outcome.state.messages[0].content.contains(if path == "failed.txt" { "exit code 7" } else { "ok=true" }), "{:?}", outcome.state.messages);
        assert_eq!(fs::read(ws.join(path)).unwrap_or_else(|e| panic!("{path}: {e} {:?}", outcome.state.messages)), expected_bytes, "{path} {:?}", outcome.state.messages);
        assert!(outcome.turn_ended, "{:?}", outcome.state.messages);
        let child = rt.store.rebuild_task_snapshot(id).unwrap();
        let cp = child.checkpoint.as_ref().expect("turn.end checkpoint");
        assert_eq!(cp.summary, "delivery regression");
        let received = rt.store.rebuild_task_snapshot(&parent).unwrap();
        if registered {
            // A real admitted-path byte change is registered once, at write time, under the
            // call that produced it. Strength is unchanged: one source, exactly +1 version,
            // propagated to the parent, replay-stable.
            assert_eq!((child.accounted_delivery_sources.len(), child.delivery_version), (1, 1),
                "{path} after exec_command + turn.end (accountedDeliverySources.len, deliveryVersion)");
            let source = format!("self:write:{call_id}");
            assert_eq!(child.accounted_delivery_sources, [source.clone()]);
            let changes = &cp.compressed.as_ref().unwrap().file_changes;
            assert_eq!(changes.len(), 1);
            assert_eq!(changes[0].path, path);
            let expected = format!("child:{id}:{source}");
            assert_eq!(received.accounted_delivery_sources, [expected]);
            assert_eq!(received.delivery_version, 1);
        } else {
            for snapshot in [&child, &received] {
                assert_eq!(snapshot.delivery_version, 0, "{path}: {:?}", snapshot.accounted_delivery_sources);
                assert!(snapshot.accounted_delivery_sources.is_empty());
            }
        }
        drop(rt);
        let restarted = boot();
        for before in [child, received] {
            let after = restarted.get_task(&before.task_id).unwrap().snapshot;
            assert_eq!(after.accounted_delivery_sources, before.accounted_delivery_sources);
            assert_eq!(after.delivery_version, before.delivery_version);
        }
    }

    async fn shell_delivery_two_files_case(command: &str, path: &str) {
        use ha_operators::task_ops::TaskCreateInput;
        struct Fixture(PathBuf);
        impl Drop for Fixture {
            fn drop(&mut self) { fs::remove_dir_all(&self.0).unwrap(); }
        }
        let root = Fixture(std::env::temp_dir().join(format!("ha-delivery-{}", uuid::Uuid::new_v4())));
        fs::create_dir(&root.0).unwrap();
        let ws = root.0.join("ws");
        assert!(std::process::Command::new("git")
            .args(["clone", "--shared", "--quiet", "--sparse", concat!(env!("CARGO_MANIFEST_DIR"), "/../..")])
            .arg(&ws).status().unwrap().success());
        assert_eq!(ws.join(path).exists(), path == "README.md");
        let boot = || KernelRuntime::new(resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(root.0.join("data")), provider: Some("fake".into()), ..Default::default()
        })), false);
        let rt = boot();
        let project = rt.create_workspace("delivery", ws.to_str().unwrap()).projects[0].id.clone();
        let creator = ha_types::default_explicit_agent_for_project(&project);
        let holder = ha_types::default_implicit_agent_for_project(&project);
        let parent = rt.create_task(TaskCreateInput {
            title: "delivery parent".into(), directive: "receive".into(),
            project_id: Some(project.clone()), creator_id: Some("user".into()),
            initial_owner: Some(creator.clone()), agent_key: Some(creator.clone()),
            ..Default::default()
        }, false, CreateTrustLevel::Internal).unwrap().snapshot.task_id;
        let task = rt.create_task(TaskCreateInput {
            title: "delivery child".into(), directive: "change source".into(),
            project_id: Some(project), creator_id: Some(creator), parent_task_id: Some(parent.clone()),
            initial_owner: Some(holder.clone()), agent_key: Some(holder.clone()),
            workspace_cwd: Some(ws.display().to_string()), write_scope: vec![ws.display().to_string()],
            ..Default::default()
        }, false, CreateTrustLevel::Internal).unwrap().snapshot;
        let id = &task.task_id;
        assert_eq!((task.accounted_delivery_sources.len(), task.delivery_version), (0, 0));
        let calls = vec![
            ToolCall { call_id: "inline".into(), name: "exec_command".into(),
                arguments: BTreeMap::from([("command".into(), json!(command))]) },
            ToolCall { call_id: "end".into(), name: "turn.end".into(),
                arguments: BTreeMap::from([("summary".into(), json!("delivery regression")),
                    ("outcome".into(), json!("succeeded"))]) },
        ];
        let (_tx, mut rx) = watch::channel(false);
        let outcome = rt.execute_turn_tools(id, &task, &holder, ConsoleAgentRole::Implicit, &ws,
            &test_tool_policy(&["exec_command", "turn.end"]), calls, &json!({}), &mut rx,
            TurnToolState { messages: vec![], turn_file_changes: vec![], turn_tool_trace: vec![],
                inbox: Default::default(),
                progress: vec![], last_failed_tool: None, consecutive_tool_failures: 0, consumed_journal_len: 0, checkpoint_count: 0 }
        ).await;
        assert_eq!(fs::read(ws.join(path)).unwrap(), b"changed\n", "{path} {:?}", outcome.state.messages);
        assert_eq!(fs::read(ws.join("fresh.rs")).unwrap(), b"changed\n");
        assert!(outcome.turn_ended, "{:?}", outcome.state.messages);
        let child = rt.store.rebuild_task_snapshot(id).unwrap();
        let cp = child.checkpoint.as_ref().expect("turn.end checkpoint");
        assert_eq!(cp.summary, "delivery regression");
        assert_eq!((child.accounted_delivery_sources.len(), child.delivery_version), (1, 1),
            "{path} after exec_command + turn.end (accountedDeliverySources.len, deliveryVersion)");
        let source = "self:write:inline".to_string();
        assert_eq!(child.accounted_delivery_sources, [source.clone()]);
        let changes = &cp.compressed.as_ref().unwrap().file_changes;
        assert_eq!(changes.len(), 2);
        assert!(changes.iter().any(|c| c.path == path));
        assert!(changes.iter().any(|c| c.path == "fresh.rs"));
        let expected = format!("child:{id}:{source}");
        let received = rt.store.rebuild_task_snapshot(&parent).unwrap();
        assert_eq!(received.accounted_delivery_sources, [expected]);
        assert_eq!(received.delivery_version, 1);
        drop(rt);
        let restarted = boot();
        for before in [child, received] {
            let after = restarted.get_task(&before.task_id).unwrap().snapshot;
            assert_eq!(after.accounted_delivery_sources, before.accounted_delivery_sources);
            assert_eq!(after.delivery_version, before.delivery_version);
        }
    }

    #[tokio::test]
    async fn shell_delivery_two_files_same_command() {
        shell_delivery_two_files_case("printf 'changed\\n' > README.md; printf 'changed\\n' > fresh.rs", "README.md").await;
    }

    #[tokio::test]
    async fn shell_delivery_newline_bytes() {
        for (before, cmd, after) in [
            ("alpha\nbeta", "printf 'alpha\\nbeta\\n' > README.md", &b"alpha\nbeta\n"[..]),
            ("alpha\nbeta\n", "printf 'alpha\\nbeta' > README.md", &b"alpha\nbeta"[..]),
            ("alpha\r\nbeta\r\n", "printf 'alpha\\nbeta\\n' > README.md", &b"alpha\nbeta\n"[..]),
        ] { shell_delivery_case(cmd, "README.md", Some(before), after).await; }
    }

    #[tokio::test]
    async fn shell_delivery_tracked() {
        shell_delivery_case("printf 'changed\\n' > README.md", "README.md", None, b"changed\n").await;
    }

    #[tokio::test]
    async fn shell_delivery_untracked() {
        shell_delivery_case("printf 'changed\\n' > fresh.rs", "fresh.rs", None, b"changed\n").await;
    }

    fn test_tool_policy(allowed_names: &'static [&'static str]) -> TurnToolPolicy {
        TurnToolPolicy {
            profile: ha_operators::fsm::ToolPolicyProfile::StandardRole,
            allowed_names,
            denied_names: &[],
            is_design_agent: false,
            is_reviewer_subagent: false,
            is_auditor_subagent: false,
            allow_ask_user: true,
            tools: Vec::new(),
        }
    }

    #[tokio::test]
    async fn implicit_manager_reads_delivery_and_accepts_through_live_tool_policy_and_executor() {
        let dir = std::env::temp_dir().join(format!("ha-manager-executor-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, false);
        let workspace = rt.create_workspace("ManagerExecutor", &dir.to_string_lossy());
        let project_id = workspace.projects[0].id.clone();
        let manager_key = ha_types::default_implicit_agent_for_project(&project_id);
        let manager = rt.create_task(ha_operators::task_ops::TaskCreateInput {
            title: "Implicit Manager".into(),
            directive: "Review submitted task delivery".into(),
            project_id: Some(project_id.clone()),
            creator_id: Some(manager_key.clone()),
            initial_owner: Some(manager_key.clone()),
            agent_key: Some(manager_key.clone()),
            task_kind: Some(ha_types::TaskKind::Fast),
            ..Default::default()
        }, false, CreateTrustLevel::Internal).unwrap().snapshot;
        let worker_key = format!("{project_id}:worker");
        let worker = rt.create_task(ha_operators::task_ops::TaskCreateInput {
            task_id: Some("manager-executor-worker".into()),
            title: "Worker delivery".into(),
            directive: "Submit result".into(),
            project_id: Some(project_id.clone()),
            parent_task_id: Some(manager.task_id.clone()),
            creator_id: Some(manager_key.clone()),
            manager_id: Some(manager_key.clone()),
            initial_owner: Some(worker_key.clone()),
            agent_key: Some(worker_key.clone()),
            subagent_role: Some(ha_types::SubagentRole::Worker),
            task_kind: Some(ha_types::TaskKind::Fast),
            requires_manager_acceptance: true,
            workspace_cwd: Some(dir.display().to_string()),
            ..Default::default()
        }, false, CreateTrustLevel::Internal).unwrap().snapshot;
        let submit = rt.handle_kernel_tool(&worker.task_id, &worker, &worker_key, &ToolCall {
            call_id: "worker-submit".into(),
            name: "turn.end".into(),
            arguments: serde_json::from_value(json!({"outcome":"succeeded", "summary":"Submitted for Manager acceptance"})).unwrap(),
        }, &[]).await.unwrap();
        assert!(submit.ok, "worker could not submit: {}", submit.output);

        let policy = ha_operators::fsm::resolve_turn_tool_policy(&ha_operators::fsm::TurnToolPolicyInput {
            role: ConsoleAgentRole::Implicit,
            subagent_role: None,
            is_design_agent: false,
            write_scope: &[],
            is_active_ceo_node: false,
        });
        assert!(policy.tools.iter().any(|tool| tool.name == "task.accept"));
        assert!(policy.tools.iter().any(|tool| tool.name == "task.reject"));
        let (_abort_tx, mut abort_rx) = watch::channel(false);
        let base_state = || TurnToolState {
            messages: Vec::new(),
            turn_file_changes: Vec::new(),
            turn_tool_trace: Vec::new(),
            progress: Vec::new(),
            last_failed_tool: None,
            consecutive_tool_failures: 0,
            consumed_journal_len: 0,
            checkpoint_count: 0,
            inbox: Default::default(),
        };
        let inspected = rt.execute_turn_tools(
            &manager.task_id, &manager, &manager_key, ConsoleAgentRole::Implicit, &dir, &policy,
            vec![ToolCall {
                call_id: "manager-inspect-worker".into(),
                name: "task.inspect".into(),
                arguments: serde_json::from_value(json!({"taskId":worker.task_id})).unwrap(),
            }], &json!({}), &mut abort_rx, base_state(),
        ).await;
        let tool_json = |content: &str| {
            let json_start = content.find('{').expect("tool executor result contains a JSON object");
            serde_json::from_str::<Value>(&content[json_start..]).expect("valid tool result JSON")
        };
        let inspect_result = tool_json(&inspected.state.messages.last().unwrap().content);
        let delivery_event_id = inspect_result["checkpoint"]["checkpointId"].as_str().expect("Manager can see returned delivery ID");
        let delivery_version = inspect_result["deliveryVersion"].as_u64().expect("Manager can see delivery version");
        let accepted = rt.execute_turn_tools(
            &manager.task_id, &manager, &manager_key, ConsoleAgentRole::Implicit, &dir, &policy,
            vec![ToolCall {
                call_id: "manager-accept-worker".into(),
                name: "task.accept".into(),
                arguments: serde_json::from_value(json!({"taskId":worker.task_id, "deliveryEventId":delivery_event_id, "deliveryVersion":delivery_version})).unwrap(),
            }], &json!({}), &mut abort_rx, base_state(),
        ).await;
        let accepted_result = tool_json(&accepted.state.messages.last().unwrap().content);
        assert_eq!(accepted_result["decision"], "accepted");
        let accepted_snapshot = rt.get_task(&worker.task_id).unwrap().snapshot;
        assert_eq!(accepted_snapshot.manager_id.as_deref(), Some(manager_key.as_str()));
        assert!(accepted_snapshot.accepted_delivery_event_id.is_some());

        let rejected_worker = rt.create_task(ha_operators::task_ops::TaskCreateInput {
            task_id: Some("manager-executor-rejected-worker".into()),
            title: "Worker delivery to repair".into(),
            directive: "Submit result for review".into(),
            project_id: Some(project_id.clone()),
            parent_task_id: Some(manager.task_id.clone()),
            creator_id: Some(manager_key.clone()),
            manager_id: Some(manager_key.clone()),
            initial_owner: Some(worker_key.clone()),
            agent_key: Some(worker_key.clone()),
            subagent_role: Some(ha_types::SubagentRole::Worker),
            task_kind: Some(ha_types::TaskKind::Fast),
            requires_manager_acceptance: true,
            workspace_cwd: Some(dir.display().to_string()),
            ..Default::default()
        }, false, CreateTrustLevel::Internal).unwrap().snapshot;
        let reject_submit = rt.handle_kernel_tool(&rejected_worker.task_id, &rejected_worker, &worker_key, &ToolCall {
            call_id: "worker-submit-for-reject".into(),
            name: "turn.end".into(),
            arguments: serde_json::from_value(json!({"outcome":"succeeded", "summary":"Submit for Manager rejection test"})).unwrap(),
        }, &[]).await.unwrap();
        assert!(reject_submit.ok, "worker could not submit rejection fixture: {}", reject_submit.output);
        let inspected_rejection = rt.execute_turn_tools(
            &manager.task_id, &manager, &manager_key, ConsoleAgentRole::Implicit, &dir, &policy,
            vec![ToolCall {
                call_id: "manager-inspect-worker-for-reject".into(),
                name: "task.inspect".into(),
                arguments: serde_json::from_value(json!({"taskId":rejected_worker.task_id})).unwrap(),
            }], &json!({}), &mut abort_rx, base_state(),
        ).await;
        let rejection_inspect = tool_json(&inspected_rejection.state.messages.last().unwrap().content);
        let rejected_event_id = rejection_inspect["checkpoint"]["checkpointId"].as_str().unwrap();
        let rejected_version = rejection_inspect["deliveryVersion"].as_u64().unwrap();
        let rejected = rt.execute_turn_tools(
            &manager.task_id, &manager, &manager_key, ConsoleAgentRole::Implicit, &dir, &policy,
            vec![ToolCall {
                call_id: "manager-reject-worker".into(),
                name: "task.reject".into(),
                arguments: serde_json::from_value(json!({"taskId":rejected_worker.task_id, "deliveryEventId":rejected_event_id, "deliveryVersion":rejected_version, "reason":"Repair and resubmit"})).unwrap(),
            }], &json!({}), &mut abort_rx, base_state(),
        ).await;
        let rejected_result = tool_json(&rejected.state.messages.last().unwrap().content);
        assert_eq!(rejected_result["decision"], "rejected");
        let repaired = rt.get_task(&rejected_worker.task_id).unwrap().snapshot;
        assert!(matches!(repaired.status, ha_types::TaskStatus::Queued | ha_types::TaskStatus::Running));
        assert_eq!(repaired.delivery_version, rejected_version + 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn path_args(p: &PathBuf) -> BTreeMap<String, Value> {
        let mut m = BTreeMap::new();
        m.insert("path".into(), Value::String(p.display().to_string()));
        m
    }

    #[tokio::test]
    async fn stage2b_unauthorized_readonly_tool_never_enters_parallel_executor() {
        let dir =
            std::env::temp_dir().join(format!("ha-stage2b-auth-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let secret_file = dir.join("secret.txt");
        let public_file = dir.join("public.txt");
        std::fs::write(&secret_file, "TOP_SECRET_VALUE").unwrap();
        std::fs::write(&public_file, "PUBLIC_ALLOWED_VALUE").unwrap();
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, false);
        let task = rt
            .create_task(
                ha_operators::task_ops::TaskCreateInput {
                    title: "stage2b-auth".into(),
                    directive: "test parallel auth".into(),
                    project_id: Some("p1".into()),
                    agent_key: Some("p1:implicit".into()),
                    workspace_cwd: Some(dir.display().to_string()),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .unwrap();
        let tid = task.snapshot.task_id.clone();
        let holder = "p1:implicit".to_string();
        let (_tx, mut rx) = watch::channel(false);

        // Two readonly calls, but `read_file` is NOT in `allowed` (only `file.read` is allowed).
        let calls = vec![
            ToolCall {
                call_id: "c-denied".into(),
                name: "read_file".into(),
                arguments: path_args(&secret_file),
            },
            ToolCall {
                call_id: "c-allowed".into(),
                name: "file.read".into(),
                arguments: path_args(&public_file),
            },
        ];
        let policy = test_tool_policy(&["file.read"]);
        let outcome = rt
            .execute_turn_tools(
                &tid,
                &task.snapshot,
                &holder,
                ConsoleAgentRole::Implicit,
                &dir,
                &policy,
                calls,
                &json!({}),
                &mut rx,
                TurnToolState {
                    messages: Vec::new(),
                    turn_file_changes: Vec::new(),
                    turn_tool_trace: Vec::new(),
                    progress: Vec::new(),
                    last_failed_tool: None,
                    consecutive_tool_failures: 0,
                    consumed_journal_len: 0,
                    checkpoint_count: 0,
                    inbox: Default::default(),
                },
            )
            .await;

        assert!(!outcome.turn_ended);
        assert_eq!(outcome.state.messages.len(), 2);
        assert_eq!(
            outcome.state.messages[0].tool_call_id.as_deref(),
            Some("c-denied")
        );
        assert!(
            outcome.state.messages[0].content.contains("工具白名单拒绝"),
            "unauthorized readonly tool must be denied before parallel executor: {}",
            outcome.state.messages[0].content
        );
        assert!(
            !outcome.state.messages[0]
                .content
                .contains("TOP_SECRET_VALUE"),
            "unauthorized readonly tool must never read file contents"
        );
        assert_eq!(
            outcome.state.messages[1].tool_call_id.as_deref(),
            Some("c-allowed")
        );
        assert!(
            outcome.state.messages[1]
                .content
                .contains("PUBLIC_ALLOWED_VALUE"),
            "authorized sibling tool must still execute: {}",
            outcome.state.messages[1].content
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn stage2b_parallel_readonly_preserves_original_call_id_order() {
        let dir = std::env::temp_dir().join(format!(
            "ha-stage2b-order-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let f1 = dir.join("first.txt");
        let f2 = dir.join("second.txt");
        let f3 = dir.join("third.txt");
        std::fs::write(&f1, "FIRST_PAYLOAD").unwrap();
        std::fs::write(&f2, "SECOND_PAYLOAD").unwrap();
        std::fs::write(&f3, "THIRD_PAYLOAD").unwrap();

        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, false);
        let task = rt
            .create_task(
                ha_operators::task_ops::TaskCreateInput {
                    title: "stage2b-order".into(),
                    directive: "test parallel order".into(),
                    project_id: Some("p1".into()),
                    agent_key: Some("p1:implicit".into()),
                    workspace_cwd: Some(dir.display().to_string()),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .unwrap();
        let tid = task.snapshot.task_id.clone();
        let holder = "p1:implicit".to_string();
        let (_tx, mut rx) = watch::channel(false);

        let calls = vec![
            ToolCall {
                call_id: "call-1".into(),
                name: "read_file".into(),
                arguments: path_args(&f1),
            },
            ToolCall {
                call_id: "call-2".into(),
                name: "read_file".into(),
                arguments: path_args(&f2),
            },
            ToolCall {
                call_id: "call-3".into(),
                name: "read_file".into(),
                arguments: path_args(&f3),
            },
        ];
        let policy = test_tool_policy(&["read_file"]);
        let outcome = rt
            .execute_turn_tools(
                &tid,
                &task.snapshot,
                &holder,
                ConsoleAgentRole::Implicit,
                &dir,
                &policy,
                calls,
                &json!({}),
                &mut rx,
                TurnToolState {
                    messages: Vec::new(),
                    turn_file_changes: Vec::new(),
                    turn_tool_trace: Vec::new(),
                    progress: Vec::new(),
                    last_failed_tool: None,
                    consecutive_tool_failures: 0,
                    consumed_journal_len: 0,
                    checkpoint_count: 0,
                    inbox: Default::default(),
                },
            )
            .await;

        let ids: Vec<Option<&str>> = outcome
            .state
            .messages
            .iter()
            .map(|m| m.tool_call_id.as_deref())
            .collect();
        assert_eq!(ids, vec![Some("call-1"), Some("call-2"), Some("call-3")]);
        assert!(outcome.state.messages[0].content.contains("FIRST_PAYLOAD"));
        assert!(outcome.state.messages[1].content.contains("SECOND_PAYLOAD"));
        assert!(outcome.state.messages[2].content.contains("THIRD_PAYLOAD"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn stage2b_cancel_aborts_parallel_batch_and_fills_skipped_results() {
        let dir = std::env::temp_dir().join(format!(
            "ha-stage2b-cancel-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let f1 = dir.join("a.txt");
        let f2 = dir.join("b.txt");
        std::fs::write(&f1, "NEVER_READ_A").unwrap();
        std::fs::write(&f2, "NEVER_READ_B").unwrap();

        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, false);
        let task = rt
            .create_task(
                ha_operators::task_ops::TaskCreateInput {
                    title: "stage2b-cancel".into(),
                    directive: "test parallel cancel".into(),
                    project_id: Some("p1".into()),
                    agent_key: Some("p1:implicit".into()),
                    workspace_cwd: Some(dir.display().to_string()),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .unwrap();
        let tid = task.snapshot.task_id.clone();
        let holder = "p1:implicit".to_string();
        let (_tx, mut rx) = watch::channel(true); // Already cancelled before batch starts

        let calls = vec![
            ToolCall {
                call_id: "call-a".into(),
                name: "read_file".into(),
                arguments: path_args(&f1),
            },
            ToolCall {
                call_id: "call-b".into(),
                name: "read_file".into(),
                arguments: path_args(&f2),
            },
        ];
        let policy = test_tool_policy(&["read_file"]);
        let outcome = rt
            .execute_turn_tools(
                &tid,
                &task.snapshot,
                &holder,
                ConsoleAgentRole::Implicit,
                &dir,
                &policy,
                calls,
                &json!({}),
                &mut rx,
                TurnToolState {
                    messages: Vec::new(),
                    turn_file_changes: Vec::new(),
                    turn_tool_trace: Vec::new(),
                    progress: Vec::new(),
                    last_failed_tool: None,
                    consecutive_tool_failures: 0,
                    consumed_journal_len: 0,
                    checkpoint_count: 0,
                    inbox: Default::default(),
                },
            )
            .await;

        assert!(
            outcome.turn_ended,
            "cancelled parallel batch must set turn_ended"
        );
        assert_eq!(outcome.state.messages.len(), 2);
        assert_eq!(
            outcome.state.messages[0].tool_call_id.as_deref(),
            Some("call-a")
        );
        assert_eq!(
            outcome.state.messages[1].tool_call_id.as_deref(),
            Some("call-b")
        );
        assert!(outcome.state.messages[0]
            .content
            .contains("aborted or steered"));
        assert!(outcome.state.messages[1]
            .content
            .contains("aborted or steered"));
        assert!(!outcome.state.messages[0].content.contains("NEVER_READ_A"));
        assert!(!outcome.state.messages[1].content.contains("NEVER_READ_B"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn worker_can_write_adjacent_workspace_files_without_scope_extension() {
        // The task's `workspaceCwd` is the Worker write boundary. `writeScope` describes work allocation only.
        let id = uuid::Uuid::new_v4().simple().to_string();
        let base_tmp =
            PathBuf::from("/Users/fanzhang/Library/Application Support/codex-with-chatgpt")
                .join(format!("ha-ws-test-{id}"));
        let data_root = base_tmp.join("data");
        let main_ws = base_tmp.join("main");
        std::fs::create_dir_all(&data_root).unwrap();
        std::fs::create_dir_all(&main_ws).unwrap();

        let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
            data_root: Some(data_root.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);

        let task = rt
            .create_task(
                ha_operators::task_ops::TaskCreateInput {
                    title: "worker-ext-worktree".into(),
                    directive: "write into the assigned workspace".into(),
                    project_id: Some("p-wechat".into()),
                    agent_key: Some("p-wechat:implicit".into()),
                    workspace_cwd: Some(main_ws.display().to_string()),
                    subagent_role: Some(ha_types::SubagentRole::Worker),
                    write_scope: vec![main_ws.join("neighbor").display().to_string()],
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .unwrap();
        let tid = task.snapshot.task_id.clone();
        let holder = "p-wechat:implicit".to_string();
        let (_tx, mut rx) = watch::channel(false);

        let workspace_file = main_ws.join("Package.swift");
        let adjacent_file = main_ws.join("neighbor").join("Package.swift");
        let file_args = |path: &PathBuf| {
            BTreeMap::from([
                ("path".into(), Value::String(path.display().to_string())),
                (
                    "content".into(),
                    Value::String("// swift-tools-version: 5.9\n".into()),
                ),
            ])
        };

        let policy = test_tool_policy(&["write_file"]);
        let outcome = rt
            .execute_turn_tools(
                &tid,
                &task.snapshot,
                &holder,
                ConsoleAgentRole::Implicit,
                &main_ws,
                &policy,
                vec![
                    ToolCall {
                        call_id: "w-inside".into(),
                        name: "write_file".into(),
                        arguments: file_args(&workspace_file),
                    },
                    ToolCall {
                        call_id: "w-adjacent".into(),
                        name: "write_file".into(),
                        arguments: file_args(&adjacent_file),
                    },
                ],
                &json!({}),
                &mut rx,
                TurnToolState {
                    messages: Vec::new(),
                    turn_file_changes: Vec::new(),
                    turn_tool_trace: Vec::new(),
                    progress: Vec::new(),
                    last_failed_tool: None,
                    consecutive_tool_failures: 0,
                    consumed_journal_len: 0,
                    checkpoint_count: 0,
                    inbox: Default::default(),
                },
            )
            .await;

        let adjacent_result = outcome
            .state
            .messages
            .iter()
            .find(|message| message.tool_call_id.as_deref() == Some("w-adjacent"))
            .expect("adjacent workspace tool result must be returned");
        let adjacent_file_was_written = adjacent_file.is_file();
        let workspace_file_was_written = workspace_file.is_file();
        let _ = std::fs::remove_dir_all(&base_tmp);
        assert!(
            adjacent_file_was_written,
            "Worker must be able to write adjacent workspace files; output={}",
            adjacent_result.content
        );
        assert!(
            workspace_file_was_written,
            "Worker can write inside workspaceCwd"
        );
    }

    #[tokio::test]
    async fn successful_writes_advance_review_version_before_checkpoint_and_replay_once() {
        struct TestRoot(PathBuf);
        impl Drop for TestRoot {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let root = TestRoot(std::env::temp_dir().join(format!(
            "ha-review-version-write-{}",
            uuid::Uuid::new_v4().simple()
        )));
        let workspace = root.0.join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        let rt = KernelRuntime::new(
            resolve_kernel_config(Some(ConfigOverrides {
                data_root: Some(root.0.join("data")),
                provider: Some("fake".into()),
                ..Default::default()
            })),
            false,
        );
        let task = rt
            .create_task(
                ha_operators::task_ops::TaskCreateInput {
                    title: "Review target".into(),
                    directive: "Write two files and then request review".into(),
                    project_id: Some("version-project".into()),
                    agent_key: Some("version-project:implicit".into()),
                    initial_owner: Some("version-project:implicit".into()),
                    task_kind: Some(ha_types::TaskKind::Work),
                    workspace_cwd: Some(workspace.display().to_string()),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;
        let write = |id: &str, path: &PathBuf| ToolCall {
            call_id: id.into(),
            name: "write_file".into(),
            arguments: BTreeMap::from([
                ("path".into(), Value::String(path.display().to_string())),
                ("content".into(), Value::String(format!("{id}\n"))),
            ]),
        };
        let (_abort_tx, mut abort_rx) = watch::channel(false);
        let holder = "version-project:implicit".to_string();
        let outcome = rt
            .execute_turn_tools(
                &task.task_id,
                &task,
                &holder,
                ConsoleAgentRole::Implicit,
                &workspace,
                &test_tool_policy(&["write_file"]),
                vec![
                    write("write-one", &workspace.join("one.txt")),
                    write("write-two", &workspace.join("two.txt")),
                    write("write-outside", &root.0.join("outside.txt")),
                ],
                &json!({}),
                &mut abort_rx,
                TurnToolState {
                    messages: Vec::new(),
                    turn_file_changes: Vec::new(),
                    turn_tool_trace: Vec::new(),
                    progress: Vec::new(),
                    last_failed_tool: None,
                    consecutive_tool_failures: 0,
                    consumed_journal_len: 0,
                    checkpoint_count: 0,
                    inbox: Default::default(),
                },
            )
            .await;
        assert_eq!(outcome.state.messages.iter().filter(|m| m.content.contains("wrote ")).count(), 2);
        assert_eq!(rt.store.rebuild_task_snapshot(&task.task_id).unwrap().delivery_version, 2,
            "successful writes must be visible before turn.end");

        let reviewer = rt
            .create_task(
                ha_operators::task_ops::TaskCreateInput {
                    title: "Reviewer".into(),
                    directive: "Review the submitted work".into(),
                    project_id: Some("version-project".into()),
                    parent_task_id: Some(task.task_id.clone()),
                    creator_id: Some("version-project:implicit".into()),
                    agent_key: Some("version-project:reviewer".into()),
                    initial_owner: Some("version-project:reviewer".into()),
                    subagent_role: Some(ha_types::SubagentRole::Reviewer),
                    task_kind: Some(ha_types::TaskKind::Work),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;
        let created = rt.store.replay(&rt.store.journal_path(&reviewer.task_id)).into_iter()
            .find(|event| event.kind == "task.created").unwrap();
        assert_eq!(created.data.get("reviewedDeliveryVersion").and_then(Value::as_u64), Some(2));

        ha_operators::checkpoint_op::commit_checkpoint(
            &rt.store,
            &task.task_id,
            ha_operators::checkpoint_op::CommitCheckpointInput {
                outcome: "succeeded".into(),
                summary: "Both files written".into(),
                turn_count: 1,
                compressed: Some(ha_types::CompressedCheckpoint {
                    summary: "Both files written".into(),
                    purpose: None,
                    process: None,
                    result: None,
                    key_facts: Vec::new(),
                    artifacts: Vec::new(),
                    file_changes: outcome.state.turn_file_changes,
                }),
                recovery_state: None,
            },
        )
        .unwrap();
        assert_eq!(rt.store.rebuild_task_snapshot(&task.task_id).unwrap().delivery_version, 2,
            "checkpoint replay must not count the same write facts again");

        let next_turn = rt
            .execute_turn_tools(
                &task.task_id,
                &rt.store.rebuild_task_snapshot(&task.task_id).unwrap(),
                &holder,
                ConsoleAgentRole::Implicit,
                &workspace,
                &test_tool_policy(&["write_file"]),
                vec![write("write-next-turn", &workspace.join("next.txt"))],
                &json!({}),
                &mut abort_rx,
                TurnToolState {
                    messages: Vec::new(),
                    turn_file_changes: Vec::new(),
                    turn_tool_trace: Vec::new(),
                    progress: Vec::new(),
                    last_failed_tool: None,
                    consecutive_tool_failures: 0,
                    consumed_journal_len: 0,
                    checkpoint_count: 0,
                    inbox: Default::default(),
                },
            )
            .await;
        assert_eq!(next_turn.state.turn_file_changes.len(), 1);
        assert_eq!(rt.store.rebuild_task_snapshot(&task.task_id).unwrap().delivery_version, 3,
            "a later-turn write must advance the version after the earlier checkpoint");
    }

    #[tokio::test]
    async fn record_tool_call_broadcasts_tool_started_sse_event() {
        let dir = std::env::temp_dir().join(format!("ha-tool-sse-{}", uuid::Uuid::new_v4().simple()));
        let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
            data_root: Some(dir.clone()),
            ..Default::default()
        }));
        let rt = crate::KernelRuntime::new(cfg, false);
        let mut rx = rt.subscribe_events();
        let mut args = std::collections::BTreeMap::new();
        args.insert("path".into(), json!("Cargo.toml"));
        let call = ToolCall {
            call_id: "call-sse-1".into(),
            name: "read_file".into(),
            arguments: args,
        };
        rt.record_tool_call("task-sse-1", &call).unwrap();
        let parsed = rx.try_recv().expect("record_tool_call must emit tool.started SSE event");
        assert_eq!(parsed["kind"], "tool.started");
        assert_eq!(parsed["data"]["taskId"], "task-sse-1");
        assert_eq!(parsed["data"]["callId"], "call-sse-1");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reduce_single_tool_result_bounds_trace_output_and_preserves_delivery_proving_changes() {
        let big_output = "x".repeat(200 * 1024);
        let big_diff = "d".repeat(12_000);
        let mut changes = Vec::new();
        for i in 0..199 {
            changes.push(ha_types::FileChangeRecord {
                path: format!("target/gen-{i}.txt"),
                added: 1,
                removed: 0,
                diff: Some(big_diff.clone()),
                byte_evidence: Some(ha_types::ByteChangeEvidence { changed: true }),
            });
        }
        changes.push(ha_types::FileChangeRecord {
            path: "crates/ha-types/src/lib.rs".into(),
            added: 2,
            removed: 1,
            diff: Some(big_diff.clone()),
            byte_evidence: Some(ha_types::ByteChangeEvidence { changed: true }),
        });
        let call = ToolCall {
            call_id: "call-bound-1".into(),
            name: "exec_command".into(),
            arguments: BTreeMap::new(),
        };
        let tr = ha_types::ToolResult {
            call_id: "call-bound-1".into(),
            name: "exec_command".into(),
            ok: true,
            output: big_output,
            semantic: Some(ha_types::ToolSemantic {
                category: "shell".into(),
                title: "exec_command".into(),
                action: None,
                status: "ok".into(),
                summary: None,
                diff: Some(big_diff.clone()),
                file_changes: changes,
                permission_blocked: false,
                blocked_capability: None,
                shell_tool: None,
            }),
        };
        let reduced = reduce_single_tool_result(&call, &tr, 10, &json!({}), "trace.jsonl");
        let trace_out = reduced.trace_entry.get("output").and_then(Value::as_str).unwrap();
        assert!(trace_out.chars().count() < 70_000);
        assert_eq!(reduced.trace_entry.get("outputTruncated"), Some(&Value::Bool(true)));
        assert_eq!(
            reduced.trace_entry.get("originalOutputBytes"),
            Some(&Value::from(200 * 1024))
        );

        let sem_changes = reduced
            .journal_entry
            .get("semantic")
            .and_then(|v| v.get("fileChanges"))
            .and_then(Value::as_array)
            .unwrap();
        assert_eq!(sem_changes.len(), MAX_PERSISTED_FILE_CHANGES);
        assert_eq!(
            sem_changes[0].get("path").and_then(Value::as_str),
            Some("crates/ha-types/src/lib.rs"),
            "delivery-proving admitted path must be prioritized first"
        );
        let first_diff = sem_changes[0].get("diff").and_then(Value::as_str).unwrap();
        assert!(first_diff.chars().count() <= MAX_PERSISTED_FILE_CHANGE_DIFF_CHARS + 32);
        for surface in ["journal_entry", "trace_entry"] {
            let entry = if surface == "journal_entry" {
                &reduced.journal_entry
            } else {
                &reduced.trace_entry
            };
            let sem_diff = entry
                .get("semantic")
                .and_then(|v| v.get("diff"))
                .and_then(Value::as_str)
                .unwrap();
            assert_eq!(
                sem_diff, first_diff,
                "{surface} semantic.diff must stay bounded and synchronized with prioritized first change"
            );
        }
        assert!(
            sem_changes[MAX_PERSISTED_FILE_CHANGES_WITH_DIFF]
                .get("diff")
                .is_none(),
            "diffs beyond MAX_PERSISTED_FILE_CHANGES_WITH_DIFF must be stripped"
        );
    }

    #[tokio::test]
    async fn task_close_with_empty_task_id_ends_turn_immediately() {
        let root = std::env::temp_dir().join(format!("ha-empty-close-{}", uuid::Uuid::new_v4()));
        let ws = root.join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let rt = KernelRuntime::new(
            resolve_kernel_config(Some(ConfigOverrides {
                data_root: Some(root.join("data")),
                provider: Some("fake".into()),
                ..Default::default()
            })),
            false,
        );
        let project = rt.create_workspace("empty-close", ws.to_str().unwrap()).projects[0].id.clone();
        let explicit = ha_types::default_explicit_agent_for_project(&project);
        let snap = rt.create_task(
            ha_operators::task_ops::TaskCreateInput {
                title: "Explicit main session".into(),
                directive: "Close myself with empty taskId".into(),
                project_id: Some(project),
                creator_id: Some("user".into()),
                agent_key: Some(explicit.clone()),
                initial_owner: Some(explicit.clone()),
                ..Default::default()
            },
            true,
            CreateTrustLevel::External,
        ).unwrap().snapshot;
        let (_tx, mut rx) = watch::channel(false);
        let calls = vec![ToolCall {
            call_id: "c-close-empty".into(),
            name: "task.close".into(),
            arguments: BTreeMap::from([
                ("taskId".into(), json!("")),
                ("outcome".into(), json!("succeeded")),
                ("summary".into(), json!("已完成。")),
                ("userReply".into(), json!("### 结论摘要\n已完成。\n### 执行来龙去脉\n已完成。\n### 核心结果与证据\n已完成。\n### 遗留问题与下一步\n无。")),
            ]),
        }];
        let outcome = rt.execute_turn_tools(
            &snap.task_id,
            &snap,
            &explicit,
            ConsoleAgentRole::Explicit,
            &ws,
            &test_tool_policy(&["task.close"]),
            calls,
            &json!({}),
            &mut rx,
            TurnToolState {
                messages: vec![],
                turn_file_changes: vec![],
                turn_tool_trace: vec![],
                progress: vec![],
                last_failed_tool: None,
                consecutive_tool_failures: 0,
                consumed_journal_len: 0,
                checkpoint_count: 0,
                inbox: Default::default(),
            },
        ).await;
        assert!(outcome.turn_ended, "task.close(taskId=\"\") MUST end the turn immediately without another LLM call");
        let after = rt.store.rebuild_task_snapshot(&snap.task_id).unwrap();
        assert_eq!(after.stage, Some(ha_types::TaskStage::Closed));
        let _ = std::fs::remove_dir_all(&root);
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
        snap.subagent_role,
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
            base_sandbox: view.effective_sandbox,
            policy_overrides: rt.get_runtime_policy_overrides(),
            tool_policy: tool_policy.clone(),
            write_scope: snap.write_scope.clone(),
            tool_calls,
        },
    )
}

fn plan_tool_sandbox_execution_with_canonical_repo(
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
