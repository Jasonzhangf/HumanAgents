//! Single-turn topological micro-DAG executor (`vdag.exec`).
//!
//! Collapses multi-round serial tool chains (read/search -> edit -> verify/review -> handoff/end)
//! into a single model turn with deterministic topological waves, parallel `PureReadonly` execution,
//! `$step.output` / `$step.ok` / `$step.<json_field>` / `{{step.field}}` dataflow interpolation,
//! `when` conditional guards, and full preservation of role, busy-write, high-risk, and sandbox gates.

use super::tool_exec::{
    exec_read_image_tool, merge_bounded_turn_file_changes,
    plan_tool_sandbox_execution_with_canonical_repo,
};
use crate::KernelRuntime;
use ha_operators::{
    fsm::{
        authorize_turn_tool_calls,
        turn_tool_policy_op::{tool_turn_still_running, unwrap_meta_tool_call},
        TurnToolAuthDecision, TurnToolPolicy,
    },
    tool_ops::{
        execute_fs_native_batch_tool, is_fs_native_batch_tool, is_pure_readonly_tool,
        run_tool_operator_with_cancel,
        vdag_op::{
            evaluate_vdag_when, interpolate_vdag_value, plan_vdag_topological_waves, VdagNodeSpec,
            VdagStepRecord,
        },
        ToolContext,
    },
};
use ha_types::{
    ConsoleAgentRole, FileChangeRecord, ImageAttachment, SandboxConfig, TaskSnapshot, ToolCall,
    ToolResult, ToolSemantic,
};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::Arc,
};
use tokio::sync::watch;

pub(crate) struct VdagExecOutcome {
    pub result: ToolResult,
    pub turn_ended: bool,
    pub steps_consumed: usize,
    pub transient_images: Vec<(ImageAttachment, String)>,
}

fn vdag_error_result(call: &ToolCall, msg: String) -> VdagExecOutcome {
    VdagExecOutcome {
        result: ToolResult {
            call_id: call.call_id.clone(),
            name: call.name.clone(),
            ok: false,
            output: msg.clone(),
            semantic: Some(ToolSemantic {
                category: "control".to_string(),
                title: "单轮微 DAG 流水线".to_string(),
                action: Some("vdag.exec".to_string()),
                status: "failed".to_string(),
                summary: Some(msg.chars().take(160).collect()),
                diff: None,
                file_changes: Vec::new(),
                permission_blocked: false,
                blocked_capability: None,
                shell_tool: None,
            }),
        },
        turn_ended: false,
        steps_consumed: 0,
        transient_images: Vec::new(),
    }
}

fn push_step_record(
    completed: &mut BTreeMap<String, VdagStepRecord>,
    ordered_json: &mut Vec<Value>,
    rec: VdagStepRecord,
) {
    let mut item = json!({
        "id": rec.id,
        "tool": rec.tool,
        "ok": rec.ok,
        "skipped": rec.skipped,
        "durationMs": rec.duration_ms,
        "output": rec.output,
    });
    if let Some(ref parsed) = rec.parsed_json {
        if let Some(obj) = item.as_object_mut() {
            obj.insert("json".to_string(), parsed.clone());
        }
    }
    ordered_json.push(item);
    completed.insert(rec.id.clone(), rec);
}

impl KernelRuntime {
    pub(crate) fn resolve_task_workspace_root(&self, snap: &TaskSnapshot) -> PathBuf {
        snap.workspace_cwd
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .or_else(|| {
                snap.project_id
                    .as_deref()
                    .and_then(|pid| self.find_project_cwd(pid))
                    .map(PathBuf::from)
            })
            .unwrap_or_else(|| self.config.agent_cwd.clone())
    }

    /// Direct kernel-tool entry used when `vdag.exec` is invoked via `handle_kernel_tool`
    /// (HTTP `/kernel-tool`, Pi RPC bridge, or whitebox/blackbox integration tests).
    pub(crate) async fn op_vdag_exec_entry(
        ctx: crate::dispatch::KernelToolCtx<'_>,
    ) -> Result<String, String> {
        let role = ConsoleAgentRole::from_agent_key(ctx.holder);
        let ws_root = ctx.rt.resolve_task_workspace_root(ctx.snap);
        let is_design_agent = ctx.snap.is_design_member();
        let tool_policy = ctx.rt.turn_tool_policy(role, Some(ctx.snap));
        let perm_view = ctx.rt.resolve_effective_permission_view(
            ctx.snap.agent_key.as_deref().or(Some(ctx.holder)),
            ctx.snap.project_id.as_deref(),
            Some(&ws_root),
            ctx.snap.policy_subagent_role(),
            is_design_agent,
            &ctx.snap.write_scope,
            &ctx.snap.approved_extra_paths,
        );
        let (_abort_tx, mut abort_rx) = watch::channel(false);
        let outcome = ctx
            .rt
            .execute_vdag_call(
                ctx.task_id,
                ctx.snap,
                ctx.holder,
                role,
                &ws_root,
                &tool_policy,
                &perm_view.effective_sandbox,
                ctx.call,
                ctx.turn_file_changes,
                &mut abort_rx,
            )
            .await;

        let proved = outcome.result.semantic.as_ref().is_some_and(|s| {
            ha_types::file_changes_prove_delivery(
                &s.file_changes,
                ha_types::DeliveryPolicyVersion::Current,
            )
        });
        if proved {
            let source = format!("self:write:{}", ctx.call.call_id);
            let update = BTreeMap::from([(
                "accountedDeliverySources".to_string(),
                Value::Array(vec![Value::String(source)]),
            )]);
            ctx.rt
                .store
                .append(&ctx.rt.store.journal_path(ctx.task_id), "task.updated", update)
                .map_err(|e| format!("vdag.exec deliveryVersion persistence failed: {e}"))?;
            if let Some(current) = ctx.rt.store.rebuild_task_snapshot(ctx.task_id) {
                ctx.rt.cache_task_snapshot(ctx.task_id, current);
            }
        }

        if outcome.result.ok {
            Ok(outcome.result.output)
        } else {
            Err(outcome.result.output)
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn execute_vdag_call(
        self: &Arc<Self>,
        task_id: &str,
        initial_snap: &TaskSnapshot,
        holder: &str,
        role: ConsoleAgentRole,
        ws_root: &Path,
        tool_policy: &TurnToolPolicy,
        effective_sandbox: &SandboxConfig,
        outer_call: &ToolCall,
        existing_file_changes: &[FileChangeRecord],
        abort_rx: &mut watch::Receiver<bool>,
    ) -> VdagExecOutcome {
        let fail_fast = outer_call
            .arguments
            .get("failFast")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let Some(raw_nodes) = outer_call.arguments.get("nodes") else {
            return vdag_error_result(outer_call, "vdag.exec requires `nodes` array".to_string());
        };
        let nodes: Vec<VdagNodeSpec> = match serde_json::from_value(raw_nodes.clone()) {
            Ok(v) => v,
            Err(e) => {
                return vdag_error_result(
                    outer_call,
                    format!("vdag.exec invalid `nodes` specification: {e}"),
                );
            }
        };
        let waves = match plan_vdag_topological_waves(&nodes) {
            Ok(w) => w,
            Err(msg) => return vdag_error_result(outer_call, msg),
        };

        let save_success_logs = self.save_success_logs_enabled();
        let ws_canon = std::fs::canonicalize(ws_root).unwrap_or_else(|_| ws_root.to_path_buf());
        let ws_canon_str = ws_canon.display().to_string();
        let is_runtime_data_root = {
            let data_canon = std::fs::canonicalize(&self.config.data_root)
                .unwrap_or_else(|_| self.config.data_root.clone());
            ws_canon == data_canon
        };
        let role_label = role.as_str();

        let mut latest_snap = initial_snap.clone();
        let mut completed: BTreeMap<String, VdagStepRecord> = BTreeMap::new();
        let mut ordered_steps: Vec<Value> = Vec::with_capacity(nodes.len());
        let mut accum_file_changes: Vec<FileChangeRecord> = existing_file_changes.to_vec();
        let mut new_vdag_file_changes: Vec<FileChangeRecord> = Vec::new();
        let mut transient_images: Vec<(ImageAttachment, String)> = Vec::new();
        let mut executed = 0usize;
        let mut skipped = 0usize;
        let mut failed = 0usize;
        let mut turn_ended = false;
        let mut halted_by_error = false;

        for wave in waves {
            if executed > 0 && !turn_ended {
                if let Some(rebuilt) = self.store.rebuild_task_snapshot(task_id) {
                    self.cache_task_snapshot(task_id, rebuilt.clone());
                    latest_snap = rebuilt;
                }
            }

            if turn_ended || halted_by_error || *abort_rx.borrow() {
                if *abort_rx.borrow() {
                    turn_ended = true;
                }
                let skip_msg = if *abort_rx.borrow() {
                    "[step skipped: task aborted or steered]"
                } else if turn_ended {
                    "[step skipped: earlier vDAG node ended turn]"
                } else {
                    "[step skipped: earlier vDAG node failed with failFast=true]"
                };
                for idx in wave {
                    let n = &nodes[idx];
                    skipped += 1;
                    push_step_record(
                        &mut completed,
                        &mut ordered_steps,
                        VdagStepRecord::from_output(
                            n.id.clone(),
                            n.tool.clone(),
                            false,
                            true,
                            0,
                            skip_msg.to_string(),
                        ),
                    );
                }
                continue;
            }

            // Prepare, interpolate, evaluate `when`, unwrap, and authorize every node in this wave.
            let mut ready_calls: Vec<(usize, ToolCall)> = Vec::new();
            for idx in wave {
                let n = &nodes[idx];
                let upstream_failed = n.depends_on.iter().any(|dep| {
                    completed
                        .get(dep.trim())
                        .is_some_and(|r| !r.ok || r.skipped)
                });
                if upstream_failed && fail_fast && !n.continue_on_error {
                    skipped += 1;
                    push_step_record(
                        &mut completed,
                        &mut ordered_steps,
                        VdagStepRecord::from_output(
                            n.id.clone(),
                            n.tool.clone(),
                            false,
                            true,
                            0,
                            "[step skipped: upstream dependency failed or was skipped]".to_string(),
                        ),
                    );
                    continue;
                }

                if let Some(ref when_expr) = n.when {
                    match evaluate_vdag_when(when_expr, &completed) {
                        Ok(true) => {}
                        Ok(false) => {
                            skipped += 1;
                            push_step_record(
                                &mut completed,
                                &mut ordered_steps,
                                VdagStepRecord::from_output(
                                    n.id.clone(),
                                    n.tool.clone(),
                                    false,
                                    true,
                                    0,
                                    format!("[step skipped: when `{when_expr}` evaluated false]"),
                                ),
                            );
                            continue;
                        }
                        Err(err) => {
                            failed += 1;
                            if fail_fast && !n.continue_on_error {
                                halted_by_error = true;
                            }
                            push_step_record(
                                &mut completed,
                                &mut ordered_steps,
                                VdagStepRecord::from_output(
                                    n.id.clone(),
                                    n.tool.clone(),
                                    false,
                                    false,
                                    0,
                                    err,
                                ),
                            );
                            continue;
                        }
                    }
                }

                let interpolated = interpolate_vdag_value(&n.args, &completed);
                let arguments: BTreeMap<String, Value> = match interpolated {
                    Value::Null => BTreeMap::new(),
                    Value::Object(map) => map.into_iter().collect(),
                    _ => {
                        failed += 1;
                        if fail_fast && !n.continue_on_error {
                            halted_by_error = true;
                        }
                        push_step_record(
                            &mut completed,
                            &mut ordered_steps,
                            VdagStepRecord::from_output(
                                n.id.clone(),
                                n.tool.clone(),
                                false,
                                false,
                                0,
                                format!("vdag.exec node `{}` `args` must be a JSON object", n.id),
                            ),
                        );
                        continue;
                    }
                };

                let raw_call = ToolCall {
                    call_id: format!("{}#{}", outer_call.call_id, n.id),
                    name: n.tool.trim().to_string(),
                    arguments,
                };
                let lowered = match unwrap_meta_tool_call(&raw_call) {
                    Ok(c) => c,
                    Err(denied) => {
                        failed += 1;
                        if fail_fast && !n.continue_on_error {
                            halted_by_error = true;
                        }
                        push_step_record(
                            &mut completed,
                            &mut ordered_steps,
                            VdagStepRecord::from_output(
                                n.id.clone(),
                                n.tool.clone(),
                                false,
                                false,
                                0,
                                denied.output,
                            ),
                        );
                        continue;
                    }
                };
                let auth = authorize_turn_tool_calls(
                    std::slice::from_ref(&lowered),
                    tool_policy,
                    &latest_snap.write_scope,
                );
                match auth.into_iter().next().map(|(_, d)| d) {
                    Some(TurnToolAuthDecision::Allowed(admitted_call)) => {
                        ready_calls.push((idx, admitted_call));
                    }
                    Some(TurnToolAuthDecision::Denied(denied)) => {
                        failed += 1;
                        if fail_fast && !n.continue_on_error {
                            halted_by_error = true;
                        }
                        push_step_record(
                            &mut completed,
                            &mut ordered_steps,
                            VdagStepRecord::from_output(
                                n.id.clone(),
                                lowered.name,
                                false,
                                false,
                                0,
                                denied.output,
                            ),
                        );
                    }
                    None => {}
                }
            }

            if ready_calls.is_empty() {
                continue;
            }

            // Fast path: 2+ independent PureReadonly workspace/code tools in the same wave run concurrently!
            let can_parallel_wave = !halted_by_error
                && ready_calls.len() > 1
                && ready_calls.iter().all(|(_, c)| {
                    is_pure_readonly_tool(&c.name)
                        && c.name != "read_image"
                        && crate::dispatch::kernel_tool_catalog()
                            .resolve(c.name.as_str())
                            .is_none()
                });

            if can_parallel_wave {
                let mut set = tokio::task::JoinSet::new();
                for (node_idx, call) in ready_calls.iter().cloned() {
                    let tid_owned = task_id.to_string();
                    let akey_owned = latest_snap.agent_key.clone();
                    let ws_owned = ws_root.to_path_buf();
                    let logs_owned = if save_success_logs {
                        Some(self.config.logs_root.clone())
                    } else {
                        None
                    };
                    let sb_owned = effective_sandbox.clone();
                    let rx_owned = abort_rx.clone();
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
                        let tr =
                            run_tool_operator_with_cancel(&ctx, &call, Some(rx_owned), None).await;
                        (node_idx, call.name, tr, t0.elapsed().as_millis() as u64)
                    });
                }
                let mut wave_results: BTreeMap<usize, (String, ToolResult, u64)> = BTreeMap::new();
                while let Some(joined) = set.join_next().await {
                    if let Ok((node_idx, tool_name, tr, ms)) = joined {
                        wave_results.insert(node_idx, (tool_name, tr, ms));
                    }
                }
                for (node_idx, orig_call) in ready_calls {
                    let n = &nodes[node_idx];
                    if let Some((tool_name, tr, ms)) = wave_results.remove(&node_idx) {
                        executed += 1;
                        if !tr.ok {
                            failed += 1;
                            if fail_fast && !n.continue_on_error {
                                halted_by_error = true;
                            }
                        }
                        push_step_record(
                            &mut completed,
                            &mut ordered_steps,
                            VdagStepRecord::from_output(
                                n.id.clone(),
                                tool_name,
                                tr.ok,
                                false,
                                ms,
                                tr.output,
                            ),
                        );
                    } else {
                        failed += 1;
                        if fail_fast && !n.continue_on_error {
                            halted_by_error = true;
                        }
                        push_step_record(
                            &mut completed,
                            &mut ordered_steps,
                            VdagStepRecord::from_output(
                                n.id.clone(),
                                orig_call.name,
                                false,
                                false,
                                0,
                                "parallel readonly vDAG task panicked or aborted".to_string(),
                            ),
                        );
                    }
                }
                continue;
            }

            // Sequential execution for mutating, kernel, image, or single-item waves.
            for (pos, (node_idx, call)) in ready_calls.iter().enumerate() {
                let n = &nodes[*node_idx];
                if turn_ended || halted_by_error || *abort_rx.borrow() {
                    if *abort_rx.borrow() {
                        turn_ended = true;
                    }
                    skipped += 1;
                    push_step_record(
                        &mut completed,
                        &mut ordered_steps,
                        VdagStepRecord::from_output(
                            n.id.clone(),
                            call.name.clone(),
                            false,
                            true,
                            0,
                            "[step skipped: earlier step in wave halted execution]".to_string(),
                        ),
                    );
                    continue;
                }

                let t0 = std::time::Instant::now();
                let args_json = serde_json::to_value(&call.arguments).unwrap_or(Value::Null);
                let mut used_kernel_tool = false;
                let was_running_before = tool_turn_still_running(&latest_snap);
                let tr = if let Some(hot_res) = self.try_execute_hot_tool_override(
                    &call.name,
                    &args_json,
                    task_id,
                    role_label,
                    latest_snap.workspace_cwd.as_deref(),
                ) {
                    let (ok, output) = match hot_res {
                        Ok(out) => (true, out),
                        Err(msg) => (false, msg),
                    };
                    ToolResult {
                        call_id: call.call_id.clone(),
                        name: call.name.clone(),
                        ok,
                        output,
                        semantic: None,
                    }
                } else if call.name == "read_image" {
                    let (res, img_opt) =
                        exec_read_image_tool(ws_root, &self.config.data_root, task_id, call);
                    if let Some(pair) = img_opt {
                        transient_images.push(pair);
                    }
                    res
                } else if let Some(kernel_tr) = self
                    .handle_kernel_tool(task_id, &latest_snap, holder, call, &accum_file_changes)
                    .await
                {
                    used_kernel_tool = true;
                    let target_is_self = call
                        .arguments
                        .get("taskId")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or(task_id)
                        == task_id;
                    let exited_running = was_running_before
                        && !self
                            .turn_return_snapshot(task_id, &latest_snap)
                            .is_ok_and(|current| tool_turn_still_running(&current));
                    if ha_config::should_tool_end_turn(&call.name, target_is_self) {
                        turn_ended = kernel_tr.ok || exited_running;
                    } else if exited_running {
                        turn_ended = true;
                    }
                    kernel_tr
                } else if is_fs_native_batch_tool(&call.name) {
                    let tctx = ToolContext {
                        task_id,
                        agent_key: latest_snap.agent_key.as_deref(),
                        workspace_root: ws_root,
                        logs_root: if save_success_logs {
                            Some(&self.config.logs_root)
                        } else {
                            None
                        },
                        sandbox: effective_sandbox,
                        is_runtime_data_root,
                    };
                    execute_fs_native_batch_tool(&tctx, call)
                } else {
                    match plan_tool_sandbox_execution_with_canonical_repo(
                        ws_root,
                        ws_canon_str.clone(),
                        effective_sandbox,
                        None,
                        call,
                        pos,
                    ) {
                        Ok(ha_operators::subjects::s5_turn_verification::AdmittedToolExecution::ImmediateResult(res)) => res,
                        Ok(ha_operators::subjects::s5_turn_verification::AdmittedToolExecution::Execute {
                            action,
                            semantic_meta,
                        }) => {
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
                                        effective_sandbox,
                                        is_runtime_data_root,
                                        abort_rx,
                                    )
                                    .await;
                                if *abort_rx.borrow() {
                                    turn_ended = true;
                                }
                                res
                            } else {
                                let tctx = ToolContext {
                                    task_id,
                                    agent_key: latest_snap.agent_key.as_deref(),
                                    workspace_root: ws_root,
                                    logs_root: if save_success_logs {
                                        Some(&self.config.logs_root)
                                    } else {
                                        None
                                    },
                                    sandbox: effective_sandbox,
                                    is_runtime_data_root,
                                };
                                let admitted =
                                    ha_operators::subjects::s5_turn_verification::AdmittedToolExecution::Execute {
                                        action,
                                        semantic_meta,
                                    };
                                ha_operators::tool_ops::execute_admitted_tool_operator_with_cancel(
                                    &tctx,
                                    call,
                                    admitted,
                                    Some(abort_rx.clone()),
                                )
                                .await
                            }
                        }
                        Err(err) => ToolResult {
                            call_id: call.call_id.clone(),
                            name: call.name.clone(),
                            ok: false,
                            output: err,
                            semantic: None,
                        },
                    }
                };

                let elapsed_ms = t0.elapsed().as_millis() as u64;
                executed += 1;
                if let Some(ref sem) = tr.semantic {
                    if !sem.file_changes.is_empty() {
                        merge_bounded_turn_file_changes(&mut accum_file_changes, &sem.file_changes);
                        merge_bounded_turn_file_changes(
                            &mut new_vdag_file_changes,
                            &sem.file_changes,
                        );
                    }
                }
                if used_kernel_tool && !turn_ended {
                    if let Some(rebuilt) = self.store.rebuild_task_snapshot(task_id) {
                        self.cache_task_snapshot(task_id, rebuilt.clone());
                        latest_snap = rebuilt;
                    }
                }
                if !tr.ok {
                    failed += 1;
                    if fail_fast && !n.continue_on_error {
                        halted_by_error = true;
                    }
                }
                push_step_record(
                    &mut completed,
                    &mut ordered_steps,
                    VdagStepRecord::from_output(
                        n.id.clone(),
                        call.name.clone(),
                        tr.ok,
                        false,
                        elapsed_ms,
                        tr.output,
                    ),
                );
            }
        }

        let all_ok = failed == 0;
        let summary_str = format!(
            "vdag.exec: executed={executed}, skipped={skipped}, failed={failed}, turnEnded={turn_ended}"
        );
        let output = json!({
            "ok": all_ok,
            "executed": executed,
            "skipped": skipped,
            "failed": failed,
            "turnEnded": turn_ended,
            "steps": ordered_steps,
        })
        .to_string();
        let diff = new_vdag_file_changes.first().and_then(|fc| fc.diff.clone());

        VdagExecOutcome {
            result: ToolResult {
                call_id: outer_call.call_id.clone(),
                name: outer_call.name.clone(),
                ok: all_ok,
                output,
                semantic: Some(ToolSemantic {
                    category: if new_vdag_file_changes.is_empty() {
                        "control".to_string()
                    } else {
                        "write".to_string()
                    },
                    title: format!("微 DAG 流水线 ({executed} 步)"),
                    action: Some("vdag.exec".to_string()),
                    status: if all_ok {
                        "succeeded".to_string()
                    } else {
                        "failed".to_string()
                    },
                    summary: Some(summary_str),
                    diff,
                    file_changes: new_vdag_file_changes,
                    permission_blocked: false,
                    blocked_capability: None,
                    shell_tool: None,
                }),
            },
            turn_ended,
            steps_consumed: executed,
            transient_images,
        }
    }
}
