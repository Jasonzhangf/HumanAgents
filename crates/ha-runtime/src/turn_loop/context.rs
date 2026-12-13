use super::*;

#[derive(Debug, Clone)]
pub struct AgentDebugContextProjection {
    pub role: ConsoleAgentRole,
    pub system_prompt: String,
    pub role_prompt: String,
    pub tools: Vec<ToolDefinition>,
    pub effective_cwd: Option<String>,
}

#[cfg(test)]
mod manager_rejection_context_tests {
    use super::*;
    use crate::CreateTrustLevel;
    use ha_operators::task_ops::TaskCreateInput;
    use ha_types::{TaskKind, TaskStage, TaskStatus};
    use std::collections::BTreeMap;

    #[test]
    fn rejected_delivery_context_contains_the_submitted_result_and_exact_reason() {
        let dir = std::env::temp_dir().join(format!(
            "ha-rejection-context-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let rt = KernelRuntime::new(
            ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
                data_root: Some(dir.clone()),
                provider: Some("fake".into()),
                ..Default::default()
            })),
            true,
        );
        let worker = "reject-context:worker";
        let task = rt
            .create_task(
                TaskCreateInput {
                    title: "Rejected worker delivery".into(),
                    directive: "Repair the requested behavior".into(),
                    project_id: Some("reject-context".into()),
                    manager_id: Some("reject-context:manager".into()),
                    agent_key: Some(worker.into()),
                    initial_owner: Some(worker.into()),
                    task_kind: Some(TaskKind::Fast),
                    subagent_role: Some(ha_types::SubagentRole::Worker),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;
        let journal = rt.store.journal_path(&task.task_id);
        let mut submitted = BTreeMap::new();
        submitted.insert("checkpointId".into(), Value::String("worker-result-1".into()));
        submitted.insert("outcome".into(), Value::String("succeeded".into()));
        submitted.insert("title".into(), Value::String("Submitted result".into()));
        submitted.insert("summary".into(), Value::String("result summary".into()));
        submitted.insert("detail".into(), Value::String("delivered implementation details".into()));
        submitted.insert("taskStatus".into(), serde_json::to_value(TaskStatus::ReadyForReview).unwrap());
        submitted.insert("taskStage".into(), serde_json::to_value(TaskStage::Executing).unwrap());
        rt.store.append(&journal, "checkpoint", submitted).unwrap();
        let mut rejected = BTreeMap::new();
        rejected.insert("deliveryEventId".into(), Value::String("worker-result-1".into()));
        rejected.insert("deliveryVersion".into(), Value::from(1));
        rejected.insert("nextDeliveryVersion".into(), Value::from(2));
        rejected.insert("reason".into(), Value::String("Keep the API shape and fix the null case.".into()));
        rt.store.append(&journal, "task.rejected", rejected).unwrap();
        let snapshot = rt.store.rebuild_task_snapshot(&task.task_id).unwrap();
        let (messages, _) = rt.assemble_turn_context(
            &task.task_id,
            &snapshot,
            &worker.to_string(),
            ConsoleAgentRole::Implicit,
        );
        let context = messages.iter().map(|m| m.content.as_str()).collect::<Vec<_>>().join("\n");
        assert!(context.contains("Keep the API shape and fix the null case."), "exact rejection feedback missing: {context}");
        assert!(context.contains("delivered implementation details"), "submitted result missing: {context}");
        assert!(context.contains("Repair the requested behavior"), "original task directive missing: {context}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

impl KernelRuntime {
    /// Single source of truth for resolving role-scoped and subagent-scoped tool definitions.
    /// Delegates directly to `ha_operators::fsm::resolve_role_tool_definitions` so live turn
    /// execution and `debug_context_projection` stay strictly identical.
    pub fn resolve_tools_for_role(
        role: ConsoleAgentRole,
        subagent_role: Option<ha_types::SubagentRole>,
    ) -> Vec<ToolDefinition> {
        ha_operators::fsm::resolve_role_tool_definitions(role, subagent_role)
    }

    /// Single source of truth for static system prompt assembly (role prompt + workspace overlay).
    pub fn assemble_static_prompt_for_role(
        role: ConsoleAgentRole,
        subagent_role: Option<ha_types::SubagentRole>,
        workspace_cwd: Option<&str>,
    ) -> String {
        let role_prompt = match subagent_role {
            Some(ha_types::SubagentRole::Auditor) => ha_config::auditor_system_prompt(),
            Some(ha_types::SubagentRole::Planner) => ha_config::planner_system_prompt(),
            Some(ha_types::SubagentRole::Worker) => ha_config::worker_system_prompt(),
            Some(ha_types::SubagentRole::Reviewer) => ha_config::reviewer_system_prompt(),
            None => role_system_prompt(role),
        };
        let routed_skills = ha_config::routed_skills_for_agent(role, subagent_role);
        ha_operators::context_op::assemble_static_system_prompt_with_skills(
            &role_prompt,
            workspace_cwd,
            routed_skills,
        )
    }

    /// Read-only debug context projection produced by the exact same runtime assembly functions
    /// used during live turn execution (fixes BUG-proj-787818a8-0024).
    pub fn debug_context_projection(
        &self,
        agent_key: &str,
        latest_task: Option<&crate::ProjectedTask>,
    ) -> AgentDebugContextProjection {
        let role = ConsoleAgentRole::from_agent_key(agent_key);
        let subagent_role = latest_task.and_then(|t| t.snapshot.subagent_role);
        let effective_cwd = latest_task
            .and_then(|t| t.snapshot.workspace_cwd.clone())
            .or_else(|| Some(self.config.agent_cwd.display().to_string()));
        let role_prompt = match subagent_role {
            Some(ha_types::SubagentRole::Auditor) => ha_config::auditor_system_prompt(),
            Some(ha_types::SubagentRole::Planner) => ha_config::planner_system_prompt(),
            Some(ha_types::SubagentRole::Worker) => ha_config::worker_system_prompt(),
            Some(ha_types::SubagentRole::Reviewer) => ha_config::reviewer_system_prompt(),
            None => role_system_prompt(role),
        };
        let system_prompt = Self::assemble_static_prompt_for_role(
            role,
            subagent_role,
            effective_cwd.as_deref(),
        );
        let tools = Self::resolve_tools_for_role(role, subagent_role);
        AgentDebugContextProjection {
            role,
            system_prompt,
            role_prompt,
            tools,
            effective_cwd,
        }
    }

    pub(crate) fn assemble_turn_context(
        &self,
        task_id: &str,
        snap: &TaskSnapshot,
        holder: &String,
        role: ConsoleAgentRole,
    ) -> (Vec<ModelMessage>, usize) {
        let journal_entries = self.store.replay(&self.store.journal_path(task_id));
        let journal_len_at_start = journal_entries.len();
        let saved_ctx = self.take_live_turn_context(task_id);
        let is_shared_main = Self::is_shared_main_session_task(snap);
        let can_resume_live = saved_ctx
            .as_ref()
            .map(|ctx| {
                let est_tokens: usize = ctx
                    .messages
                    .iter()
                    .map(|m| m.content.chars().count() / 3 + 16)
                    .sum();
                !ctx.messages.is_empty()
                    && ctx.holder == *holder
                    && ctx.role == role
                    && ctx.workspace_cwd == snap.workspace_cwd
                    && !snap.archived
                    && snap.stage != Some(ha_types::TaskStage::Closed)
                    && snap.status != ha_types::TaskStatus::Failed
                    && (is_shared_main || snap.status != ha_types::TaskStatus::Succeeded)
                    && est_tokens <= (self.config.context_window_tokens * 3) / 4
            })
            .unwrap_or(false);

        let (mut messages, journal_scan_start, resumed_live) = if can_resume_live {
            let mut ctx = saved_ctx.unwrap();
            let _ = ha_operators::context_op::sanitize_tool_call_pairing(&mut ctx.messages);
            let start_idx = ctx.seen_journal_len.min(journal_len_at_start);
            (ctx.messages, start_idx, true)
        } else {
            let mem_ctx = self.build_scoped_core_memory_prompt(role, snap.project_id.as_deref());
            let persona_user_ref = self.build_explicit_persona_and_user_prompt(role);
            let static_sys = Self::assemble_static_prompt_for_role(
                role,
                snap.subagent_role,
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
            if let Some(mem_ref) =
                ha_operators::context_op::build_memory_reference_message(&mem_ctx)
            {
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
                let src = entry.data.get("source").and_then(|v| v.as_str());
                let is_steer = entry
                    .data
                    .get("isSteer")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let is_answer = entry
                    .data
                    .get("isAnswer")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let spec = ha_operators::fsm::classify_task_input_source(src, is_steer, is_answer);
                if let Some(txt) = entry
                    .data
                    .get("text")
                    .or_else(|| entry.data.get("directive"))
                    .and_then(|v| v.as_str())
                {
                    let t = txt.trim();
                    if !t.is_empty()
                        && t != snap.directive.trim()
                        && !t.starts_with("[Provider 失败闭合上报")
                    {
                        followup_inputs.push(format!(
                            "[{} @ {}]\n{}",
                            spec.model_tag_zh, entry.ts, t
                        ));
                    }
                }
                if let Some(imgs_val) = entry.data.get("images") {
                    if let Ok(imgs) =
                        serde_json::from_value::<Vec<ha_types::ImageAttachment>>(imgs_val.clone())
                    {
                        followup_images.extend(imgs);
                    }
                }
            } else if entry.kind == "task.stall_self_wake" {
                if let Some(txt) = entry
                    .data
                    .get("nudge")
                    .or_else(|| entry.data.get("directive"))
                    .and_then(|v| v.as_str())
                {
                    let t = txt.trim();
                    if !t.is_empty() {
                        followup_inputs.push(format!("[框架自愈唤醒 @ {}]\n{}", entry.ts, t));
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
        // BUG-0033: a refused capability approval hands the executor a notice when no agent layer
        // can grant what the guard refused. It never becomes `snap.directive` (that slot is the
        // task's original instruction), so this is the channel that carries it into the next turn.
        //
        // It reads the SNAPSHOT field, not a journal window: the refusal is appended by the approver
        // while this task holds no live turn, so every live context persisted around it brackets the
        // event, and a `journal_scan_start`-based scan would begin one entry past it and lose the
        // notice exactly on the real path. The snapshot projection also clears the field on
        // `task.input` / `task.approval_resolved`, so a decided request is never replayed as
        // "人类尚未处理". Reading snapshot state keeps this path identical for a fresh turn AND for a
        // live-resume turn (`can_resume_live`), whose reused messages predate the refusal.
        let executor_notices: Vec<String> = snap
            .executor_notice
            .as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty() && *t != snap.directive.trim())
            .map(|t| vec![format!("[运行时阻断通知]\n{t}")])
            .unwrap_or_default();
        if let Some(reason) = snap.manager_rejection_reason.as_deref().map(str::trim).filter(|r| !r.is_empty()) {
            let submitted_result = snap.checkpoint.as_ref().map(|checkpoint| {
                format!(
                    "提交事件：{}\n结果标题：{}\n结果摘要：{}\n结果详情：{}",
                    checkpoint.checkpoint_id,
                    checkpoint.title,
                    checkpoint.summary,
                    checkpoint.detail
                )
            }).unwrap_or_default();
            messages.push(ModelMessage {
                role: MessageRole::User,
                content: format!(
                    "<manager-delivery-rejection delivery-version=\"{}\">\nManager 驳回了你最近提交的结果。以下是原始提交内容和 Manager 提供的修订要求。请基于该提交继续修订；不得猜测或补写未提供的要求。\n\n<submitted-result>\n{}\n</submitted-result>\n\n<manager-reason>\n{}\n</manager-reason>\n</manager-delivery-rejection>",
                    snap.delivery_version,
                    submitted_result,
                    reason
                ),
                images: Vec::new(),
                tool_calls: Vec::new(),
                tool_call_id: None,
            });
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
        if !executor_notices.is_empty() {
            let recent_notices = executor_notices.join("\n\n");
            messages.push(ModelMessage {
                role: MessageRole::User,
                content: format!(
                    "<runtime-executor-notice count=\"{}\">\n以下为运行时因权限/能力受阻下发给你的阻断通知（来自任务受阻状态，不属于用户输入）。请严格按通知执行：不要再重试被拒的命令，其余工作继续推进，受阻项在收口中登记为待处理。\n\n{}\n</runtime-executor-notice>",
                    executor_notices.len(),
                    recent_notices
                ),
                images: Vec::new(),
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
        let already_has_identical_notice = |msgs: &[ModelMessage], candidate: &str| -> bool {
            resumed_live
                && msgs
                    .iter()
                    .rev()
                    .take(8)
                    .any(|m| m.role == MessageRole::User && m.content == candidate)
        };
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
                    format!(
                        "- [来自 {from} · {subj}] {}",
                        body.chars().take(300).collect::<String>()
                    )
                })
                .collect();
            let unread_xml = format!(
                "<unread-inbox count=\"{}\">\n{}\n</unread-inbox>",
                unread_inbox.len(),
                inbox_lines.join("\n")
            );
            if !already_has_identical_notice(&messages, &unread_xml) {
                messages.push(ModelMessage {
                    role: MessageRole::User,
                    content: unread_xml,
                    images: Vec::new(),
                    tool_calls: Vec::new(),
                    tool_call_id: None,
                });
            }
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
                        "<manager-scope-diagnosis anomalies=\"{}\" runnable=\"{}\">\n\
                        启动/恢复推理四步自检快照（请先定位状态、修复异常、再按优先级并发推进）：\n\
                        [状态统计] total={} running={} queued={} ready_for_review={} waiting={} blocked={} stopped={} failed={}\n\
                        [异常任务]\n{}\n\
                        [待执行任务排序]\n{}\n\
                        [建议并发批次] {}\n\
                        </manager-scope-diagnosis>",
                        diag.anomalies.len(),
                        diag.prioritized_runnable.len(),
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

        if let Some(inbox_block) =
            self.drain_and_consume_agent_inbox_for_turn(holder, Some(task_id))
        {
            let swarm_updates_xml =
                format!("<swarm-updates>\n{inbox_block}\n</swarm-updates>");
            if !already_has_identical_notice(&messages, &swarm_updates_xml) {
                messages.push(ModelMessage {
                    role: MessageRole::User,
                    content: swarm_updates_xml,
                    images: Vec::new(),
                    tool_calls: Vec::new(),
                    tool_call_id: None,
                });
            }
        }

        (messages, journal_len_at_start)
    }

    pub(super) async fn compact_turn_context(
        &self,
        task_id: &str,
        snap: &TaskSnapshot,
        endpoint: &ha_types::ModelEndpointConfig,
        tools: &Vec<ToolDefinition>,
        cache_key: &Option<String>,
        session_id: &Option<String>,
        mut messages: Vec<ModelMessage>,
        mut live_compactions: u8,
    ) -> (Vec<ModelMessage>, u8) {
        // Live-Turn Mid-Execution Compaction (>75% window): preserve frozen system prefix,
        // latest user directive, completed task summaries, and last 2 recent messages.
        let est_tokens: usize = messages
            .iter()
            .map(|m| m.content.chars().count() / 3 + 16)
            .sum();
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
            let compacted_text = self
                .invoke_model_single_turn(&compact_req, 2, "context_compact")
                .await
                .map(|(txt, _)| txt)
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
                cm.insert(
                    "estimatedTokensBefore".into(),
                    Value::from(est_tokens as u64),
                );
                cm.insert(
                    "compactionCount".into(),
                    Value::from(live_compactions as u64),
                );
                let _ = self
                    .store
                    .append(&self.store.journal_path(task_id), "turn.compacted", cm);
            }
        }
        (messages, live_compactions)
    }

    /// Computes the next safe `seen_journal_len` cursor when persisting `LiveTurnContext`:
    /// advances past all journal entries emitted by the current turn (`model.*`, `tool.*`,
    /// `checkpoint.*`), while clamping AT the first unconsumed external inbound entry
    /// (`task.input`, `provider.escalation`, `task.stall_self_wake`) appended at or after
    /// `consumed_journal_len` (`journal_len_at_start`) so mid-turn arrivals are NEVER skipped.
    pub(crate) fn compute_next_seen_journal_len(
        &self,
        task_id: &str,
        consumed_journal_len: usize,
    ) -> usize {
        let entries = self.store.replay(&self.store.journal_path(task_id));
        let start = consumed_journal_len.min(entries.len());
        entries[start..]
            .iter()
            .position(|e| {
                matches!(
                    e.kind.as_str(),
                    "task.input" | "provider.escalation" | "task.stall_self_wake"
                )
            })
            .map(|rel| start + rel)
            .unwrap_or(entries.len())
    }

    /// Returns `true` iff an external inbound event (`task.input`, `provider.escalation`, or
    /// `task.stall_self_wake`) was appended strictly AFTER the latest `task.started` entry,
    /// proving it arrived mid-turn and has not yet been read by `assemble_turn_context`.
    pub(crate) fn has_unconsumed_midturn_input(&self, task_id: &str) -> bool {
        let entries = self.store.replay(&self.store.journal_path(task_id));
        let last_started_seq = entries
            .iter()
            .rev()
            .find(|e| e.kind == "task.started")
            .map(|e| e.seq)
            .unwrap_or(0);
        entries.iter().any(|e| {
            e.seq > last_started_seq
                && matches!(
                    e.kind.as_str(),
                    "task.input" | "provider.escalation" | "task.stall_self_wake"
                )
        })
    }
}
