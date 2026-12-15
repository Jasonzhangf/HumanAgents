use super::*;

/// Positions produced by the layer table, independent of the user's message text.
pub(crate) struct TurnLayout {
    pub journal_len: usize,
    pub frozen_len: usize,
    pub history_boundary: usize,
    pub has_handoff: bool,
    pub latest_instruction: String,
}

impl TurnLayout {
    fn fold_history<'a>(
        &self,
        snap: &'a TaskSnapshot,
        messages: &mut [ModelMessage],
    ) -> Option<&'a str> {
        let (id, history) =
            ha_operators::context_op::folded_history(&snap.checkpoints, self.history_boundary)?;
        messages[self.frozen_len - 1].content = history;
        Some(id)
    }
}

fn context_error(code: &str, message: impl Into<String>) -> RetryError {
    RetryError {
        code: code.into(),
        message: message.into(),
        retryable: false,
    }
}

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
        ).unwrap();
        let context = messages.iter().map(|m| m.content.as_str()).collect::<Vec<_>>().join("\n");
        assert!(context.contains("Keep the API shape and fix the null case."), "exact rejection feedback missing: {context}");
        assert!(context.contains("delivered implementation details"), "submitted result missing: {context}");
        assert!(context.contains("Repair the requested behavior"), "original task directive missing: {context}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

impl KernelRuntime {
    /// Role-only catalogue for clients without a task or node context.
    pub fn resolve_tools_for_role(
        role: ConsoleAgentRole,
        subagent_role: Option<ha_types::SubagentRole>,
    ) -> Vec<ToolDefinition> {
        ha_operators::fsm::resolve_role_tool_definitions(role, subagent_role)
    }

    pub(super) fn turn_tool_policy(
        &self,
        role: ConsoleAgentRole,
        task: Option<&TaskSnapshot>,
    ) -> ha_operators::fsm::TurnToolPolicy {
        ha_operators::fsm::resolve_turn_tool_policy(&ha_operators::fsm::TurnToolPolicyInput {
            role,
            subagent_role: task.and_then(|s| s.subagent_role),
            is_design_agent: task.is_some_and(|s| s.is_design_member()),
            write_scope: task.map_or(&[], |s| s.write_scope.as_slice()),
            is_active_ceo_node: self.is_active_ceo_node(),
        })
    }

    /// Single source of truth for static system prompt assembly (role prompt + workspace overlay).
    pub fn assemble_static_prompt_for_role(
        role: ConsoleAgentRole,
        subagent_role: Option<ha_types::SubagentRole>,
        workspace_cwd: Option<&str>,
    ) -> String {
        let role_prompt = ha_config::prompt_profile(role, subagent_role).prompt.trim();
        let routed_skills = ha_config::routed_skills_for_agent(role, subagent_role);
        ha_operators::context_op::assemble_static_system_prompt_with_skills(
            role_prompt,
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
        let role_prompt = ha_config::prompt_profile(role, subagent_role)
            .prompt
            .trim()
            .to_owned();
        let system_prompt =
            Self::assemble_static_prompt_for_role(role, subagent_role, effective_cwd.as_deref());
        let tools = self
            .turn_tool_policy(role, latest_task.map(|t| &t.snapshot))
            .tools;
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
    ) -> Result<(Vec<ModelMessage>, TurnLayout), ha_types::KernelError> {
        let journal_entries = self.store.replay(&self.store.journal_path(task_id));
        let journal_len_at_start = journal_entries.len();
        use ha_operators::context_op::{build_memory_reference_message, layers::*, wrap_history};
        let mut layers = Layers::default();
        let (prefix_rules, tail_rules) = turn_sections();
        let system = Self::assemble_static_prompt_for_role(
            role,
            snap.subagent_role,
            snap.workspace_cwd.as_deref(),
        );
        layers.put(Layer::System, system, vec![]);
        let memory = self.build_scoped_core_memory_prompt(role, snap.project_id.as_deref());
        if let Some(message) = build_memory_reference_message(&memory) {
            layers.put(Layer::Memory, message, vec![]);
        }
        if let Some(message) = self.build_explicit_persona_and_user_prompt(role) {
            layers.put(Layer::Persona, message, vec![]);
        }
        layers.put(
            Layer::Directive,
            snap.directive.clone(),
            snap.images.clone(),
        );
        let history_boundary =
            ha_operators::context_op::committed_boundary(&snap.checkpoints, &journal_entries);
        let history = ha_operators::context_op::render_history(&snap.checkpoints, history_boundary);
        if let Some(message) = wrap_history(history) {
            layers.put(Layer::Checkpoints, message, vec![]);
        }
        let mut messages = layers.compose(prefix_rules, vec![]);
        let mut layout = TurnLayout {
            journal_len: journal_len_at_start,
            frozen_len: messages.len(),
            history_boundary,
            has_handoff: false,
            latest_instruction: snap.directive.clone(),
        };
        let mut journal_scan_start = 0;
        let mut live = vec![];
        let mut resumed_live = false;
        if let Some(mut ctx) = self.take_live_turn_context(task_id) {
            let seen = ctx.seen_journal_len;
            let valid = ctx.holder == *holder
                && ctx.role == role
                && ctx.workspace_cwd == snap.workspace_cwd
                && !ctx.messages.is_empty()
                && seen <= journal_len_at_start;
            let completed = journal_entries
                .iter()
                .take(seen)
                .rev()
                .find_map(|entry| completion_boundary(entry).transpose())
                .transpose()?
                .unwrap_or(false);
            let same = ctx.messages.starts_with(&messages)
                && ctx.checkpoint_count == snap.checkpoints.len();
            match resume(
                valid,
                snap.status,
                snap.stage,
                snap.archived,
                completed,
                same,
            ) {
                Resume::Continue => {
                    journal_scan_start = seen;
                    resumed_live = true;
                    live = ctx.messages.split_off(messages.len());
                }
                Resume::Refresh => {
                    // Never retain a stale system, directive, memory or checkpoint block.
                    // A still-active assistant's work and tool results remain paired.
                    if let Some(i) = ctx
                        .messages
                        .iter()
                        .position(|m| m.role == MessageRole::Assistant)
                    {
                        live = ctx.messages.split_off(i);
                    }
                }
                Resume::Rebuild => {}
            }
            ha_operators::context_op::sanitize_tool_call_pairing(&mut live);
            layout.has_handoff = !live.is_empty()
                && journal_entries[..seen.min(journal_entries.len())]
                    .iter()
                    .rev()
                    .find_map(|entry| {
                        if entry.kind == FOLD_EVENT { return Some(Ok(entry)); }
                        completion_boundary(entry)
                            .map(|boundary| (boundary == Some(true)).then_some(entry))
                            .transpose()
                    })
                    .transpose()?
                    .and_then(|e| e.data.get("hasHandoff"))
                    .and_then(Value::as_bool)
                    == Some(true);
        }
        let mut followup_inputs = Vec::new();
        let mut latest_human = None;
        let mut active_provider_notices = Vec::new();
        for (position, entry) in journal_entries.iter().enumerate() {
            match input_source(&entry.kind) {
                None => continue,
                Some(source) if position < journal_scan_start && source != InputSource::Input => {
                    continue
                }
                Some(InputSource::Input) => {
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
                    let spec =
                        ha_operators::fsm::classify_task_input_source(src, is_steer, is_answer)?;
                    let text = entry
                        .data
                        .get("text")
                        .or_else(|| entry.data.get("directive"))
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .trim();
                    if spec.is_human_origin && !text.is_empty() {
                        layout.latest_instruction = text.to_string();
                    }
                    if position < journal_scan_start {
                        continue;
                    }
                    let images = entry
                        .data
                        .get("images")
                        .and_then(|v| {
                            serde_json::from_value::<Vec<ha_types::ImageAttachment>>(v.clone()).ok()
                        })
                        .unwrap_or_default();
                    if !text.is_empty() || !images.is_empty() {
                        if spec.is_human_origin {
                            latest_human = Some(followup_inputs.len());
                        }
                        followup_inputs.push((
                            format!("[{} @ {}]\n{}", spec.model_tag_zh, entry.ts, text),
                            images,
                        ));
                    }
                }
                Some(InputSource::Wake) => {
                    if let Some(txt) = entry
                        .data
                        .get("nudge")
                        .or_else(|| entry.data.get("directive"))
                        .and_then(|v| v.as_str())
                    {
                        let t = txt.trim();
                        if !t.is_empty() {
                            followup_inputs
                                .push((format!("[框架自愈唤醒 @ {}]\n{}", entry.ts, t), vec![]));
                        }
                    }
                }
                Some(InputSource::Provider) => {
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
            let start = followup_inputs.len().saturating_sub(RECENT_INPUTS);
            let mut images = Vec::new();
            let mut recent = Vec::new();
            for (index, (text, attachments)) in followup_inputs.into_iter().enumerate() {
                if index < start && Some(index) != latest_human {
                    continue;
                }
                recent.push(text);
                images.extend(attachments);
            }
            layers.put(Layer::Followup, format!(
                "<latest-user-decisions count=\"{}\">\n以下为按时间排列的最新回复与补充指令，用户的最新决定优先。\n\n{}\n</latest-user-decisions>",
                recent.len(), recent.join("\n\n")
            ), images);
        }
        if !executor_notices.is_empty() {
            layers.put(Layer::Executor, format!(
                "<runtime-executor-notice count=\"{}\">\n运行时阻断通知，禁止重试被拒的命令，其余工作继续推进，收口时登记待处理项。\n{}\n</runtime-executor-notice>",
                executor_notices.len(), executor_notices.join("\n\n")
            ), vec![]);
        }
        if !active_provider_notices.is_empty() {
            layers.put(Layer::Provider, format!(
                "<runtime-provider-notice count=\"{}\">\n尚未收口的子任务 Provider 故障通知，不属于用户输入。\n{}\n</runtime-provider-notice>",
                active_provider_notices.len(), active_provider_notices.join("\n\n")
            ), vec![]);
        }
        let unread_inbox = self.read_agent_inbox_unread(holder, false);
        if !unread_inbox.is_empty() {
            let inbox_lines: Vec<String> = unread_inbox
                .iter()
                .take(INBOX_LIMIT)
                .map(|e| {
                    let d = e.get("data").unwrap_or(e);
                    let from = d.get("from").and_then(|v| v.as_str()).unwrap_or("unknown");
                    let subj = d.get("subject").and_then(|v| v.as_str()).unwrap_or("");
                    let body = d.get("body").and_then(|v| v.as_str()).unwrap_or("");
                    format!(
                        "- [来自 {from} · {subj}] {}",
                        body.chars().take(INBOX_BODY_CHARS).collect::<String>()
                    )
                })
                .collect();
            let unread_xml = format!(
                "<unread-inbox count=\"{}\">\n{}\n</unread-inbox>",
                unread_inbox.len(),
                inbox_lines.join("\n")
            );
            layers.put(Layer::Inbox, unread_xml, vec![]);
        }
        if !resumed_live && ha_config::prompt_profile(role, snap.subagent_role).manager_diagnosis {
            let diag = self.diagnose_project_scope(snap.project_id.as_deref());
            if !diag.anomalies.is_empty()
                || (snap.turn_count > 1 && !diag.prioritized_runnable.is_empty())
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
                layers.put(Layer::Diagnosis, format!(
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
                    vec![],
                );
            }
        }

        if let Some(inbox_block) =
            self.drain_and_consume_agent_inbox_for_turn(holder, Some(task_id))
        {
            let swarm_updates_xml = format!("<swarm-updates>\n{inbox_block}\n</swarm-updates>");
            layers.put(Layer::Swarm, swarm_updates_xml, vec![]);
        }

        messages.extend(layers.compose(tail_rules, live));
        Ok((messages, layout))
    }

    pub(super) fn fail_context_preparation(
        &self,
        task_id: &str,
        reason: &RetryError,
        changes: &[FileChangeRecord],
    ) {
        let failure = BTreeMap::from([
            ("code".into(), json!(reason.code)),
            ("message".into(), json!(reason.message)),
            ("retryable".into(), json!(reason.retryable)),
        ]);
        if let Err(err) =
            self.store
                .append(&self.store.journal_path(task_id), "task.failed", failure)
        {
            eprintln!("prepare context {task_id}: {reason}, journal: {err}");
        }
        self.ensure_terminal_checkpoint_and_summary(
            task_id,
            "failed",
            Some(&reason.to_string()),
            "上下文准备",
            changes,
        );
    }

    pub(super) fn prepare_agy_context(
        &self,
        task_id: &str,
        snap: &TaskSnapshot,
        holder: &str,
        provider: &str,
        endpoint: &ha_types::ModelEndpointConfig,
        mode: &str,
        layout: &TurnLayout,
        messages: &mut [ModelMessage],
        prompt: Option<&ha_operators::context_op::layers::TransientPrompt>,
    ) -> Result<crate::agy_backend::AgyRequest, RetryError> {
        use crate::agy_backend::*;
        use ha_operators::context_op::budget::*;
        use ha_operators::fsm::approval_policy_op::{
            lookup_role_scope_and_tool, resolve_role_profile_id, ExecutionScopeKind,
        };
        let cwd = snap
            .workspace_cwd
            .as_ref()
            .map(PathBuf::from)
            .filter(|p| p.is_dir())
            .unwrap_or_else(|| self.config.agent_cwd.clone());
        let cwd_name = cwd.display().to_string();
        let profile = resolve_role_profile_id(
            ConsoleAgentRole::from_agent_key(holder),
            snap.subagent_role,
            snap.is_design_member(),
            !snap.write_scope.is_empty(),
        );
        let readonly = matches!(
            lookup_role_scope_and_tool(profile).execution_scope,
            ExecutionScopeKind::ReadOnly
                | ExecutionScopeKind::Global
                | ExecutionScopeKind::MemoryRootOnly
        );
        let custom = self
            .read_state()
            .provider_pool
            .get(provider)
            .and_then(|e| e.custom_system_prompt.clone());
        let session_path = match agy_session_policy(prompt.is_some()) {
            AgySessionPolicy::Reusable => {
                let scope = resolve_agy_session_scope(
                    holder, task_id, snap.parent_task_id.is_some(), snap.subagent_role,
                );
                Some(agy_session_path(&self.config.data_root, scope))
            }
            AgySessionPolicy::Isolated => None,
        };
        let budget = Budget::new(self.config.context_window_tokens, endpoint, &[]);
        let port = self.config.port;
        let mut pressure = 0;
        let session = session_path
            .as_deref()
            .map(|path| load_reusable_agy_session(path, &endpoint.model, mode, &cwd_name, provider, readonly))
            .transpose()
            .map_err(|err| RetryError {
                code: "context.agy_session".into(),
                message: format!("无法读取 AGY 会话记录：{err}"),
                retryable: false,
            })?
            .flatten();
        if let Some(rec) = session {
            // The last user-role layer may be a checkpoint reference or a diagnostic.
            // Keep the user's instruction and the pending inputs together on resume.
            let mut delta = layout.latest_instruction.clone();
            for msg in &messages[layout.frozen_len..] {
                if msg.role == MessageRole::User && msg.content != layout.latest_instruction {
                    delta.push_str("\n\n");
                    delta.push_str(&msg.content);
                }
            }
            if rec.last_task_id.as_deref() != Some(task_id) {
                use ha_operators::stream_fold_op::{agy_prompt_template, AgyPromptTemplateKind};
                delta = if agy_prompt_template(mode, snap.subagent_role, readonly)
                    == AgyPromptTemplateKind::NativeOrchestratorWithKernelBridge {
                    format!("[当前任务 ID: {task_id}，kernel-tool 端点：http://127.0.0.1:{port}/api/tasks/{task_id}/kernel-tool]\n{delta}")
                } else {
                    format!("[当前任务 ID: {task_id}]\n{delta}")
                };
            }
            if budget.admits_resume(rec.cumulative_tokens, &delta) {
                return Ok(AgyRequest {
                    cwd,
                    readonly,
                    payload: delta,
                    session_path,
                    resume: Some(rec),
                });
            }
            pressure = (rec.cumulative_tokens as usize).saturating_add(estimate(&delta));
        }
        let reminder = prompt.map(|p| p.message());
        let render = |rows: &[ModelMessage]| {
            let join = |system| {
                rows.iter()
                    .chain(reminder.as_ref())
                    .filter(|m| (m.role == MessageRole::System) == system)
                    .map(|m| m.content.as_str())
                    .collect::<Vec<_>>()
                    .join("\n\n")
            };
            let mut system = join(true);
            let mut user = join(false);
            if let Some(extra) = custom.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                if mode == "native" {
                    user = format!("[深度客制化提示词]\n{extra}\n\n{user}");
                } else {
                    system = format!("{system}\n\n[深度客制化提示词]\n{extra}");
                }
            }
            build_agy_prompt_payload(
                mode,
                snap.subagent_role,
                readonly,
                task_id,
                holder,
                &cwd_name,
                port,
                &system,
                &user,
            )
        };
        let mut payload = render(messages);
        let before = pressure.max(estimate(&payload));
        if budget.decide(Stage::Live, before) == Action::Fold {
            let through = layout.fold_history(snap, messages);
            payload = render(messages);
            self.commit_fold(
                task_id,
                layout,
                &budget,
                before,
                estimate(&payload),
                through,
            )?;
        }
        Ok(AgyRequest {
            cwd,
            readonly,
            payload,
            session_path,
            resume: None,
        })
    }

    pub(super) async fn compact_turn_context(
        &self,
        task_id: &str,
        provider_id: &str,
        snap: &TaskSnapshot,
        layout: &mut TurnLayout,
        request: &mut ModelRequest,
        prompt: Option<&ModelMessage>,
        retries: &mut RetryBudget,
    ) -> Result<bool, RetryError> {
        use ha_operators::context_op::budget::*;
        let budget = Budget::new(
            self.config.context_window_tokens,
            &request.endpoint,
            &request.tools,
        );
        let before = budget.tokens_with_prompt(&request.messages, prompt);
        if budget.decide(Stage::Live, before) == Action::Send {
            return Ok(false);
        }

        // The final frozen layer is the checkpoint reference. Only a real
        // pressure event may replace it. Never advance it on a normal append.
        let through = layout.fold_history(snap, &mut request.messages);
        let folded = budget.tokens_with_prompt(&request.messages, prompt);
        if budget.decide(Stage::Folded, folded) == Action::Summarize {
            self.summarize_live_work(request, provider_id, layout, snap, &budget, retries)
                .await?;
            layout.has_handoff = true;
        }
        let after = budget.tokens_with_prompt(&request.messages, prompt);
        self.commit_fold(task_id, layout, &budget, before, after, through)?;
        Ok(true)
    }

    fn commit_fold(
        &self,
        task_id: &str,
        layout: &TurnLayout,
        budget: &ha_operators::context_op::budget::Budget,
        before: usize,
        after: usize,
        through: Option<&str>,
    ) -> Result<(), RetryError> {
        use ha_operators::context_op::layers::FOLD_EVENT;
        budget.require_final(after)?;
        let receipt = BTreeMap::from([
            ("estimatedTokensBefore".into(), json!(before)),
            ("estimatedTokensAfter".into(), json!(after)),
            ("historyThroughId".into(), json!(through)),
            ("hasHandoff".into(), json!(layout.has_handoff)),
        ]);
        self.store
            .append(&self.store.journal_path(task_id), FOLD_EVENT, receipt)
            .map_err(|err| context_error("context.journal", format!("无法记录折叠边界 {err}")))?;
        Ok(())
    }

    async fn summarize_live_work(
        &self,
        request: &mut ModelRequest,
        provider_id: &str,
        layout: &TurnLayout,
        snap: &TaskSnapshot,
        budget: &ha_operators::context_op::budget::Budget,
        retries: &mut RetryBudget,
    ) -> Result<(), RetryError> {
        use ha_operators::context_op::{budget::*, build_live_turn_compaction_instruction};
        let tail = &request.messages[layout.frozen_len..];
        let latest = tail
            .iter()
            .rposition(|m| m.role == MessageRole::Assistant)
            .ok_or_else(|| {
                context_error(
                    "context.budget",
                    format!(
                        "固定上下文和当前输入已达到折叠阈值 {}，没有可折叠的轮内工作",
                        budget.trigger
                    ),
                )
            })?;
        // Keep user messages, then the entire newest assistant/tool batch.
        // Older work is evidence for the handoff only, never unpaired wire calls.
        let mut prefix = request.messages[..layout.frozen_len].to_vec();
        prefix.extend(
            tail[..latest]
                .iter()
                .filter(|m| m.role == MessageRole::User)
                .cloned(),
        );
        let mut recent = tail[latest..].to_vec();
        let mut compact = ModelRequest {
            endpoint: request.endpoint.clone(),
            tools: request.tools.clone(),
            cache_key: request.cache_key.clone(),
            session_id: request.session_id.clone(),
            stream: false,
            messages: prefix.clone(),
        };
        let mut instruction =
            build_live_turn_compaction_instruction(&layout.latest_instruction, &snap.checkpoints);
        // A successful handoff occupies the first assistant slot in the
        // active section. Reserve it before taking excerpts of ordinary work.
        let mut older = &tail[..latest];
        if layout.has_handoff {
            let previous = older
                .iter()
                .position(|m| m.role == MessageRole::Assistant && m.tool_calls.is_empty())
                .ok_or_else(|| context_error("context.handoff", "缺少已提交的轮内交接"))?;
            compact.messages.push(older[previous].clone());
            older = &older[previous + 1..];
        }
        let mut evidence = Vec::new();
        let mut left = (budget.trigger / 4).min(32768).min(
            budget
                .limit
                .saturating_sub(budget.tokens(&compact.messages) + instruction.len()),
        );
        for item in older.iter().rev().filter(|m| m.role != MessageRole::User) {
            if left == 0 {
                break;
            }
            let line = format!("{:?} {:?} {}", item.role, item.tool_calls, item.content);
            let part: String = line.chars().take(left).collect();
            left -= part.chars().count();
            evidence.push(part);
        }
        if !evidence.is_empty() {
            evidence.reverse();
            instruction = format!(
                "<prior-work>\n{}\n</prior-work>\n{instruction}",
                evidence.join("\n")
            );
        }
        let prompt = ModelMessage {
            role: MessageRole::User,
            content: instruction,
            images: vec![],
            tool_calls: vec![],
            tool_call_id: None,
        };
        let recent_start = compact.messages.len();
        compact.messages.extend_from_slice(&recent);
        compact.messages.push(prompt);
        if budget.decide(Stage::Folded, budget.tokens(&compact.messages)) == Action::Summarize {
            excerpt_work(&mut recent, (budget.trigger / 8).clamp(256, 8192));
            compact.messages[recent_start..recent_start + recent.len()].clone_from_slice(&recent);
        }
        let (summary, _) = self
            .invoke_auxiliary_model(&compact, provider_id, "context_compact", Some(&snap.task_id), retries)
            .await
            .map_err(|err| RetryError { retryable: false, ..err })?;
        if summary.trim().is_empty() {
            return Err(context_error(
                "context.budget.empty_handoff",
                "轮内交接为空",
            ));
        }
        prefix.push(ModelMessage {
            role: MessageRole::Assistant,
            content: format!(
                "<live-turn-compaction>\n{}\n</live-turn-compaction>",
                summary.trim()
            ),
            images: vec![],
            tool_calls: vec![],
            tool_call_id: None,
        });
        prefix.extend(recent);
        request.messages = prefix;
        Ok(())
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
            .position(|e| ha_operators::context_op::layers::input_source(&e.kind).is_some())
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
                && ha_operators::context_op::layers::input_source(&e.kind).is_some()
        })
    }
}
