use super::*;
use ha_operators::tool_ops::{is_permission_block_error, is_pure_readonly_tool};

/// Attaches a failed escalation to the tool result so the failure cannot be swallowed.
///
/// A failed escalation means the task is NOT waiting for any approver: ending the turn on it
/// would drop the block with no human approval, no hand-off and no recovery owner. The result is
/// therefore forced to `ok = false` and carries the real error to the model.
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
        allowed: &[&str],
        is_reviewer_subagent: bool,
        tool_calls: Vec<ToolCall>,
        round_model_timing: &Value,
        abort_rx: &mut watch::Receiver<bool>,
        mut messages: Vec<ModelMessage>,
        mut turn_file_changes: Vec<FileChangeRecord>,
        mut turn_tool_trace: Vec<String>,
        mut last_failed_tool: Option<String>,
        mut consecutive_tool_failures: u8,
    ) -> (
        bool,
        Vec<ModelMessage>,
        Vec<FileChangeRecord>,
        Vec<String>,
        Option<String>,
        u8,
    ) {
        let save_success_logs = self.save_success_logs_enabled();
        let mut effective_sandbox = self.config.sandbox.clone();
        effective_sandbox.safety_guard = self.get_safety_guard();
        // Memory Agent is read-only / non-destructive by tool whitelist; never block it on
        // cross-workspace path sandbox checks or require human path approval.
        if role == ConsoleAgentRole::Memory {
            effective_sandbox.mode = ha_types::SandboxMode::Unrestricted;
        }
        for p in &snap.approved_extra_paths {
            if !effective_sandbox.extra_allowed_paths.iter().any(|x| x == p) {
                effective_sandbox.extra_allowed_paths.push(p.clone());
            }
        }
        for p in self.list_project_allowed_paths(snap.project_id.as_deref()) {
            if !effective_sandbox.extra_allowed_paths.iter().any(|x| x == &p) {
                effective_sandbox.extra_allowed_paths.push(p);
            }
        }
        if let Some(ak) = snap.agent_key.as_deref() {
            for p in self.list_agent_allowed_paths(ak) {
                if !effective_sandbox.extra_allowed_paths.iter().any(|x| x == &p) {
                    effective_sandbox.extra_allowed_paths.push(p);
                }
            }
        }
        // Planner/Reviewer follow soft read-only guidance in prompts rather than hard
        // SandboxMode::ReadOnly interception, so they can run verification commands or
        // write review/plan docs when needed while still guarded by safety_guard.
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
        let mut turn_ended = false;
        let can_run_parallel_readonly =
            tool_calls.len() > 1 && tool_calls.iter().all(|c| is_pure_readonly_tool(&c.name));

        let executed_batch: Vec<(ToolCall, ha_types::ToolResult, u128)> =
            if can_run_parallel_readonly {
                for call in &tool_calls {
                    let mut cm = BTreeMap::new();
                    cm.insert("callId".into(), Value::String(call.call_id.clone()));
                    cm.insert("name".into(), Value::String(call.name.clone()));
                    cm.insert("arguments".into(), json!(call.arguments));
                    if let Some(sh) = parse_shell_tool_call(call) {
                        cm.insert("shellTool".into(), json!(sh));
                    }
                    let _ = self
                        .store
                        .append(&self.store.journal_path(task_id), "tool.call", cm);
                }
                let mut set = tokio::task::JoinSet::new();
                for (idx, call) in tool_calls.iter().cloned().enumerate() {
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
                let mut collected = Vec::with_capacity(tool_calls.len());
                while let Some(joined) = set.join_next().await {
                    if let Ok(item) = joined {
                        collected.push(item);
                    }
                }
                // Guarantee 1:1 ToolResult for every tool_call_id even if a spawned task panicked
                let mut by_idx: std::collections::HashMap<
                    usize,
                    (ToolCall, ha_types::ToolResult, u128),
                > = collected
                    .into_iter()
                    .map(|(i, c, r, ms)| (i, (c, r, ms)))
                    .collect();
                let mut ordered = Vec::with_capacity(tool_calls.len());
                for (idx, call) in tool_calls.iter().cloned().enumerate() {
                    if let Some(item) = by_idx.remove(&idx) {
                        ordered.push(item);
                    } else {
                        let fallback = ha_types::ToolResult {
                            call_id: call.call_id.clone(),
                            name: call.name.clone(),
                            ok: false,
                            output: format!(
                                "readonly tool {} aborted or panicked before returning",
                                call.name
                            ),
                            semantic: None,
                        };
                        ordered.push((call, fallback, 0));
                    }
                }
                ordered
            } else {
                let mut seq_out = Vec::with_capacity(tool_calls.len());
                for call in &tool_calls {
                    if *abort_rx.borrow() {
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
                    let _ = self
                        .store
                        .append(&self.store.journal_path(task_id), "tool.call", cm);
                    let t0 = std::time::Instant::now();
                    let design_write_blocked = holder.starts_with("design:")
                        && matches!(
                            call.name.as_str(),
                            "write_file" | "edit_file" | "file.write" | "file.edit"
                        )
                        && {
                            let target_p = call
                                .arguments
                                .get("path")
                                .and_then(|v| v.as_str())
                                .map(str::trim)
                                .unwrap_or("");
                            snap.write_scope.is_empty()
                                || !snap.write_scope.iter().any(|allowed_p| allowed_p == target_p)
                        };
                    let tr = if design_write_blocked {
                        ha_types::ToolResult {
                            call_id: call.call_id.clone(),
                            name: call.name.clone(),
                            ok: false,
                            output: format!(
                                "Design 模式写域保护：项目代码严格只读，仅允许写入/编辑共享设计文档 {:?}",
                                snap.write_scope
                            ),
                            semantic: None,
                        }
                    } else if !allowed.contains(&call.name.as_str())
                        || (is_reviewer_subagent
                            && matches!(
                                call.name.as_str(),
                                "ask.user" | "permission.request"
                            )) {
                        ha_types::ToolResult {
                            call_id: call.call_id.clone(),
                            name: call.name.clone(),
                            ok: false,
                            output: format!("工具白名单拒绝：当前角色不允许调用 `{}`。", call.name),
                            semantic: None,
                        }
                    } else if let Some(kernel_tr) = self
                        .handle_kernel_tool(task_id, &snap, &holder, call, &turn_file_changes)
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
                        let mut res = tokio::select! {
                            _ = abort_rx.changed() => {
                                if *abort_rx.borrow() {
                                    turn_ended = true;
                                    break;
                                }
                                run_tool_operator(&tctx, call).await
                            }
                            r = run_tool_operator(&tctx, call) => r,
                        };
                        if let Some(fc) = res.semantic.as_ref().and_then(|s| s.file_change.clone())
                        {
                            turn_file_changes.push(fc);
                        }
                        let is_outside_workspace =
                            !res.ok && res.output.contains("sandbox: path outside workspace");
                        if is_outside_workspace {
                            // Do NOT block the task on accidental parent/external path listing;
                            // tell the agent its exact project workspace root so it self-corrects immediately.
                            res.output.push_str(&format!(
                                "\n（提示：当前任务只能访问本项目工作区 `{}` 下的内容，请直接列出或操作本项目目录，不要访问父目录或工作区外的路径，无需等待人工审批）",
                                ws_root.display()
                            ));
                        } else if !res.ok && is_permission_block_error(&res) {
                            let blocked_label = parsed_shell_call
                                .as_ref()
                                .map(|sh| sh.display_name.as_str())
                                .unwrap_or(call.name.as_str());
                            // Capability refusals come from the guard's own structured field, so the
                            // approval layer never re-parses refusal prose to decide routing.
                            let capability = res
                                .semantic
                                .as_ref()
                                .and_then(|s| s.blocked_capability);
                            let capability_hint = capability
                                .map(|c| format!("\n{}", c.agent_approval_limitation()))
                                .unwrap_or_default();
                            match self.escalate_task_blocked_with_capability(
                                task_id,
                                ha_types::ApprovalKind::Permission,
                                &format!(
                                    "工具 {} 权限受阻：{}{capability_hint}",
                                    blocked_label,
                                    res.output.chars().take(240).collect::<String>()
                                ),
                                &[],
                                &holder,
                                capability,
                            ) {
                                Ok(_) => turn_ended = true,
                                // Never swallow this: the journal append inside can fail, and a
                                // failed escalation means the task is NOT waiting for anyone.
                                Err(e) => {
                                    record_escalation_failure(&mut res, "升级审批", &e)
                                }
                            }
                        }
                        res
                    };
                    seq_out.push((call.clone(), tr, t0.elapsed().as_millis()));
                    if turn_ended {
                        break;
                    }
                }
                // Guarantee 1:1 ToolResult for EVERY ToolCall in `tool_calls` even when an earlier
                // call aborted, escalated to approval (`task.blocked`), or ended the turn mid-batch.
                // Without this, `live-turn-context.json` persists unpaired function calls that cause
                // HTTP 400 (`No tool output found for function call ...`) on resume.
                if seq_out.len() < tool_calls.len() {
                    let answered: std::collections::HashSet<String> = seq_out
                        .iter()
                        .map(|(c, _, _)| c.call_id.clone())
                        .collect();
                    let skip_reason = if *abort_rx.borrow() {
                        "[tool skipped: task aborted or steered before execution]"
                    } else {
                        "[tool skipped: earlier tool paused or ended this turn]"
                    };
                    for call in &tool_calls {
                        if !answered.contains(&call.call_id) {
                            seq_out.push((
                                call.clone(),
                                ha_types::ToolResult {
                                    call_id: call.call_id.clone(),
                                    name: call.name.clone(),
                                    ok: false,
                                    output: skip_reason.to_string(),
                                    semantic: None,
                                },
                                0,
                            ));
                        }
                    }
                }
                seq_out
            };

        for (call, tr, duration_ms) in executed_batch {
            let parsed_shell = tr
                .semantic
                .as_ref()
                .and_then(|s| s.shell_tool.clone())
                .or_else(|| parse_shell_tool_call(&call));
            let display_tool_name = parsed_shell
                .as_ref()
                .map(|sh| sh.display_name.as_str())
                .unwrap_or(tr.name.as_str());
            let purpose_hint = call
                .arguments
                .get("purpose")
                .and_then(|v| v.as_str())
                .filter(|s| !s.trim().is_empty())
                .map(|s| format!(":{}", s.chars().take(28).collect::<String>()))
                .unwrap_or_default();
            turn_tool_trace.push(format!(
                "{}{}({})",
                display_tool_name,
                purpose_hint,
                if tr.ok { "ok" } else { "失败" }
            ));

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

            let mut trace_rm = BTreeMap::new();
            trace_rm.insert("callId".into(), Value::String(tr.call_id.clone()));
            trace_rm.insert("name".into(), Value::String(tr.name.clone()));
            trace_rm.insert("ok".into(), Value::Bool(tr.ok));
            trace_rm.insert("durationMs".into(), Value::from(duration_ms as u64));
            trace_rm.insert("output".into(), Value::String(tr.output.clone()));
            if let Some(ref sem) = tr.semantic {
                trace_rm.insert("semantic".into(), json!(sem));
            }
            if let Some(ref sh) = parsed_shell {
                trace_rm.insert("shellTool".into(), json!(sh));
            }
            if let Some(fc) = tr.semantic.as_ref().and_then(|s| s.file_change.as_ref()) {
                trace_rm.insert("fileChange".into(), json!(fc));
            }
            if let Some(ref ri) = read_info {
                trace_rm.insert("readInfo".into(), ri.clone());
            }
            trace_rm.insert("modelTiming".into(), round_model_timing.clone());
            let _ = self
                .store
                .append(&self.store.trace_path(task_id), "tool.completed", trace_rm);
            // Keep journal.jsonl compact: store bounded preview in journal, full output lives in trace.jsonl
            const MAX_JOURNAL_TOOL_CHARS: usize = 2048;
            const MAX_JOURNAL_DIFF_CHARS: usize = 6000;
            let mut journal_rm = BTreeMap::new();
            journal_rm.insert("callId".into(), Value::String(tr.call_id.clone()));
            journal_rm.insert("name".into(), Value::String(tr.name.clone()));
            journal_rm.insert("ok".into(), Value::Bool(tr.ok));
            journal_rm.insert("durationMs".into(), Value::from(duration_ms as u64));
            if let Some(ref sem) = tr.semantic {
                journal_rm.insert("semantic".into(), json!(sem));
            }
            if let Some(ref sh) = parsed_shell {
                journal_rm.insert("shellTool".into(), json!(sh));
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
                journal_rm.insert(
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
                journal_rm.insert("readInfo".into(), ri.clone());
            }
            journal_rm.insert("modelTiming".into(), round_model_timing.clone());
            if tr.output.chars().count() > MAX_JOURNAL_TOOL_CHARS {
                let preview: String = tr.output.chars().take(MAX_JOURNAL_TOOL_CHARS).collect();
                journal_rm.insert("output".into(), Value::String(preview));
                journal_rm.insert("truncated".into(), Value::Bool(true));
                journal_rm.insert(
                    "tracePath".into(),
                    Value::String(self.store.trace_path(task_id).display().to_string()),
                );
            } else {
                journal_rm.insert("output".into(), Value::String(tr.output.clone()));
            }
            let _ = self
                .store
                .append(&self.store.journal_path(task_id), "tool.result", journal_rm);
            if !tr.ok {
                if last_failed_tool.as_deref() == Some(display_tool_name) {
                    consecutive_tool_failures = consecutive_tool_failures.saturating_add(1);
                } else {
                    last_failed_tool = Some(display_tool_name.to_string());
                    consecutive_tool_failures = 1;
                }
            } else {
                last_failed_tool = None;
                consecutive_tool_failures = 0;
            }
            self.broadcast_update(
                "tool.completed",
                json!({ "taskId": task_id, "name": display_tool_name }),
            );

            const MAX_TOOL_MODEL_CHARS: usize = 24_000;
            let spill_path = if tr.output.chars().count() > MAX_TOOL_MODEL_CHARS {
                let spill_dir = self.config.data_root.join("artifacts").join("spills");
                let _ = std::fs::create_dir_all(&spill_dir);
                let safe_call: String = call
                    .call_id
                    .chars()
                    .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
                    .collect();
                let p = spill_dir.join(format!("{task_id}-{safe_call}.txt"));
                if std::fs::write(&p, &tr.output).is_ok() {
                    Some(p.display().to_string())
                } else {
                    None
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
            messages.push(ModelMessage {
                role: MessageRole::Tool,
                content: model_tool_content,
                images: Vec::new(),
                tool_calls: Vec::new(),
                tool_call_id: Some(call.call_id.clone()),
            });
        }
        if !turn_ended && consecutive_tool_failures >= 3 {
            consecutive_tool_failures = 0;
            let fail_nudge = format!(
                "工具 {} 已连续失败 3 次。请停止重复相同调用，立即更换排查思路，或调用 turn.end(outcome=\"failed\", ...) 报告阻塞原因交回责任人。",
                last_failed_tool.as_deref().unwrap_or("tool")
            );
            messages.push(ModelMessage {
                role: MessageRole::User,
                content: fail_nudge,
                images: Vec::new(),
                tool_calls: Vec::new(),
                tool_call_id: None,
            });
        }
        // Persist live turn messages to disk after every completed tool round so sudden
        // daemon restarts or emergency stops can resume in-place with KV cache intact,
        // without cloning `messages` into a duplicate in-RAM map or re-parsing `journal.jsonl`.
        let seen_journal_len = self
            .store
            .count_journal_entries(&self.store.journal_path(task_id));
        self.save_live_turn_context_disk_only(
            task_id,
            holder,
            role,
            snap.workspace_cwd.as_deref(),
            snap.checkpoints.len(),
            seen_journal_len,
            &messages,
        );
        (
            turn_ended,
            messages,
            turn_file_changes,
            turn_tool_trace,
            last_failed_tool,
            consecutive_tool_failures,
        )
    }
}

#[cfg(test)]
mod tests {
    use crate::CreateTrustLevel;
    use super::*;
    use ha_config::{resolve_kernel_config, ConfigOverrides};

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

}
