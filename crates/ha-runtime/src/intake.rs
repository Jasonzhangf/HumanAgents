use crate::CreateTrustLevel;
use crate::KernelRuntime;
use ha_operators::intake_op::ExplicitIntakeDecision;
use ha_operators::task_ops::TaskCreateInput;
use ha_types::{
    ImageAttachment, KernelError, MessageRole, ModelMessage, ModelRequest, TaskStatus,
    DEFAULT_CEO_AGENT_KEY,
};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::Arc;

impl KernelRuntime {
    pub fn route_to_project_explicit(
        self: &Arc<Self>,
        eff_agent: &str,
        project_id: &str,
        directive: &str,
        images: Vec<ImageAttachment>,
        provider_id: Option<String>,
    ) -> Result<Value, KernelError> {
        let target_explicit =
            ha_types::agent_key_for_project(project_id, ha_types::ConsoleAgentRole::Explicit);
        let proj_cwd = self.find_project_cwd(project_id);
        let caller_label = ha_types::display_name_for_agent_key(eff_agent);
        self.append_chat(
            "user",
            &format!("[来自 {caller_label} 路由] {directive}"),
            Some(&target_explicit),
            None,
            &images,
        );
        // Strictly obey the cross-project encapsulation boundary: land on `<project>:explicit`,
        // keeping `eff_agent` as `creator_id` so `<project>:explicit` dispatches internally and reports back.
        let created = self.create_task(
            TaskCreateInput {
                title: directive.chars().take(60).collect(),
                directive: directive.to_string(),
                project_id: Some(project_id.to_string()),
                creator_id: Some(eff_agent.to_string()),
                initial_owner: Some(target_explicit.clone()),
                agent_key: Some(target_explicit.clone()),
                workspace_cwd: proj_cwd,
                provider_id,
                images,
                ..Default::default()
            },
            true,
            CreateTrustLevel::Internal,
        )?;
        self.append_chat(
            "system",
            &format!(
                "已路由至项目「{project_id}」的显式 Agent（{target_explicit}），任务 {} 由对方显式 Agent 自行拆解派发",
                created.snapshot.task_id
            ),
            Some(eff_agent),
            Some(&created.snapshot.task_id),
            &[],
        );
        Ok(json!({
            "decision": {
                "kind": "route_project",
                "projectId": project_id,
                "targetExplicitAgent": target_explicit,
            },
            "task": created
        }))
    }

    /// Evaluates whether `agent_key` is genuinely busy with an active turn that blocks new
    /// human-origin input, strictly driven by `CONTROL_PLANE_PREEMPTION_TABLE` and
    /// `effective_runtime_slot`:
    /// - Running `:implicit` workers (even if `current_owner` points to `:explicit`) NEVER mark `:explicit` busy.
    /// - Background-origin turns (`ticket_wakeup`, `framework_watchdog`, `comm_send`, `WakeupRelay`)
    ///   on `:explicit`/`:ceo` yield (`PreemptActiveBackground`), so human input is NEVER queued behind them.
    pub fn is_agent_busy_for_user_input(&self, agent_key: &str) -> bool {
        let is_control_plane = ha_operators::fsm::lookup_role_policy_for_key(
            agent_key,
            None,
            ha_types::is_design_agent_key(agent_key),
        )
        .is_control_plane_slot;
        let st = self.read_state();
        let mut has_active_human = false;
        let mut has_active_bg = false;
        for aid in &st.active {
            if let Some(t) = st.tasks.get(aid) {
                let genuinely_running = !t.archived
                    && t.stage != Some(ha_types::TaskStage::Closed)
                    && matches!(
                        t.status,
                        TaskStatus::Running | TaskStatus::Queued | TaskStatus::Created
                    );
                if genuinely_running && ha_operators::fsm::effective_runtime_slot(t) == agent_key {
                    if t.last_input_is_human_origin {
                        has_active_human = true;
                    } else {
                        has_active_bg = true;
                    }
                }
            }
        }
        ha_operators::fsm::evaluate_control_plane_preemption(
            ha_operators::fsm::ControlPlanePreemptionFacts {
                is_control_plane,
                incoming_is_human_origin: true,
                has_active_human_turn: has_active_human,
                has_active_background_turn: has_active_bg,
            },
        ) == ha_operators::fsm::ControlPlanePreemptionAction::SerializeWait
    }

    pub fn user_fifo_delivery_event_id(prompt_id: &str) -> String {
        format!("event:user_fifo:{}", prompt_id.trim())
    }

    /// True if queued user prompt `prompt_id` was durably accepted by its target journal.
    /// A chat entry bound to a task with an unresolved approval is only a session projection;
    /// it cannot acknowledge the FIFO item before the task accepts the answer.
    pub fn is_user_fifo_item_already_delivered(&self, agent_key: &str, prompt_id: &str) -> bool {
        let ev_id = Self::user_fifo_delivery_event_id(prompt_id);
        let state = self.read_state();
        let task_receipt = state
            .tasks
            .values()
            .find(|t| t.consumed_delivery_ids.iter().any(|x| x == &ev_id));
        let chat_history = self.store.replay(&self.chat_path(Some(agent_key)));
        let chat_has_receipt = chat_history
            .iter()
            .rev()
            .find(|e| {
                e.data.get("deliveryEventId").and_then(|v| v.as_str()) == Some(ev_id.as_str())
            });
        if let Some(task) = task_receipt {
            // `task.input` is written before `task.approval_resolved` so it can be replayed
            // idempotently after a partial failure. Keep the FIFO item until the approval
            // lifecycle has actually left its pending state.
            if task.pending_approval.is_none() {
                return true;
            }
            return false;
        }
        if let Some(chat_entry) = chat_has_receipt {
            let task_id = chat_entry.data.get("taskId").and_then(Value::as_str);
            if task_id.is_some_and(|id| {
                state
                    .tasks
                    .get(id)
                    .is_some_and(|task| task.pending_approval.is_some())
            }) {
                return false;
            }
            return true;
        }
        false
    }

    pub async fn promote_queued_prompt_to_steer(
        self: &Arc<Self>,
        id: &str,
    ) -> Result<Value, KernelError> {
        let Some(item) = self.peek_queued_prompt_by_id(id) else {
            return Err(KernelError::Invalid(format!(
                "queued prompt not found: {id}"
            )));
        };
        let ev_id = Self::user_fifo_delivery_event_id(&item.id);
        let res = if self.is_user_fifo_item_already_delivered(&item.agent_key, &item.id) {
            json!({
                "decision": { "kind": "deduplicated", "queuedPromptId": item.id },
                "deduplicated": true
            })
        } else {
            self.receive_chat_with_provider_and_delivery_id(
                &item.text,
                Some(&item.agent_key),
                item.task_id.as_deref(),
                item.images,
                item.provider_id.as_deref(),
                Some("steer"),
                Some(&ev_id),
            )
            .await?
        };
        self.try_ack_queued_prompt_by_id(id)?;
        Ok(res)
    }

    /// Single-item FIFO post-ack flush preserving each queued item's `task_id`, guarded by a
    /// per-agent in-flight lock (`flushing_user_fifo_agents`) and durable `event:user_fifo:<id>`
    /// consumption tracking so neither concurrent flush calls nor post-delivery ack write failures
    /// across restarts can ever double-consume a queued user message.
    pub async fn flush_queued_prompts_if_agent_idle(self: &Arc<Self>, agent_key: &str) {
        struct UserFifoFlushGuard<'a> {
            rt: &'a KernelRuntime,
            agent_key: String,
        }
        impl Drop for UserFifoFlushGuard<'_> {
            fn drop(&mut self) {
                self.rt
                    .write_state()
                    .flushing_user_fifo_agents
                    .remove(&self.agent_key);
            }
        }
        let acquired = {
            let mut st = self.write_state();
            st.flushing_user_fifo_agents.insert(agent_key.to_string())
        };
        if !acquired {
            return;
        }
        let _guard = UserFifoFlushGuard {
            rt: self.as_ref(),
            agent_key: agent_key.to_string(),
        };

        while !self.is_agent_busy_for_user_input(agent_key) {
            let Some(front) = self.peek_next_queued_prompt_for_agent(agent_key) else {
                break;
            };
            if self.is_user_fifo_item_already_delivered(agent_key, &front.id) {
                if let Err(ack_err) = self.try_ack_queued_prompt_by_id(&front.id) {
                    eprintln!(
                        "[intake] FIFO queued prompt {} already delivered for {agent_key}, but ack write-off failed: {ack_err}",
                        front.id
                    );
                    self.broadcast_update(
                        "chat.queue.updated",
                        json!({
                            "agentKey": agent_key,
                            "queuedPromptId": front.id,
                            "stage": "user_fifo_ack_recovery",
                            "error": ack_err.to_string(),
                        }),
                    );
                    break;
                }
                continue;
            }
            let ev_id = Self::user_fifo_delivery_event_id(&front.id);
            let delivered = self
                .receive_chat_with_provider_and_delivery_id(
                    &front.text,
                    Some(agent_key),
                    front.task_id.as_deref(),
                    front.images.clone(),
                    front.provider_id.as_deref(),
                    Some("flush"),
                    Some(&ev_id),
                )
                .await;
            match delivered {
                Ok(_) => {
                    if let Err(ack_err) = self.try_ack_queued_prompt_by_id(&front.id) {
                        eprintln!(
                            "[intake] FIFO queued prompt {} delivered for {agent_key}, but queue write-off failed (protected against replay by {ev_id}): {ack_err}",
                            front.id
                        );
                        self.broadcast_update(
                            "chat.queue.updated",
                            json!({
                                "agentKey": agent_key,
                                "queuedPromptId": front.id,
                                "deliveryEventId": ev_id,
                                "stage": "user_fifo_ack",
                                "error": ack_err.to_string(),
                            }),
                        );
                        break;
                    }
                }
                Err(err) => {
                    eprintln!(
                        "[intake] FIFO queued prompt {} delivery failed for {agent_key}, keeping item un-acked: {err}",
                        front.id
                    );
                    break;
                }
            }
        }
    }

    pub async fn receive_chat(
        self: &Arc<Self>,
        text: &str,
        agent_key: Option<&str>,
        task_id: Option<&str>,
        images: Vec<ImageAttachment>,
    ) -> Result<Value, KernelError> {
        self.receive_chat_with_provider(text, agent_key, task_id, images, None, None)
            .await
    }

    pub async fn receive_chat_with_provider(
        self: &Arc<Self>,
        text: &str,
        agent_key: Option<&str>,
        task_id: Option<&str>,
        images: Vec<ImageAttachment>,
        provider_id: Option<&str>,
        mode: Option<&str>,
    ) -> Result<Value, KernelError> {
        self.receive_chat_with_provider_and_delivery_id(
            text,
            agent_key,
            task_id,
            images,
            provider_id,
            mode,
            None,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn receive_chat_with_provider_and_delivery_id(
        self: &Arc<Self>,
        text: &str,
        agent_key: Option<&str>,
        task_id: Option<&str>,
        images: Vec<ImageAttachment>,
        provider_id: Option<&str>,
        mode: Option<&str>,
        delivery_event_id: Option<&str>,
    ) -> Result<Value, KernelError> {
        let chosen_provider = provider_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let eff_agent = agent_key.unwrap_or(DEFAULT_CEO_AGENT_KEY);
        // Strict User-Entry Boundary: non-interactive agents (Implicit / Memory) MUST NEVER accept
        // direct user chat or commands; direct user input enters through CEO / Project Explicit / Project Auditor.
        let eff_role_guard = ha_types::ConsoleAgentRole::from_agent_key(eff_agent);
        if !matches!(
            eff_role_guard,
            ha_types::ConsoleAgentRole::Ceo
                | ha_types::ConsoleAgentRole::Explicit
                | ha_types::ConsoleAgentRole::Auditor
        ) {
            let pid = ha_types::project_id_from_agent_key(eff_agent);
            let explicit_role = if ha_types::is_global_project(pid) {
                ha_types::ConsoleAgentRole::Ceo
            } else {
                ha_types::ConsoleAgentRole::Explicit
            };
            let explicit_key = ha_types::sibling_agent_key(eff_agent, explicit_role);
            return Err(KernelError::Invalid(format!(
                "角色入口红线：非显式 Agent（{eff_agent}）不接受用户直接对话或命令入口，所有入口与出口均归属派发方（{explicit_key}）。请向 {explicit_key} 发送指令。"
            )));
        }
        // Single authoritative FSM gate (`TaskOp::AcceptHumanReply`):
        // only match tasks genuinely waiting on human input (`requires_human == true` or
        // `current_approver == "human"`). NEVER hijack a user's chat onto an internal approval.
        let is_waiting_on_human = |snap: &ha_types::TaskSnapshot| {
            ha_operators::fsm::is_task_op_enabled(
                &ha_operators::fsm::enabled_task_operations(
                    snap,
                    &ha_operators::fsm::TaskOpContext::default(),
                ),
                ha_operators::fsm::TaskOp::AcceptHumanReply,
            )
        };
        // Only auto-route an untargeted (`task_id == None`) chat message into approval resolution
        // when there is UNAMBIGUOUSLY a single direct waiting task owned by `eff_agent` itself.
        // When multiple approvals are pending or belong to background implicit/worker tasks,
        // NEVER hijack the user's free-text chat: the Explicit/CEO agent must stay able to
        // receive new instructions while pending approvals remain answerable via their card (`taskId`).
        let waiting_tid = match task_id {
            Some(tid) => Some(tid.to_string()),
            None => {
                let mut direct_waiting: Vec<String> = self
                    .list_tasks_for_agent(Some(eff_agent))
                    .into_iter()
                    .filter(|t| {
                        is_waiting_on_human(&t.snapshot)
                            && t.snapshot.agent_key.as_deref() == Some(eff_agent)
                    })
                    .map(|t| t.snapshot.task_id)
                    .collect();
                if direct_waiting.len() == 1 {
                    direct_waiting.pop()
                } else {
                    None
                }
            }
        };
        if let Some(wtid) = waiting_tid {
            if self
                .get_task(&wtid)
                .map(|t| is_waiting_on_human(&t.snapshot))
                .unwrap_or(false)
            {
                let already_projected = delivery_event_id
                    .map(str::trim)
                    .filter(|id| !id.is_empty())
                    .is_some_and(|id| {
                        self.store
                            .replay(&self.chat_path(Some(eff_agent)))
                            .iter()
                            .any(|entry| {
                                entry.data.get("deliveryEventId").and_then(Value::as_str)
                                    == Some(id)
                            })
                    });
                if !already_projected {
                    self.append_chat_with_delivery_id(
                        "user",
                        text,
                        Some(eff_agent),
                        Some(&wtid),
                        &images,
                        delivery_event_id,
                    )?;
                }
                let trimmed = text.trim();
                let is_close_choice = matches!(
                    trimmed,
                    "暂停或关闭该任务"
                        | "终止并关闭该任务"
                        | "拒绝并关闭"
                        | "取消并关闭"
                        | "关闭该任务"
                        | "暂停该任务"
                );
                if is_close_choice {
                    let t = self
                        .resolve_task_approval_with_images_and_delivery_id(
                            &wtid,
                            "reject",
                            "human",
                            Some(trimmed),
                            Vec::new(),
                            ha_types::ApprovalChannel::Human,
                            delivery_event_id,
                        )
                        .await?
                        .task;
                    return Ok(
                        json!({ "decision": { "kind": "closed", "taskId": wtid }, "task": t }),
                    );
                }
                let t = self
                    .resolve_task_approval_with_images_and_delivery_id(
                        &wtid,
                        "approve",
                        "human",
                        Some(text),
                        images,
                        ha_types::ApprovalChannel::Human,
                        delivery_event_id,
                    )
                    .await?
                    .task;
                return Ok(json!({ "decision": { "kind": "resumed", "taskId": wtid }, "task": t }));
            }
        }

        let explicit_steer_mode = mode
            .map(|m| m.trim().eq_ignore_ascii_case("steer"))
            .unwrap_or(false);
        let explicit_queue_mode = mode
            .map(|m| m.trim().eq_ignore_ascii_case("queue"))
            .unwrap_or(false);
        let is_flush_mode = mode
            .map(|m| m.trim().eq_ignore_ascii_case("flush"))
            .unwrap_or(false);
        let agent_busy = self.is_agent_busy_for_user_input(eff_agent);

        // Human-Only Composer Queue Law:
        // `queued_prompts` (Q) is STRICTLY for interactive human UI composer submissions that
        // explicitly pass `mode = "queue"`. All inter-task, CLI (`humanagent-rs send`), patrol,
        // and agent-to-agent messages (where `mode` is None or "steer") MUST steer directly when
        // the target agent is busy instead of piling up in the human composer queue.
        if !is_flush_mode && !explicit_steer_mode && agent_busy && explicit_queue_mode {
            let item = self.enqueue_user_prompt(eff_agent, text, images, provider_id, task_id)?;
            return Ok(json!({
                "decision": { "kind": "queued", "queuedItem": item },
                "queuedItem": item
            }));
        }

        let effective_steer =
            explicit_steer_mode || (!is_flush_mode && !explicit_queue_mode && agent_busy);
        let resolved_steer_tid = if effective_steer {
            task_id.map(ToString::to_string).or_else(|| {
                self.list_tasks_for_agent(Some(eff_agent))
                    .into_iter()
                    .find(|t| {
                        ha_operators::fsm::effective_runtime_slot(&t.snapshot) == eff_agent
                            && matches!(
                                t.snapshot.status,
                                TaskStatus::Running
                                    | TaskStatus::Waiting
                                    | TaskStatus::Queued
                                    | TaskStatus::Created
                            )
                    })
                    .map(|t| t.snapshot.task_id)
            })
        } else {
            None
        };
        let chat_bind_tid = resolved_steer_tid.as_deref().or(task_id);
        if delivery_event_id.is_some() {
            self.append_chat_with_delivery_id(
                "user",
                text,
                Some(eff_agent),
                chat_bind_tid,
                &images,
                delivery_event_id,
            )?;
        } else {
            self.append_chat("user", text, Some(eff_agent), chat_bind_tid, &images);
        }

        if let Some(stid) = resolved_steer_tid.as_deref() {
            if self.get_task(stid).is_some() {
                let t = self
                    .steer_task_with_delivery_id(stid, text, images, delivery_event_id)
                    .await?;
                return Ok(json!({ "decision": { "kind": "steered", "taskId": stid }, "task": t }));
            }
        }

        let eff_project_id = Some(ha_types::project_id_from_agent_key(eff_agent))
            .filter(|pid| !pid.is_empty() && !ha_types::is_global_project(pid))
            .map(ToString::to_string);

        if self.config.provider_mode == "fake" {
            let auto_name = ha_operators::intake_op::derive_auto_project_name(None, None, text);
            if let (Some(pid), Some(name)) = (eff_project_id.as_deref(), auto_name.as_deref()) {
                self.auto_rename_project_if_unlocked(pid, name);
            }
            let is_simple_qa = (text.contains('?') || text.contains('？'))
                && !text.contains("[retry]")
                && !text.contains("[ask]");
            if is_simple_qa {
                let ans = format!("已直接回答：{text}");
                self.append_chat("assistant", &ans, Some(eff_agent), None, &[]);
                return Ok(
                    json!({ "decision": { "kind": "answer", "answer": ans }, "autoProjectName": auto_name }),
                );
            }
        }

        if let Some(tid) = task_id {
            if self.get_task(tid).is_some() {
                let t = self
                    .steer_task_with_delivery_id(tid, text, images, delivery_event_id)
                    .await?;
                return Ok(json!({ "decision": { "kind": "steered", "taskId": tid }, "task": t }));
            }
        }

        // Real-RCC Two-Tier Intake Routing (CEO -> Project Explicit -> Live/Historical/New Implicit)
        if self.config.provider_mode != "fake" {
            // Evict already-memorized completed checkpoints unrelated to this new request
            let _ = self.evict_memorized_checkpoints_if_unrelated(eff_agent, text);
            let parsed = self.run_real_intake(eff_agent, text, &images).await;
            let auto_name = ha_operators::intake_op::derive_auto_project_name(
                parsed.session_title.as_deref(),
                None,
                text,
            );
            if let (Some(pid), Some(name)) = (eff_project_id.as_deref(), auto_name.as_deref()) {
                self.auto_rename_project_if_unlocked(pid, name);
            }
            let decision = parsed.decision;
            match decision {
                ExplicitIntakeDecision::Answer { answer } => {
                    self.append_chat("assistant", &answer, Some(eff_agent), None, &[]);
                    return Ok(
                        json!({ "decision": { "kind": "answer", "answer": answer }, "autoProjectName": auto_name }),
                    );
                }
                ExplicitIntakeDecision::RouteProject { project_id, .. } => {
                    // Project Explicit Isolation: ONLY Global CEO may route cross-project.
                    // A project-local Explicit Agent MUST handle/dispatch user requests strictly
                    // within its own project and NEVER hijack into another project.
                    let vis = ha_operators::fsm::lookup_scope_visibility(
                        ha_types::ConsoleAgentRole::from_agent_key(eff_agent),
                    );
                    if vis.can_route_cross_project
                        && eff_project_id.as_deref() != Some(project_id.as_str())
                    {
                        return self.route_to_project_explicit(
                            eff_agent,
                            &project_id,
                            text,
                            images,
                            chosen_provider,
                        );
                    }
                    // Non-CEO Explicit or same-project target: dispatch locally on `eff_agent`.
                }
                ExplicitIntakeDecision::RouteTask {
                    task_id: target_tid,
                    action,
                    ..
                } => {
                    // When intake classifies the user's message as steering a currently live task
                    // owned by this Explicit/CEO agent, preempt & steer that task immediately so
                    // the agent stops its obsolete path and updates its plan.
                    // Never hijack an `:implicit` task from an `:explicit` chat.
                    let can_steer_target = action.eq_ignore_ascii_case("steer")
                        && self
                            .get_task(&target_tid)
                            .map(|t| {
                                let same_agent = t.snapshot.agent_key.as_deref() == Some(eff_agent);
                                let is_live = matches!(
                                    t.snapshot.status,
                                    TaskStatus::Created
                                        | TaskStatus::Queued
                                        | TaskStatus::Running
                                        | TaskStatus::Waiting
                                        | TaskStatus::Blocked
                                );
                                same_agent && is_live
                            })
                            .unwrap_or(false);
                    if can_steer_target {
                        let t = self.steer_task(&target_tid, text, images).await?;
                        return Ok(json!({
                            "decision": { "kind": "steered", "taskId": target_tid },
                            "task": t
                        }));
                    }
                    // Concurrent Multi-Request & Strict Hierarchy Law:
                    // Normal user chat targeting a non-steer / implicit / completed task lands on
                    // the Explicit/CEO agent as its own concurrent task with the user's verbatim
                    // input (never rewriting user input and never hijacking an `:implicit` task).
                    let eff_target = eff_agent.to_string();
                    let proj_id = eff_target.split(':').next().map(ToString::to_string);
                    let proj_cwd = proj_id
                        .as_deref()
                        .and_then(|pid| self.find_project_cwd(pid));
                    let title: String = text.chars().take(60).collect();
                    // Contract 1: Normal user chat intake NEVER auto-mints a synthetic Ticket.
                    let created = self.create_task(
                        TaskCreateInput {
                            title,
                            directive: text.to_string(),
                            project_id: proj_id,
                            ticket_id: None,
                            creator_id: Some("user".to_string()),
                            initial_owner: Some(eff_target.clone()),
                            agent_key: Some(eff_target),
                            workspace_cwd: proj_cwd,
                            provider_id: chosen_provider,
                            images,
                            ..Default::default()
                        },
                        true,
                        CreateTrustLevel::Internal,
                    )?;
                    return Ok(json!({
                        "decision": { "kind": "dispatch", "referencedTaskId": target_tid },
                        "task": created
                    }));
                }
                ExplicitIntakeDecision::Relay { question } => {
                    let created = self.create_task(
                        TaskCreateInput {
                            title: text.chars().take(60).collect(),
                            directive: text.to_string(),
                            agent_key: Some(eff_agent.to_string()),
                            images,
                            ..Default::default()
                        },
                        false,
                        CreateTrustLevel::Internal,
                    )?;
                    let _ = self.escalate_task_blocked_with_options_ex(
                        &created.snapshot.task_id,
                        ha_types::ApprovalKind::Feedback,
                        &question,
                        &[],
                        eff_agent,
                        false,
                        None,
                    );
                    self.append_chat(
                        "assistant",
                        &question,
                        Some(eff_agent),
                        Some(&created.snapshot.task_id),
                        &[],
                    );
                    return Ok(json!({
                        "decision": { "kind": "relay", "question": question },
                        "task": self.get_task(&created.snapshot.task_id)
                    }));
                }
                ExplicitIntakeDecision::Dispatch {
                    title,
                    directive: _,
                    target_agent_key: _,
                } => {
                    // Strict Human -> Explicit/CEO -> Implicit Hierarchy:
                    // Preserve user input verbatim without LLM rewriting.
                    let eff_target = eff_agent.to_string();
                    let proj_id = eff_target.split(':').next().map(ToString::to_string);
                    let proj_cwd = proj_id
                        .as_deref()
                        .and_then(|pid| self.find_project_cwd(pid));
                    let created = self.create_task(
                        TaskCreateInput {
                            title,
                            directive: text.to_string(),
                            project_id: proj_id,
                            creator_id: Some("user".to_string()),
                            initial_owner: Some(eff_target.clone()),
                            agent_key: Some(eff_target),
                            workspace_cwd: proj_cwd,
                            provider_id: chosen_provider,
                            images,
                            delivery_event_id: delivery_event_id.map(ToString::to_string),
                            ..Default::default()
                        },
                        true,
                        CreateTrustLevel::Internal,
                    )?;
                    return Ok(json!({ "decision": { "kind": "dispatch" }, "task": created }));
                }
            }
        }

        let fallback_target = eff_agent.to_string();
        let fallback_proj = fallback_target.split(':').next().map(ToString::to_string);
        let fallback_cwd = fallback_proj
            .as_deref()
            .and_then(|pid| self.find_project_cwd(pid));
        let created = self.create_task(
            TaskCreateInput {
                title: text.chars().take(60).collect(),
                directive: text.to_string(),
                project_id: fallback_proj,
                creator_id: Some("user".to_string()),
                initial_owner: Some(fallback_target.clone()),
                agent_key: Some(fallback_target),
                workspace_cwd: fallback_cwd,
                provider_id: chosen_provider,
                images,
                delivery_event_id: delivery_event_id.map(ToString::to_string),
                ..Default::default()
            },
            true,
            CreateTrustLevel::Internal,
        )?;
        Ok(json!({ "decision": { "kind": "dispatch" }, "task": created }))
    }

    pub fn build_intake_context_reference(&self, agent_key: &str) -> String {
        let vis = ha_operators::fsm::lookup_scope_visibility(
            ha_types::ConsoleAgentRole::from_agent_key(agent_key),
        );
        let own_proj = ha_types::project_id_from_agent_key(agent_key);
        let reg = self.list_workspaces();
        let proj_lines: Vec<String> = reg
            .workspaces
            .iter()
            .flat_map(|w| {
                let machine_tag = w
                    .machine_id
                    .as_deref()
                    .filter(|m| !m.trim().is_empty())
                    .map(|m| format!(" machine={m}"))
                    .unwrap_or_default();
                w.projects
                    .iter()
                    .filter(move |p| vis.can_see_foreign_projects || p.id == own_proj)
                    .map(move |p| {
                        format!(
                            "- workspace={} projectId={} name={} cwd={}{}",
                            w.name, p.id, p.name, p.cwd, machine_tag
                        )
                    })
            })
            .collect();
        let recent_chat_lines: Vec<String> = self
            .read_chat_history(Some(agent_key))
            .into_iter()
            .rev()
            .take(6)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .filter_map(|e| {
                let role = e
                    .data
                    .get("role")
                    .and_then(|v| v.as_str())
                    .unwrap_or("user");
                let text = e
                    .data
                    .get("content")
                    .or_else(|| e.data.get("text"))
                    .and_then(|v| v.as_str())?
                    .trim();
                if text.is_empty() {
                    return None;
                }
                let clipped: String = text.chars().take(240).collect();
                let tid = e
                    .data
                    .get("taskId")
                    .and_then(|v| v.as_str())
                    .map(|id| format!(" taskId={id}"))
                    .unwrap_or_default();
                Some(format!("> - [{role}{tid}] {clipped}"))
            })
            .collect();
        let task_lines: Vec<String> = self
            .list_tasks(if vis.can_see_foreign_projects {
                None
            } else {
                Some(own_proj)
            })
            .into_iter()
            .take(12)
            .enumerate()
            .map(|(idx, t)| {
                let ts = if t.snapshot.updated_at.len() >= 16 {
                    t.snapshot.updated_at[..16].replace('T', " ")
                } else {
                    t.snapshot.updated_at.clone()
                };
                let weight = if idx == 0 {
                    "最近·高权重"
                } else if idx <= 2 {
                    "较近·中权重"
                } else {
                    "更早·低权重"
                };
                let t_proj = t
                    .snapshot
                    .project_id
                    .as_deref()
                    .unwrap_or(ha_types::DEFAULT_GLOBAL_PROJECT_ID);
                format!(
                    "> - [{} | {} | projectId={} | {} | {:?}] {}",
                    weight, ts, t_proj, t.snapshot.task_id, t.snapshot.status, t.snapshot.title
                )
            })
            .collect();
        format!(
            "<intake-context-reference>\nAvailable Projects:\n{}\n\nRecent Conversation (for resolving references like \"刚才的任务\" / \"继续\"):\n{}\n\nHistorical Tasks (Reference Only, sorted newest first):\n{}\n</intake-context-reference>",
            if proj_lines.is_empty() {
                "(none)".into()
            } else {
                proj_lines.join("\n")
            },
            if recent_chat_lines.is_empty() {
                "(none)".into()
            } else {
                recent_chat_lines.join("\n")
            },
            if task_lines.is_empty() {
                "(none)".into()
            } else {
                task_lines.join("\n")
            },
        )
    }

    async fn run_real_intake(
        &self,
        agent_key: &str,
        text: &str,
        images: &[ImageAttachment],
    ) -> ha_operators::intake_op::IntakeParseResult {
        let vis = ha_operators::fsm::lookup_scope_visibility(
            ha_types::ConsoleAgentRole::from_agent_key(agent_key),
        );
        let own_proj = ha_types::project_id_from_agent_key(agent_key);
        let role_routing_rule = if vis.can_route_cross_project {
            "- CEO ROUTING DISCIPLINE: You are the Global Control Center Node CEO (`global:ceo`, a central coordination hub, NOT a concrete code project). Your job is to route project-scoped work to that project's Explicit Agent via `route_project`, NOT to execute project work on `global:implicit`. Check Available Projects, Recent Conversation, and Historical Tasks (especially their `projectId`). If the user's request targets, continues, reviews, commits, or follows up on work belonging to ANY registered project -> return {\"kind\":\"route_project\",\"projectId\":\"<id>\",\"directive\":\"...\",\"sessionTitle\":\"...\"}. Only use `dispatch` (which runs on `global:implicit`) for genuinely global or multi-project coordination that does not belong to a single registered project.".to_string()
        } else {
            format!("- PROJECT EXPLICIT ISOLATION: You are strictly scoped to project '{own_proj}'. NEVER emit `route_project` or redirect user requests to any other project; ALWAYS handle or dispatch strictly within your own project.")
        };
        let static_sys = format!(
            "You are the Two-Tier Intake Router of HumanAgent ({agent_key}). Reply with JSON ONLY (no markdown fences, NEVER emit <tool_call>). ALWAYS include \"sessionTitle\": \"<4-14字简短中文会话/项目名>\" summarizing the current conversation/checkpoint topic.\n\
             PRIORITY RULE: The user's latest message is ALWAYS the top-priority command. Explicit/CEO agents support CONCURRENT multi-request dispatch: whenever the user sends a new or independent request (even while another task is running in the same project, or even if the message starts with \"继续...\"), default to `dispatch` so Explicit handles and dispatches it independently without hijacking unrelated running tasks.\n\
             {role_routing_rule}\n\
             - If request needs execution or routing/dispatch within this agent's own scope (DEFAULT for all actionable user requests) -> {{\"kind\":\"dispatch\",\"title\":\"...\",\"directive\":\"...\",\"sessionTitle\":\"...\"}}\n\
             - Only if user explicitly asks to cancel/correct a specific running task's exact topic -> {{\"kind\":\"route_task\",\"taskId\":\"<id>\",\"action\":\"steer\",\"directive\":\"...\",\"sessionTitle\":\"...\"}}\n\
             - If pure general Q&A with NO tool/file needed -> {{\"kind\":\"answer\",\"answer\":\"...\",\"sessionTitle\":\"...\"}}\n\
             - If required info missing -> {{\"kind\":\"relay\",\"question\":\"...\",\"sessionTitle\":\"...\"}}"
        );
        let dynamic_ref = self.build_intake_context_reference(agent_key);
        let (live_endpoint, live_provider_id, live_key_id) =
            match self.resolve_live_intake_endpoint_with_meta(agent_key).await {
                Ok(tuple) => tuple,
                Err(err_msg) => {
                    return ha_operators::intake_op::IntakeParseResult {
                        decision: ExplicitIntakeDecision::Answer { answer: err_msg },
                        session_title: None,
                    };
                }
            };
        let req = ModelRequest {
            endpoint: live_endpoint.clone(),
            messages: vec![
                ModelMessage {
                    role: MessageRole::System,
                    content: static_sys,
                    images: Vec::new(),
                    tool_calls: Vec::new(),
                    tool_call_id: None,
                },
                ModelMessage {
                    role: MessageRole::User,
                    content: dynamic_ref,
                    images: Vec::new(),
                    tool_calls: Vec::new(),
                    tool_call_id: None,
                },
                ModelMessage {
                    role: MessageRole::User,
                    content: text.to_string(),
                    images: images.to_vec(),
                    tool_calls: Vec::new(),
                    tool_call_id: None,
                },
            ],
            tools: Vec::new(),
            stream: false,
            cache_key: Some(ha_operators::context_op::build_prompt_cache_key(
                Some(ha_types::project_id_from_agent_key(agent_key)),
                ha_types::ConsoleAgentRole::from_agent_key(agent_key),
                None,
                "intake",
                None,
            )),
            session_id: Some(format!("ha-intake-{agent_key}")),
        };
        let intake_res = self.invoke_model_single_turn(&req, 3, "intake").await;
        let (raw_text, usage) = match intake_res {
            Ok(pair) => pair,
            Err(e) => {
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
                        phase: "intake".into(),
                        code: e.code.clone(),
                        message: e.message.clone(),
                        retryable: e.retryable,
                        provider_id: live_provider_id.clone(),
                        key_id: live_key_id.clone(),
                        model: live_endpoint.model.clone(),
                        task_id: None,
                        agent_key: Some(agent_key.to_string()),
                        project_id: Some(
                            ha_types::project_id_from_agent_key(agent_key).to_string(),
                        ),
                        tried_providers: vec![live_provider_id.clone()],
                        request_context: Some(
                            json!({ "inputPreview": text.chars().take(400).collect::<String>() }),
                        ),
                        raw_response_tail: Vec::new(),
                    },
                );
                let msg = format!(
                    "上游模型路由暂时失败（{}）：{}{}",
                    e.code,
                    e.message,
                    sample_path
                        .as_deref()
                        .map(|p| format!("\n错误样本已保存：{p}"))
                        .unwrap_or_default()
                );
                return ha_operators::intake_op::IntakeParseResult {
                    decision: ExplicitIntakeDecision::Answer { answer: msg },
                    session_title: None,
                };
            }
        };
        let parsed = ha_operators::intake_op::parse_intake_result(&raw_text, text);
        if self.save_success_logs_enabled() {
            let mut dbg = BTreeMap::new();
            dbg.insert(
                "requestId".into(),
                Value::String(self.next_hierarchical_request_id(agent_key, Some("s0"))),
            );
            dbg.insert("agentKey".into(), Value::String(agent_key.to_string()));
            dbg.insert("phase".into(), Value::String("intake".into()));
            dbg.insert("model".into(), Value::String(live_endpoint.model.clone()));
            dbg.insert(
                "response".into(),
                json!({ "text": raw_text, "usage": usage }),
            );
            let _ = self.store.append(
                &self.agent_debug_trace_path(agent_key),
                "debug.exchange",
                dbg,
            );
        }
        parsed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ha_config::{resolve_kernel_config, ConfigOverrides};

    fn make_waiting_approval(
        requested_by: &str,
        origin_initiator: &str,
    ) -> ha_types::PendingApproval {
        ha_types::PendingApproval {
            approval_id: format!("apr-{}", uuid::Uuid::new_v4().simple()),
            kind: ha_types::ApprovalKind::Feedback,
            requested_by: requested_by.into(),
            current_approver: "human".into(),
            origin_initiator: origin_initiator.into(),
            escalation_chain: vec![origin_initiator.into(), "human".into()],
            reason: "需要决定如何继续".into(),
            requires_human: true,
            created_at: chrono::Utc::now().to_rfc3339(),
            blocked_capability: None,
        }
    }

    #[tokio::test]
    async fn explicit_agent_accepts_new_chat_when_multiple_or_implicit_waiting_approvals_exist() {
        let dir = std::env::temp_dir().join(format!(
            "ha-intake-waiting-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);
        let proj = "proj-chat-routing";
        let explicit = format!("{proj}:explicit");
        let implicit = format!("{proj}:implicit");

        // Create two implicit tasks waiting on human feedback (escalated via explicit)
        let t1 = rt
            .create_task(
                TaskCreateInput {
                    title: "waiting implicit 1".into(),
                    directive: "work 1".into(),
                    project_id: Some(proj.into()),
                    agent_key: Some(implicit.clone()),
                    initial_owner: Some(explicit.clone()),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .unwrap();
        let t2 = rt
            .create_task(
                TaskCreateInput {
                    title: "waiting implicit 2".into(),
                    directive: "work 2".into(),
                    project_id: Some(proj.into()),
                    agent_key: Some(implicit.clone()),
                    initial_owner: Some(explicit.clone()),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .unwrap();
        {
            let mut st = rt.write_state();
            for tid in [&t1.snapshot.task_id, &t2.snapshot.task_id] {
                if let Some(s) = st.tasks.get_mut(tid) {
                    s.status = TaskStatus::Waiting;
                    s.pending_approval = Some(make_waiting_approval(&explicit, &explicit));
                }
            }
        }

        // Untargeted general chat to Explicit Agent MUST NOT be hijacked into approving t1/t2
        let res = rt
            .receive_chat_with_provider(
                "根据最新代码自决，没法自决再来问我？",
                Some(&explicit),
                None,
                Vec::new(),
                None,
                None,
            )
            .await
            .expect("explicit agent must accept new chat even while approvals wait");
        assert_eq!(
            res["decision"]["kind"].as_str(),
            Some("answer"),
            "general chat must route to explicit agent instead of hijacking background waiting tasks: {res}"
        );
        assert_eq!(
            rt.get_task(&t1.snapshot.task_id).unwrap().snapshot.status,
            TaskStatus::Waiting
        );
        assert_eq!(
            rt.get_task(&t2.snapshot.task_id).unwrap().snapshot.status,
            TaskStatus::Waiting
        );

        // Explicit targeted reply (`task_id = Some(t1)`) MUST still resolve that exact waiting task
        let res_targeted = rt
            .receive_chat_with_provider(
                "自决",
                Some(&explicit),
                Some(&t1.snapshot.task_id),
                Vec::new(),
                None,
                None,
            )
            .await
            .expect("targeted approval reply must resolve t1");
        assert_eq!(res_targeted["decision"]["kind"].as_str(), Some("resumed"));
        assert_eq!(
            res_targeted["decision"]["taskId"].as_str(),
            Some(t1.snapshot.task_id.as_str())
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn project_explicit_intake_context_is_strictly_isolated_from_foreign_projects() {
        let dir = std::env::temp_dir().join(format!(
            "ha-intake-isolation-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let ws_a = dir.join("cat-fire-hoops");
        let ws_b = dir.join("mac-wechat-auto");
        std::fs::create_dir_all(&ws_a).unwrap();
        std::fs::create_dir_all(&ws_b).unwrap();
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.join("data")),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);
        let w1 = rt.create_workspace("cat-fire-hoops", ws_a.to_str().unwrap());
        let w2 = rt.create_workspace("mac-wechat-auto", ws_b.to_str().unwrap());
        let p_a = w1.projects[0].id.clone();
        let p_b = w2.projects[0].id.clone();
        let exp_a = ha_types::agent_key_for_project(&p_a, ha_types::ConsoleAgentRole::Explicit);
        let exp_b = ha_types::agent_key_for_project(&p_b, ha_types::ConsoleAgentRole::Explicit);

        rt.create_task(
            TaskCreateInput {
                title: "foreign-mac-wechat-task".into(),
                directive: "deliver mac-wechat-auto".into(),
                project_id: Some(p_b.clone()),
                agent_key: Some(exp_b),
                ..Default::default()
            },
            false,
            CreateTrustLevel::Internal,
        )
        .unwrap();

        let ctx_a = rt.build_intake_context_reference(&exp_a);
        assert!(ctx_a.contains(&p_a), "own project must be present");
        assert!(
            !ctx_a.contains(&p_b),
            "foreign project must NOT leak into Explicit intake context"
        );
        assert!(
            !ctx_a.contains("foreign-mac-wechat-task"),
            "foreign project tasks must NOT leak into Explicit intake context"
        );

        let ctx_ceo = rt.build_intake_context_reference(DEFAULT_CEO_AGENT_KEY);
        assert!(ctx_ceo.contains(&p_a) && ctx_ceo.contains(&p_b));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn explicit_zero_queue_preempts_background_turn_and_ignores_implicit_handoff_slot() {
        let dir = std::env::temp_dir().join(format!(
            "ha-explicit-preempt-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let proj_dir = dir.join("proj-preempt");
        std::fs::create_dir_all(&proj_dir).unwrap();
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.join("data")),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);
        let ws = rt.create_workspace("proj-preempt", proj_dir.to_str().unwrap());
        let proj_id = ws.projects[0].id.clone();
        let explicit_key = ha_types::default_explicit_agent_for_project(&proj_id);
        let implicit_key = ha_types::default_implicit_agent_for_project(&proj_id);

        // 1) An active `:implicit` task whose `current_owner` drifted to `:explicit` MUST NEVER
        //    mark `:explicit` busy for user input.
        let imp = rt
            .create_task(
                TaskCreateInput {
                    title: "implicit worker".into(),
                    directive: "run tests".into(),
                    project_id: Some(proj_id.clone()),
                    agent_key: Some(implicit_key),
                    initial_owner: Some(explicit_key.clone()),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .unwrap();
        {
            let mut st = rt.write_state();
            if let Some(s) = st.tasks.get_mut(&imp.snapshot.task_id) {
                s.status = TaskStatus::Running;
            }
            st.active.insert(imp.snapshot.task_id.clone());
        }
        assert!(
            !rt.is_agent_busy_for_user_input(&explicit_key),
            "running :implicit task must NEVER make :explicit appear busy"
        );

        // 2) An active background-origin turn (`WakeupRelay` / `ticket_wakeup`, `last_input_is_human_origin = false`)
        //    on `:explicit` MUST yield to direct human input even when UI passes `mode = "queue"`!
        let bg_exp = rt
            .create_task(
                TaskCreateInput {
                    title: "持票唤醒推进".into(),
                    directive: "后台工单分诊".into(),
                    project_id: Some(proj_id.clone()),
                    agent_key: Some(explicit_key.clone()),
                    creator_id: Some("framework-monitor".into()),
                    task_category: Some(ha_types::TaskCategory::WakeupRelay),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .unwrap();
        let bg_tid = bg_exp.snapshot.task_id.clone();
        assert!(!bg_exp.snapshot.last_input_is_human_origin);
        let (abort_tx, abort_rx) = tokio::sync::watch::channel(false);
        let done_notify = std::sync::Arc::new(tokio::sync::Notify::new());
        {
            let mut st = rt.write_state();
            if let Some(s) = st.tasks.get_mut(&bg_tid) {
                s.status = TaskStatus::Running;
            }
            st.active.insert(bg_tid.clone());
            st.abort_txs.insert(bg_tid.clone(), abort_tx);
            st.done_notifies
                .insert(bg_tid.clone(), std::sync::Arc::clone(&done_notify));
        }
        assert!(
            !rt.is_agent_busy_for_user_input(&explicit_key),
            "background-origin Explicit turn must NOT block human input"
        );
        // Simulate background task cleaning up promptly when preempted via abort_rx
        let rt_bg = std::sync::Arc::clone(&rt);
        let bg_tid_cl = bg_tid.clone();
        let mut rx_wait = abort_rx.clone();
        tokio::spawn(async move {
            let _ = rx_wait.changed().await;
            {
                let mut st = rt_bg.write_state();
                st.active.remove(&bg_tid_cl);
            }
            done_notify.notify_waiters();
        });

        let chat_res = rt
            .receive_chat_with_provider(
                "立即排查并修复缓存命中率下降问题",
                Some(&explicit_key),
                None,
                Vec::new(),
                None,
                Some("queue"),
            )
            .await
            .expect(
                "human chat must execute immediately instead of queueing behind background turn",
            );
        assert_ne!(
            chat_res["decision"]["kind"].as_str(),
            Some("queued"),
            "human input to Explicit MUST NEVER enter queued_prompts behind a background turn: {chat_res}"
        );
        assert!(
            *abort_rx.borrow(),
            "background turn on Explicit must receive immediate preemption signal"
        );
        assert!(
            rt.read_state().pending_requeue.contains(&bg_tid),
            "preempted background turn must be marked pending_requeue so no background work is lost"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
