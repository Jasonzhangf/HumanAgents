use super::*;

#[derive(Debug, Clone)]
pub struct AgentDebugContextProjection {
    pub role: ConsoleAgentRole,
    pub system_prompt: String,
    pub role_prompt: String,
    pub tools: Vec<ToolDefinition>,
    pub effective_cwd: Option<String>,
}

impl KernelRuntime {
    /// Single source of truth for resolving role-scoped and subagent-scoped tool definitions.
    /// Used by both live turn execution and debug-context projection.
    pub fn resolve_tools_for_role(
        role: ConsoleAgentRole,
        subagent_role: Option<ha_types::SubagentRole>,
    ) -> Vec<ToolDefinition> {
        let allowed = subagent_role
            .and_then(ha_config::read_only_subagent_tools)
            .unwrap_or_else(|| default_allowed_tools(role));
        let is_reviewer = subagent_role == Some(ha_types::SubagentRole::Reviewer);
        let is_auditor = subagent_role == Some(ha_types::SubagentRole::Auditor);
        let tool_source_role = if matches!(
            subagent_role,
            Some(ha_types::SubagentRole::Auditor | ha_types::SubagentRole::Reviewer | ha_types::SubagentRole::Planner)
        ) {
            ConsoleAgentRole::Implicit
        } else {
            role
        };
        core_tool_definitions_for_role(tool_source_role)
            .into_iter()
            .filter(|t| allowed.contains(&t.name.as_str()))
            // Independent Reviewer may use `ask.agent` for clarification, never `ask.user`/`permission.request`.
            // Deep Auditor returns directly via `turn.end` and never uses ask/permission tools.
            .filter(|t| {
                if is_auditor {
                    !matches!(t.name.as_str(), "ask.agent" | "ask.user" | "permission.request")
                } else if is_reviewer {
                    !matches!(t.name.as_str(), "ask.user" | "permission.request")
                } else {
                    true
                }
            })
            .collect()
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
        ha_operators::context_op::assemble_static_system_prompt(&role_prompt, workspace_cwd)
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
        let can_resume_live = saved_ctx
            .as_ref()
            .map(|ctx| {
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
                    && ctx.holder == *holder
                    && ctx.role == role
                    && ctx.workspace_cwd == snap.workspace_cwd
                    && snap.stage != Some(ha_types::TaskStage::Closed)
                    && !matches!(
                        snap.status,
                        ha_types::TaskStatus::Succeeded | ha_types::TaskStatus::Failed
                    )
                    && est_tokens <= (self.config.context_window_tokens * 3) / 4
            })
            .unwrap_or(false);

        let (mut messages, journal_scan_start, resumed_live) = if can_resume_live {
            let ctx = saved_ctx.unwrap();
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
        // Inject subsequent user decisions and plain directive updates so resumed turns
        // ALWAYS see the latest instruction and never re-ask an already-answered question.
        // `task.updated` carrying a non-empty `directive` is the single committed update fact
        // (`BUG-0040`): it reaches here through the same append-only Journal window, keeps the
        // retained live prefix byte-identical, and does not clear any approval/waiting state.
        // When resuming an active (non-ended) turn, only append entries newly added since
        // `journal_scan_start` so the entire prior KV-cache prefix stays byte-identical.
        //
        // Consumption is decided by this assembly's Journal WINDOW, never by comparing message
        // text: every entry inside the window was not folded into `messages` yet, so it must be
        // consumed exactly once, and two identical directives committed as two entries are two
        // distinct instructions (`BUG-0040`). The returned upper bound is the cursor the save
        // points must persist — they must never advance it to `replay().len()` on their own.
        let mut followup_inputs: Vec<(String, bool)> = Vec::new();
        let mut followup_images: Vec<ha_types::ImageAttachment> = Vec::new();
        let mut active_provider_notices: Vec<String> = Vec::new();
        // The newest committed directive inside this assembly's window. On the fresh path the
        // message prefix already carries `snap.directive`, but `snap` may have been captured
        // BEFORE this window (`turn_loop/mod.rs`); the newest in-window update is then newer and
        // must be the last directive the model sees. Only that single newest entry is appended,
        // so a superseded directive can never land after the current one.
        let mut newest_window_directive: Option<(String, String)> = None;
        for entry in &journal_entries[journal_scan_start..] {
            if entry.kind == "task.input" {
                if let Some(txt) = entry.data.get("text").and_then(|v| v.as_str()) {
                    let t = txt.trim();
                    if !t.is_empty()
                        && t != snap.directive.trim()
                        && !t.starts_with("[Provider 失败闭合上报")
                    {
                        followup_inputs.push((
                            format!("[最新回复/输入 @ {}]\n{}", entry.ts, t),
                            false,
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
            } else if entry.kind == "task.updated" {
                if let Some(d) = entry.data.get("directive").and_then(|v| v.as_str()) {
                    let t = d.trim();
                    if !t.is_empty() {
                        if resumed_live {
                            // Every in-window entry is unconsumed by construction; Journal order
                            // is commit order, so appending them preserves monotonic time order.
                            followup_inputs.push((
                                format!("[任务指令更新 @ {}]\n{}", entry.ts, t),
                                true,
                            ));
                        } else {
                            newest_window_directive =
                                Some((entry.ts.clone(), t.to_string()));
                        }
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
        // Fresh path: `snap` is captured before this assembly (`turn_loop/mod.rs`), so the window
        // can already hold a newer committed directive. Only the NEWEST in-window update is
        // appended, and it is appended after the prefix directive, so a superseded directive can
        // never land after the current one. The text comparison here only suppresses restating an
        // instruction that is already present verbatim in the prefix; it never decides consumption
        // (the returned cursor advances past the entry either way).
        if !resumed_live {
            if let Some((ts, d)) = newest_window_directive {
                if d != snap.directive.trim() {
                    followup_inputs.push((format!("[任务指令更新 @ {}]\n{}", ts, d), true));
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
        if !followup_inputs.is_empty() {
            // Keep the existing eight-entry tail bound for ordinary user decisions, but never
            // truncate retained task.updated entries: each committed directive in the resumed
            // Journal window must enter messages in append order, or its cursor would claim a
            // delivery that never happened.
            let ordinary_count = followup_inputs.iter().filter(|(_, is_update)| !*is_update).count();
            let ordinary_start = ordinary_count.saturating_sub(8);
            let mut ordinary_seen = 0;
            let rendered: Vec<&str> = followup_inputs
                .iter()
                .filter_map(|(input, is_update)| {
                    if *is_update {
                        Some(input.as_str())
                    } else {
                        let keep = ordinary_seen >= ordinary_start;
                        ordinary_seen += 1;
                        keep.then_some(input.as_str())
                    }
                })
                .collect();
            let recent_inputs = rendered.join("\n\n");
            messages.push(ModelMessage {
                role: MessageRole::User,
                content: format!(
                    "<latest-user-decisions count=\"{}\">\n以下是用户或派发方对你上一轮提问/审批的最新明确回复与补充指令。你必须严格按最新回复立即推进执行或派发，严禁重复提出用户已经拍板的问题：\n\n{}\n</latest-user-decisions>",
                    rendered.len(),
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
}
