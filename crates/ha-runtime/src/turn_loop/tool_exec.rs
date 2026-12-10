use super::*;
use ha_operators::tool_ops::{is_pure_readonly_tool, run_tool_operator_with_cancel};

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
    pub messages: Vec<ModelMessage>,
    pub turn_file_changes: Vec<FileChangeRecord>,
    pub turn_tool_trace: Vec<String>,
    pub last_failed_tool: Option<String>,
    pub consecutive_tool_failures: u8,
}

pub(crate) struct ToolBatchOutcome {
    pub turn_ended: bool,
    pub state: TurnToolState,
}

pub(crate) use ha_operators::fsm::{
    authorize_turn_tool_calls, detect_runaway_tool_spin, TurnToolAuthDecision, TurnToolPolicy,
};

#[derive(Debug, Clone)]
pub(crate) enum ToolBatchPlan {
    ParallelReadonly(Vec<(usize, ToolCall)>),
    Sequential(Vec<(usize, ToolCall)>),
}

/// Pure batch planner operating ONLY on already-authorized calls.
pub(crate) fn plan_tool_batches(authorized: Vec<(usize, ToolCall)>) -> ToolBatchPlan {
    if authorized.len() > 1
        && authorized
            .iter()
            .all(|(_, c)| is_pure_readonly_tool(&c.name))
    {
        ToolBatchPlan::ParallelReadonly(authorized)
    } else {
        ToolBatchPlan::Sequential(authorized)
    }
}

/// Pure reduction of a single tool result into trace/journal payloads and failure streak tracking.
pub(crate) struct ReducedToolRecord {
    pub display_tool_name: String,
    pub trace_label: String,
    pub trace_entry: BTreeMap<String, Value>,
    pub journal_entry: BTreeMap<String, Value>,
    pub needs_spill: bool,
}

pub(crate) fn reduce_single_tool_result(
    call: &ToolCall,
    tr: &ha_types::ToolResult,
    duration_ms: u128,
    round_model_timing: &Value,
    trace_path_display: &str,
    last_failed_tool: &mut Option<String>,
    consecutive_tool_failures: &mut u8,
) -> ReducedToolRecord {
    const MAX_JOURNAL_TOOL_CHARS: usize = 2048;
    const MAX_JOURNAL_DIFF_CHARS: usize = 6000;
    const MAX_TOOL_MODEL_CHARS: usize = 24_000;

    let parsed_shell = tr
        .semantic
        .as_ref()
        .and_then(|s| s.shell_tool.clone())
        .or_else(|| parse_shell_tool_call(call));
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

    let mut trace_entry = BTreeMap::new();
    trace_entry.insert("callId".into(), Value::String(tr.call_id.clone()));
    trace_entry.insert("name".into(), Value::String(tr.name.clone()));
    trace_entry.insert("ok".into(), Value::Bool(tr.ok));
    trace_entry.insert("durationMs".into(), Value::from(duration_ms as u64));
    trace_entry.insert("output".into(), Value::String(tr.output.clone()));
    if let Some(ref sem) = tr.semantic {
        trace_entry.insert("semantic".into(), json!(sem));
    }
    if let Some(ref sh) = parsed_shell {
        trace_entry.insert("shellTool".into(), json!(sh));
    }
    if let Some(fc) = tr.semantic.as_ref().and_then(|s| s.file_change.as_ref()) {
        trace_entry.insert("fileChange".into(), json!(fc));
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
    if let Some(ref sem) = tr.semantic {
        journal_entry.insert("semantic".into(), json!(sem));
    }
    if let Some(ref sh) = parsed_shell {
        journal_entry.insert("shellTool".into(), json!(sh));
    }
    if let Some(fc) = tr.semantic.as_ref().and_then(|s| s.file_change.as_ref()) {
        let bounded_diff = fc.diff.as_ref().map(|d| {
            if d.chars().count() > MAX_JOURNAL_DIFF_CHARS {
                let cut: String = d.chars().take(MAX_JOURNAL_DIFF_CHARS).collect();
                format!("{cut}\n... (diff truncated)")
            } else {
                d.clone()
            }
        });
        journal_entry.insert(
            "fileChange".into(),
            json!({
                "path": fc.path,
                "added": fc.added,
                "removed": fc.removed,
                "diff": bounded_diff,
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

    if !tr.ok {
        if last_failed_tool.as_deref() == Some(display_tool_name.as_str()) {
            *consecutive_tool_failures = consecutive_tool_failures.saturating_add(1);
        } else {
            *last_failed_tool = Some(display_tool_name.clone());
            *consecutive_tool_failures = 1;
        }
    } else {
        *last_failed_tool = None;
        *consecutive_tool_failures = 0;
    }

    ReducedToolRecord {
        display_tool_name,
        trace_label,
        trace_entry,
        journal_entry,
        needs_spill: tr.output.chars().count() > MAX_TOOL_MODEL_CHARS,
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
        let live_policy_overrides = self.get_runtime_policy_overrides();

        // Execute pre-dispatch gate strictly by walking `TOOL_EXEC_GATE_DAG`:
        // AssembleSandbox -> AuthorizeCalls -> (AllDenied -> FinalizeGate | HasAuthorized -> PlanBatches -> FinalizeGate).
        struct ToolGateCtx<'a> {
            effective_sandbox: ha_types::SandboxConfig,
            authorized_calls: Vec<(usize, ToolCall)>,
            results_by_idx: std::collections::HashMap<usize, (ToolCall, ha_types::ToolResult, u128)>,
            batch_plan: Option<ToolBatchPlan>,
            policy_overrides: &'a ha_operators::fsm::RuntimePolicyTableOverride,
        }
        let mut gate_ctx = ToolGateCtx {
            effective_sandbox: self.config.sandbox.clone(),
            authorized_calls: Vec::with_capacity(tool_calls.len()),
            results_by_idx: std::collections::HashMap::with_capacity(tool_calls.len()),
            batch_plan: None,
            policy_overrides: &live_policy_overrides,
        };
        let _gate_trace = ha_operators::fsm::execute_dag_sync(
            &ha_operators::fsm::TOOL_EXEC_GATE_DAG,
            &mut gate_ctx,
            |node, ctx| -> Result<Option<ha_operators::fsm::ToolExecGateBranch>, String> {
                match node {
                    ha_operators::fsm::ToolExecGateNode::AssembleSandbox => {
                        ctx.effective_sandbox.mode = self.read_state().sandbox_mode;
                        ctx.effective_sandbox.safety_guard = self.get_safety_guard();
                        if ha_operators::fsm::resolve_effective_role_sandbox_unrestricted_for_project(
                            role,
                            snap.project_id.as_deref(),
                            ctx.policy_overrides,
                        ) {
                            ctx.effective_sandbox.mode = ha_types::SandboxMode::Unrestricted;
                        }
                        if ha_operators::fsm::resolve_effective_write_scope_extends_sandbox_for_project(
                            role,
                            snap.subagent_role,
                            tool_policy.is_design_agent,
                            snap.project_id.as_deref(),
                            ctx.policy_overrides,
                        ) {
                            for p in &snap.write_scope {
                                let clean = p.trim();
                                if !clean.is_empty()
                                    && !ctx
                                        .effective_sandbox
                                        .extra_allowed_paths
                                        .iter()
                                        .any(|x| x == clean)
                                {
                                    ctx.effective_sandbox
                                        .extra_allowed_paths
                                        .push(clean.to_string());
                                }
                            }
                        }
                        for p in ha_operators::tool_ops::discover_linked_git_worktree_roots(ws_root)
                        {
                            if !ctx
                                .effective_sandbox
                                .extra_allowed_paths
                                .iter()
                                .any(|x| x == &p)
                            {
                                ctx.effective_sandbox.extra_allowed_paths.push(p);
                            }
                        }
                        for p in &snap.approved_extra_paths {
                            if !ctx
                                .effective_sandbox
                                .extra_allowed_paths
                                .iter()
                                .any(|x| x == p)
                            {
                                ctx.effective_sandbox.extra_allowed_paths.push(p.clone());
                            }
                        }
                        for p in self.list_project_allowed_paths(snap.project_id.as_deref()) {
                            if !ctx
                                .effective_sandbox
                                .extra_allowed_paths
                                .iter()
                                .any(|x| x == &p)
                            {
                                ctx.effective_sandbox.extra_allowed_paths.push(p);
                            }
                        }
                        if let Some(ak) = snap.agent_key.as_deref() {
                            for p in self.list_agent_allowed_paths(ak) {
                                if !ctx
                                    .effective_sandbox
                                    .extra_allowed_paths
                                    .iter()
                                    .any(|x| x == &p)
                                {
                                    ctx.effective_sandbox.extra_allowed_paths.push(p);
                                }
                            }
                        }
                        Ok(Some(ha_operators::fsm::ToolExecGateBranch::Next))
                    }
                    ha_operators::fsm::ToolExecGateNode::AuthorizeCalls => {
                        let decisions =
                            authorize_turn_tool_calls(&tool_calls, tool_policy, &snap.write_scope);
                        for (idx, decision) in decisions {
                            match decision {
                                TurnToolAuthDecision::Allowed(call) => {
                                    ctx.authorized_calls.push((idx, call));
                                }
                                TurnToolAuthDecision::Denied(tr) => {
                                    let call = tool_calls[idx].clone();
                                    let mut cm = BTreeMap::new();
                                    cm.insert("callId".into(), Value::String(call.call_id.clone()));
                                    cm.insert("name".into(), Value::String(call.name.clone()));
                                    cm.insert("arguments".into(), json!(call.arguments));
                                    if let Err(err) = self.store.append(
                                        &self.store.journal_path(task_id),
                                        "tool.call",
                                        cm,
                                    ) {
                                        eprintln!("[ha-runtime] tool.call journal append failed for {task_id}: {err}");
                                    }
                                    ctx.results_by_idx.insert(idx, (call, tr, 0));
                                }
                            }
                        }
                        Ok(Some(if ctx.authorized_calls.is_empty() {
                            ha_operators::fsm::ToolExecGateBranch::AllDenied
                        } else {
                            ha_operators::fsm::ToolExecGateBranch::HasAuthorized
                        }))
                    }
                    ha_operators::fsm::ToolExecGateNode::PlanBatches => {
                        let calls = std::mem::take(&mut ctx.authorized_calls);
                        ctx.batch_plan = Some(plan_tool_batches(calls));
                        Ok(Some(ha_operators::fsm::ToolExecGateBranch::Next))
                    }
                    ha_operators::fsm::ToolExecGateNode::FinalizeGate => Ok(None),
                }
            },
        )
        .expect("TOOL_EXEC_GATE_DAG is statically validated SESE");

        let effective_sandbox = gate_ctx.effective_sandbox;
        let mut results_by_idx = gate_ctx.results_by_idx;
        let planned_batch = gate_ctx
            .batch_plan
            .unwrap_or_else(|| ToolBatchPlan::Sequential(Vec::new()));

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
        };
        self.note_task_live_tool_calls(task_id, tool_calls.len() as u64);
        if let Some(first_tool) = tool_calls.first() {
            let label = if tool_calls.len() > 1 {
                format!("执行工具：{} 等 {} 项", first_tool.name, tool_calls.len())
            } else {
                format!("执行工具：{}", first_tool.name)
            };
            self.note_task_live_activity(task_id, Some(&label));
        }
        let mut turn_ended = false;

        match planned_batch {
            ToolBatchPlan::ParallelReadonly(batch) => {
                if *abort_rx.borrow() {
                    turn_ended = true;
                    for (idx, call) in batch {
                        results_by_idx.insert(
                            idx,
                            (
                                call.clone(),
                                ha_types::ToolResult {
                                    call_id: call.call_id,
                                    name: call.name,
                                    ok: false,
                                    output: "[tool skipped: task aborted or steered before execution]"
                                        .to_string(),
                                    semantic: None,
                                },
                                0,
                            ),
                        );
                    }
                } else {
                    for (_, call) in &batch {
                        let mut cm = BTreeMap::new();
                        cm.insert("callId".into(), Value::String(call.call_id.clone()));
                        cm.insert("name".into(), Value::String(call.name.clone()));
                        cm.insert("arguments".into(), json!(call.arguments));
                        if let Some(sh) = parse_shell_tool_call(call) {
                            cm.insert("shellTool".into(), json!(sh));
                        }
                        if let Err(err) = self
                            .store
                            .append(&self.store.journal_path(task_id), "tool.call", cm)
                        {
                            eprintln!(
                                "[ha-runtime] tool.call journal append failed for {task_id}: {err}"
                            );
                        }
                    }
                    let mut set = tokio::task::JoinSet::new();
                    for (idx, call) in batch.iter().cloned() {
                        let tid_owned = task_id.to_string();
                        let akey_owned = snap.agent_key.clone();
                        let ws_owned = ws_root.clone();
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
                            };
                            let res = run_tool_operator(&ctx, &call).await;
                            (idx, call, res, t0.elapsed().as_millis())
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
                                    Some(Ok((idx, c, r, ms))) => {
                                        results_by_idx.insert(idx, (c, r, ms));
                                    }
                                    Some(Err(_)) => {}
                                    None => break,
                                }
                            }
                        }
                    }
                    while let Some(joined) = set.join_next().await {
                        if let Ok((idx, c, r, ms)) = joined {
                            results_by_idx.insert(idx, (c, r, ms));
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
                            (call, fallback, 0)
                        });
                    }
                }
            }
            ToolBatchPlan::Sequential(batch) => {
                for (idx, call) in &batch {
                    if *abort_rx.borrow() {
                        turn_ended = true;
                        break;
                    }
                    let mut cm = BTreeMap::new();
                    cm.insert("callId".into(), Value::String(call.call_id.clone()));
                    cm.insert("name".into(), Value::String(call.name.clone()));
                    cm.insert("arguments".into(), json!(call.arguments));
                    let parsed_shell_call = parse_shell_tool_call(call);
                    if let Some(ref sh) = parsed_shell_call {
                        cm.insert("shellTool".into(), json!(sh));
                    }
                    if let Err(err) = self
                        .store
                        .append(&self.store.journal_path(task_id), "tool.call", cm)
                    {
                        eprintln!("[ha-runtime] tool.call journal append failed for {task_id}: {err}");
                    }
                    let t0 = std::time::Instant::now();
                    let tr = if let Some(kernel_tr) = self
                        .handle_kernel_tool(task_id, &snap, &holder, call, &state.turn_file_changes)
                        .await
                    {
                        if kernel_tr.ok
                            && (matches!(
                                call.name.as_str(),
                                "turn.end" | "ask.user" | "ask.agent" | "permission.request"
                            ) || (matches!(call.name.as_str(), "task.close" | "task.handoff")
                                && call
                                    .arguments
                                    .get("taskId")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or(task_id)
                                    == task_id))
                        {
                            turn_ended = true;
                        }
                        kernel_tr
                    } else {
                        let tool_abort_rx = abort_rx.clone();
                        let mut res = tokio::select! {
                            biased;
                            _ = wait_for_abort(abort_rx) => {
                                turn_ended = true;
                                break;
                            }
                            r = run_tool_operator_with_cancel(&tctx, call, Some(tool_abort_rx), None) => r,
                        };
                        if let Some(fc) = res.semantic.as_ref().and_then(|s| s.file_change.clone())
                        {
                            state.turn_file_changes.push(fc);
                        }
                        let is_outside_workspace =
                            !res.ok && res.output.contains("sandbox: path outside workspace");
                        if is_outside_workspace {
                            res.output.push_str(&format!(
                                "\n（提示：当前任务只能访问本项目工作区 `{}` 下的内容，请直接列出或操作本项目目录，不要访问父目录或工作区外的路径，无需等待人工审批）",
                                ws_root.display()
                            ));
                        }
                        res
                    };
                    results_by_idx.insert(*idx, (call.clone(), tr, t0.elapsed().as_millis()));
                    if turn_ended {
                        break;
                    }
                }
                let skip_reason = if *abort_rx.borrow() {
                    "[tool skipped: task aborted or steered before execution]"
                } else {
                    "[tool skipped: earlier tool paused or ended this turn]"
                };
                for (idx, call) in batch {
                    results_by_idx.entry(idx).or_insert_with(|| {
                        let tr = ha_types::ToolResult {
                            call_id: call.call_id.clone(),
                            name: call.name.clone(),
                            ok: false,
                            output: skip_reason.to_string(),
                            semantic: None,
                        };
                        (call, tr, 0)
                    });
                }
            }
        }

        // Step 3: Reassemble strictly in original `tool_calls` order (1:1 call_id guarantee).
        let mut executed_batch: Vec<(ToolCall, ha_types::ToolResult, u128)> =
            Vec::with_capacity(tool_calls.len());
        for (idx, call) in tool_calls.into_iter().enumerate() {
            if let Some(item) = results_by_idx.remove(&idx) {
                executed_batch.push(item);
            } else {
                let fallback = ha_types::ToolResult {
                    call_id: call.call_id.clone(),
                    name: call.name.clone(),
                    ok: false,
                    output: "[tool skipped: missing result entry]".to_string(),
                    semantic: None,
                };
                executed_batch.push((call, fallback, 0));
            }
        }

        let trace_path = self.store.trace_path(task_id);
        let trace_path_display = trace_path.display().to_string();
        let journal_path = self.store.journal_path(task_id);

        for (call, tr, duration_ms) in executed_batch {
            let reduced = reduce_single_tool_result(
                &call,
                &tr,
                duration_ms,
                round_model_timing,
                &trace_path_display,
                &mut state.last_failed_tool,
                &mut state.consecutive_tool_failures,
            );
            state.turn_tool_trace.push(reduced.trace_label);

            // Diagnostic write: log explicit warning on failure without breaking main commit.
            if let Err(err) = self
                .store
                .append(&trace_path, "tool.completed", reduced.trace_entry)
            {
                eprintln!("[ha-runtime] diagnostic trace write failed for {task_id}: {err}");
            }
            // Critical journal write: failure must interrupt the turn and surface the error explicitly.
            if let Err(err) = self
                .store
                .append(&journal_path, "tool.result", reduced.journal_entry)
            {
                eprintln!("[ha-runtime] critical tool.result journal write failed for {task_id}: {err}");
                turn_ended = true;
                state.messages.push(ModelMessage {
                    role: MessageRole::Tool,
                    content: format!(
                        "[critical journal write failed for tool {} (call_id={}): {err}; turn interrupted]",
                        tr.name, call.call_id
                    ),
                    images: Vec::new(),
                    tool_calls: Vec::new(),
                    tool_call_id: Some(call.call_id.clone()),
                });
                break;
            }
            self.broadcast_update(
                "tool.completed",
                json!({ "taskId": task_id, "name": reduced.display_tool_name }),
            );

            const MAX_TOOL_MODEL_CHARS: usize = 24_000;
            let spill_path = if reduced.needs_spill {
                let spill_dir = self.config.data_root.join("artifacts").join("spills");
                if let Err(err) = std::fs::create_dir_all(&spill_dir) {
                    eprintln!("[ha-runtime] diagnostic spill dir create failed for {task_id}: {err}");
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
            let model_tool_content = ha_operators::context_op::prune_tool_result_head_tail(
                &tr.name,
                tr.ok,
                duration_ms,
                &tr.output,
                MAX_TOOL_MODEL_CHARS,
                spill_path.as_deref(),
            );
            state.messages.push(ModelMessage {
                role: MessageRole::Tool,
                content: model_tool_content,
                images: Vec::new(),
                tool_calls: Vec::new(),
                tool_call_id: Some(call.call_id.clone()),
            });
        }
        if !turn_ended {
            if let Some(spin_reason) = detect_runaway_tool_spin(&state.turn_tool_trace) {
                turn_ended = true;
                let _ = commit_checkpoint(
                    &self.store,
                    task_id,
                    CommitCheckpointInput {
                        outcome: "failed".into(),
                        summary: spin_reason.clone(),
                        turn_count: snap.turn_count + 1,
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
                );
                let mut fm = BTreeMap::new();
                fm.insert("code".into(), Value::String("runaway_tool_spin".into()));
                fm.insert("message".into(), Value::String(spin_reason.clone()));
                fm.insert("retryable".into(), Value::Bool(false));
                let _ = self.store.append(&journal_path, "task.failed", fm);
                self.broadcast_update(
                    "task.state_anomaly",
                    json!({
                        "taskId": task_id,
                        "reason": "runaway_tool_spin",
                        "message": spin_reason,
                    }),
                );
            }
        }
        if let ha_operators::fsm::ToolFailureDecision::TripAndNudge { nudge_text } =
            ha_operators::fsm::evaluate_tool_failure_breaker(
                turn_ended,
                state.consecutive_tool_failures,
                state.last_failed_tool.as_deref(),
            )
        {
            state.consecutive_tool_failures = 0;
            state.messages.push(ModelMessage {
                role: MessageRole::User,
                content: nudge_text,
                images: Vec::new(),
                tool_calls: Vec::new(),
                tool_call_id: None,
            });
        }
        let seen_journal_len = self.store.count_journal_entries(&journal_path);
        self.save_live_turn_context_disk_only(
            task_id,
            holder,
            role,
            snap.workspace_cwd.as_deref(),
            snap.checkpoints.len(),
            seen_journal_len,
            &state.messages,
        );
        ToolBatchOutcome { turn_ended, state }
    }
}

#[cfg(test)]
mod tests {
    use crate::CreateTrustLevel;
    use super::*;
    use ha_config::{resolve_kernel_config, ConfigOverrides};

    #[test]
    fn detect_runaway_tool_spin_trips_on_create_close_pingpong_and_allows_normal_fanout() {
        let normal_fanout: Vec<String> = vec![
            "task.create(ok)".into(),
            "task.create(ok)".into(),
            "task.create(ok)".into(),
            "task.close(ok)".into(),
            "task.close(ok)".into(),
            "task.close(ok)".into(),
        ];
        assert!(
            detect_runaway_tool_spin(&normal_fanout).is_none(),
            "legitimate parallel fanout followed by batch close must not trip spin breaker"
        );

        let interleaved_work: Vec<String> = vec![
            "task.create(ok)".into(),
            "read_file(ok)".into(),
            "task.close(ok)".into(),
            "task.create(ok)".into(),
            "task.close(ok)".into(),
            "task.create(ok)".into(),
        ];
        assert!(detect_runaway_tool_spin(&interleaved_work).is_none());

        let pingpong: Vec<String> = vec![
            "scope.status(ok)".into(),
            "task.create(ok)".into(),
            "task.close(ok)".into(),
            "task.create(ok)".into(),
            "task.close(ok)".into(),
            "task.create(ok)".into(),
            "task.close(ok)".into(),
        ];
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
        let dir = std::env::temp_dir()
            .join(format!("ha-esc-fail-{}", uuid::Uuid::new_v4().simple()));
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

        let resolved = rt
            .escalate_task_blocked_with_capability(
                &tid,
                ha_types::ApprovalKind::Permission,
                "工具 exec_command 权限受阻：sandbox: bulk delete requires prior permission approval",
                &[],
                "p1:implicit",
                Some(ha_types::BlockedCapability::BulkDelete),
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
        assert!(!res.ok, "an escalation failure must never look like a successful block");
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

    fn path_args(p: &PathBuf) -> BTreeMap<String, Value> {
        let mut m = BTreeMap::new();
        m.insert("path".into(), Value::String(p.display().to_string()));
        m
    }

    #[tokio::test]
    async fn stage2b_unauthorized_readonly_tool_never_enters_parallel_executor() {
        let dir = std::env::temp_dir().join(format!(
            "ha-stage2b-auth-{}",
            uuid::Uuid::new_v4().simple()
        ));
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
                    last_failed_tool: None,
                    consecutive_tool_failures: 0,
                },
            )
            .await;

        assert!(!outcome.turn_ended);
        assert_eq!(outcome.state.messages.len(), 2);
        assert_eq!(outcome.state.messages[0].tool_call_id.as_deref(), Some("c-denied"));
        assert!(
            outcome.state.messages[0].content.contains("工具白名单拒绝"),
            "unauthorized readonly tool must be denied before parallel executor: {}",
            outcome.state.messages[0].content
        );
        assert!(
            !outcome.state.messages[0].content.contains("TOP_SECRET_VALUE"),
            "unauthorized readonly tool must never read file contents"
        );
        assert_eq!(outcome.state.messages[1].tool_call_id.as_deref(), Some("c-allowed"));
        assert!(
            outcome.state.messages[1].content.contains("PUBLIC_ALLOWED_VALUE"),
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
                    last_failed_tool: None,
                    consecutive_tool_failures: 0,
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
                    last_failed_tool: None,
                    consecutive_tool_failures: 0,
                },
            )
            .await;

        assert!(outcome.turn_ended, "cancelled parallel batch must set turn_ended");
        assert_eq!(outcome.state.messages.len(), 2);
        assert_eq!(outcome.state.messages[0].tool_call_id.as_deref(), Some("call-a"));
        assert_eq!(outcome.state.messages[1].tool_call_id.as_deref(), Some("call-b"));
        assert!(outcome.state.messages[0].content.contains("aborted or steered"));
        assert!(outcome.state.messages[1].content.contains("aborted or steered"));
        assert!(!outcome.state.messages[0].content.contains("NEVER_READ_A"));
        assert!(!outcome.state.messages[1].content.contains("NEVER_READ_B"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn worker_write_scope_extends_sandbox_beyond_workspace_cwd() {
        // Use `/Volumes/extension/playground` (outside `$HOME`, `/tmp`, and `main_ws`) so only explicit `writeScope` permits writing.
        let id = uuid::Uuid::new_v4().simple().to_string();
        let base_tmp = PathBuf::from(format!("/Volumes/extension/playground/ha-ws-test-{id}"));
        let data_root = base_tmp.join("data");
        let main_ws = base_tmp.join("main");
        let ext_worktree = base_tmp.join("ext-worktree");
        let _ = std::fs::create_dir_all(&data_root);
        let _ = std::fs::create_dir_all(&main_ws);
        let _ = std::fs::create_dir_all(&ext_worktree);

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
                    directive: "write into bound writeScope worktree".into(),
                    project_id: Some("p-wechat".into()),
                    agent_key: Some("p-wechat:implicit".into()),
                    workspace_cwd: Some(main_ws.display().to_string()),
                    subagent_role: Some(ha_types::SubagentRole::Worker),
                    write_scope: vec![ext_worktree.display().to_string()],
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .unwrap();
        let tid = task.snapshot.task_id.clone();
        let holder = "p-wechat:implicit".to_string();
        let (_tx, mut rx) = watch::channel(false);

        let target_file = ext_worktree.join("Package.swift");
        let mut args = BTreeMap::new();
        args.insert("path".into(), Value::String(target_file.display().to_string()));
        args.insert("content".into(), Value::String("// swift-tools-version: 5.9\n".into()));

        let policy = test_tool_policy(&["write_file"]);
        let outcome = rt
            .execute_turn_tools(
                &tid,
                &task.snapshot,
                &holder,
                ConsoleAgentRole::Implicit,
                &main_ws,
                &policy,
                vec![ToolCall {
                    call_id: "w-1".into(),
                    name: "write_file".into(),
                    arguments: args,
                }],
                &json!({}),
                &mut rx,
                TurnToolState {
                    messages: Vec::new(),
                    turn_file_changes: Vec::new(),
                    turn_tool_trace: Vec::new(),
                    last_failed_tool: None,
                    consecutive_tool_failures: 0,
                },
            )
            .await;

        assert!(
            target_file.is_file(),
            "Worker with writeScope must be permitted to write into ext_worktree; output={}",
            outcome.state.messages[0].content
        );

        let _ = std::fs::remove_dir_all(&base_tmp);
    }
}
