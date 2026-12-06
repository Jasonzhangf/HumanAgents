use crate::KernelRuntime;
use ha_config::{default_allowed_tools, role_system_prompt};
use ha_operators::checkpoint_op::{commit_checkpoint, CommitCheckpointInput};
use ha_operators::invoke_model_codec;
use ha_operators::retry_op::{run_with_retry, RetryError};
use ha_operators::task_ops::{task_acquire_lease_op, task_close_op};
use ha_operators::tool_ops::{
    core_tool_definitions_for_role, parse_shell_tool_call, run_tool_operator, ToolContext,
};
use ha_types::{
    CompressedCheckpoint, ConsoleAgentRole, FileChangeRecord, MessageRole, ModelEvent,
    ModelMessage, ModelRequest, ModelUsage, ToolCall, ToolDefinition, DEFAULT_CEO_AGENT_KEY,
};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::watch;

impl KernelRuntime {
    pub(crate) async fn run_task(self: &Arc<Self>, task_id: &str) {
        let (abort_tx, mut abort_rx) = watch::channel(false);
        let snap = {
            let mut st = self.write_state();
            st.abort_txs.insert(task_id.to_string(), abort_tx);
            match st.tasks.get(task_id).cloned() {
                Some(s) => s,
                None => return,
            }
        };

        let holder = snap
            .current_owner
            .clone()
            .filter(|o| o != "user")
            .or_else(|| snap.agent_key.clone())
            .unwrap_or_else(|| DEFAULT_CEO_AGENT_KEY.into());
        if let Ok(leased) =
            task_acquire_lease_op(&self.store, task_id, &holder, snap.owner_epoch, false)
        {
            self.write_state().tasks.insert(task_id.to_string(), leased);
        }
        let _ = self.store.append(&self.store.journal_path(task_id), "task.started", {
            let mut m = BTreeMap::new();
            m.insert("holder".into(), Value::String(holder.clone()));
            m
        });
        if let Some(r) = self.store.rebuild_task_snapshot(task_id) {
            self.write_state().tasks.insert(task_id.to_string(), r);
        }
        self.broadcast_update("task.started", json!({ "taskId": task_id }));

        let _ = self.store.ensure_hierarchical_checkpoint_index(
            task_id,
            0,
            self.config.context_window_tokens,
        );

        let ws_root = snap
            .workspace_cwd
            .as_ref()
            .map(PathBuf::from)
            .unwrap_or_else(|| self.config.agent_cwd.clone());

        let mut live_turn_out: Option<crate::LiveTurnContext> = None;
        if self.config.provider_mode == "fake" {
            if snap.directive.contains("[block]") {
                let _ = self.escalate_task_blocked(
                    task_id,
                    ha_types::ApprovalKind::Permission,
                    "需要权限审批：执行受限操作需上级或发起人批准",
                    &holder,
                );
            } else if snap.directive.contains("[ask]") {
                let _ = self.escalate_task_blocked(
                    task_id,
                    ha_types::ApprovalKind::Feedback,
                    "请确认输出格式",
                    &holder,
                );
            } else {
                if snap.directive.contains("[retry]") {
                    for attempt in 1..=2u64 {
                        let mut rm = BTreeMap::new();
                        rm.insert("attempt".into(), Value::from(attempt));
                        rm.insert("delayMs".into(), Value::from(10u64));
                        rm.insert("error".into(), Value::String("transient 429".into()));
                        let _ = self.store.append(&self.store.journal_path(task_id), "task.retry", rm);
                    }
                }
                let summary = format!("已完成指令：{}", snap.directive);
                let _ = commit_checkpoint(
                    &self.store,
                    task_id,
                    CommitCheckpointInput {
                        outcome: "succeeded".into(),
                        summary: summary.clone(),
                        turn_count: snap.turn_count + 1,
                        compressed: Some(CompressedCheckpoint {
                            summary: summary.clone(),
                            purpose: Some(snap.title.clone()),
                            process: Some(if snap.directive.contains("[retry]") {
                                "已自动退避重试 2 次并完成".into()
                            } else {
                                "rust-fake-provider".into()
                            }),
                            result: Some(summary.clone()),
                            key_facts: Vec::new(),
                            artifacts: Vec::new(),
                            file_changes: Vec::new(),
                        }),
                        recovery_state: None,
                    },
                );
                let _ = task_close_op(&self.store, task_id, "admin", &[], "succeeded", Some(&summary));
            }
        } else {
            let role = ConsoleAgentRole::from_agent_key(&holder);
            let allowed = snap
                .subagent_role
                .and_then(ha_config::read_only_subagent_tools)
                .unwrap_or_else(|| default_allowed_tools(role));
            let is_reviewer_subagent = snap.subagent_role == Some(ha_types::SubagentRole::Reviewer);
            let tools: Vec<ToolDefinition> = core_tool_definitions_for_role(role)
                .into_iter()
                .filter(|t| allowed.contains(&t.name.as_str()))
                // Standard Framework Flow: read-only independent Reviewer subagents return verdicts
                // directly to their parent via `turn.end` and NEVER receive approval/ask tools.
                .filter(|t| {
                    !is_reviewer_subagent
                        || !matches!(t.name.as_str(), "ask.agent" | "ask.user" | "permission.request")
                })
                .collect();

            let journal_entries = self.store.replay(&self.store.journal_path(task_id));
            let journal_len_at_start = journal_entries.len();
            let saved_ctx = self.take_live_turn_context(task_id);
            let can_resume_live = saved_ctx.as_ref().map(|ctx| {
                let est_tokens: usize = ctx
                    .messages
                    .iter()
                    .map(|m| m.content.chars().count() / 3 + 16)
                    .sum();
                let last_is_unpaired_call = ctx
                    .messages
                    .last()
                    .map(|m| m.role == MessageRole::Assistant && !m.tool_calls.is_empty())
                    .unwrap_or(false);
                !ctx.messages.is_empty()
                    && !last_is_unpaired_call
                    && ctx.holder == holder
                    && ctx.role == role
                    && ctx.workspace_cwd == snap.workspace_cwd
                    && snap.stage != Some(ha_types::TaskStage::Closed)
                    && !matches!(snap.status, ha_types::TaskStatus::Succeeded | ha_types::TaskStatus::Failed)
                    && est_tokens <= (self.config.context_window_tokens * 3) / 4
            }).unwrap_or(false);

            let (mut messages, journal_scan_start, resumed_live) = if can_resume_live {
                let ctx = saved_ctx.unwrap();
                let start_idx = ctx.seen_journal_len.min(journal_len_at_start);
                (ctx.messages, start_idx, true)
            } else {
                let mem_ctx = self.build_scoped_core_memory_prompt(role, snap.project_id.as_deref());
                let persona_user_ref = self.build_explicit_persona_and_user_prompt(role);
                let static_sys = ha_operators::context_op::assemble_static_system_prompt(
                    &role_system_prompt(role),
                    snap.workspace_cwd.as_deref(),
                );
                // Strictly order messages from most-static to most-dynamic (aligned with Codex/DSH/pi
                // KV-cache prefix discipline):
                //   0. Frozen static system prompt (global -> role -> project)
                //   1. Scoped curated core memory (CEO: global memory.md; Project: project memory.md)
                //   2. Persona & user profile (SOUL.md -> USER.md; ONLY for Ceo/Explicit, omitted if absent)
                //   3. Stable task directive (never prefixed with dynamic wall-clock timestamps)
                //   4. Append-only historical checkpoints (chronological, never rewrites earlier lines)
                //   5+. Dynamic tail: followup inputs, active provider notices, unread inbox, scope diagnosis
                let mut fresh = vec![ModelMessage {
                    role: MessageRole::System,
                    content: static_sys,
                    images: Vec::new(),
                    tool_calls: Vec::new(),
                    tool_call_id: None,
                }];
                if let Some(mem_ref) = ha_operators::context_op::build_memory_reference_message(&mem_ctx) {
                    fresh.push(ModelMessage {
                        role: MessageRole::User,
                        content: mem_ref,
                        images: Vec::new(),
                        tool_calls: Vec::new(),
                        tool_call_id: None,
                    });
                }
                if let Some(pu_ref) = persona_user_ref {
                    fresh.push(ModelMessage {
                        role: MessageRole::User,
                        content: pu_ref,
                        images: Vec::new(),
                        tool_calls: Vec::new(),
                        tool_call_id: None,
                    });
                }
                fresh.push(ModelMessage {
                    role: MessageRole::User,
                    content: snap.directive.clone(),
                    images: snap.images.clone(),
                    tool_calls: Vec::new(),
                    tool_call_id: None,
                });
                if let Some(ckpt_ref) =
                    ha_operators::context_op::build_checkpoints_reference_message(&snap.checkpoints)
                {
                    fresh.push(ModelMessage {
                        role: MessageRole::User,
                        content: ckpt_ref,
                        images: Vec::new(),
                        tool_calls: Vec::new(),
                        tool_call_id: None,
                    });
                }
                (fresh, 0, false)
            };
            // Inject subsequent `task.input` entries (e.g. human answers to `ask.user`,
            // approval resolutions, or coalesced Explicit/CEO messages) so resumed turns
            // ALWAYS see the user's latest decision and never re-ask an already-answered question.
            // When resuming an active (non-ended) turn, only append entries newly added since
            // `journal_scan_start` so the entire prior KV-cache prefix stays byte-identical.
            let mut followup_inputs: Vec<String> = Vec::new();
            let mut followup_images: Vec<ha_types::ImageAttachment> = Vec::new();
            let mut active_provider_notices: Vec<String> = Vec::new();
            for entry in &journal_entries[journal_scan_start..] {
                if entry.kind == "task.input" {
                    if let Some(txt) = entry.data.get("text").and_then(|v| v.as_str()) {
                        let t = txt.trim();
                        if !t.is_empty()
                            && t != snap.directive.trim()
                            && !t.starts_with("[Provider 失败闭合上报")
                        {
                            followup_inputs.push(format!("[最新回复/输入 @ {}]\n{}", entry.ts, t));
                        }
                    }
                    if let Some(imgs_val) = entry.data.get("images") {
                        if let Ok(imgs) = serde_json::from_value::<Vec<ha_types::ImageAttachment>>(
                            imgs_val.clone(),
                        ) {
                            followup_images.extend(imgs);
                        }
                    }
                } else if entry.kind == "provider.escalation" {
                    let child_tid = entry
                        .data
                        .get("childTaskId")
                        .and_then(|v| v.as_str())
                        .unwrap_or("");
                    let still_failed = if child_tid.is_empty() {
                        false
                    } else {
                        self.get_task(child_tid)
                            .map(|p| {
                                !p.snapshot.archived
                                    && p.snapshot.status == ha_types::TaskStatus::Failed
                                    && p.snapshot.stage != Some(ha_types::TaskStage::Closed)
                            })
                            .unwrap_or(false)
                    };
                    if still_failed {
                        if let Some(txt) = entry.data.get("text").and_then(|v| v.as_str()) {
                            active_provider_notices.push(txt.trim().to_string());
                        }
                    }
                }
            }
            if !followup_inputs.is_empty() {
                let tail_start = followup_inputs.len().saturating_sub(8);
                let recent_inputs = followup_inputs[tail_start..].join("\n\n");
                messages.push(ModelMessage {
                    role: MessageRole::User,
                    content: format!(
                        "<latest-user-decisions count=\"{}\">\n以下是用户或派发方对你上一轮提问/审批的最新明确回复与补充指令。你必须严格按最新回复立即推进执行或派发，严禁重复提出用户已经拍板的问题：\n\n{}\n</latest-user-decisions>",
                        followup_inputs.len() - tail_start,
                        recent_inputs
                    ),
                    images: followup_images,
                    tool_calls: Vec::new(),
                    tool_call_id: None,
                });
            }
            if !active_provider_notices.is_empty() {
                messages.push(ModelMessage {
                    role: MessageRole::User,
                    content: format!(
                        "<runtime-provider-notice count=\"{}\">\n以下为尚未收口的子任务 Provider 故障控制信号（不属于会话上下文；关闭或重派子任务后将自动清除）：\n\n{}\n</runtime-provider-notice>",
                        active_provider_notices.len(),
                        active_provider_notices.join("\n\n")
                    ),
                    images: Vec::new(),
                    tool_calls: Vec::new(),
                    tool_call_id: None,
                });
            }
            let unread_inbox = self.read_agent_inbox_unread(&holder, false);
            if !unread_inbox.is_empty() {
                let inbox_lines: Vec<String> = unread_inbox
                    .iter()
                    .take(12)
                    .map(|e| {
                        let d = e.get("data").unwrap_or(e);
                        let from = d.get("from").and_then(|v| v.as_str()).unwrap_or("unknown");
                        let subj = d.get("subject").and_then(|v| v.as_str()).unwrap_or("");
                        let body = d.get("body").and_then(|v| v.as_str()).unwrap_or("");
                        format!("- [来自 {from} · {subj}] {}", body.chars().take(300).collect::<String>())
                    })
                    .collect();
                messages.push(ModelMessage {
                    role: MessageRole::User,
                    content: format!(
                        "<unread-inbox count=\"{}\">\n{}\n</unread-inbox>",
                        unread_inbox.len(),
                        inbox_lines.join("\n")
                    ),
                    images: Vec::new(),
                    tool_calls: Vec::new(),
                    tool_call_id: None,
                });
            }
            if !resumed_live && matches!(role, ConsoleAgentRole::Ceo | ConsoleAgentRole::Explicit) {
                let diag = self.diagnose_project_scope(snap.project_id.as_deref());
                if !diag.anomalies.is_empty()
                    || (snap.turn_count > 0 && !diag.prioritized_runnable.is_empty())
                {
                    let anom_lines: Vec<String> = diag
                        .anomalies
                        .iter()
                        .take(10)
                        .map(|a| {
                            format!(
                                "- [{}] {} ({:?}): {} -> {}",
                                a.kind, a.task_id, a.status, a.reason, a.recommended_action
                            )
                        })
                        .collect();
                    let run_lines: Vec<String> = diag
                        .prioritized_runnable
                        .iter()
                        .take(8)
                        .enumerate()
                        .map(|(i, r)| {
                            format!(
                                "{}. {} ({:?}, bottleneck={}): {}",
                                i + 1,
                                r.task_id,
                                r.status,
                                r.bottleneck_score,
                                r.title
                            )
                        })
                        .collect();
                    messages.push(ModelMessage {
                        role: MessageRole::User,
                        content: format!(
                            "<manager-scope-diagnosis anomalies=\"{}\" runnable=\"{}\" availableSlots=\"{}\">\n\
                            启动/恢复推理四步自检快照（请先定位状态、修复异常、再按优先级并发推进）：\n\
                            [状态统计] total={} running={} queued={} ready_for_review={} waiting={} blocked={} stopped={} failed={}\n\
                            [异常任务]\n{}\n\
                            [待执行任务排序]\n{}\n\
                            [建议并发批次] {}\n\
                            </manager-scope-diagnosis>",
                            diag.anomalies.len(),
                            diag.prioritized_runnable.len(),
                            diag.available_slots,
                            diag.state_counts.total,
                            diag.state_counts.running,
                            diag.state_counts.queued,
                            diag.state_counts.ready_for_review,
                            diag.state_counts.waiting,
                            diag.state_counts.blocked,
                            diag.state_counts.stopped,
                            diag.state_counts.failed,
                            if anom_lines.is_empty() { "无".to_string() } else { anom_lines.join("\n") },
                            if run_lines.is_empty() { "无".to_string() } else { run_lines.join("\n") },
                            if diag.concurrent_batch_ids.is_empty() {
                                "无".to_string()
                            } else {
                                diag.concurrent_batch_ids.join(", ")
                            },
                        ),
                        images: Vec::new(),
                        tool_calls: Vec::new(),
                        tool_call_id: None,
                    });
                }
            }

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
                let _ = self
                    .store
                    .append(&self.store.journal_path(task_id), "task.retry", bm);
                let aborted_during_backoff = tokio::select! {
                    biased;
                    _ = abort_rx.changed() => *abort_rx.borrow(),
                    _ = tokio::time::sleep(wait_dur) => false,
                };
                if aborted_during_backoff {
                    if let Some(rebuilt) = self.store.rebuild_task_snapshot(task_id) {
                        self.write_state().tasks.insert(task_id.to_string(), rebuilt);
                    }
                    {
                        let mut st = self.write_state();
                        st.active.remove(task_id);
                        st.abort_txs.remove(task_id);
                    }
                    self.broadcast_update("task.updated", json!({ "taskId": task_id }));
                    return;
                }
            }

            let is_ceo_emergency_pool =
                ha_types::ConsoleAgentRole::from_agent_key(&holder) == ha_types::ConsoleAgentRole::Ceo;
            let mut used_failover = false;
            let mut tried_providers: std::collections::HashSet<String> = std::collections::HashSet::new();
            let endpoint_opt = match self.resolve_live_endpoint_with_meta_for_task(&snap).await {
                Ok(ep_meta) => {
                    if self.is_provider_circuit_open(&ep_meta.1) {
                        tried_providers.insert(ep_meta.1.clone());
                        let exclude: Vec<String> = tried_providers.iter().cloned().collect();
                        if let Ok(Some(fb_meta)) = self
                            .resolve_next_healthy_fallback_endpoint(&snap, &exclude)
                            .await
                        {
                            used_failover = true;
                            tried_providers.insert(fb_meta.1.clone());
                            self.record_provider_failover_event(&ep_meta.1);
                            let mut fm = BTreeMap::new();
                            fm.insert("reason".into(), Value::String("circuit_open_preflight".into()));
                            fm.insert("fromProvider".into(), Value::String(ep_meta.1.clone()));
                            fm.insert("fallbackProvider".into(), Value::String(fb_meta.1.clone()));
                            fm.insert("fallbackModel".into(), Value::String(fb_meta.0.model.clone()));
                            let _ = self
                                .store
                                .append(&self.store.journal_path(task_id), "provider.failover", fm);
                            Some(fb_meta)
                        } else {
                            Some(ep_meta)
                        }
                    } else {
                        tried_providers.insert(ep_meta.1.clone());
                        Some(ep_meta)
                    }
                }
                Err(err_msg) => {
                    if let Ok(Some(fb_meta)) = self
                        .resolve_next_fallback_endpoint_with_meta_for_task(&snap, &mut tried_providers)
                        .await
                    {
                        used_failover = true;
                        tried_providers.insert(fb_meta.1.clone());
                        let mut fm = BTreeMap::new();
                        fm.insert("reason".into(), Value::String(err_msg));
                        fm.insert("fallbackProvider".into(), Value::String(fb_meta.1.clone()));
                        fm.insert("fallbackModel".into(), Value::String(fb_meta.0.model.clone()));
                        let _ = self
                            .store
                            .append(&self.store.journal_path(task_id), "provider.failover", fm);
                        Some(fb_meta)
                    } else {
                        let fail_summary = format!("任务「{}」因 Provider 解析失败而终止：{err_msg}", snap.title);
                        self.escalate_terminal_task_failure(
                            task_id,
                            &snap,
                            &holder,
                            snap.provider_id.as_deref().unwrap_or("default"),
                            "no-key",
                            "",
                            "provider.resolve_failed",
                            &fail_summary,
                            &[],
                            &tried_providers,
                            None,
                        );
                        None
                    }
                }
            };
            let Some((mut endpoint, mut resolved_provider_id, mut resolved_key_id)) = endpoint_opt else {
                // Fall through to unified post-turn snapshot rebuild and active-lease cleanup below.
                if let Some(rebuilt) = self.store.rebuild_task_snapshot(task_id) {
                    self.write_state().tasks.insert(task_id.to_string(), rebuilt);
                }
                {
                    let mut st = self.write_state();
                    st.active.remove(task_id);
                    st.abort_txs.remove(task_id);
                }
                self.broadcast_update("task.updated", json!({ "taskId": task_id }));
                return;
            };

            let cache_key = Some(ha_operators::context_op::build_prompt_cache_key(
                snap.project_id.as_deref(),
                role,
                snap.subagent_role,
                "turn",
            ));
            let session_id = Some(format!("ha-task-{task_id}"));
            let debug_path = self.agent_debug_trace_path(&holder);
            let mut turn_file_changes: Vec<FileChangeRecord> = Vec::new();
            let mut turn_tool_trace: Vec<String> = Vec::new();
            let mut step_index: usize = 0;
            let mut last_clock_at = std::time::Instant::now();
            let mut empty_nudge_count: u8 = 0;
            let mut authority_nudge_count: u8 = 0;
            let mut live_compactions: u8 = 0;
            let mut last_failed_tool: Option<String> = None;
            let mut consecutive_tool_failures: u8 = 0;

            loop {
                if *abort_rx.borrow() {
                    break;
                }
                // Managed AGY CLI Execution Branch (`base_url = "agy://<prompt_mode>?effort=<effort>"`):
                // Spawns a fresh AGY process per Live Run so HumanAgent owns Checkpoint + Summary compression.
                if let Some((agy_prompt_mode, agy_effort)) =
                    crate::agy_backend::parse_agy_endpoint_marker(&endpoint.base_url)
                {
                    let custom_prompt_opt = {
                        let st = self.state.read().unwrap_or_else(|e| e.into_inner());
                        st.provider_pool
                            .get(&resolved_provider_id)
                            .and_then(|e| e.custom_system_prompt.clone())
                            .map(|s| s.trim().to_string())
                            .filter(|s| !s.is_empty())
                    };
                    let mut agy_sys = messages
                        .iter()
                        .filter(|m| m.role == MessageRole::System)
                        .map(|m| m.content.as_str())
                        .collect::<Vec<_>>()
                        .join("\n\n");
                    let mut agy_user = messages
                        .iter()
                        .filter(|m| m.role != MessageRole::System)
                        .map(|m| m.content.as_str())
                        .collect::<Vec<_>>()
                        .join("\n\n");
                    if let Some(ref csp) = custom_prompt_opt {
                        if agy_prompt_mode == "native" {
                            agy_user = format!("[深度客制化提示词]\n{csp}\n\n{agy_user}");
                        } else if agy_sys.is_empty() {
                            agy_sys = format!("[深度客制化提示词]\n{csp}");
                        } else {
                            agy_sys = format!("{agy_sys}\n\n[深度客制化提示词]\n{csp}");
                        }
                    }
                    let agy_exec_res = ha_operators::retry_op::run_with_retry_cancelable(
                        10,
                        1_500,
                        Some(abort_rx.clone()),
                        |_attempt| {
                            let rt = Arc::clone(self);
                            let tid = task_id.to_string();
                            let snap_c = snap.clone();
                            let holder_c = holder.clone();
                            let model_c = endpoint.model.clone();
                            let pm_c = agy_prompt_mode.clone();
                            let eff_c = agy_effort.clone();
                            let sys_c = agy_sys.clone();
                            let usr_c = agy_user.clone();
                            let mut rx_c = abort_rx.clone();
                            async move {
                                rt.run_agy_turn(
                                    &tid,
                                    &snap_c,
                                    &holder_c,
                                    &model_c,
                                    &pm_c,
                                    eff_c.as_deref(),
                                    &sys_c,
                                    &usr_c,
                                    &mut rx_c,
                                )
                                .await
                                .map_err(|err| {
                                    crate::agy_backend::classify_agy_error(&err, *rx_c.borrow())
                                })
                            }
                        },
                        |attempt, delay_ms, err| {
                            let mut rm = BTreeMap::new();
                            rm.insert("backend".into(), Value::String("agy".into()));
                            rm.insert("model".into(), Value::String(endpoint.model.clone()));
                            rm.insert("attempt".into(), Value::from(attempt as u64));
                            rm.insert("maxRetries".into(), Value::from(10u64));
                            rm.insert("delayMs".into(), Value::from(delay_ms));
                            rm.insert("code".into(), Value::String(err.code.clone()));
                            rm.insert("error".into(), Value::String(err.message.clone()));
                            let _ = self.store.append(
                                &self.store.journal_path(task_id),
                                "provider.retry",
                                rm,
                            );
                            self.broadcast_update(
                                "task.updated",
                                json!({ "taskId": task_id, "retryAttempt": attempt }),
                            );
                        },
                    )
                    .await;
                    match agy_exec_res {
                        Ok(agy_out) => {
                            if !agy_out.file_changes.is_empty() {
                                turn_file_changes.extend(agy_out.file_changes.clone());
                            }
                            let now_utc = chrono::Utc::now();
                            let (agy_agent_cat, agy_work_role) =
                                crate::stats::classify_task_agent_and_role(&holder, &snap);
                            let agy_project_id =
                                ha_types::project_id_from_agent_key(&holder).to_string();
                            self.record_model_usage(&ha_operators::stats_op::UsageLedgerRecord {
                                ts: now_utc.to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
                                ts_ms: now_utc.timestamp_millis(),
                                provider_id: resolved_provider_id.clone(),
                                key_id: "agy-cli".to_string(),
                                model: agy_out.effective_model.clone(),
                                project_id: agy_project_id,
                                agent_key: holder.clone(),
                                agent_category: agy_agent_cat.to_string(),
                                work_role: agy_work_role.to_string(),
                                task_id: Some(task_id.to_string()),
                                ok: true,
                                error_code: None,
                                input_tokens: agy_out.usage.input_tokens,
                                output_tokens: agy_out.usage.output_tokens,
                                cached_input_tokens: agy_out.usage.cached_input_tokens,
                                total_tokens: agy_out.usage.total_tokens,
                                latency_ms: agy_out.latency_ms,
                            });
                            let latest_snap = self
                                .store
                                .rebuild_task_snapshot(task_id)
                                .unwrap_or_else(|| snap.clone());
                            let has_live_children = self
                                .read_state()
                                .tasks
                                .values()
                                .any(|t| t.parent_task_id.as_deref() == Some(task_id) && t.status.is_live());
                            if crate::agy_backend::should_auto_close_after_agy_turn(
                                &latest_snap,
                                &holder,
                                has_live_children,
                            ) {
                                let is_sub_or_implicit = latest_snap.parent_task_id.is_some()
                                    || ConsoleAgentRole::from_agent_key(&holder) == ConsoleAgentRole::Implicit;
                                if is_sub_or_implicit {
                                    let _ = self.return_ownership_to_creator(
                                        task_id,
                                        &latest_snap,
                                        &holder,
                                        "succeeded",
                                        None,
                                        &agy_out.response_text,
                                    );
                                } else {
                                    self.ensure_terminal_checkpoint_and_summary(
                                        task_id,
                                        "succeeded",
                                        Some(&agy_out.response_text),
                                        &format!("AGY ({agy_prompt_mode}) 单轮执行完成并收口"),
                                        &turn_file_changes,
                                    );
                                    let _ = ha_operators::task_ops::task_close_op(
                                        &self.store,
                                        task_id,
                                        &holder,
                                        &[],
                                        "succeeded",
                                        Some(&agy_out.response_text),
                                    );
                                }
                            }
                            break;
                        }
                        Err(e) => {
                            if *abort_rx.borrow() || e.code == "task.aborted" {
                                break;
                            }
                            self.record_provider_outcome(
                                &resolved_provider_id,
                                false,
                                0,
                                Some(&endpoint.model),
                                Some(&e.to_string()),
                            );
                            let exclude: Vec<String> = tried_providers.iter().cloned().collect();
                            if let Ok(Some((fb_ep, fb_pid, fb_key))) = self
                                .resolve_next_healthy_fallback_endpoint(&snap, &exclude)
                                .await
                            {
                                if tried_providers.insert(fb_pid.clone()) {
                                    used_failover = true;
                                    self.record_provider_failover_event(&resolved_provider_id);
                                    let mut fm = BTreeMap::new();
                                    fm.insert("fromProvider".into(), Value::String(resolved_provider_id.clone()));
                                    fm.insert("fromModel".into(), Value::String(endpoint.model.clone()));
                                    fm.insert("toProvider".into(), Value::String(fb_pid.clone()));
                                    fm.insert("toModel".into(), Value::String(fb_ep.model.clone()));
                                    fm.insert("error".into(), Value::String(e.to_string()));
                                    let _ = self
                                        .store
                                        .append(&self.store.journal_path(task_id), "provider.failover", fm);
                                    endpoint = fb_ep;
                                    resolved_provider_id = fb_pid;
                                    resolved_key_id = fb_key;
                                    continue;
                                }
                            }
                            let err_summary = format!("AGY 执行失败（model={}）：{e}", endpoint.model);
                            self.escalate_terminal_task_failure(
                                task_id,
                                &snap,
                                &holder,
                                &resolved_provider_id,
                                &resolved_key_id,
                                &endpoint.model,
                                "agy.exec_failed",
                                &err_summary,
                                &turn_file_changes,
                                &tried_providers,
                                Some(json!({ "backend": "agy", "directive": snap.directive.chars().take(600).collect::<String>() })),
                            );
                            break;
                        }
                    }
                }
                step_index += 1;
                const MAX_TURN_STEPS: usize = 80;
                if step_index > MAX_TURN_STEPS {
                    let loop_err = format!(
                        "任务「{}」单轮步数已达到安全熔断上限（{} 步），为防止死循环已自动终止并上报派发方。",
                        snap.title, MAX_TURN_STEPS
                    );
                    self.escalate_terminal_task_failure(
                        task_id,
                        &snap,
                        &holder,
                        &resolved_provider_id,
                        &resolved_key_id,
                        &endpoint.model,
                        "runtime.max_steps_exceeded",
                        &loop_err,
                        &turn_file_changes,
                        &tried_providers,
                        None,
                    );
                    break;
                }
                if step_index > 1 && last_clock_at.elapsed().as_secs() >= 600 {
                    let step_iso = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
                    let anchor = ha_operators::context_op::build_step_clock_anchor(
                        snap.turn_count + 1,
                        step_index,
                        &step_iso,
                        Some(last_clock_at.elapsed().as_secs()),
                    );
                    messages.push(ModelMessage {
                        role: MessageRole::User,
                        content: anchor,
                        images: Vec::new(),
                        tool_calls: Vec::new(),
                        tool_call_id: None,
                    });
                    last_clock_at = std::time::Instant::now();
                }

                // Live-Turn Mid-Execution Compaction (>75% window): preserve frozen system prefix,
                // latest user directive, completed task summaries, and last 2 recent messages.
                let est_tokens: usize = messages.iter().map(|m| m.content.chars().count() / 3 + 16).sum();
                if est_tokens > (self.config.context_window_tokens * 3) / 4
                    && messages.len() > 6
                    && live_compactions < 3
                {
                    let compact_instr = ha_operators::context_op::build_live_turn_compaction_instruction(
                        &snap.directive,
                        &snap.checkpoints,
                    );
                    let mut compact_msgs = messages.clone();
                    compact_msgs.push(ModelMessage {
                        role: MessageRole::User,
                        content: compact_instr,
                        images: Vec::new(),
                        tool_calls: Vec::new(),
                        tool_call_id: None,
                    });
                    let compact_req = ModelRequest {
                        endpoint: endpoint.clone(),
                        messages: compact_msgs,
                        tools: tools.clone(),
                        stream: false,
                        cache_key: cache_key.clone(),
                        session_id: session_id.clone(),
                    };
                    let c_client = self.client.clone();
                    let compacted_text = run_with_retry(
                        2,
                        2_000,
                        |_| {
                            let c = c_client.clone();
                            let r = compact_req.clone();
                            async move {
                                let mut txt = String::new();
                                let mut err_opt: Option<RetryError> = None;
                                invoke_model_codec(&c, &r, |evt| match evt {
                                    ModelEvent::Completed { text: t, .. } => txt = t,
                                    ModelEvent::Error { code, message, retryable } => {
                                        err_opt = Some(RetryError { code, message, retryable });
                                    }
                                    _ => {}
                                })
                                .await;
                                if let Some(e) = err_opt {
                                    Err(e)
                                } else {
                                    Ok(txt)
                                }
                            }
                        },
                        |_, _, _| {},
                    )
                    .await
                    .unwrap_or_default();
                    if !compacted_text.trim().is_empty() {
                        live_compactions += 1;
                        let sys_msg = messages[0].clone();
                        let tail_keep: Vec<ModelMessage> = messages
                            .iter()
                            .rev()
                            .take(2)
                            .cloned()
                            .collect::<Vec<_>>()
                            .into_iter()
                            .rev()
                            .collect();
                        messages = vec![
                            sys_msg,
                            ModelMessage {
                                role: MessageRole::User,
                                content: format!(
                                    "<live-turn-compaction>\n{}\n</live-turn-compaction>\n\n请直接基于以上轮内压缩交接与用户最新指令继续执行，不要重复已完成步骤。",
                                    compacted_text.trim()
                                ),
                                images: Vec::new(),
                                tool_calls: Vec::new(),
                                tool_call_id: None,
                            },
                        ];
                        messages.extend(tail_keep);
                        let mut cm = BTreeMap::new();
                        cm.insert("estimatedTokensBefore".into(), Value::from(est_tokens as u64));
                        cm.insert("compactionCount".into(), Value::from(live_compactions as u64));
                        let _ = self.store.append(&self.store.journal_path(task_id), "turn.compacted", cm);
                    }
                }
                let req = ModelRequest {
                    endpoint: endpoint.clone(),
                    messages: messages.clone(),
                    tools: tools.clone(),
                    stream: true,
                    cache_key: cache_key.clone(),
                    session_id: session_id.clone(),
                };
                let client = self.client.clone();
                // Non-retryable errors (e.g. 400/401/403) halt immediately in `run_with_retry` and trigger
                // instant backup-provider failover. For transient errors (429/502/503/504), retry primary
                // up to 3 times before failing over to backup; once on backup (or no backup), retry up to 10 times.
                let transient_retry_limit = if !used_failover { 3 } else { 10 };
                let retry_fut = run_with_retry(
                    transient_retry_limit,
                    2_000,
                    |_| {
                        let c = client.clone();
                        let r = req.clone();
                        async move {
                            let attempt_started = std::time::Instant::now();
                            let mut first_token_ms: Option<u64> = None;
                            let mut text = String::new();
                            let mut calls: Vec<ToolCall> = Vec::new();
                            let mut usage: Option<ModelUsage> = None;
                            let mut err_opt: Option<RetryError> = None;
                            invoke_model_codec(&c, &r, |evt| match evt {
                                ModelEvent::FirstToken
                                | ModelEvent::TextDelta { .. }
                                | ModelEvent::ToolCall { .. } => {
                                    if first_token_ms.is_none() {
                                        first_token_ms = Some(attempt_started.elapsed().as_millis() as u64);
                                    }
                                }
                                ModelEvent::Completed {
                                    text: t,
                                    tool_calls,
                                    usage: u,
                                } => {
                                    if first_token_ms.is_none() {
                                        first_token_ms = Some(attempt_started.elapsed().as_millis() as u64);
                                    }
                                    text = t;
                                    calls = tool_calls;
                                    usage = u;
                                }
                                ModelEvent::Error {
                                    code,
                                    message,
                                    retryable,
                                } => {
                                    err_opt = Some(RetryError {
                                        code,
                                        message,
                                        retryable,
                                    });
                                }
                            })
                            .await;
                            let attempt_duration_ms = attempt_started.elapsed().as_millis() as u64;
                            if let Some(e) = err_opt {
                                Err(e)
                            } else {
                                Ok((text, calls, usage, attempt_duration_ms, first_token_ms))
                            }
                        }
                    },
                    |attempt, delay_ms, err| {
                        let mut rm = BTreeMap::new();
                        rm.insert("attempt".into(), Value::from(attempt as u64));
                        rm.insert("delayMs".into(), Value::from(delay_ms));
                        rm.insert("error".into(), Value::String(err.message.clone()));
                        let _ = self.store.append(&self.store.journal_path(task_id), "task.retry", rm);
                    },
                );
                let call_started = std::time::Instant::now();
                let res = tokio::select! {
                    _ = abort_rx.changed() => {
                        if *abort_rx.borrow() {
                            break;
                        }
                        continue;
                    }
                    r = retry_fut => r,
                };
                let call_latency_ms = call_started.elapsed().as_millis() as u64;
                let (stat_agent_cat, stat_work_role) =
                    crate::stats::classify_task_agent_and_role(&holder, &snap);
                let stat_project_id = ha_types::project_id_from_agent_key(&holder).to_string();

                match res {
                    Ok((text, tool_calls, usage, model_duration_ms, first_token_ms)) => {
                        self.clear_task_error_backoff(task_id);
                        let now_utc = chrono::Utc::now();
                        let u_in = usage.as_ref().and_then(|u| u.input_tokens).unwrap_or(0);
                        let u_out = usage.as_ref().and_then(|u| u.output_tokens).unwrap_or(0);
                        let u_cached = usage.as_ref().and_then(|u| u.cached_input_tokens).unwrap_or(0);
                        let u_tot = usage.as_ref().and_then(|u| u.total_tokens).unwrap_or(u_in + u_out);
                        let round_model_timing = ha_operators::stats_op::compute_round_model_timing(
                            &endpoint.model,
                            &text,
                            &tool_calls,
                            usage.as_ref(),
                            model_duration_ms,
                            first_token_ms,
                        );
                        self.record_model_usage(&ha_operators::stats_op::UsageLedgerRecord {
                            ts: now_utc.to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
                            ts_ms: now_utc.timestamp_millis(),
                            provider_id: resolved_provider_id.clone(),
                            key_id: resolved_key_id.clone(),
                            model: endpoint.model.clone(),
                            project_id: stat_project_id.clone(),
                            agent_key: holder.clone(),
                            agent_category: stat_agent_cat.to_string(),
                            work_role: stat_work_role.to_string(),
                            task_id: Some(task_id.to_string()),
                            ok: true,
                            error_code: None,
                            input_tokens: u_in,
                            output_tokens: u_out,
                            cached_input_tokens: u_cached,
                            total_tokens: u_tot,
                            latency_ms: call_latency_ms,
                        });
                        if self.save_success_logs_enabled() {
                            let req_id = self.next_hierarchical_request_id(
                                &holder,
                                snap.ticket_id.as_deref().or(Some(task_id)),
                            );
                            let cache_hit = usage.as_ref().and_then(|u| {
                                match (u.input_tokens, u.cached_input_tokens) {
                                    (Some(i), Some(c)) if i > 0 => {
                                        Some(((c as f64 / i as f64) * 1000.0).round() / 10.0)
                                    }
                                    _ => None,
                                }
                            });
                            let mut dbg_data = BTreeMap::new();
                            dbg_data.insert("requestId".into(), Value::String(req_id));
                            dbg_data.insert("taskId".into(), Value::String(task_id.to_string()));
                            dbg_data.insert("agentKey".into(), Value::String(holder.clone()));
                            dbg_data.insert("phase".into(), Value::String("execution".into()));
                            dbg_data.insert("model".into(), Value::String(endpoint.model.clone()));
                            dbg_data.insert(
                                "request".into(),
                                json!({ "messages": messages, "tools": tools }),
                            );
                            dbg_data.insert(
                                "response".into(),
                                json!({ "text": text, "toolCalls": tool_calls, "usage": usage, "cacheHitRate": cache_hit, "timing": round_model_timing }),
                            );
                            let _ = self.store.append(&debug_path, "debug.exchange", dbg_data);
                        }

                        if !text.is_empty() {
                            let mut tm = BTreeMap::new();
                            tm.insert("text".into(), Value::String(text.clone()));
                            tm.insert("modelTiming".into(), round_model_timing.clone());
                            let _ = self
                                .store
                                .append(&self.store.journal_path(task_id), "model.text", tm);
                        }

                        if tool_calls.is_empty() && text.trim().is_empty() {
                            const MAX_EMPTY_RETRIES: u8 = 5;
                            // If primary provider repeatedly returns empty responses (>=2), immediately fail over
                            // to the backup provider instead of wasting retries on a broken primary.
                            if empty_nudge_count >= 2 && (!used_failover || (is_ceo_emergency_pool && tried_providers.len() < 16)) {
                                if let Ok(Some((fb_ep, fb_pid, fb_key))) = self
                                    .resolve_next_fallback_endpoint_with_meta_for_task(
                                        &snap,
                                        &mut tried_providers,
                                    )
                                    .await
                                {
                                    if tried_providers.insert(fb_pid.clone()) {
                                        used_failover = true;
                                        empty_nudge_count = 0;
                                        let mut fm = BTreeMap::new();
                                        fm.insert("fromProvider".into(), Value::String(resolved_provider_id.clone()));
                                        fm.insert("fromModel".into(), Value::String(endpoint.model.clone()));
                                        fm.insert("toProvider".into(), Value::String(fb_pid.clone()));
                                        fm.insert("toModel".into(), Value::String(fb_ep.model.clone()));
                                        fm.insert("error".into(), Value::String("consecutive_empty_responses".into()));
                                        let _ = self
                                            .store
                                            .append(&self.store.journal_path(task_id), "provider.failover", fm);
                                        endpoint = fb_ep;
                                        resolved_provider_id = fb_pid;
                                        resolved_key_id = fb_key;
                                        continue;
                                    }
                                }
                            }
                            if empty_nudge_count < MAX_EMPTY_RETRIES {
                                empty_nudge_count += 1;
                                let delay_secs = match empty_nudge_count {
                                    1 => 1,
                                    2 => 2,
                                    3 => 4,
                                    4 => 6,
                                    _ => 8,
                                };
                                let mut rm = BTreeMap::new();
                                rm.insert("attempt".into(), Value::from(empty_nudge_count as u64));
                                rm.insert("delaySecs".into(), Value::from(delay_secs));
                                rm.insert("reason".into(), Value::String("upstream_empty_response".into()));
                                let _ = self.store.append(
                                    &self.store.journal_path(task_id),
                                    "task.empty_response_retry",
                                    rm,
                                );
                                tokio::select! {
                                    _ = abort_rx.changed() => {
                                        if *abort_rx.borrow() {
                                            break;
                                        }
                                    }
                                    _ = tokio::time::sleep(std::time::Duration::from_secs(delay_secs)) => {}
                                }
                                // Do NOT push an empty assistant message into `messages`, as empty assistant turns
                                // cause upstream models to keep repeating empty responses.
                                if empty_nudge_count == 1 || empty_nudge_count == 3 {
                                    let nudge_text = "你上一轮返回了空响应（无正文且无工具调用），严禁在未完成目标时静默停止。请立即继续调用工具完成本轮任务，或调用 turn.end / task.close / ask.user 合法收口。".to_string();
                                    messages.push(ModelMessage {
                                        role: MessageRole::User,
                                        content: nudge_text,
                                        images: Vec::new(),
                                        tool_calls: Vec::new(),
                                        tool_call_id: None,
                                    });
                                }
                                continue;
                            }
                            let empty_err = format!(
                                "上游模型连续 {} 次返回空响应（无正文且无工具调用），任务未完成且拒绝伪装成功收口（已执行 {} 次工具调用）。",
                                MAX_EMPTY_RETRIES,
                                turn_tool_trace.len()
                            );
                            self.escalate_terminal_task_failure(
                                task_id,
                                &snap,
                                &holder,
                                &resolved_provider_id,
                                &resolved_key_id,
                                &endpoint.model,
                                "UPSTREAM_EMPTY_RESPONSE",
                                &empty_err,
                                &turn_file_changes,
                                &tried_providers,
                                Some(json!({
                                    "messageCount": messages.len(),
                                    "toolNames": tools.iter().map(|t| t.name.clone()).collect::<Vec<_>>(),
                                    "stepIndex": step_index,
                                })),
                            );
                            break;
                        }
                        // Keep live-turn `messages` strictly append-only (matching DSH's KV-cache
                        // discipline): do not mutate or prune earlier messages mid-turn.
                        messages.push(ModelMessage {
                            role: MessageRole::Assistant,
                            content: text.clone(),
                            images: Vec::new(),
                            tool_calls: tool_calls.clone(),
                            tool_call_id: None,
                        });
                        if tool_calls.is_empty() {
                            let has_agent_creator = snap
                                .creator_id
                                .as_deref()
                                .map(|c| !c.trim().is_empty() && c != holder && c != "user")
                                .unwrap_or(false);
                            let is_already_closed = self
                                .get_task(task_id)
                                .map(|t| t.snapshot.stage == Some(ha_types::TaskStage::Closed))
                                .unwrap_or(false);
                            let is_non_explicit_worker = matches!(
                                ConsoleAgentRole::from_agent_key(&holder),
                                ConsoleAgentRole::Implicit
                            );
                            // Strict No-Wait / No-Silent-Stop Law for Non-Explicit Agents (Implicit & Sub-Agents):
                            // They may ONLY pause inference when they have an active anchor guaranteed to wake them:
                            // either in-flight delegated children (`has_inflight_delegations`) OR an active built-in
                            // timer (`has_pending_timer`). Otherwise every turn MUST pass work down or report upward.
                            if is_non_explicit_worker
                                && !is_already_closed
                                && !self.has_inflight_delegations(task_id)
                                && !self.has_pending_timer(task_id)
                            {
                                if authority_nudge_count < 2 {
                                    authority_nudge_count += 1;
                                    let nudge_text = "严禁静默停机或原地等待：非显式 Agent / Sub-Agent 遇到任何情况只能「往下传」或「往上传」，不能纯文本停下来！请立即调用合同工具：1) 继续拆派子单用 task.create；2) 已完成用 turn.end(outcome=\"succeeded\", summary=\"<必填结果与证据>\") 交还派发者；3) 遇阻塞/需补充信息用 ask.agent(question=\"<阻塞原因与需补充信息>\") 或 permission.request(reason=\"<阻塞原因>\") 向上游派发者提交问题报告。".to_string();
                                    messages.push(ModelMessage {
                                        role: MessageRole::User,
                                        content: nudge_text,
                                        images: Vec::new(),
                                        tool_calls: Vec::new(),
                                        tool_call_id: None,
                                    });
                                    continue;
                                }
                                let issue_report = if !text.trim().is_empty() {
                                    format!(
                                        "执行方未调用停机合同工具已强制上报派发者处理：{}",
                                        text.trim()
                                    )
                                } else {
                                    "执行方未调用停机合同工具且无输出，已强制上报派发者介入处理。".to_string()
                                };
                                let _ = self.escalate_task_blocked(
                                    task_id,
                                    ha_types::ApprovalKind::Permission,
                                    &issue_report,
                                    &holder,
                                );
                                break;
                            }
                            if !has_agent_creator
                                && !is_already_closed
                                && !self.has_inflight_delegations(task_id)
                            {
                                if authority_nudge_count < 2 {
                                    authority_nudge_count += 1;
                                    let nudge_text = "执行权守恒约束：当前任务尚未关闭且没有任何在途子任务或接收方，执行权仍在你手中，你不能仅靠纯文本停下来。请立即选择合法出口之一：1) 调用 task.create / task.handoff 移交执行权；2) 若需用户确认/验收/授权，调用 ask.user(question, options=[...]) 移交执行权给用户；3) 若已完全收口无需确认，调用 task.close 正式关闭任务。".to_string();
                                    messages.push(ModelMessage {
                                        role: MessageRole::User,
                                        content: nudge_text,
                                        images: Vec::new(),
                                        tool_calls: Vec::new(),
                                        tool_call_id: None,
                                    });
                                    continue;
                                }
                                // Escape hatch after 2 nudges: transfer authority cleanly to user with clickable options
                                let fallback_q = if !text.trim().is_empty() {
                                    format!("{}\n\n请确认是否验收关闭或指示下一步：", text.trim())
                                } else {
                                    "任务已执行完毕但尚未正式收口，请确认下一步：".to_string()
                                };
                                let _ = self.escalate_task_blocked_with_options(
                                    task_id,
                                    ha_types::ApprovalKind::Feedback,
                                    &fallback_q,
                                    &["确认验收并关闭".to_string(), "需要补充修改".to_string()],
                                    &holder,
                                );
                                break;
                            }
                            let process_text = if turn_tool_trace.is_empty() {
                                "直接模型推理并输出结论".to_string()
                            } else {
                                format!(
                                    "执行 {} 次工具调用：{}",
                                    turn_tool_trace.len(),
                                    turn_tool_trace.iter().take(10).cloned().collect::<Vec<_>>().join(" → ")
                                )
                            };
                            let final_text = text.clone();
                            let summary: String = final_text.chars().take(240).collect();
                            let _ = commit_checkpoint(
                                &self.store,
                                task_id,
                                CommitCheckpointInput {
                                    outcome: "succeeded".into(),
                                    summary: summary.clone(),
                                    turn_count: snap.turn_count + 1,
                                    compressed: Some(CompressedCheckpoint {
                                        summary: summary.clone(),
                                        purpose: Some(snap.title.clone()),
                                        process: Some(process_text),
                                        result: Some(final_text.clone()),
                                        key_facts: Vec::new(),
                                        artifacts: Vec::new(),
                                        file_changes: turn_file_changes.clone(),
                                    }),
                                    recovery_state: None,
                                },
                            );
                            let est_tokens = messages.iter().map(|m| m.content.len() / 4).sum();
                            let _ = self.store.ensure_hierarchical_checkpoint_index(
                                task_id,
                                est_tokens,
                                self.config.context_window_tokens,
                            );
                            let _ = self.return_ownership_to_creator(
                                task_id,
                                &snap,
                                &holder,
                                "succeeded",
                                None,
                                &summary,
                            );
                            // Strict Issuer-Only User Display Law: ONLY Explicit / CEO agents
                            // present final text directly as "assistant" to the user. Non-explicit
                            // agents (Implicit / Sub-agents) return `summary` to their issuer via
                            // `return_ownership_to_creator` and NEVER impersonate "assistant" in
                            // the Explicit/CEO user chat.
                            if matches!(
                                ConsoleAgentRole::from_agent_key(&holder),
                                ConsoleAgentRole::Ceo | ConsoleAgentRole::Explicit
                            ) {
                                self.append_chat("assistant", &final_text, Some(&holder), Some(task_id), &[]);
                            }
                            break;
                        }
                        let save_success_logs = self.save_success_logs_enabled();
                        let mut effective_sandbox = self.config.sandbox.clone();
                        effective_sandbox.safety_guard = self.get_safety_guard();
                        if matches!(
                            snap.subagent_role,
                            Some(ha_types::SubagentRole::Planner | ha_types::SubagentRole::Reviewer)
                        ) {
                            effective_sandbox.mode = ha_types::SandboxMode::ReadOnly;
                        }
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
                        let mut turn_ended = false;
                        let can_run_parallel_readonly = tool_calls.len() > 1
                            && tool_calls.iter().all(|c| is_pure_readonly_tool(&c.name));

                        let executed_batch: Vec<(ToolCall, ha_types::ToolResult, u128)> = if can_run_parallel_readonly {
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
                            let mut by_idx: std::collections::HashMap<usize, (ToolCall, ha_types::ToolResult, u128)> =
                                collected.into_iter().map(|(i, c, r, ms)| (i, (c, r, ms))).collect();
                            let mut ordered = Vec::with_capacity(tool_calls.len());
                            for (idx, call) in tool_calls.iter().cloned().enumerate() {
                                if let Some(item) = by_idx.remove(&idx) {
                                    ordered.push(item);
                                } else {
                                    let fallback = ha_types::ToolResult {
                                        call_id: call.call_id.clone(),
                                        name: call.name.clone(),
                                        ok: false,
                                        output: format!("readonly tool {} aborted or panicked before returning", call.name),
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
                                let tr = if !allowed.contains(&call.name.as_str())
                                    || (is_reviewer_subagent
                                        && matches!(
                                            call.name.as_str(),
                                            "ask.agent" | "ask.user" | "permission.request"
                                        ))
                                {
                                    ha_types::ToolResult {
                                        call_id: call.call_id.clone(),
                                        name: call.name.clone(),
                                        ok: false,
                                        output: format!(
                                            "工具白名单拒绝：当前角色不允许调用 `{}`。",
                                            call.name
                                        ),
                                        semantic: None,
                                    }
                                } else if let Some(kernel_tr) = self.handle_kernel_tool(
                                    task_id,
                                    &snap,
                                    &holder,
                                    call,
                                    &turn_file_changes,
                                ).await {
                                    if kernel_tr.ok
                                        && (matches!(call.name.as_str(), "turn.end" | "ask.user" | "ask.agent" | "permission.request")
                                            || (matches!(call.name.as_str(), "task.close" | "task.handoff")
                                                && call.arguments.get("taskId").and_then(|v| v.as_str()).unwrap_or(task_id) == task_id))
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
                                    if let Some(fc) =
                                        res.semantic.as_ref().and_then(|s| s.file_change.clone())
                                    {
                                        turn_file_changes.push(fc);
                                    }
                                    let is_role_readonly_refusal = matches!(
                                        snap.subagent_role,
                                        Some(ha_types::SubagentRole::Planner | ha_types::SubagentRole::Reviewer)
                                    ) && res.output.starts_with("sandbox: read-only mode forbids");
                                    if !res.ok && is_role_readonly_refusal {
                                        // Planner/Reviewer ReadOnly sandbox refusals are self-correctable tool errors,
                                        // NEVER escalate them to human Approval Inbox.
                                        res.output.push_str(
                                            "\n（Planner/Reviewer 处于只读沙箱，请直接改用 read_file / code.search / code.symbols 或纯只读白名单命令继续，不要等待人工审批）",
                                        );
                                    } else if !res.ok && is_permission_block_error(&res) {
                                        let blocked_label = parsed_shell_call
                                            .as_ref()
                                            .map(|sh| sh.display_name.as_str())
                                            .unwrap_or(call.name.as_str());
                                        let _ = self.escalate_task_blocked(
                                            task_id,
                                            ha_types::ApprovalKind::Permission,
                                            &format!("工具 {} 权限受阻：{}", blocked_label, res.output.chars().take(240).collect::<String>()),
                                            &holder,
                                        );
                                        turn_ended = true;
                                    }
                                    res
                                };
                                seq_out.push((call.clone(), tr, t0.elapsed().as_millis()));
                                if turn_ended {
                                    break;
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

                            let read_info = if tr.ok
                                && matches!(tr.name.as_str(), "read_file" | "file.read")
                            {
                                call.arguments.get("path").and_then(|v| v.as_str()).map(|p| {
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
                            let _ = self.store.append(
                                &self.store.trace_path(task_id),
                                "tool.completed",
                                trace_rm,
                            );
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
                            let _ = self.store.append(
                                &self.store.journal_path(task_id),
                                "tool.result",
                                journal_rm,
                            );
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
                        // Persist live turn messages after every completed tool round so sudden
                        // daemon restarts or emergency stops can resume in-place with KV cache intact.
                        self.save_live_turn_context(
                            task_id,
                            crate::LiveTurnContext {
                                holder: holder.clone(),
                                role,
                                workspace_cwd: snap.workspace_cwd.clone(),
                                checkpoint_count: snap.checkpoints.len(),
                                seen_journal_len: self.store.replay(&self.store.journal_path(task_id)).len(),
                                messages: messages.clone(),
                            },
                        );
                        if turn_ended {
                            break;
                        }
                    }
                    Err(err) => {
                        self.record_provider_outcome(
                            &resolved_provider_id,
                            false,
                            0,
                            Some(&endpoint.model),
                            Some(&err.message),
                        );
                        let exclude: Vec<String> = tried_providers.iter().cloned().collect();
                        if let Ok(Some((fb_ep, fb_pid, fb_key))) = self
                            .resolve_next_healthy_fallback_endpoint(&snap, &exclude)
                            .await
                        {
                            if tried_providers.insert(fb_pid.clone()) {
                                self.record_provider_failover_event(&resolved_provider_id);
                                    let now_utc = chrono::Utc::now();
                                    let _ = ha_operators::error_sample_op::save_error_sample(
                                        &self.config.data_root,
                                        ha_operators::error_sample_op::ErrorSampleRecord {
                                            sample_id: format!("err-{}-{}", now_utc.timestamp_millis(), &uuid::Uuid::new_v4().simple().to_string()[..6]),
                                            ts: now_utc.to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
                                            ts_ms: now_utc.timestamp_millis(),
                                            phase: "execution.failover".into(),
                                            code: err.code.clone(),
                                            message: err.message.clone(),
                                            retryable: err.retryable,
                                            provider_id: resolved_provider_id.clone(),
                                            key_id: resolved_key_id.clone(),
                                            model: endpoint.model.clone(),
                                            task_id: Some(task_id.to_string()),
                                            agent_key: Some(holder.clone()),
                                            project_id: Some(stat_project_id.clone()),
                                            tried_providers: tried_providers.iter().cloned().collect(),
                                            request_context: Some(json!({
                                                "messageCount": messages.len(),
                                                "toolNames": tools.iter().map(|t| t.name.clone()).collect::<Vec<_>>(),
                                                "stepIndex": step_index,
                                                "baseUrl": endpoint.base_url,
                                            })),
                                            raw_response_tail: Vec::new(),
                                        },
                                    );
                                    self.record_model_usage(&ha_operators::stats_op::UsageLedgerRecord {
                                        ts: now_utc.to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
                                        ts_ms: now_utc.timestamp_millis(),
                                        provider_id: resolved_provider_id.clone(),
                                        key_id: resolved_key_id.clone(),
                                        model: endpoint.model.clone(),
                                        project_id: stat_project_id.clone(),
                                        agent_key: holder.clone(),
                                        agent_category: stat_agent_cat.to_string(),
                                        work_role: stat_work_role.to_string(),
                                        task_id: Some(task_id.to_string()),
                                        ok: false,
                                        error_code: Some(err.code.clone()),
                                        input_tokens: 0,
                                        output_tokens: 0,
                                        cached_input_tokens: 0,
                                        total_tokens: 0,
                                        latency_ms: call_latency_ms,
                                    });
                                    used_failover = true;
                                    let mut fm = BTreeMap::new();
                                    fm.insert("fromProvider".into(), Value::String(resolved_provider_id.clone()));
                                    fm.insert("fromModel".into(), Value::String(endpoint.model.clone()));
                                    fm.insert("toProvider".into(), Value::String(fb_pid.clone()));
                                    fm.insert("toModel".into(), Value::String(fb_ep.model.clone()));
                                    fm.insert("error".into(), Value::String(err.message.clone()));
                                    let _ = self
                                        .store
                                        .append(&self.store.journal_path(task_id), "provider.failover", fm);
                                    endpoint = fb_ep;
                                    resolved_provider_id = fb_pid;
                                    resolved_key_id = fb_key;
                                    let failover_wait = std::time::Duration::from_secs(2);
                                    tokio::select! {
                                        biased;
                                        _ = abort_rx.changed() => {
                                            if *abort_rx.borrow() {
                                                break;
                                            }
                                        }
                                        _ = tokio::time::sleep(failover_wait) => {}
                                    }
                                    continue;
                                }
                            }
                        let err_summary = format!(
                            "Provider 执行失败（provider={} model={} code={}）：{}",
                            resolved_provider_id, endpoint.model, err.code, err.message
                        );
                        let now_utc = chrono::Utc::now();
                        self.record_model_usage(&ha_operators::stats_op::UsageLedgerRecord {
                            ts: now_utc.to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
                            ts_ms: now_utc.timestamp_millis(),
                            provider_id: resolved_provider_id.clone(),
                            key_id: resolved_key_id.clone(),
                            model: endpoint.model.clone(),
                            project_id: stat_project_id.clone(),
                            agent_key: holder.clone(),
                            agent_category: stat_agent_cat.to_string(),
                            work_role: stat_work_role.to_string(),
                            task_id: Some(task_id.to_string()),
                            ok: false,
                            error_code: Some(err.code.clone()),
                            input_tokens: 0,
                            output_tokens: 0,
                            cached_input_tokens: 0,
                            total_tokens: 0,
                            latency_ms: call_latency_ms,
                        });
                        self.escalate_terminal_task_failure(
                            task_id,
                            &snap,
                            &holder,
                            &resolved_provider_id,
                            &resolved_key_id,
                            &endpoint.model,
                            &err.code,
                            &err_summary,
                            &turn_file_changes,
                            &tried_providers,
                            Some(json!({
                                "messageCount": messages.len(),
                                "toolNames": tools.iter().map(|t| t.name.clone()).collect::<Vec<_>>(),
                                "stepIndex": step_index,
                                "baseUrl": endpoint.base_url,
                            })),
                        );
                        break;
                    }
                }
            }
            live_turn_out = Some(crate::LiveTurnContext {
                holder: holder.clone(),
                role,
                workspace_cwd: snap.workspace_cwd.clone(),
                checkpoint_count: snap.checkpoints.len(),
                seen_journal_len: journal_len_at_start,
                messages,
            });
        }

        if let Some(rebuilt) = self.store.rebuild_task_snapshot(task_id) {
            let ended_terminally = rebuilt.stage == Some(ha_types::TaskStage::Closed)
                || matches!(
                    rebuilt.status,
                    ha_types::TaskStatus::Succeeded | ha_types::TaskStatus::Failed
                );
            let terminal_outcome = if rebuilt.stage == Some(ha_types::TaskStage::Closed)
                || matches!(rebuilt.status, ha_types::TaskStatus::Succeeded)
            {
                Some("succeeded")
            } else if matches!(rebuilt.status, ha_types::TaskStatus::Failed) {
                Some("failed")
            } else if matches!(rebuilt.status, ha_types::TaskStatus::Stopped) {
                Some("stopped")
            } else {
                None
            };
            let rebuilt_ckpt_count = rebuilt.checkpoints.len();
            self.write_state().tasks.insert(task_id.to_string(), rebuilt);
            if ended_terminally {
                // Task ended terminally (Closed/Succeeded/Failed): clear live turn context so
                // any future turn starts fresh.
                self.clear_live_turn_context(task_id);
            } else if let Some(mut ctx) = live_turn_out {
                // Task NOT ended (Stopped/Paused/Waiting/Blocked/Queued): persist live messages
                // to disk + memory so resume/restart continues in-place without rebuilding live turn.
                ctx.checkpoint_count = rebuilt_ckpt_count;
                ctx.seen_journal_len = self.store.replay(&self.store.journal_path(task_id)).len();
                self.save_live_turn_context(task_id, ctx);
            }
            if let Some(out) = terminal_outcome {
                self.ensure_terminal_checkpoint_and_summary(
                    task_id,
                    out,
                    None,
                    "Live Turn 结束收口",
                    &[],
                );
            }
        }
        // Memory Agent post-task scan: record Layer 1 stream memory + queue pending approval candidate
        let _ = self.scan_completed_task_for_memory(task_id);
        {
            let mut st = self.write_state();
            st.active.remove(task_id);
            st.abort_txs.remove(task_id);
        }
        self.broadcast_update("task.updated", json!({ "taskId": task_id }));
    }

    /// Unified closed-loop terminal failure escalation operator.
    /// Guarantees that ANY unrecovered error (provider resolution failure, exhausted retries after failover,
    /// consecutive empty responses, or unexpected error) ALWAYS closes cleanly without ever silently dropping
    /// ownership or masquerading as a human permission approval:
    /// 1. Persists `task.error` + failed checkpoint (never creates a fake human approval).
    /// 2. Wakes parent task (`parent_task_id`) with explicit 3-tier recovery instructions (backup provider -> role fallback -> self-execute).
    /// 3. Returns execution ownership to creator (`return_ownership_to_creator(..., "failed", ...)`).
    /// 4. Notifies `holder` and `creator_id` (and sends `comm` when top-level Implicit fails back to Explicit/CEO).
    pub(crate) fn escalate_terminal_task_failure(
        self: &Arc<Self>,
        task_id: &str,
        snap: &ha_types::TaskSnapshot,
        holder: &str,
        provider_label: &str,
        key_id: &str,
        model: &str,
        code: &str,
        err_summary: &str,
        turn_file_changes: &[FileChangeRecord],
        tried_providers: &std::collections::HashSet<String>,
        request_context: Option<Value>,
    ) {
        let now_utc = chrono::Utc::now();
        let sample_path = ha_operators::error_sample_op::save_error_sample(
            &self.config.data_root,
            ha_operators::error_sample_op::ErrorSampleRecord {
                sample_id: format!(
                    "err-{}-{}",
                    now_utc.timestamp_millis(),
                    &uuid::Uuid::new_v4().simple().to_string()[..6]
                ),
                ts: now_utc.to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
                ts_ms: now_utc.timestamp_millis(),
                phase: "execution.terminal".into(),
                code: code.to_string(),
                message: err_summary.to_string(),
                retryable: false,
                provider_id: provider_label.to_string(),
                key_id: key_id.to_string(),
                model: model.to_string(),
                task_id: Some(task_id.to_string()),
                agent_key: Some(holder.to_string()),
                project_id: Some(ha_types::project_id_from_agent_key(holder).to_string()),
                tried_providers: tried_providers.iter().cloned().collect(),
                request_context,
                raw_response_tail: Vec::new(),
            },
        );
        let mut m = BTreeMap::new();
        m.insert("code".into(), Value::String(code.to_string()));
        m.insert("message".into(), Value::String(err_summary.to_string()));
        m.insert("providerId".into(), Value::String(provider_label.to_string()));
        m.insert("model".into(), Value::String(model.to_string()));
        m.insert("retryable".into(), Value::Bool(false));
        if let Some(ref sp) = sample_path {
            m.insert("errorSamplePath".into(), Value::String(sp.clone()));
        }
        let _ = self
            .store
            .append(&self.store.journal_path(task_id), "task.error", m);
        self.record_task_error_backoff(task_id);

        let is_memory_agent = ha_types::ConsoleAgentRole::from_agent_key(holder)
            == ha_types::ConsoleAgentRole::Memory
            || snap.creator_id.as_deref() == Some("framework-memory-auditor");

        if let Ok(failed_ckpt) = commit_checkpoint(
            &self.store,
            task_id,
            CommitCheckpointInput {
                outcome: "failed".into(),
                summary: err_summary.to_string(),
                turn_count: snap.turn_count + 1,
                compressed: Some(CompressedCheckpoint {
                    summary: err_summary.to_string(),
                    purpose: Some(snap.title.clone()),
                    process: Some(if is_memory_agent {
                        "记忆 Provider 不可用，已记录错误并放弃本轮（等待恢复或下次触发再执行）".into()
                    } else {
                        "主/备 Provider 均失败，已按闭合错误链终止并上报派发方".into()
                    }),
                    result: Some(err_summary.to_string()),
                    key_facts: Vec::new(),
                    artifacts: Vec::new(),
                    file_changes: turn_file_changes.to_vec(),
                }),
                recovery_state: None,
            },
        ) {
            self.record_error_checkpoint_slot(
                holder,
                task_id,
                &failed_ckpt.checkpoint_id,
                &failed_ckpt.title,
            );
        }

        // Memory Agent is strictly independent and background-only: when its provider fails,
        // NEVER hand off to CEO/Explicit, NEVER mark Blocked, and NEVER raise a human approval.
        // Record the failure for deferred retry / recovery and close the failed run cleanly.
        if is_memory_agent {
            let mut deferred = BTreeMap::new();
            deferred.insert("taskId".into(), Value::String(task_id.to_string()));
            deferred.insert("title".into(), Value::String(snap.title.clone()));
            deferred.insert("agentKey".into(), Value::String(holder.to_string()));
            if let Some(ref pid) = snap.project_id {
                deferred.insert("projectId".into(), Value::String(pid.clone()));
            }
            deferred.insert("providerId".into(), Value::String(provider_label.to_string()));
            deferred.insert("model".into(), Value::String(model.to_string()));
            deferred.insert("code".into(), Value::String(code.to_string()));
            deferred.insert("message".into(), Value::String(err_summary.to_string()));
            if let Some(ref sp) = sample_path {
                deferred.insert("errorSamplePath".into(), Value::String(sp.clone()));
            }
            let deferred_path = self
                .config
                .data_root
                .join("memory")
                .join("deferred-failures.jsonl");
            let _ = self.store.append(&deferred_path, "memory.provider_failed", deferred);

            let mut cm = BTreeMap::new();
            cm.insert("closedBy".into(), Value::String("framework-memory-auditor".into()));
            cm.insert("outcome".into(), Value::String("failed".into()));
            cm.insert("deferredRetry".into(), Value::Bool(true));
            cm.insert("reason".into(), Value::String(err_summary.to_string()));
            let _ = self
                .store
                .append(&self.store.journal_path(task_id), "task.closed", cm);
            self.record_dispatch_event(
                task_id,
                snap.parent_task_id.as_deref(),
                snap.ticket_id.as_deref(),
                holder,
                snap.creator_id.as_deref(),
                snap.subagent_role,
                snap.task_kind,
                "task.failed",
                "failed",
                None,
                Some(err_summary),
            );
            return;
        }

        // Report ALL terminal provider errors to the cluster's Active CEO (`global:ceo`)
        // so CEO can diagnose and remediate (never bounce onto the same broken local/remote node
        // or synthesize a fake human permission approval).
        if snap.creator_id.as_deref() != Some("framework-provider-monitor") {
            let report = crate::cluster::ProviderErrorReport {
                source_node_id: self.local_node_id(),
                task_id: task_id.to_string(),
                task_title: snap.title.clone(),
                project_id: snap.project_id.clone(),
                agent_key: holder.to_string(),
                provider_id: provider_label.to_string(),
                model: model.to_string(),
                code: code.to_string(),
                message: err_summary.to_string(),
                tried_providers: tried_providers.iter().cloned().collect(),
                ticket_id: snap.ticket_id.clone(),
                error_sample_path: sample_path.clone(),
            };
            self.report_provider_error_to_active_ceo(report);
        }

        if let Some(ref parent_tid) = snap.parent_task_id {
            let parent_live = self
                .get_task(parent_tid)
                .map(|p| !p.snapshot.archived && p.snapshot.stage != Some(ha_types::TaskStage::Closed))
                .unwrap_or(false);
            if parent_live {
                let role_hint = match snap.subagent_role {
                    Some(ha_types::SubagentRole::Planner) => "Planner",
                    Some(ha_types::SubagentRole::Reviewer) => "Reviewer",
                    Some(ha_types::SubagentRole::Worker) => "Worker",
                    None => "子任务",
                };
                let escalate_msg = format!(
                    "[Provider 失败闭合上报 · {role_hint} 子任务 {task_id}]\n{err_summary}\n\n\
                     主/备 Provider 均未能完成该请求（框架已同步上报全局 CEO，严禁将此错误作为人类审批上报）。请立即按三级兜底处理：\n\
                     1) 关闭该失败子任务（task.close）；\n\
                     2) 指定其他健康 providerId 重派，或若 {role_hint} 角色不可用则降级改派 Worker（规划/审查时设 writeScope=[]）替代；\n\
                     3) 若子角色均不可用，由你直接接管完成，或等待全局 CEO 修复 Provider 后恢复。"
                );
                let mut pinp = BTreeMap::new();
                pinp.insert("childTaskId".into(), Value::String(task_id.to_string()));
                pinp.insert("role".into(), Value::String(role_hint.to_string()));
                pinp.insert("text".into(), Value::String(escalate_msg));
                if let Some(ref sp) = sample_path {
                    pinp.insert("errorSamplePath".into(), Value::String(sp.clone()));
                }
                let _ = self
                    .store
                    .append(&self.store.journal_path(parent_tid), "provider.escalation", pinp);
                if let Some(rebuilt_p) = self.store.rebuild_task_snapshot(parent_tid) {
                    self.write_state().tasks.insert(parent_tid.clone(), rebuilt_p);
                }
                let parent_active = {
                    let mut st = self.write_state();
                    if st.active.contains(parent_tid) {
                        st.pending_requeue.insert(parent_tid.clone());
                        true
                    } else {
                        false
                    }
                };
                if !parent_active {
                    let _ = self.enqueue(parent_tid);
                }
            }
        }

        // Provider failures stay strictly in error logs (`~/.humanagent/logs/errors/`),
        // control-plane `task.error`, and dispatch log — NEVER appended to chat history.
        self.record_dispatch_event(
            task_id,
            snap.parent_task_id.as_deref(),
            snap.ticket_id.as_deref(),
            holder,
            snap.creator_id.as_deref(),
            snap.subagent_role,
            snap.task_kind,
            "task.failed",
            "failed",
            None,
            Some(err_summary),
        );
        let _ = self.return_ownership_to_creator(task_id, snap, holder, "failed", None, err_summary);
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

use ha_operators::tool_ops::{is_permission_block_error, is_pure_readonly_tool};
