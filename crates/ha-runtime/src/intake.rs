use crate::{ActiveIntakeRecord, CreateTrustLevel, KernelRuntime};
use ha_operators::intake_op::{self, ChatRoute, ExplicitIntakeDecision, IntakeFailure, IntakeParseResult};
use ha_operators::invoke_model_codec;
use ha_operators::retry_op::{retry_delay_ms, RetryError};
use ha_operators::task_ops::TaskCreateInput;
use ha_types::{
    ImageAttachment, KernelError, ModelEvent, ModelRequest, ModelUsage, TaskStatus,
    DEFAULT_CEO_AGENT_KEY,
};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

pub(crate) struct ActiveIntakeGuard {
    rt: Arc<KernelRuntime>,
    request_id: String,
    agent_key: String,
    project_id: String,
    settled: bool,
}

impl ActiveIntakeGuard {
    pub(crate) fn update_stage(
        &self,
        stage: &str,
        attempt: u32,
        task_id: Option<&str>,
        error: Option<&str>,
    ) {
        let now = chrono::Utc::now().to_rfc3339();
        {
            let mut st = self.rt.write_state();
            if let Some(rec) = st.active_intakes.get_mut(&self.request_id) {
                rec.stage = stage.to_string();
                rec.attempt = attempt;
                if let Some(tid) = task_id {
                    rec.task_id = Some(tid.to_string());
                }
                rec.error = error.map(ToString::to_string);
                rec.updated_at = now;
            }
        }
        let mut entry = BTreeMap::new();
        entry.insert("requestId".into(), Value::String(self.request_id.clone()));
        entry.insert("agentKey".into(), Value::String(self.agent_key.clone()));
        entry.insert("projectId".into(), Value::String(self.project_id.clone()));
        entry.insert("stage".into(), Value::String(stage.to_string()));
        entry.insert("attempt".into(), Value::from(attempt));
        if let Some(tid) = task_id {
            entry.insert("taskId".into(), Value::String(tid.to_string()));
        }
        if let Some(err) = error {
            entry.insert("error".into(), Value::String(err.to_string()));
        }
        let kind = if stage == "retrying" {
            "intake.retrying"
        } else {
            "intake.stage"
        };
        let _ = self.rt.store.append(&self.rt.intake_log_path(), kind, entry);
        self.rt.bump_tasks_version();
        self.rt.broadcast_update(
            "intake.updated",
            json!({
                "requestId": self.request_id,
                "agentKey": self.agent_key,
                "projectId": self.project_id,
                "stage": stage,
                "attempt": attempt,
                "taskId": task_id,
                "error": error,
            }),
        );
    }

    pub(crate) fn complete(mut self, result: &mut Value, task_id: Option<&str>) {
        if let Some(obj) = result.as_object_mut() {
            obj.insert("requestId".into(), Value::String(self.request_id.clone()));
        }
        {
            let mut st = self.rt.write_state();
            st.active_intakes.remove(&self.request_id);
            if st.completed_intake_results.len() >= 512 {
                if let Some(oldest_key) = st.completed_intake_results.keys().next().cloned() {
                    st.completed_intake_results.remove(&oldest_key);
                }
            }
            st.completed_intake_results
                .insert(self.request_id.clone(), result.clone());
        }
        let mut entry = BTreeMap::new();
        entry.insert("requestId".into(), Value::String(self.request_id.clone()));
        entry.insert("agentKey".into(), Value::String(self.agent_key.clone()));
        entry.insert("projectId".into(), Value::String(self.project_id.clone()));
        entry.insert("stage".into(), Value::String("completed".into()));
        if let Some(tid) = task_id {
            entry.insert("taskId".into(), Value::String(tid.to_string()));
        }
        let _ = self
            .rt
            .store
            .append(&self.rt.intake_log_path(), "intake.completed", entry);
        self.rt.bump_tasks_version();
        self.rt.broadcast_update(
            "intake.updated",
            json!({
                "requestId": self.request_id,
                "agentKey": self.agent_key,
                "projectId": self.project_id,
                "stage": "completed",
                "taskId": task_id,
            }),
        );
        self.settled = true;
    }

    pub(crate) fn fail(mut self, err_msg: &str) {
        {
            let mut st = self.rt.write_state();
            st.active_intakes.remove(&self.request_id);
        }
        let mut entry = BTreeMap::new();
        entry.insert("requestId".into(), Value::String(self.request_id.clone()));
        entry.insert("agentKey".into(), Value::String(self.agent_key.clone()));
        entry.insert("projectId".into(), Value::String(self.project_id.clone()));
        entry.insert("stage".into(), Value::String("failed".into()));
        entry.insert("error".into(), Value::String(err_msg.to_string()));
        let _ = self
            .rt
            .store
            .append(&self.rt.intake_log_path(), "intake.failed", entry);
        self.rt.bump_tasks_version();
        self.rt.broadcast_update(
            "intake.updated",
            json!({
                "requestId": self.request_id,
                "agentKey": self.agent_key,
                "projectId": self.project_id,
                "stage": "failed",
                "error": err_msg,
            }),
        );
        self.settled = true;
    }
}

impl Drop for ActiveIntakeGuard {
    fn drop(&mut self) {
        if self.settled {
            return;
        }
        {
            let mut st = self.rt.write_state();
            st.active_intakes.remove(&self.request_id);
        }
        let mut entry = BTreeMap::new();
        entry.insert("requestId".into(), Value::String(self.request_id.clone()));
        entry.insert("agentKey".into(), Value::String(self.agent_key.clone()));
        entry.insert("projectId".into(), Value::String(self.project_id.clone()));
        entry.insert("stage".into(), Value::String("failed".into()));
        entry.insert("error".into(), Value::String("aborted".into()));
        let _ = self
            .rt
            .store
            .append(&self.rt.intake_log_path(), "intake.failed", entry);
        self.rt.bump_tasks_version();
        self.rt.broadcast_update(
            "intake.updated",
            json!({
                "requestId": self.request_id,
                "agentKey": self.agent_key,
                "projectId": self.project_id,
                "stage": "failed",
                "error": "aborted",
            }),
        );
    }
}

pub(crate) enum PreparedIntakeAction {
    Deduped(Value),
    ResumeWaiting {
        waiting_tid: String,
    },
    Enqueue {
        task_id: Option<String>,
    },
    Decision {
        parsed: IntakeParseResult,
        task: Option<crate::ProjectedTask>,
        project_cwd: Option<String>,
    },
}

pub(crate) struct PreparedChatIntake {
    pub(crate) agent: ha_types::CanonicalAgentKey,
    pub(crate) text: String,
    pub(crate) images: Vec<ImageAttachment>,
    pub(crate) chosen_provider: Option<String>,
    pub(crate) delivery_event_id: Option<String>,
    pub(crate) action: PreparedIntakeAction,
    pub(crate) guard: Option<ActiveIntakeGuard>,
}

impl KernelRuntime {
    pub(crate) fn intake_log_path(&self) -> PathBuf {
        self.config.data_root.join("intake-log.jsonl")
    }

    fn begin_active_intake(
        self: &Arc<Self>,
        request_id: String,
        agent_key: &str,
        project_id: &str,
        text: &str,
    ) -> ActiveIntakeGuard {
        let now = chrono::Utc::now().to_rfc3339();
        let rec = ActiveIntakeRecord {
            request_id: request_id.clone(),
            agent_key: agent_key.to_string(),
            project_id: project_id.to_string(),
            text: text.chars().take(200).collect(),
            stage: "accepted".to_string(),
            attempt: 0,
            task_id: None,
            error: None,
            created_at: now.clone(),
            updated_at: now,
        };
        {
            let mut st = self.write_state();
            st.active_intakes.insert(request_id.clone(), rec);
        }
        let mut entry = BTreeMap::new();
        entry.insert("requestId".into(), Value::String(request_id.clone()));
        entry.insert("agentKey".into(), Value::String(agent_key.to_string()));
        entry.insert("projectId".into(), Value::String(project_id.to_string()));
        entry.insert("stage".into(), Value::String("accepted".into()));
        entry.insert("attempt".into(), Value::from(0u32));
        entry.insert(
            "textPreview".into(),
            Value::String(text.chars().take(200).collect()),
        );
        let _ = self.store.append(&self.intake_log_path(), "intake.accepted", entry);
        self.bump_tasks_version();
        self.broadcast_update(
            "intake.updated",
            json!({
                "requestId": request_id,
                "agentKey": agent_key,
                "projectId": project_id,
                "stage": "accepted",
                "attempt": 0,
            }),
        );
        ActiveIntakeGuard {
            rt: Arc::clone(self),
            request_id,
            agent_key: agent_key.to_string(),
            project_id: project_id.to_string(),
            settled: false,
        }
    }

    pub fn route_to_project_explicit(
        self: &Arc<Self>,
        eff_agent: &str,
        project_id: &str,
        directive: &str,
        images: Vec<ImageAttachment>,
        provider_id: Option<String>,
    ) -> Result<Value, KernelError> {
        let agent = intake_op::chat_agent(eff_agent)?;
        let proj_cwd = self.find_project_cwd(project_id);
        intake_op::allow_project_route(&agent, project_id, proj_cwd.is_some())?;
        self.dispatch_project_chat(&agent.canonical, project_id, proj_cwd, directive, images, provider_id)
    }

    fn dispatch_project_chat(
        self: &Arc<Self>,
        eff_agent: &str,
        project_id: &str,
        proj_cwd: Option<String>,
        directive: &str,
        images: Vec<ImageAttachment>,
        provider_id: Option<String>,
    ) -> Result<Value, KernelError> {
        let target_explicit =
            ha_types::agent_key_for_project(project_id, ha_types::ConsoleAgentRole::Explicit);
        let caller_label = ha_types::display_name_for_agent_key(eff_agent);
        self.append_chat_with_delivery_id_and_provider(
            "user",
            &format!("[来自 {caller_label} 路由] {directive}"),
            Some(&target_explicit),
            None,
            &images,
            None,
            provider_id.as_deref(),
        )?;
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
        self.append_chat_with_delivery_id(
            "system",
            "已交给目标项目的显式助手处理。",
            Some(eff_agent),
            Some(&created.snapshot.task_id),
            &[],
            None,
        )?;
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

    /// Collects persisted receipt/approval facts for queued user prompt `prompt_id` and evaluates
    /// `USER_FIFO_ACK_TABLE` (`appsdk_table_engine`) for the requested `phase`.
    pub fn evaluate_user_fifo_item_ack(
        &self,
        agent_key: &str,
        prompt_id: &str,
        phase: intake_op::UserFifoAckPhase,
    ) -> Result<intake_op::UserFifoAckAction, KernelError> {
        let ev_id = Self::user_fifo_delivery_event_id(prompt_id);
        let queued = self.peek_queued_prompt_by_id(prompt_id);
        let target_id = queued
            .as_ref()
            .and_then(|item| item.task_id.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let (has_task_journal_receipt, target_task_has_pending_approval) = {
            let state = self.read_state();
            match state.tasks.values().find(|t| {
                target_id.is_none_or(|id| id == t.task_id)
                    && t.consumed_delivery_ids.iter().any(|x| x == &ev_id)
            }) {
                Some(task) => (true, task.pending_approval.is_some()),
                None => (false, false),
            }
        };
        let chat_history =
            Self::fold_effective_chat_entries(self.store.replay(&self.chat_path(Some(agent_key))));
        let chat_entry = chat_history.iter().rev().find(|e| {
            e.data.get("deliveryEventId").and_then(|v| v.as_str()) == Some(ev_id.as_str())
        });
        let has_chat_receipt = chat_entry.is_some();
        let chat_receipt_bound_to_task = chat_entry
            .and_then(|e| e.data.get("taskId").and_then(Value::as_str))
            .map(str::trim)
            .is_some_and(|s| !s.is_empty());

        intake_op::evaluate_user_fifo_ack(intake_op::UserFifoAckFacts {
            phase,
            has_task_journal_receipt,
            target_task_has_pending_approval,
            has_chat_receipt,
            chat_receipt_bound_to_task,
            queued_targets_specific_task: target_id.is_some(),
        })
        .map_err(KernelError::Invalid)
    }

    /// True if queued user prompt `prompt_id` was durably accepted by its target journal
    /// according to `USER_FIFO_ACK_TABLE`.
    pub fn is_user_fifo_item_already_delivered(&self, agent_key: &str, prompt_id: &str) -> bool {
        matches!(
            self.evaluate_user_fifo_item_ack(
                agent_key,
                prompt_id,
                intake_op::UserFifoAckPhase::PreDispatchCheck,
            ),
            Ok(intake_op::UserFifoAckAction::AckAlreadyDelivered)
        )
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
        let pre_action = self.evaluate_user_fifo_item_ack(
            &item.agent_key,
            &item.id,
            intake_op::UserFifoAckPhase::PreDispatchCheck,
        )?;
        let res = match pre_action {
            intake_op::UserFifoAckAction::AckAlreadyDelivered => json!({
                "decision": { "kind": "deduplicated", "queuedPromptId": item.id },
                "deduplicated": true
            }),
            intake_op::UserFifoAckAction::DispatchNow => {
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
            }
            other => {
                return Err(KernelError::Invalid(format!(
                    "unexpected pre-dispatch USER_FIFO_ACK_TABLE action: {other:?}"
                )));
            }
        };
        let post_action = self.evaluate_user_fifo_item_ack(
            &item.agent_key,
            &item.id,
            intake_op::UserFifoAckPhase::PostDispatchVerify,
        )?;
        match post_action {
            intake_op::UserFifoAckAction::AckCommitted => {
                self.try_ack_queued_prompt_by_id(id)?;
                Ok(res)
            }
            intake_op::UserFifoAckAction::RetainUnacked => Err(KernelError::Invalid(format!(
                "queued prompt {} has no durable target receipt",
                item.id
            ))),
            other => Err(KernelError::Invalid(format!(
                "unexpected post-dispatch USER_FIFO_ACK_TABLE action: {other:?}"
            ))),
        }
    }

    /// Single-item FIFO post-ack flush preserving each queued item's `task_id`, guarded by a
    /// per-agent in-flight lock (`flushing_user_fifo_agents`) and durable `event:user_fifo:<id>`
    /// consumption tracking adjudicated by `USER_FIFO_ACK_TABLE` so neither concurrent flush calls
    /// nor post-delivery ack write failures across restarts can ever double-consume a queued user message.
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
            let pre_action = match self.evaluate_user_fifo_item_ack(
                agent_key,
                &front.id,
                intake_op::UserFifoAckPhase::PreDispatchCheck,
            ) {
                Ok(action) => action,
                Err(err) => {
                    eprintln!(
                        "[intake] FIFO queued prompt {} pre-dispatch table error for {agent_key}: {err}",
                        front.id
                    );
                    break;
                }
            };
            match pre_action {
                intake_op::UserFifoAckAction::AckAlreadyDelivered => {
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
                intake_op::UserFifoAckAction::DispatchNow => {}
                other => {
                    eprintln!(
                        "[intake] unexpected pre-dispatch USER_FIFO_ACK_TABLE action for {}: {other:?}",
                        front.id
                    );
                    break;
                }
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
                    let post_action = match self.evaluate_user_fifo_item_ack(
                        agent_key,
                        &front.id,
                        intake_op::UserFifoAckPhase::PostDispatchVerify,
                    ) {
                        Ok(action) => action,
                        Err(err) => {
                            eprintln!(
                                "[intake] FIFO queued prompt {} post-dispatch table error for {agent_key}: {err}",
                                front.id
                            );
                            break;
                        }
                    };
                    match post_action {
                        intake_op::UserFifoAckAction::AckCommitted => {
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
                        intake_op::UserFifoAckAction::RetainUnacked => {
                            eprintln!(
                                "[intake] FIFO queued prompt {} has no durable target receipt; keeping item un-acked",
                                front.id
                            );
                            break;
                        }
                        other => {
                            eprintln!(
                                "[intake] unexpected post-dispatch USER_FIFO_ACK_TABLE action for {}: {other:?}",
                                front.id
                            );
                            break;
                        }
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
        if let Some(cmd) = intake_op::parse_session_slash_command(text) {
            let agent = intake_op::chat_agent(agent_key.unwrap_or(DEFAULT_CEO_AGENT_KEY))?;
            return self
                .execute_session_slash_command(agent.canonical.as_str(), &cmd, provider_id)
                .await;
        }
        let prepared = self
            .prepare_chat_intake(
                text,
                agent_key,
                task_id,
                images,
                provider_id,
                mode,
                delivery_event_id,
                None,
            )
            .await?;
        self.execute_chat_intake(prepared).await
    }

    pub async fn execute_session_slash_command(
        self: &Arc<Self>,
        agent_key: &str,
        cmd: &intake_op::ParsedSessionSlashCommand,
        provider_id: Option<&str>,
    ) -> Result<Value, KernelError> {
        use ha_operators::intake_op::SessionSlashCommandKind;
        let chat_path = self.chat_path(Some(agent_key));
        match cmd.kind {
            SessionSlashCommandKind::Compact => {
                if self.is_agent_busy_for_user_input(agent_key) {
                    return Err(KernelError::Invalid(
                        "当前会话仍有运行中任务，请等待完成或先停止后再执行 /compact。".into(),
                    ));
                }
                let effective: Vec<_> = self
                    .read_chat_history(Some(agent_key))
                    .into_iter()
                    .filter(|e| {
                        e.kind != "chat.session_new"
                            && e.data.get("isSessionBoundary").and_then(Value::as_bool) != Some(true)
                    })
                    .collect();
                if effective.is_empty() {
                    return Ok(json!({
                        "ok": true,
                        "decision": {
                            "kind": "slash_command",
                            "command": "compact",
                            "compactedCount": 0,
                            "message": "当前会话暂无可压缩的上下文。",
                        }
                    }));
                }
                let compacted_count = effective.len();
                let focus_note = cmd.args.trim().to_string();
                let transcript: Vec<String> = effective
                    .iter()
                    .map(|e| {
                        let role = e.data.get("role").and_then(Value::as_str).unwrap_or("system");
                        let text = e
                            .data
                            .get("content")
                            .or_else(|| e.data.get("text"))
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .trim();
                        let clipped: String = text.chars().take(1_200).collect();
                        format!("[{role}] {clipped}")
                    })
                    .filter(|line| !line.trim().ends_with(']'))
                    .collect();
                let summary = if self.config.provider_mode == "fake" {
                    let focus_line = if focus_note.is_empty() {
                        String::new()
                    } else {
                        format!("\n压缩聚焦：{focus_note}")
                    };
                    let tail_excerpts: Vec<String> = transcript
                        .iter()
                        .rev()
                        .take(6)
                        .rev()
                        .map(|s| format!("- {}", s.chars().take(180).collect::<String>()))
                        .collect();
                    format!(
                        "### 会话记忆压缩摘要（共合并 {compacted_count} 条记录）{focus_line}\n\n{}",
                        tail_excerpts.join("\n")
                    )
                } else {
                    let (endpoint, resolved_pid, _) = if let Some(pid) =
                        provider_id.map(str::trim).filter(|s| !s.is_empty())
                    {
                        let entry_opt = {
                            let st = self.read_state();
                            st.provider_pool
                                .get(pid)
                                .or_else(|| st.provider_pool.get(ha_config::canonical_provider_id(pid)))
                                .cloned()
                        };
                        if let Some(entry) = entry_opt {
                            let model = entry
                                .model
                                .clone()
                                .filter(|s| !s.trim().is_empty())
                                .or_else(|| entry.models.first().cloned());
                            match self
                                .build_endpoint_from_pool_entry(&entry, model, None)
                                .await
                            {
                                Ok(res) => res,
                                Err(_) => self
                                    .resolve_live_intake_endpoint_with_meta(agent_key)
                                    .await
                                    .map_err(KernelError::Invalid)?,
                            }
                        } else {
                            self.resolve_live_intake_endpoint_with_meta(agent_key)
                                .await
                                .map_err(KernelError::Invalid)?
                        }
                    } else {
                        self.resolve_live_intake_endpoint_with_meta(agent_key)
                            .await
                            .map_err(KernelError::Invalid)?
                    };
                    let focus_clause = if focus_note.is_empty() {
                        String::new()
                    } else {
                        format!("\nUser compaction focus: {focus_note}")
                    };
                    let req = ModelRequest {
                        endpoint,
                        messages: vec![
                            ha_types::ModelMessage {
                                role: ha_types::MessageRole::System,
                                content: "You are a precise session memory compactor for HumanAgent. Summarize the conversation history into a dense, self-contained Markdown handoff preserving: (1) user goals & constraints, (2) verified findings, file paths & decisions, (3) task outcomes & unresolved items. Never invent facts.".into(),
                                images: vec![],
                                tool_calls: vec![],
                                tool_call_id: None,
                            },
                            ha_types::ModelMessage {
                                role: ha_types::MessageRole::User,
                                content: format!(
                                    "Compact the following {compacted_count} conversation entries for agent `{agent_key}`.{focus_clause}\n\n{}",
                                    transcript.join("\n\n")
                                ),
                                images: vec![],
                                tool_calls: vec![],
                                tool_call_id: None,
                            },
                        ],
                        tools: vec![],
                        stream: false,
                        cache_key: None,
                        session_id: Some(format!("ha-compact-{agent_key}")),
                    };
                    let (raw_summary, _) = self
                        .invoke_model_single_turn(&req, &resolved_pid, "session_compact")
                        .await
                        .map_err(|err| KernelError::Invalid(format!("执行 /compact 压缩失败：{}", err.message)))?;
                    let trimmed = raw_summary.trim().to_string();
                    if trimmed.is_empty() {
                        return Err(KernelError::Invalid("执行 /compact 失败：模型返回空摘要。".into()));
                    }
                    trimmed
                };

                let mut data = BTreeMap::new();
                data.insert("role".into(), Value::String("assistant".into()));
                data.insert("content".into(), Value::String(summary.clone()));
                data.insert("isCompactionSummary".into(), Value::Bool(true));
                data.insert("compactedCount".into(), Value::from(compacted_count as u64));
                if !focus_note.is_empty() {
                    data.insert("focus".into(), Value::String(focus_note));
                }
                self.store.append(&chat_path, "chat.compact", data)?;

                let main_tids: Vec<(String, Option<String>)> = {
                    let st = self.read_state();
                    st.tasks
                        .values()
                        .filter(|t| {
                            !t.archived
                                && t.agent_key.as_deref() == Some(agent_key)
                                && Self::is_shared_main_session_task(t)
                        })
                        .map(|t| {
                            (
                                t.task_id.clone(),
                                t.checkpoint.as_ref().map(|c| c.checkpoint_id.clone()),
                            )
                        })
                        .collect()
                };
                for (tid, ckpt_id) in main_tids {
                    self.clear_live_turn_context(&tid);
                    let mut fold_data = BTreeMap::new();
                    fold_data.insert("manualCompact".into(), Value::Bool(true));
                    fold_data.insert("summary".into(), Value::String(summary.chars().take(240).collect()));
                    if let Some(cid) = ckpt_id {
                        fold_data.insert("historyThroughId".into(), Value::String(cid));
                    }
                    let _ = self.store.append(&self.store.journal_path(&tid), "turn.compacted", fold_data);
                }

                self.bump_tasks_version();
                self.broadcast_update(
                    "chat.message",
                    json!({
                        "agentKey": agent_key,
                        "isCompactionSummary": true,
                        "compactedCount": compacted_count,
                    }),
                );
                self.broadcast_update(
                    "task.updated",
                    json!({ "agentKey": agent_key, "compacted": true }),
                );
                Ok(json!({
                    "ok": true,
                    "decision": {
                        "kind": "slash_command",
                        "command": "compact",
                        "compactedCount": compacted_count,
                        "summary": summary,
                        "message": format!("已压缩 {compacted_count} 条会话记录。"),
                    }
                }))
            }
            SessionSlashCommandKind::Clear | SessionSlashCommandKind::New => {
                let reason = if cmd.kind == SessionSlashCommandKind::Clear {
                    "slash-clear"
                } else {
                    "slash-new-session"
                };
                let _ = self.stop_agent_cascade(agent_key, reason).await;
                let _ = self.clear_queued_prompts_for_agent(agent_key);
                let owned_shared: Vec<String> = {
                    let st = self.read_state();
                    st.tasks
                        .values()
                        .filter(|t| {
                            !t.archived
                                && t.agent_key.as_deref() == Some(agent_key)
                                && Self::is_shared_main_session_task(t)
                        })
                        .map(|t| t.task_id.clone())
                        .collect()
                };
                for tid in &owned_shared {
                    self.clear_live_turn_context(tid);
                    let _ = self.set_task_archived(tid, true);
                }

                if cmd.kind == SessionSlashCommandKind::Clear {
                    let mut data = BTreeMap::new();
                    data.insert("clearedBy".into(), Value::String("slash_clear".into()));
                    self.store.append(&chat_path, "chat.clear", data)?;
                    self.bump_tasks_version();
                    self.broadcast_update(
                        "chat.message",
                        json!({ "agentKey": agent_key, "cleared": true }),
                    );
                    self.broadcast_update(
                        "task.updated",
                        json!({ "agentKey": agent_key, "cleared": true }),
                    );
                    Ok(json!({
                        "ok": true,
                        "decision": {
                            "kind": "slash_command",
                            "command": "clear",
                            "message": "已清空当前会话上下文。",
                        }
                    }))
                } else {
                    let session_id = format!("sess-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
                    let title = cmd.args.trim().to_string();
                    let content = if title.is_empty() {
                        format!("新会话已开启（{session_id}）")
                    } else {
                        format!("新会话已开启：{title}（{session_id}）")
                    };
                    let mut data = BTreeMap::new();
                    data.insert("role".into(), Value::String("system".into()));
                    data.insert("isSessionBoundary".into(), Value::Bool(true));
                    data.insert("sessionId".into(), Value::String(session_id.clone()));
                    if !title.is_empty() {
                        data.insert("sessionTitle".into(), Value::String(title.clone()));
                    }
                    data.insert("content".into(), Value::String(content.clone()));
                    self.store.append(&chat_path, "chat.session_new", data)?;
                    self.bump_tasks_version();
                    self.broadcast_update(
                        "chat.message",
                        json!({
                            "agentKey": agent_key,
                            "sessionId": session_id,
                            "newSession": true,
                        }),
                    );
                    self.broadcast_update(
                        "task.updated",
                        json!({ "agentKey": agent_key, "newSession": true }),
                    );
                    Ok(json!({
                        "ok": true,
                        "decision": {
                            "kind": "slash_command",
                            "command": "new",
                            "sessionId": session_id,
                            "sessionTitle": (!title.is_empty()).then_some(title),
                            "message": content,
                        }
                    }))
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn prepare_chat_intake(
        self: &Arc<Self>,
        text: &str,
        agent_key: Option<&str>,
        task_id: Option<&str>,
        images: Vec<ImageAttachment>,
        provider_id: Option<&str>,
        mode: Option<&str>,
        delivery_event_id: Option<&str>,
        cutoff: Option<(u64, &str)>,
    ) -> Result<PreparedChatIntake, KernelError> {
        let chosen_provider = provider_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let agent = intake_op::chat_agent(agent_key.unwrap_or(DEFAULT_CEO_AGENT_KEY))?;
        let eff_agent = agent.canonical.as_str().to_string();
        let normalized_delivery_id = delivery_event_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let request_id = normalized_delivery_id
            .clone()
            .unwrap_or_else(|| format!("intake-{}", uuid::Uuid::new_v4().simple()));

        if cutoff.is_none() {
            let st = self.read_state();
            if let Some(cached) = st.completed_intake_results.get(&request_id) {
                return Ok(PreparedChatIntake {
                    agent,
                    text: text.to_string(),
                    images,
                    chosen_provider,
                    delivery_event_id: normalized_delivery_id,
                    action: PreparedIntakeAction::Deduped(cached.clone()),
                    guard: None,
                });
            }
            if st.active_intakes.contains_key(&request_id) {
                return Err(KernelError::Invalid(format!(
                    "请求 {request_id} 正在处理中"
                )));
            }
        }

        let guard = self.begin_active_intake(request_id, &eff_agent, &agent.project_id, text);
        let route = if cutoff.is_some() {
            ChatRoute::Classify
        } else {
            match intake_op::chat_route(mode, self.is_agent_busy_for_user_input(&eff_agent)) {
                Ok(r) => r,
                Err(e) => {
                    let ke: KernelError = e.into();
                    guard.fail(&ke.to_string());
                    return Err(ke);
                }
            }
        };
        let target = match task_id {
            Some(id) => match self.get_task(id) {
                Some(t) => Some(t),
                None => {
                    let ke: KernelError = IntakeFailure::Forbidden.into();
                    guard.fail(&ke.to_string());
                    return Err(ke);
                }
            },
            None => None,
        };
        if let Some(t) = &target {
            if !self.task_belongs_to_project(&t.snapshot, &agent.project_id) {
                let ke: KernelError = IntakeFailure::Forbidden.into();
                guard.fail(&ke.to_string());
                return Err(ke);
            }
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
        if cutoff.is_none() {
            if let Some(wtid) = task_id.map(str::to_string) {
                if self
                    .get_task(&wtid)
                    .map(|t| is_waiting_on_human(&t.snapshot))
                    .unwrap_or(false)
                {
                    if self.get_task(&wtid).is_some_and(|t| {
                        t.snapshot
                            .pending_approval
                            .as_ref()
                            .is_some_and(|approval| approval.kind == ha_types::ApprovalKind::Permission)
                    }) {
                        let ke = KernelError::Invalid("权限申请须通过明确的授权操作处理".into());
                        guard.fail(&ke.to_string());
                        return Err(ke);
                    }
                    guard.update_stage("routing", 0, Some(&wtid), None);
                    return Ok(PreparedChatIntake {
                        agent,
                        text: text.to_string(),
                        images,
                        chosen_provider,
                        delivery_event_id: normalized_delivery_id,
                        action: PreparedIntakeAction::ResumeWaiting { waiting_tid: wtid },
                        guard: Some(guard),
                    });
                }
            }

            if route == ChatRoute::Queue {
                if target
                    .as_ref()
                    .is_some_and(|t| !intake_op::can_steer(&agent, &t.snapshot))
                {
                    let ke: KernelError = IntakeFailure::Forbidden.into();
                    guard.fail(&ke.to_string());
                    return Err(ke);
                }
                guard.update_stage("routing", 0, task_id, None);
                return Ok(PreparedChatIntake {
                    agent,
                    text: text.to_string(),
                    images,
                    chosen_provider,
                    delivery_event_id: normalized_delivery_id,
                    action: PreparedIntakeAction::Enqueue {
                        task_id: task_id.map(ToString::to_string),
                    },
                    guard: Some(guard),
                });
            }
        }
        // The composer sends steer even when idle. With no named or live target this
        // is a new request. Named targets go through the same gate as model routes.
        let steer_tid = if cutoff.is_some() {
            None
        } else {
            task_id.map(str::to_owned).or_else(|| {
                if route != ChatRoute::Steer {
                    return None;
                }
                self.list_tasks_for_agent(Some(&eff_agent))
                    .into_iter()
                    .find(|t| {
                        ha_operators::fsm::effective_runtime_slot(&t.snapshot) == eff_agent
                            && t.snapshot.status.is_live()
                            && intake_op::can_steer(&agent, &t.snapshot)
                    })
                    .map(|t| t.snapshot.task_id)
            })
        };
        guard.update_stage("routing", 0, steer_tid.as_deref(), None);
        let parsed = if let Some(tid) = steer_tid {
            IntakeParseResult {
                decision: ExplicitIntakeDecision::RouteTask {
                    task_id: tid,
                    action: "steer".into(),
                    directive: text.into(),
                },
                session_title: None,
            }
        } else if self.config.provider_mode == "fake" {
            let simple = text.contains(['?', '？']) && !text.contains("[retry]") && !text.contains("[ask]");
            IntakeParseResult {
                decision: if simple {
                    ExplicitIntakeDecision::Answer {
                        answer: format!("已直接回答：{text}"),
                    }
                } else {
                    ExplicitIntakeDecision::Dispatch {
                        title: text.chars().take(60).collect(),
                        directive: text.into(),
                        target_agent_key: None,
                    }
                },
                session_title: None,
            }
        } else {
            match self
                .run_real_intake_with_cutoff(&eff_agent, text, &images, cutoff, Some(&guard))
                .await
            {
                Ok(res) => res,
                Err(err) => {
                    guard.fail(&err.to_string());
                    return Err(err);
                }
            }
        };
        let task = match &parsed.decision {
            ExplicitIntakeDecision::RouteTask { task_id, .. } => self.get_task(task_id),
            _ => None,
        };
        let project = match &parsed.decision {
            ExplicitIntakeDecision::RouteProject { project_id, .. } => self.find_project_cwd(project_id),
            _ => None,
        };
        if let Err(err) = intake_op::authorize_intake(
            &agent,
            &parsed.decision,
            task.as_ref().map(|t| &t.snapshot),
            project.is_some(),
            self.is_active_ceo_node(),
        ) {
            let ke: KernelError = err.into();
            guard.fail(&ke.to_string());
            return Err(ke);
        }
        Ok(PreparedChatIntake {
            agent,
            text: text.to_string(),
            images,
            chosen_provider,
            delivery_event_id: normalized_delivery_id,
            action: PreparedIntakeAction::Decision {
                parsed,
                task,
                project_cwd: project,
            },
            guard: Some(guard),
        })
    }

    pub(crate) async fn execute_chat_intake(
        self: &Arc<Self>,
        prepared: PreparedChatIntake,
    ) -> Result<Value, KernelError> {
        let PreparedChatIntake {
            agent,
            text,
            images,
            chosen_provider,
            delivery_event_id,
            action,
            mut guard,
        } = prepared;
        let eff_agent = agent.canonical.as_str();
        match action {
            PreparedIntakeAction::Deduped(val) => Ok(val),
            PreparedIntakeAction::ResumeWaiting { waiting_tid } => {
                let already_projected = delivery_event_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|id| !id.is_empty())
                    .is_some_and(|id| {
                        Self::fold_effective_chat_entries(
                            self.store.replay(&self.chat_path(Some(eff_agent))),
                        )
                        .iter()
                        .any(|entry| {
                            entry.data.get("deliveryEventId").and_then(Value::as_str) == Some(id)
                        })
                    });
                if !already_projected {
                    if let Err(err) = self.append_chat_with_delivery_id_and_provider(
                        "user",
                        &text,
                        Some(eff_agent),
                        Some(&waiting_tid),
                        &images,
                        delivery_event_id.as_deref(),
                        chosen_provider.as_deref(),
                    ) {
                        if let Some(g) = guard.take() {
                            g.fail(&err.to_string());
                        }
                        return Err(err);
                    }
                }
                match self
                    .resolve_task_approval_with_images_and_delivery_id(
                        &waiting_tid,
                        "approve",
                        "human",
                        Some(&text),
                        images,
                        ha_types::ApprovalChannel::Human,
                        delivery_event_id.as_deref(),
                    )
                    .await
                {
                    Ok(resolved) => {
                        let mut res = json!({
                            "decision": { "kind": "resumed", "taskId": waiting_tid },
                            "task": resolved.task
                        });
                        if let Some(g) = guard.take() {
                            g.complete(&mut res, Some(&waiting_tid));
                        }
                        Ok(res)
                    }
                    Err(err) => {
                        if let Some(g) = guard.take() {
                            g.fail(&err.to_string());
                        }
                        Err(err)
                    }
                }
            }
            PreparedIntakeAction::Enqueue { task_id } => {
                match self.enqueue_user_prompt(
                    eff_agent,
                    &text,
                    images,
                    chosen_provider.as_deref(),
                    task_id.as_deref(),
                ) {
                    Ok(item) => {
                        let mut res = json!({
                            "decision": { "kind": "queued", "queuedItem": item },
                            "queuedItem": item
                        });
                        if let Some(g) = guard.take() {
                            g.complete(&mut res, task_id.as_deref());
                        }
                        Ok(res)
                    }
                    Err(err) => {
                        if let Some(g) = guard.take() {
                            g.fail(&err.to_string());
                        }
                        Err(err)
                    }
                }
            }
            PreparedIntakeAction::Decision {
                parsed,
                task,
                project_cwd,
            } => {
                // A FIFO projection is a delivery receipt. Never publish one for a rejected decision.
                if let Err(err) = self.append_chat_with_delivery_id_and_provider(
                    "user",
                    &text,
                    Some(eff_agent),
                    task.as_ref().map(|t| t.snapshot.task_id.as_str()),
                    &images,
                    delivery_event_id.as_deref(),
                    chosen_provider.as_deref(),
                ) {
                    if let Some(g) = guard.take() {
                        g.fail(&err.to_string());
                    }
                    return Err(err);
                }

                let auto_name = if task.is_some() {
                    None
                } else {
                    if self.config.provider_mode != "fake" {
                        self.evict_memorized_checkpoints_if_unrelated(eff_agent, &text);
                    }
                    let name =
                        intake_op::derive_auto_project_name(parsed.session_title.as_deref(), None, &text);
                    if !agent.is_global {
                        if let Some(name) = name.as_deref() {
                            self.auto_rename_project_if_unlocked(&agent.project_id, name);
                        }
                    }
                    name
                };
                match parsed.decision {
                    ExplicitIntakeDecision::Answer { answer } => {
                        if let Err(err) = self.append_chat_with_delivery_id(
                            "assistant",
                            &answer,
                            Some(eff_agent),
                            None,
                            &[],
                            None,
                        ) {
                            if let Some(g) = guard.take() {
                                g.fail(&err.to_string());
                            }
                            return Err(err);
                        }
                        let mut res = json!({
                            "decision": { "kind": "answer", "answer": answer },
                            "autoProjectName": auto_name
                        });
                        if let Some(g) = guard.take() {
                            g.complete(&mut res, None);
                        }
                        Ok(res)
                    }
                    ExplicitIntakeDecision::RouteProject { project_id, .. } => {
                        match self.dispatch_project_chat(
                            eff_agent,
                            &project_id,
                            project_cwd,
                            &text,
                            images,
                            chosen_provider,
                        ) {
                            Ok(mut res) => {
                                let tid = res
                                    .get("task")
                                    .and_then(|t| t.get("snapshot"))
                                    .and_then(|s| s.get("taskId"))
                                    .and_then(Value::as_str)
                                    .map(ToString::to_string);
                                if let Some(g) = guard.take() {
                                    g.complete(&mut res, tid.as_deref());
                                }
                                Ok(res)
                            }
                            Err(err) => {
                                if let Some(g) = guard.take() {
                                    g.fail(&err.to_string());
                                }
                                Err(err)
                            }
                        }
                    }
                    ExplicitIntakeDecision::Relay { args } => {
                        let created = match self.create_task(
                            TaskCreateInput {
                                title: text.chars().take(60).collect(),
                                directive: text.to_string(),
                                project_id: Some(agent.project_id),
                                agent_key: Some(eff_agent.to_string()),
                                initial_owner: Some(eff_agent.to_string()),
                                provider_id: chosen_provider,
                                images,
                                ..Default::default()
                            },
                            false,
                            CreateTrustLevel::Internal,
                        ) {
                            Ok(c) => c,
                            Err(err) => {
                                if let Some(g) = guard.take() {
                                    g.fail(&err.to_string());
                                }
                                return Err(err);
                            }
                        };
                        let tid = created.snapshot.task_id.clone();
                        let result = match self.invoke_kernel_tool_http(&tid, "ask.user", args).await {
                            Ok(r) => r,
                            Err(err) => {
                                if let Some(g) = guard.take() {
                                    g.fail(&err.to_string());
                                }
                                return Err(err);
                            }
                        };
                        if !result.ok {
                            let ke: KernelError = IntakeFailure::Forbidden.into();
                            if let Some(g) = guard.take() {
                                g.fail(&ke.to_string());
                            }
                            return Err(ke);
                        }
                        let Some(waiting) = self.get_task(&tid) else {
                            let ke: KernelError = IntakeFailure::Forbidden.into();
                            if let Some(g) = guard.take() {
                                g.fail(&ke.to_string());
                            }
                            return Err(ke);
                        };
                        let Some(approval) = waiting.snapshot.pending_approval.as_ref() else {
                            let ke: KernelError = IntakeFailure::Forbidden.into();
                            if let Some(g) = guard.take() {
                                g.fail(&ke.to_string());
                            }
                            return Err(ke);
                        };
                        let question = approval.reason.clone();
                        if approval.requires_human {
                            if let Err(err) = self.append_chat_with_delivery_id(
                                "assistant",
                                &question,
                                Some(eff_agent),
                                Some(&tid),
                                &[],
                                None,
                            ) {
                                if let Some(g) = guard.take() {
                                    g.fail(&err.to_string());
                                }
                                return Err(err);
                            }
                        }
                        let mut res = json!({
                            "decision": { "kind": "relay", "question": question },
                            "task": waiting
                        });
                        if let Some(g) = guard.take() {
                            g.complete(&mut res, Some(&tid));
                        }
                        Ok(res)
                    }
                    ExplicitIntakeDecision::Dispatch { title, .. } => {
                        // Keep the original user input and land on the interactive agent.
                        match self.create_task(
                            TaskCreateInput {
                                title,
                                directive: text.to_string(),
                                workspace_cwd: self.find_project_cwd(&agent.project_id),
                                project_id: Some(agent.project_id),
                                creator_id: Some("user".to_string()),
                                initial_owner: Some(eff_agent.to_string()),
                                agent_key: Some(eff_agent.to_string()),
                                provider_id: chosen_provider,
                                images,
                                delivery_event_id,
                                ..Default::default()
                            },
                            true,
                            CreateTrustLevel::Internal,
                        ) {
                            Ok(created) => {
                                let tid = created.snapshot.task_id.clone();
                                let mut res = json!({ "decision": { "kind": "dispatch" }, "task": created });
                                if let Some(g) = guard.take() {
                                    g.complete(&mut res, Some(&tid));
                                }
                                Ok(res)
                            }
                            Err(err) => {
                                if let Some(g) = guard.take() {
                                    g.fail(&err.to_string());
                                }
                                Err(err)
                            }
                        }
                    }
                    ExplicitIntakeDecision::Rejected(reason) => {
                        let ke: KernelError = reason.into();
                        if let Some(g) = guard.take() {
                            g.fail(&ke.to_string());
                        }
                        Err(ke)
                    }
                    ExplicitIntakeDecision::RouteTask { task_id, .. } => {
                        match self
                            .steer_task_with_delivery_id(
                                &task_id,
                                &text,
                                images,
                                delivery_event_id.as_deref(),
                            )
                            .await
                        {
                            Ok(steered) => {
                                let mut res = json!({
                                    "decision": { "kind": "steered", "taskId": task_id },
                                    "task": steered
                                });
                                if let Some(g) = guard.take() {
                                    g.complete(&mut res, Some(&task_id));
                                }
                                Ok(res)
                            }
                            Err(err) => {
                                if let Some(g) = guard.take() {
                                    g.fail(&err.to_string());
                                }
                                Err(err)
                            }
                        }
                    }
                }
            }
        }
    }


    pub fn build_intake_context_reference(&self, agent_key: &str) -> String {
        self.build_intake_context_reference_with_cutoff(agent_key, None)
    }

    pub fn build_intake_context_reference_with_cutoff(
        &self,
        agent_key: &str,
        cutoff: Option<(u64, &str)>,
    ) -> String {
        use ha_operators::context_op::layers::{INTAKE_RECENT, INTAKE_CHARS, INTAKE_TASKS};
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
        let chat_entries = match cutoff {
            Some((cutoff_seq, _)) => self.read_chat_history_before_seq(Some(agent_key), cutoff_seq),
            None => self.read_chat_history(Some(agent_key)),
        };
        let recent_chat_lines: Vec<String> = chat_entries
            .into_iter()
            .filter(|e| {
                e.kind != "chat.session_new"
                    && e.data.get("isSessionBoundary").and_then(Value::as_bool) != Some(true)
            })
            .rev()
            .take(INTAKE_RECENT)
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
                let clipped: String = text.chars().take(INTAKE_CHARS).collect();
                let tid = e
                    .data
                    .get("taskId")
                    .and_then(|v| v.as_str())
                    .map(|id| format!(" taskId={id}"))
                    .unwrap_or_default();
                Some(format!("> - [{role}{tid}] {clipped}"))
            })
            .collect();
        let session_boundary_ts = cutoff
            .is_none()
            .then(|| self.latest_session_boundary_ts(Some(agent_key)))
            .flatten();
        let mut all_tasks = self.list_tasks(if vis.can_see_foreign_projects {
            None
        } else {
            Some(own_proj)
        });
        if let Some((_, cutoff_ts)) = cutoff {
            let cutoff_dt = chrono::DateTime::parse_from_rfc3339(cutoff_ts).ok();
            all_tasks.retain(|t| {
                if let (Some(c_dt), Ok(t_dt)) = (
                    cutoff_dt,
                    chrono::DateTime::parse_from_rfc3339(&t.snapshot.created_at),
                ) {
                    t_dt < c_dt
                } else {
                    t.snapshot.created_at.as_str() < cutoff_ts
                }
            });
        } else if let Some(boundary_ts) = session_boundary_ts.as_deref() {
            let boundary_dt = chrono::DateTime::parse_from_rfc3339(boundary_ts).ok();
            all_tasks.retain(|t| {
                if let (Some(b_dt), Ok(t_dt)) = (
                    boundary_dt,
                    chrono::DateTime::parse_from_rfc3339(&t.snapshot.updated_at),
                ) {
                    t_dt >= b_dt
                } else {
                    t.snapshot.updated_at.as_str() >= boundary_ts
                }
            });
        }
        let parsed_agent = intake_op::chat_agent(agent_key).ok();
        let task_lines: Vec<String> = all_tasks
            .into_iter()
            .take(INTAKE_TASKS)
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
                let owner = t.snapshot.agent_key.as_deref().unwrap_or("-");
                let steerable = if parsed_agent
                    .as_ref()
                    .is_some_and(|a| intake_op::can_steer(a, &t.snapshot))
                {
                    "yes"
                } else {
                    "no"
                };
                format!(
                    "> - [{} | {} | projectId={} | owner={} | steerable={} | {} | {:?}] {}",
                    weight, ts, t_proj, owner, steerable, t.snapshot.task_id, t.snapshot.status, t.snapshot.title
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

fn effective_intake_first_response_timeout_ms(base_timeout_ms: u64, timeout_streak: usize) -> u64 {
    if base_timeout_ms == 0 || timeout_streak == 0 {
        return base_timeout_ms;
    }
    let step = (base_timeout_ms / 2).max(1);
    let max_cap = base_timeout_ms.saturating_mul(2).min(120_000).max(base_timeout_ms);
    base_timeout_ms
        .saturating_add(step.saturating_mul(timeout_streak as u64))
        .min(max_cap)
}

    async fn run_real_intake_with_cutoff(
        &self,
        agent_key: &str,
        text: &str,
        images: &[ImageAttachment],
        cutoff: Option<(u64, &str)>,
        guard: Option<&ActiveIntakeGuard>,
    ) -> Result<IntakeParseResult, KernelError> {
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
            "You are the Two-Tier Intake Router of HumanAgent ({agent_key}). Output ONLY a single valid raw JSON object (no surrounding prose, no markdown fences, NEVER emit <tool_call>). ALWAYS include \"sessionTitle\": \"<4-14字简短中文会话/项目名>\" summarizing the current conversation/checkpoint topic.\n\
             PRIORITY RULE: The user's latest message is ALWAYS the top-priority command. Explicit/CEO agents support CONCURRENT multi-request dispatch: whenever the user sends a new or independent request (even while another task is running in the same project, or even if the message starts with \"继续...\"), default to `dispatch` so Explicit handles and dispatches it independently without hijacking unrelated running tasks.\n\
             MID-FLIGHT SWARM / REQUIREMENT CHANGES: If the user adds a constraint, changes a requirement, or corrects ongoing execution (e.g., headless test mode, forbidding focus stealing, scope changes), NEVER emit `route_task` with a `steerable=no` taskId (such as `:implicit`, `worker`, `planner`, or `reviewer`). Either emit `route_task(action=\"steer\")` targeting THIS agent's own `steerable=yes` task, OR emit `dispatch` to THIS agent so Explicit/CEO immediately wakes up, replies to the user first, and propagates the updated constraint to the Swarm.\n\
             {role_routing_rule}\n\
             - If request needs execution or routing/dispatch within this agent's own scope (DEFAULT for all actionable user requests) -> {{\"kind\":\"dispatch\",\"title\":\"...\",\"directive\":\"...\",\"sessionTitle\":\"...\"}}\n\
             - Only if user explicitly asks to cancel/correct a specific running task with `steerable=yes` -> {{\"kind\":\"route_task\",\"taskId\":\"<id>\",\"action\":\"steer\",\"directive\":\"...\",\"sessionTitle\":\"...\"}}\n\
             - If pure general Q&A with NO tool/file needed -> {{\"kind\":\"answer\",\"answer\":\"...\",\"sessionTitle\":\"...\"}}\n\
             - Only when human input is required, explicitly request ask.user: {{\"kind\":\"relay\",\"ask.user\":{{\"question\":\"...\",\"options\":[\"...\",\"...\"],{approval_fields}}},\"sessionTitle\":\"...\"}}. Fill every field yourself with 2-4 actionable options.",
             approval_fields = ha_operators::escalation_op::HUMAN_APPROVAL_BRIEF_FIELDS_TABLE.iter()
                 .map(|spec| format!(r#""{}":"...""#, spec.arg_key))
                 .collect::<Vec<_>>().join(",")
        );
        let dynamic_ref = self.build_intake_context_reference_with_cutoff(agent_key, cutoff);
        let (mut live_endpoint, mut live_provider_id, mut live_key_id) = self
            .resolve_live_intake_endpoint_with_meta(agent_key)
            .await
            .map_err(|_| IntakeFailure::Endpoint)?;
        use ha_operators::context_op::layers::{Layers, Layer, INTAKE_LAYERS};
        let mut layers = Layers::default();
        layers.put(Layer::System, static_sys, vec![]);
        layers.put(Layer::IntakeReference, dynamic_ref, vec![]);
        layers.put(Layer::IntakeInput, text.to_string(), images.to_vec());
        let intake_messages = layers.compose(INTAKE_LAYERS, vec![]);
        let intake_cache_key = Some(ha_operators::context_op::build_prompt_cache_key(
            Some(ha_types::project_id_from_agent_key(agent_key)),
            ha_types::ConsoleAgentRole::from_agent_key(agent_key),
            None,
            "intake",
            None,
        ));
        let intake_session_id = Some(format!("ha-intake-{agent_key}"));
        let mut tried_providers = vec![live_provider_id.clone()];
        let intake_res = {
            use ha_operators::context_op::budget::{Action, Budget, Stage};
            use ha_operators::fsm::{classify_turn_error_kind, TurnErrorDecision as Decision, TurnOp, TurnStepCounters};
            let budget = Budget::new(self.config.context_window_tokens, &live_endpoint, &[]);
            let cost = budget.tokens(&intake_messages);
            if budget.decide(Stage::Auxiliary, cost) == Action::Reject {
                Err(RetryError {
                    code: "context.budget".into(),
                    message: format!("intake 预计输入 {cost} tokens，超过可用预算 {}", budget.limit),
                    retryable: false,
                })
            } else {
                let mut turn = TurnStepCounters::default();
                let mut timeout_streak = 0usize;
                loop {
                    if let Err(reason) = turn.transition(TurnOp::CallModel) {
                        break Err(RetryError {
                            code: "intake.fsm".into(),
                            message: reason,
                            retryable: false,
                        });
                    }
                    let mut attempt_endpoint = live_endpoint.clone();
                    attempt_endpoint.first_response_timeout_ms =
                        Self::effective_intake_first_response_timeout_ms(
                            live_endpoint.first_response_timeout_ms,
                            timeout_streak,
                        );
                    let req = ModelRequest {
                        endpoint: attempt_endpoint,
                        messages: intake_messages.clone(),
                        tools: Vec::new(),
                        stream: true,
                        cache_key: intake_cache_key.clone(),
                        session_id: intake_session_id.clone(),
                    };
                    let t0 = std::time::Instant::now();
                    let mut raw_text = String::new();
                    let mut streamed_text = String::new();
                    let mut usage: Option<ModelUsage> = None;
                    let mut err_opt: Option<RetryError> = None;
                    invoke_model_codec(&self.client, &req, |evt| match evt {
                        ModelEvent::TextDelta { delta } => {
                            streamed_text.push_str(&delta);
                        }
                        ModelEvent::Completed { text: t, usage: u, .. } => {
                            raw_text = t;
                            usage = u;
                        }
                        ModelEvent::Error { code, message, retryable } => {
                            err_opt = Some(RetryError {
                                code,
                                message,
                                retryable,
                            });
                        }
                        _ => {}
                    })
                    .await;
                    let elapsed_ms = t0.elapsed().as_millis() as u64;
                    let err = match err_opt {
                        Some(e) => e,
                        None => {
                            let final_text = if !raw_text.trim().is_empty() {
                                raw_text
                            } else {
                                streamed_text
                            };
                            self.record_provider_outcome(
                                &live_provider_id,
                                true,
                                elapsed_ms,
                                Some(&live_endpoint.model),
                                None,
                            );
                            break Ok((final_text, usage));
                        }
                    };
                    let error_kind = classify_turn_error_kind(&err.code, &err.message);
                    let plan = turn.error_plan(error_kind, err.retryable, false, false);
                    let fb_candidate = if plan.needs_backup() {
                        self.resolve_next_healthy_intake_fallback_endpoint(agent_key, &tried_providers)
                            .await
                            .ok()
                            .flatten()
                    } else {
                        None
                    };
                    let decision = plan.resolve(fb_candidate.is_some(), false);
                    let op = match decision {
                        Decision::Abort => TurnOp::Abort,
                        Decision::FailTerminal => TurnOp::Fail,
                        Decision::Retry => TurnOp::Retry,
                        Decision::Failover { .. } => TurnOp::Failover,
                    };
                    if let Err(reason) = turn.transition(op) {
                        if err.code != "task.aborted" {
                            self.record_provider_outcome(
                                &live_provider_id,
                                false,
                                elapsed_ms,
                                Some(&live_endpoint.model),
                                Some(&err.message),
                            );
                        }
                        break Err(RetryError {
                            code: err.code,
                            message: format!("{}（{}）", err.message, reason),
                            retryable: false,
                        });
                    }
                    match decision {
                        Decision::Abort | Decision::FailTerminal => {
                            if err.code != "task.aborted" {
                                self.record_provider_outcome(
                                    &live_provider_id,
                                    false,
                                    elapsed_ms,
                                    Some(&live_endpoint.model),
                                    Some(&err.message),
                                );
                            }
                            break Err(err);
                        }
                        Decision::Failover { .. } => {
                            self.record_provider_outcome(
                                &live_provider_id,
                                false,
                                elapsed_ms,
                                Some(&live_endpoint.model),
                                Some(&err.message),
                            );
                            self.record_provider_failover_event(&live_provider_id);
                            let (fb_ep, fb_pid, fb_key) = fb_candidate.expect("checked Some");
                            let prev_err = err.message.clone();
                            live_endpoint = fb_ep;
                            live_provider_id = fb_pid.clone();
                            live_key_id = fb_key;
                            tried_providers.push(fb_pid);
                            timeout_streak = 0;
                            let attempt = turn.retry_budget.used();
                            if let Some(g) = guard {
                                g.update_stage(
                                    "retrying",
                                    attempt as u32,
                                    None,
                                    Some(&format!("已切换备用线路 {live_provider_id}（原线路：{prev_err}）")),
                                );
                            }
                            let delay_ms = retry_delay_ms(attempt, 2_000);
                            tokio::time::sleep(std::time::Duration::from_millis(delay_ms)).await;
                        }
                        Decision::Retry => {
                            if err.code == "provider.first_response_timeout" {
                                timeout_streak += 1;
                            } else {
                                timeout_streak = 0;
                            }
                            let attempt = turn.retry_budget.used();
                            if let Some(g) = guard {
                                g.update_stage("retrying", attempt as u32, None, Some(&err.message));
                            }
                            let delay_ms = retry_delay_ms(attempt, 2_000);
                            tokio::time::sleep(std::time::Duration::from_millis(delay_ms)).await;
                        }
                    }
                }
            }
        };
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
                        tried_providers,
                        request_context: Some(
                            json!({ "inputPreview": text.chars().take(400).collect::<String>() }),
                        ),
                        raw_response_tail: Vec::new(),
                    },
                );
                if sample_path.is_none() {
                    eprintln!("[intake] 无法保存模型请求错误样本");
                }
                return Err(IntakeFailure::Upstream.into());
            }
        };
        let mut parsed = ha_operators::intake_op::parse_intake_result(&raw_text, text);
        let chat_agent_ok = intake_op::chat_agent(agent_key).ok();
        let repair_reason = match &parsed.decision {
            ExplicitIntakeDecision::Rejected(ha_operators::intake_op::IntakeFailure::InvalidDecision) => {
                Some("上一轮输出不符合 JSON 路由协议：不得输出自然语言前后缀、解释或 <tool_call>，必须仅输出唯一合法 JSON 决策对象。")
            }
            ExplicitIntakeDecision::RouteTask { task_id, .. }
                if chat_agent_ok.as_ref().is_some_and(|a| {
                    self.get_task(task_id)
                        .is_none_or(|t| !intake_op::can_steer(a, &t.snapshot))
                }) =>
            {
                Some("上一轮 route_task 选择了不存在或 steerable=no（非当前入口拥有）的任务 ID。严禁转向 `:implicit` 或子任务；若需变更进行中的 Swarm 需求或约束，请直接输出 `dispatch`（由 Explicit/CEO 立即接单并转达）或仅选择 `steerable=yes` 的本入口任务。")
            }
            _ => None,
        };
        let (raw_text, usage) = if let Some(reason) = repair_reason {
            let mut repair_messages = intake_messages.clone();
            repair_messages.push(ha_types::ModelMessage {
                role: ha_types::MessageRole::Assistant,
                content: raw_text.chars().take(1_200).collect(),
                images: Vec::new(),
                tool_calls: Vec::new(),
                tool_call_id: None,
            });
            repair_messages.push(ha_types::ModelMessage {
                role: ha_types::MessageRole::User,
                content: format!("{reason} 现在只输出单行纯 JSON 对象。"),
                images: Vec::new(),
                tool_calls: Vec::new(),
                tool_call_id: None,
            });
            let mut repair_endpoint = live_endpoint.clone();
            repair_endpoint.first_response_timeout_ms = Self::effective_intake_first_response_timeout_ms(
                live_endpoint.first_response_timeout_ms,
                0,
            );
            let req = ModelRequest {
                endpoint: repair_endpoint,
                messages: repair_messages,
                tools: Vec::new(),
                stream: true,
                cache_key: intake_cache_key.clone(),
                session_id: intake_session_id.clone(),
            };
            let t0 = std::time::Instant::now();
            let mut rep_raw = String::new();
            let mut rep_streamed = String::new();
            let mut rep_usage: Option<ModelUsage> = None;
            let mut rep_err: Option<RetryError> = None;
            invoke_model_codec(&self.client, &req, |evt| match evt {
                ModelEvent::TextDelta { delta } => rep_streamed.push_str(&delta),
                ModelEvent::Completed { text: t, usage: u, .. } => {
                    rep_raw = t;
                    rep_usage = u;
                }
                ModelEvent::Error { code, message, retryable } => {
                    rep_err = Some(RetryError { code, message, retryable });
                }
                _ => {}
            })
            .await;
            let elapsed_ms = t0.elapsed().as_millis() as u64;
            if let Some(err) = rep_err {
                if err.code != "task.aborted" {
                    self.record_provider_outcome(
                        &live_provider_id,
                        false,
                        elapsed_ms,
                        Some(&live_endpoint.model),
                        Some(&err.message),
                    );
                }
                (raw_text, usage)
            } else {
                let repaired_text = if !rep_raw.trim().is_empty() {
                    rep_raw
                } else {
                    rep_streamed
                };
                self.record_provider_outcome(
                    &live_provider_id,
                    true,
                    elapsed_ms,
                    Some(&live_endpoint.model),
                    None,
                );
                parsed = ha_operators::intake_op::parse_intake_result(&repaired_text, text);
                (repaired_text, rep_usage)
            }
        } else {
            (raw_text, usage)
        };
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
            if let Err(err) = self.store.append(
                &self.agent_debug_trace_path(agent_key),
                "debug.exchange",
                dbg,
            ) {
                eprintln!("[intake] 无法记录调试信息：{err}");
            }
        }
        Ok(parsed)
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

    #[tokio::test]
    async fn two_cross_task_user_fifo_answers_and_crash_replay_follow_ack_table() {
        let dir = std::env::temp_dir().join(format!(
            "ha-fifo-cross-task-replay-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let proj_dir = dir.join("proj-fifo");
        std::fs::create_dir_all(&proj_dir).unwrap();
        let make_cfg = || {
            resolve_kernel_config(Some(ConfigOverrides {
                data_root: Some(dir.join("data")),
                provider: Some("fake".into()),
                ..Default::default()
            }))
        };

        let rt = KernelRuntime::new(make_cfg(), false);
        let ws = rt.create_workspace("proj-fifo", proj_dir.to_str().unwrap());
        let proj_id = ws.projects[0].id.clone();
        let explicit = ha_types::default_explicit_agent_for_project(&proj_id);

        // Two distinct waiting tasks A and B with persisted pending approvals.
        let task_a = rt
            .create_task(
                TaskCreateInput {
                    title: "Waiting task A".into(),
                    directive: "ask A".into(),
                    project_id: Some(proj_id.clone()),
                    agent_key: Some(explicit.clone()),
                    creator_id: Some(explicit.clone()),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot
            .task_id;
        let task_b = rt
            .create_task(
                TaskCreateInput {
                    title: "Waiting task B".into(),
                    directive: "ask B".into(),
                    project_id: Some(proj_id.clone()),
                    agent_key: Some(explicit.clone()),
                    creator_id: Some(explicit.clone()),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot
            .task_id;
        rt.escalate_task_blocked(&task_a, ha_types::ApprovalKind::Feedback, "Need A choice", &explicit)
            .unwrap();
        rt.escalate_task_blocked(&task_b, ha_types::ApprovalKind::Feedback, "Need B choice", &explicit)
            .unwrap();

        // Queue two cross-task FIFO answers (`p1 -> task_a`, `p2 -> task_b`) and persist to disk.
        let p1 = rt
            .enqueue_user_prompt(&explicit, "Approve A", vec![], None, Some(&task_a))
            .unwrap();
        let p2 = rt
            .enqueue_user_prompt(&explicit, "Approve B", vec![], None, Some(&task_b))
            .unwrap();

        // Case 1: Chat-only projection entry bound to `task_a` MUST NOT acknowledge `p1`.
        let ev1 = KernelRuntime::user_fifo_delivery_event_id(&p1.id);
        rt.append_chat_with_delivery_id(
            "user",
            "Approve A",
            Some(&explicit),
            Some(&task_a),
            &[],
            Some(&ev1),
        )
        .unwrap();
        assert_eq!(
            rt.evaluate_user_fifo_item_ack(
                &explicit,
                &p1.id,
                intake_op::UserFifoAckPhase::PostDispatchVerify,
            )
            .unwrap(),
            intake_op::UserFifoAckAction::RetainUnacked
        );
        assert_eq!(
            rt.evaluate_user_fifo_item_ack(
                &explicit,
                &p1.id,
                intake_op::UserFifoAckPhase::PreDispatchCheck,
            )
            .unwrap(),
            intake_op::UserFifoAckAction::DispatchNow
        );

        // Case 2: Simulated mid-approval state where `consumed_delivery_ids` has `ev1` while
        // `pending_approval` is still `Some` -> `USER_FIFO_ACK_TABLE` MUST retain & replay (`DispatchNow`).
        {
            let mut st = rt.write_state();
            st.tasks
                .get_mut(&task_a)
                .unwrap()
                .consumed_delivery_ids
                .push(ev1.clone());
        }
        assert!(rt.get_task(&task_a).unwrap().snapshot.pending_approval.is_some());
        assert_eq!(
            rt.evaluate_user_fifo_item_ack(
                &explicit,
                &p1.id,
                intake_op::UserFifoAckPhase::PostDispatchVerify,
            )
            .unwrap(),
            intake_op::UserFifoAckAction::RetainUnacked
        );
        assert_eq!(
            rt.evaluate_user_fifo_item_ack(
                &explicit,
                &p1.id,
                intake_op::UserFifoAckPhase::PreDispatchCheck,
            )
            .unwrap(),
            intake_op::UserFifoAckAction::DispatchNow
        );

        // Case 3: Crash replay after `task_a` durably commits `ev1` and clears `pending_approval`
        // BEFORE queue ACK is written! `p1` is STILL in `queued_prompts` on disk, and `p2` targets `task_b`.
        {
            let mut m = BTreeMap::new();
            m.insert("input".into(), json!("Approve A"));
            m.insert("deliveryEventId".into(), json!(ev1));
            rt.store
                .append(&rt.store.journal_path(&task_a), "task.input", m)
                .unwrap();
            let rebuilt = rt.store.rebuild_task_snapshot(&task_a).unwrap();
            rt.cache_task_snapshot(&task_a, rebuilt);
        }
        drop(rt);

        // Restart runtime from disk (crash replay).
        let rt_restarted = KernelRuntime::new(make_cfg(), false);
        assert_eq!(rt_restarted.list_queued_prompts(Some(&explicit)).len(), 2);
        // `p1` is recognized as already durably delivered -> `AckAlreadyDelivered` (no double send!)
        assert_eq!(
            rt_restarted
                .evaluate_user_fifo_item_ack(
                    &explicit,
                    &p1.id,
                    intake_op::UserFifoAckPhase::PreDispatchCheck,
                )
                .unwrap(),
            intake_op::UserFifoAckAction::AckAlreadyDelivered
        );
        // `p2` targeting `task_b` is NOT satisfied by `task_a`'s receipt -> `DispatchNow`!
        assert_eq!(
            rt_restarted
                .evaluate_user_fifo_item_ack(
                    &explicit,
                    &p2.id,
                    intake_op::UserFifoAckPhase::PreDispatchCheck,
                )
                .unwrap(),
            intake_op::UserFifoAckAction::DispatchNow
        );

        // Flush on restarted runtime: ACKs `p1` without double-sending, delivers & ACKs `p2` to `task_b`!
        rt_restarted.flush_queued_prompts_if_agent_idle(&explicit).await;
        assert!(
            rt_restarted.list_queued_prompts(Some(&explicit)).is_empty(),
            "restart replay must ACK p1 and deliver+ACK p2 to task_b"
        );
        let task_a_after = rt_restarted.get_task(&task_a).unwrap().snapshot;
        let task_b_after = rt_restarted.get_task(&task_b).unwrap().snapshot;
        assert!(task_a_after.pending_approval.is_none());
        assert!(
            task_b_after.pending_approval.is_none(),
            "task_b pending approval must be resolved by p2"
        );
        let ev2 = KernelRuntime::user_fifo_delivery_event_id(&p2.id);
        assert!(
            task_b_after.consumed_delivery_ids.contains(&ev2),
            "task_b must durably record p2 deliveryEventId"
        );
        assert_eq!(
            task_a_after
                .consumed_delivery_ids
                .iter()
                .filter(|id| **id == ev1)
                .count(),
            1,
            "p1 must NOT be double-delivered on crash replay"
        );

        drop(rt_restarted);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn session_slash_commands_compact_clear_and_new_fold_non_destructively() {
        let dir = std::env::temp_dir().join(format!(
            "ha-slash-commands-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);
        let ws = rt.create_workspace("slash-ws", &dir.to_string_lossy());
        let proj = ws.projects[0].id.clone();
        let explicit = ha_types::default_explicit_agent_for_project(&proj);

        // Seed 2 Q&A turns + 1 active main task
        rt.receive_chat("first question?", Some(&explicit), None, Vec::new())
            .await
            .unwrap();
        rt.receive_chat("second question?", Some(&explicit), None, Vec::new())
            .await
            .unwrap();
        assert_eq!(rt.read_chat_history(Some(&explicit)).len(), 4);

        // Busy guard: if agent has an active running turn, /compact rejects cleanly
        let busy_tid = rt
            .create_task(
                TaskCreateInput {
                    title: "busy turn".into(),
                    directive: "work".into(),
                    project_id: Some(proj.clone()),
                    creator_id: Some("user".into()),
                    agent_key: Some(explicit.clone()),
                    initial_owner: Some(explicit.clone()),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot
            .task_id;
        rt.write_state().active.insert(busy_tid.clone());
        let busy_compact = rt
            .receive_chat("/compact", Some(&explicit), None, Vec::new())
            .await;
        assert!(busy_compact.is_err(), "/compact must fail while turn is running");
        rt.write_state().active.remove(&busy_tid);

        // 1) /compact folds chat history non-destructively into 1 compaction summary entry
        let compact_res = rt
            .receive_chat("/compact 聚焦问答", Some(&explicit), None, Vec::new())
            .await
            .unwrap();
        assert_eq!(compact_res["decision"]["kind"], "slash_command");
        assert_eq!(compact_res["decision"]["command"], "compact");
        assert_eq!(compact_res["decision"]["compactedCount"], 4);

        let after_compact = rt.read_chat_history(Some(&explicit));
        assert_eq!(after_compact.len(), 1);
        assert_eq!(after_compact[0].kind, "chat.compact");
        assert_eq!(
            after_compact[0].data.get("isCompactionSummary").and_then(Value::as_bool),
            Some(true)
        );
        assert_eq!(
            after_compact[0].data.get("compactedCount").and_then(Value::as_u64),
            Some(4)
        );

        // 2) /new starts a fresh session boundary and clears prior effective chat
        rt.receive_chat("third question?", Some(&explicit), None, Vec::new())
            .await
            .unwrap();
        assert_eq!(rt.read_chat_history(Some(&explicit)).len(), 3);
        let new_res = rt
            .receive_chat("/new 架构审计", Some(&explicit), None, Vec::new())
            .await
            .unwrap();
        assert_eq!(new_res["decision"]["command"], "new");
        let after_new = rt.read_chat_history(Some(&explicit));
        assert_eq!(after_new.len(), 1);
        assert_eq!(after_new[0].kind, "chat.session_new");
        assert_eq!(
            after_new[0].data.get("isSessionBoundary").and_then(Value::as_bool),
            Some(true)
        );
        assert_eq!(
            after_new[0].data.get("sessionTitle").and_then(Value::as_str),
            Some("架构审计")
        );

        // 3) /clear empties effective chat while keeping append-only raw audit trail intact
        rt.receive_chat("fourth question?", Some(&explicit), None, Vec::new())
            .await
            .unwrap();
        let clear_res = rt
            .receive_chat("/clear", Some(&explicit), None, Vec::new())
            .await
            .unwrap();
        assert_eq!(clear_res["decision"]["command"], "clear");
        assert!(rt.read_chat_history(Some(&explicit)).is_empty());

        let raw_entries = rt.store.replay(&rt.chat_path(Some(&explicit)));
        assert!(raw_entries.iter().any(|e| e.kind == "chat.compact"));
        assert!(raw_entries.iter().any(|e| e.kind == "chat.session_new"));
        assert!(raw_entries.iter().any(|e| e.kind == "chat.clear"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn build_intake_context_reference_tags_steerable_ownership_accurately() {
        let dir = std::env::temp_dir().join(format!("ha-intake-steerable-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, false);
        let proj = format!(
            "proj-steer-{}",
            &uuid::Uuid::new_v4().simple().to_string()[..6]
        );
        let explicit = format!("{proj}:explicit");
        let implicit = format!("{proj}:implicit");

        let t_exp = rt
            .create_task(
                TaskCreateInput {
                    title: "explicit parent".into(),
                    directive: "audit".into(),
                    project_id: Some(proj.clone()),
                    creator_id: Some("user".into()),
                    agent_key: Some(explicit.clone()),
                    initial_owner: Some(explicit.clone()),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot
            .task_id;
        let t_imp = rt
            .create_task(
                TaskCreateInput {
                    title: "implicit child".into(),
                    directive: "work".into(),
                    project_id: Some(proj.clone()),
                    creator_id: Some(explicit.clone()),
                    agent_key: Some(implicit.clone()),
                    initial_owner: Some(implicit.clone()),
                    ..Default::default()
                },
                false,
                CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot
            .task_id;

        let ctx_ref = rt.build_intake_context_reference_with_cutoff(&explicit, None);
        assert!(ctx_ref.contains(&format!("owner={explicit} | steerable=yes | {t_exp}")), "{ctx_ref}");
        assert!(ctx_ref.contains(&format!("owner={implicit} | steerable=no | {t_imp}")), "{ctx_ref}");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
