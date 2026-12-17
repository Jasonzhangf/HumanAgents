use crate::{ActiveIntakeRecord, CreateTrustLevel, KernelRuntime};
use ha_operators::intake_op::{
    self, ExplicitIntakeDecision, IntakeFailure, IntakeParseResult, ParsedSessionSlashCommand,
    SessionSlashCommandKind,
};
use ha_operators::retry_op::RetryError;
use ha_operators::subjects::s6_intake_settlement::{
    build_intake_context_reference_pure, build_intake_system_prompt,
    effective_intake_first_response_timeout_ms, evaluate_fake_intake_parse_result,
    evaluate_intake_repair_need, plan_cross_project_explicit_dispatch, s6_intake_settlement,
    s6_session_slash_plan, AdmittedIntakeSettlement, IntakeSettlementAction,
    IntakeSettlementContext, IntakeSettlementRequest, IntakeSettlementRequestBody,
    IntakeWorkspaceProjectFact, SessionSlashContext, SessionSlashMutationKind,
    SessionSlashPlanRequest,
};
use ha_operators::task_ops::TaskCreateInput;
use ha_types::{
    ChatSlashCommandKind, ImageAttachment, KernelError, ModelRequest, TaskSnapshot,
    DEFAULT_CEO_AGENT_KEY,
};
use pipeline_runtime::ontology::CompositeChip;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::Arc;

pub(crate) struct ActiveIntakeGuard {
    rt: Arc<KernelRuntime>,
    request_id: String,
    agent_key: String,
    project_id: String,
    abort_rx: tokio::sync::watch::Receiver<bool>,
    settled: bool,
}

impl ActiveIntakeGuard {
    pub(crate) fn abort_rx(&self) -> tokio::sync::watch::Receiver<bool> {
        self.abort_rx.clone()
    }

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
        if let Err(err) = self.rt.store.append(&self.rt.intake_log_path(), kind, entry) {
            eprintln!(
                "[ha-runtime][intake] failed to append intake stage event for {} ({stage}): {err}",
                self.request_id
            );
        }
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
            st.active_intake_aborts.remove(&self.request_id);
            KernelRuntime::refresh_agent_idle_since_in_state(&mut st, &self.agent_key, None);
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
        if let Err(err) = self
            .rt
            .store
            .append(&self.rt.intake_log_path(), "intake.completed", entry)
        {
            eprintln!(
                "[ha-runtime][intake] failed to append intake.completed for {}: {err}",
                self.request_id
            );
        }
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
        if tokio::runtime::Handle::try_current().is_ok()
            && !self.rt.is_agent_busy_for_user_input(&self.agent_key)
            && self.rt.peek_next_queued_prompt_for_agent(&self.agent_key).is_some()
        {
            let rt_flush = Arc::clone(&self.rt);
            let agent_key = self.agent_key.clone();
            tokio::spawn(async move {
                rt_flush.flush_queued_prompts_if_agent_idle(&agent_key).await;
            });
        }
    }

    pub(crate) fn fail(mut self, err_msg: &str) {
        {
            let mut st = self.rt.write_state();
            st.active_intakes.remove(&self.request_id);
            st.active_intake_aborts.remove(&self.request_id);
            KernelRuntime::refresh_agent_idle_since_in_state(&mut st, &self.agent_key, None);
        }
        let mut entry = BTreeMap::new();
        entry.insert("requestId".into(), Value::String(self.request_id.clone()));
        entry.insert("agentKey".into(), Value::String(self.agent_key.clone()));
        entry.insert("projectId".into(), Value::String(self.project_id.clone()));
        entry.insert("stage".into(), Value::String("failed".into()));
        entry.insert("error".into(), Value::String(err_msg.to_string()));
        if let Err(err) = self
            .rt
            .store
            .append(&self.rt.intake_log_path(), "intake.failed", entry)
        {
            eprintln!(
                "[ha-runtime][intake] failed to append intake.failed for {}: {err}",
                self.request_id
            );
        }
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
            st.active_intake_aborts.remove(&self.request_id);
            KernelRuntime::refresh_agent_idle_since_in_state(&mut st, &self.agent_key, None);
        }
        let mut entry = BTreeMap::new();
        entry.insert("requestId".into(), Value::String(self.request_id.clone()));
        entry.insert("agentKey".into(), Value::String(self.agent_key.clone()));
        entry.insert("projectId".into(), Value::String(self.project_id.clone()));
        entry.insert("stage".into(), Value::String("failed".into()));
        entry.insert("error".into(), Value::String("aborted".into()));
        if let Err(err) = self
            .rt
            .store
            .append(&self.rt.intake_log_path(), "intake.failed", entry)
        {
            eprintln!(
                "[ha-runtime][intake] failed to append intake.failed on guard drop for {}: {err}",
                self.request_id
            );
        }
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
    SlashCommand {
        kind: ChatSlashCommandKind,
        args: String,
    },
    ResumeWaiting {
        waiting_tid: String,
    },
    Enqueue {
        task_id: Option<String>,
    },
    Settlement(AdmittedIntakeSettlement),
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

    fn has_live_active_intake_for_agent_in_state(
        st: &crate::RuntimeState,
        agent_key: &str,
    ) -> bool {
        st.active_intakes.iter().any(|(id, rec)| {
            rec.agent_key == agent_key
                && st
                    .active_intake_aborts
                    .get(id)
                    .is_none_or(|tx| !*tx.borrow())
        })
    }

    fn signal_abort_in_state(
        st: &mut crate::RuntimeState,
        ids: &[String],
        reason: &str,
    ) -> Vec<(String, String, String)> {
        let mut signalled = Vec::new();
        let now = chrono::Utc::now().to_rfc3339();
        for req_id in ids {
            if let Some(tx) = st.active_intake_aborts.get(req_id) {
                let _ = tx.send(true);
                if let Some(rec) = st.active_intakes.get_mut(req_id) {
                    rec.error = Some(reason.to_string());
                    rec.updated_at = now.clone();
                    signalled.push((
                        req_id.clone(),
                        rec.agent_key.clone(),
                        rec.project_id.clone(),
                    ));
                }
            }
        }
        signalled
    }

    pub fn cancel_active_intake_by_id(&self, request_id: &str, reason: &str) -> bool {
        let req_id = request_id.trim();
        if req_id.is_empty() {
            return false;
        }
        let signalled = {
            let mut st = self.write_state();
            Self::signal_abort_in_state(&mut st, &[req_id.to_string()], reason)
        };
        if signalled.is_empty() {
            return false;
        }
        self.bump_tasks_version();
        for (id, agent_key, project_id) in signalled {
            self.broadcast_update(
                "intake.updated",
                json!({
                    "requestId": id,
                    "agentKey": agent_key,
                    "projectId": project_id,
                    "stage": "stopping",
                    "error": reason,
                }),
            );
        }
        true
    }

    pub fn cancel_active_intakes_for_agent(&self, agent_key: &str, reason: &str) -> Vec<String> {
        let signalled = {
            let mut st = self.write_state();
            let ids: Vec<String> = st
                .active_intakes
                .iter()
                .filter(|(_, rec)| rec.agent_key == agent_key)
                .map(|(id, _)| id.clone())
                .collect();
            Self::signal_abort_in_state(&mut st, &ids, reason)
        };
        if !signalled.is_empty() {
            self.bump_tasks_version();
            for (id, ak, project_id) in &signalled {
                self.broadcast_update(
                    "intake.updated",
                    json!({
                        "requestId": id,
                        "agentKey": ak,
                        "projectId": project_id,
                        "stage": "stopping",
                        "error": reason,
                    }),
                );
            }
        }
        signalled.into_iter().map(|(id, _, _)| id).collect()
    }

    pub fn cancel_all_active_intakes(&self, reason: &str) -> Vec<String> {
        let signalled = {
            let mut st = self.write_state();
            let ids: Vec<String> = st.active_intakes.keys().cloned().collect();
            Self::signal_abort_in_state(&mut st, &ids, reason)
        };
        if !signalled.is_empty() {
            self.bump_tasks_version();
            for (id, ak, project_id) in &signalled {
                self.broadcast_update(
                    "intake.updated",
                    json!({
                        "requestId": id,
                        "agentKey": ak,
                        "projectId": project_id,
                        "stage": "stopping",
                        "error": reason,
                    }),
                );
            }
        }
        signalled.into_iter().map(|(id, _, _)| id).collect()
    }

    fn admit_and_begin_active_intake(
        self: &Arc<Self>,
        request_id: String,
        agent_key: &str,
        project_id: &str,
        text: &str,
        is_slash_or_replay: bool,
        requested_mode_is_steer: bool,
    ) -> Result<Option<ActiveIntakeGuard>, KernelError> {
        use ha_operators::subjects::s6_escalation_intake::{
            evaluate_intake_concurrency_admission, IntakeConcurrencyAction,
            IntakeConcurrencyRequest,
        };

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
        let (abort_tx, abort_rx) = tokio::sync::watch::channel(false);
        let superseded = {
            let mut st = self.write_state();
            let has_active = Self::has_live_active_intake_for_agent_in_state(&st, agent_key);
            let action = evaluate_intake_concurrency_admission(IntakeConcurrencyRequest {
                is_slash_or_replay,
                has_same_agent_active_intake: has_active,
                requested_mode_is_steer,
            })
            .map_err(KernelError::Invalid)?;
            match action {
                IntakeConcurrencyAction::EnqueueFifoBehindActiveIntake => {
                    return Ok(None);
                }
                IntakeConcurrencyAction::SupersedeExistingIntakesAndAcquire => {
                    let existing_ids: Vec<String> = st
                        .active_intakes
                        .iter()
                        .filter(|(_, r)| r.agent_key == agent_key)
                        .map(|(id, _)| id.clone())
                        .collect();
                    let aborted = Self::signal_abort_in_state(
                        &mut st,
                        &existing_ids,
                        "已被新的转向请求取代",
                    );
                    st.active_intakes.insert(request_id.clone(), rec);
                    st.active_intake_aborts.insert(request_id.clone(), abort_tx);
                    Self::mark_agent_busy_in_state(&mut st, &agent_key);
                    aborted
                }
                IntakeConcurrencyAction::AllowWithoutIntakeSlot
                | IntakeConcurrencyAction::AcquireExclusiveIntakeSlot => {
                    st.active_intakes.insert(request_id.clone(), rec);
                    st.active_intake_aborts.insert(request_id.clone(), abort_tx);
                    Self::mark_agent_busy_in_state(&mut st, &agent_key);
                    Vec::new()
                }
            }
        };
        for (old_id, old_agent, old_proj) in superseded {
            self.broadcast_update(
                "intake.updated",
                json!({
                    "requestId": old_id,
                    "agentKey": old_agent,
                    "projectId": old_proj,
                    "stage": "stopping",
                    "error": "已被新的转向请求取代",
                }),
            );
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
        if let Err(err) = self
            .store
            .append(&self.intake_log_path(), "intake.accepted", entry)
        {
            eprintln!(
                "[ha-runtime][intake] failed to append intake.accepted for {request_id}: {err}"
            );
        }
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
        Ok(Some(ActiveIntakeGuard {
            rt: Arc::clone(self),
            request_id,
            agent_key: agent_key.to_string(),
            project_id: project_id.to_string(),
            abort_rx,
            settled: false,
        }))
    }

    fn collect_project_cwds_map(&self) -> HashMap<String, String> {
        let st = self.read_state();
        let mut out = HashMap::new();
        for p in st
            .workspaces
            .global_projects
            .iter()
            .chain(st.workspaces.workspaces.iter().flat_map(|w| w.projects.iter()))
        {
            out.entry(p.id.clone()).or_insert_with(|| p.cwd.clone());
        }
        out
    }

    fn execute_cross_project_dispatch_plan(
        self: &Arc<Self>,
        eff_agent: &str,
        target_project_id: &str,
        target_explicit_agent: &str,
        forwarded_user_chat: &str,
        system_ack_chat: &str,
        task_input: TaskCreateInput,
    ) -> Result<Value, KernelError> {
        let images_ref = task_input.images.clone();
        let provider_ref = task_input.provider_id.clone();
        self.append_chat_with_delivery_id_and_provider(
            "user",
            forwarded_user_chat,
            Some(target_explicit_agent),
            None,
            &images_ref,
            None,
            provider_ref.as_deref(),
        )?;
        let created = self.create_task(task_input, true, CreateTrustLevel::Internal)?;
        self.append_chat_with_delivery_id(
            "system",
            system_ack_chat,
            Some(eff_agent),
            Some(&created.snapshot.task_id),
            &[],
            None,
        )?;
        Ok(json!({
            "decision": {
                "kind": "route_project",
                "projectId": target_project_id,
                "targetExplicitAgent": target_explicit_agent,
            },
            "task": created
        }))
    }

    pub fn route_to_project_explicit(
        self: &Arc<Self>,
        eff_agent: &str,
        project_id: &str,
        directive: &str,
        images: Vec<ImageAttachment>,
        provider_id: Option<String>,
    ) -> Result<Value, KernelError> {
        let proj_cwd = self.find_project_cwd(project_id);
        let (target_explicit, forwarded_chat, ack_chat, task_input) =
            plan_cross_project_explicit_dispatch(
                eff_agent,
                project_id,
                proj_cwd,
                directive,
                images,
                provider_id,
            )?;
        let canonical = intake_op::chat_agent(eff_agent)?;
        self.execute_cross_project_dispatch_plan(
            &canonical.canonical,
            project_id,
            &target_explicit,
            &forwarded_chat,
            ack_chat,
            task_input,
        )
    }

    pub fn is_agent_busy_for_user_input(&self, agent_key: &str) -> bool {
        if crate::subjects::s6_escalation_intake::admit_chat_intake_preemption(self, agent_key)
            == ha_types::ChatPreemptionDisposition::SerializeWait
        {
            return true;
        }
        let st = self.read_state();
        Self::has_live_active_intake_for_agent_in_state(&st, agent_key)
    }

    pub fn user_fifo_delivery_event_id(prompt_id: &str) -> String {
        format!("event:user_fifo:{}", prompt_id.trim())
    }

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
        cmd: &ParsedSessionSlashCommand,
        _provider_id: Option<&str>,
    ) -> Result<Value, KernelError> {
        let kind = match cmd.kind {
            SessionSlashCommandKind::Compact => ChatSlashCommandKind::Compact,
            SessionSlashCommandKind::Clear => ChatSlashCommandKind::Clear,
            SessionSlashCommandKind::New => ChatSlashCommandKind::New,
        };
        let chat_history = self.read_chat_history(Some(agent_key));
        let all_tasks: Vec<TaskSnapshot> = self
            .list_tasks(None)
            .into_iter()
            .map(|t| t.snapshot)
            .collect();
        let shared_main_tasks: Vec<(String, Option<String>)> = {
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
        let candidate_session_id =
            format!("sess-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
        let slash_ctx = SessionSlashContext {
            chat_history: &chat_history,
            all_tasks: &all_tasks,
            shared_main_tasks: &shared_main_tasks,
            agent_is_busy: self.is_agent_busy_for_user_input(agent_key),
        };
        let plan = s6_session_slash_plan()
            .run(
                &slash_ctx,
                SessionSlashPlanRequest {
                    agent_key: agent_key.to_string(),
                    kind,
                    args: cmd.args.clone(),
                    candidate_session_id,
                },
            )
            .map_err(KernelError::Invalid)?;

        let chat_path = self.chat_path(Some(agent_key));
        match plan.0.mutation {
            SessionSlashMutationKind::Noop => Ok(plan.0.response_json),
            SessionSlashMutationKind::Compact {
                chat_entry_data,
                shared_task_writes,
                chat_broadcast,
                task_broadcast,
            } => {
                self.store.append(&chat_path, "chat.compact", chat_entry_data)?;
                for write_spec in shared_task_writes {
                    self.clear_live_turn_context(&write_spec.task_id);
                    self.store.append(
                        &self.store.journal_path(&write_spec.task_id),
                        "turn.compacted",
                        write_spec.entry_data,
                    )?;
                }
                self.bump_tasks_version();
                self.broadcast_update("chat.message", chat_broadcast);
                self.broadcast_update("task.updated", task_broadcast);
                Ok(plan.0.response_json)
            }
            SessionSlashMutationKind::ResetSession {
                stop_reason,
                shared_task_ids_to_archive,
                chat_entry_kind,
                chat_entry_data,
                chat_broadcast,
                task_broadcast,
            } => {
                let _ = self.stop_agent_cascade(agent_key, stop_reason).await;
                let _ = self.clear_queued_prompts_for_agent(agent_key);
                for tid in &shared_task_ids_to_archive {
                    self.clear_live_turn_context(tid);
                    let _ = self.set_task_archived(tid, true);
                }
                self.store.append(&chat_path, chat_entry_kind, chat_entry_data)?;
                self.bump_tasks_version();
                self.broadcast_update("chat.message", chat_broadcast);
                self.broadcast_update("task.updated", task_broadcast);
                Ok(plan.0.response_json)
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
                let agent = intake_op::chat_agent(agent_key.unwrap_or(DEFAULT_CEO_AGENT_KEY))?;
                let chosen_provider = provider_id
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string);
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

        let admitted = crate::subjects::s6_escalation_intake::admit_chat_intake_route(
            self,
            text,
            agent_key,
            task_id,
            provider_id,
            mode,
            normalized_delivery_id.as_deref(),
            cutoff.is_some(),
            cutoff.is_none(),
        )?;

        if let ha_types::ChatIntakeDispatchKind::SlashCommand { kind, args, .. } = admitted.dispatch
        {
            return Ok(PreparedChatIntake {
                agent: admitted.agent,
                text: text.to_string(),
                images,
                chosen_provider: admitted.chosen_provider,
                delivery_event_id: admitted.delivery_event_id,
                action: PreparedIntakeAction::SlashCommand { kind, args },
                guard: None,
            });
        }

        let agent = admitted.agent;
        let eff_agent = agent.canonical.as_str().to_string();
        let chosen_provider = admitted.chosen_provider;
        let normalized_delivery_id = admitted.delivery_event_id;
        let requested_mode_is_steer = mode
            .map(str::trim)
            .is_some_and(|m| m.eq_ignore_ascii_case("steer"));
        let Some(guard) = self.admit_and_begin_active_intake(
            request_id,
            &eff_agent,
            &agent.project_id,
            text,
            cutoff.is_some(),
            requested_mode_is_steer,
        )?
        else {
            return Ok(PreparedChatIntake {
                agent,
                text: text.to_string(),
                images,
                chosen_provider,
                delivery_event_id: normalized_delivery_id,
                action: PreparedIntakeAction::Enqueue {
                    task_id: task_id.map(ToString::to_string),
                },
                guard: None,
            });
        };

        let parsed = match admitted.dispatch {
            ha_types::ChatIntakeDispatchKind::SlashCommand { .. } => unreachable!(),
            ha_types::ChatIntakeDispatchKind::ResumeWaiting { waiting_task_id } => {
                guard.update_stage("routing", 0, Some(&waiting_task_id), None);
                return Ok(PreparedChatIntake {
                    agent,
                    text: text.to_string(),
                    images,
                    chosen_provider,
                    delivery_event_id: normalized_delivery_id,
                    action: PreparedIntakeAction::ResumeWaiting {
                        waiting_tid: waiting_task_id,
                    },
                    guard: Some(guard),
                });
            }
            ha_types::ChatIntakeDispatchKind::Enqueue { task_id } => {
                guard.update_stage("routing", 0, task_id.as_deref(), None);
                return Ok(PreparedChatIntake {
                    agent,
                    text: text.to_string(),
                    images,
                    chosen_provider,
                    delivery_event_id: normalized_delivery_id,
                    action: PreparedIntakeAction::Enqueue { task_id },
                    guard: Some(guard),
                });
            }
            ha_types::ChatIntakeDispatchKind::SteerTask { task_id } => {
                guard.update_stage("routing", 0, Some(&task_id), None);
                IntakeParseResult {
                    decision: ExplicitIntakeDecision::RouteTask {
                        task_id,
                        action: "steer".into(),
                        directive: text.into(),
                    },
                    session_title: None,
                }
            }
            ha_types::ChatIntakeDispatchKind::DirectLocalDispatch { title } => {
                guard.update_stage("routing", 0, None, None);
                if self.config.provider_mode != "fake" {
                    if let Err(err) = crate::subjects::s10_provider_routing::resolve_live_intake_endpoint_via_chip(self, &eff_agent)
                        .await
                        .map_err(|_| KernelError::from(IntakeFailure::Endpoint))
                    {
                        guard.fail(&err.to_string());
                        return Err(err);
                    }
                }
                IntakeParseResult {
                    decision: ExplicitIntakeDecision::Dispatch {
                        title,
                        directive: text.into(),
                        target_agent_key: None,
                    },
                    session_title: None,
                }
            }
            ha_types::ChatIntakeDispatchKind::ClassifyNewOrSteer => {
                guard.update_stage("routing", 0, None, None);
                if self.config.provider_mode == "fake" {
                    evaluate_fake_intake_parse_result(text)
                } else {
                    match self
                        .run_real_intake_with_cutoff(
                            &eff_agent,
                            text,
                            &images,
                            cutoff,
                            Some(&guard),
                        )
                        .await
                    {
                        Ok(res) => res,
                        Err(err) => {
                            guard.fail(&err.to_string());
                            return Err(err);
                        }
                    }
                }
            }
        };

        let mut tasks_map = self.read_state().tasks.clone();
        if let ExplicitIntakeDecision::RouteTask { ref task_id, .. } = parsed.decision {
            if !tasks_map.contains_key(task_id) {
                if let Some(t) = self.get_task(task_id) {
                    tasks_map.insert(task_id.clone(), t.snapshot);
                }
            }
        }
        let project_cwds = self.collect_project_cwds_map();
        let settle_ctx = IntakeSettlementContext {
            tasks: &tasks_map,
            project_cwds: &project_cwds,
            is_active_ceo_node: self.is_active_ceo_node(),
            is_fake_provider: self.config.provider_mode == "fake",
        };
        let settlement = match s6_intake_settlement().run(
            &settle_ctx,
            IntakeSettlementRequest(Box::new(IntakeSettlementRequestBody {
                agent: agent.clone(),
                user_text: text.to_string(),
                images: images.clone(),
                chosen_provider: chosen_provider.clone(),
                delivery_event_id: normalized_delivery_id.clone(),
                parsed,
            })),
        ) {
            Ok(plan) => plan,
            Err(err_msg) => {
                guard.fail(&err_msg);
                return Err(KernelError::Invalid(err_msg));
            }
        };

        Ok(PreparedChatIntake {
            agent,
            text: text.to_string(),
            images,
            chosen_provider,
            delivery_event_id: normalized_delivery_id,
            action: PreparedIntakeAction::Settlement(settlement),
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
            PreparedIntakeAction::SlashCommand { kind, args } => {
                let (slash_kind, command) = match kind {
                    ChatSlashCommandKind::Compact => (SessionSlashCommandKind::Compact, "compact"),
                    ChatSlashCommandKind::Clear => (SessionSlashCommandKind::Clear, "clear"),
                    ChatSlashCommandKind::New => (SessionSlashCommandKind::New, "new"),
                };
                self.execute_session_slash_command(
                    eff_agent,
                    &ParsedSessionSlashCommand {
                        kind: slash_kind,
                        command,
                        args,
                    },
                    chosen_provider.as_deref(),
                )
                .await
            }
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
            PreparedIntakeAction::Settlement(admitted) => {
                let plan = *admitted.0;
                if let Err(err) = self.append_chat_with_delivery_id_and_provider(
                    "user",
                    &text,
                    Some(&plan.eff_agent_key),
                    plan.user_chat_task_id.as_deref(),
                    &images,
                    delivery_event_id.as_deref(),
                    chosen_provider.as_deref(),
                ) {
                    if let Some(g) = guard.take() {
                        g.fail(&err.to_string());
                    }
                    return Err(err);
                }

                if plan.evict_unrelated_checkpoints {
                    self.evict_memorized_checkpoints_if_unrelated(&plan.eff_agent_key, &text);
                }
                if let Some(ref new_name) = plan.rename_own_project_to {
                    self.auto_rename_project_if_unlocked(&plan.own_project_id, new_name);
                }

                match plan.action {
                    IntakeSettlementAction::Answer {
                        answer,
                        auto_project_name,
                    } => {
                        if let Err(err) = self.append_chat_with_delivery_id(
                            "assistant",
                            &answer,
                            Some(&plan.eff_agent_key),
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
                            "autoProjectName": auto_project_name
                        });
                        if let Some(g) = guard.take() {
                            g.complete(&mut res, None);
                        }
                        Ok(res)
                    }
                    IntakeSettlementAction::RouteProject {
                        target_project_id,
                        target_explicit_agent,
                        forwarded_user_chat,
                        system_ack_chat,
                        task_input,
                    } => match self.execute_cross_project_dispatch_plan(
                        &plan.eff_agent_key,
                        &target_project_id,
                        &target_explicit_agent,
                        &forwarded_user_chat,
                        system_ack_chat,
                        task_input,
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
                    },
                    IntakeSettlementAction::RelayAskUser {
                        task_input,
                        ask_user_args,
                    } => {
                        let created = match self.create_task(
                            task_input,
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
                        let result = match self
                            .invoke_kernel_tool_http(&tid, "ask.user", ask_user_args)
                            .await
                        {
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
                                Some(&plan.eff_agent_key),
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
                    IntakeSettlementAction::DispatchLocal { task_input } => {
                        match self.create_task(task_input, true, CreateTrustLevel::Internal) {
                            Ok(created) => {
                                let tid = created.snapshot.task_id.clone();
                                let mut res =
                                    json!({ "decision": { "kind": "dispatch" }, "task": created });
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
                    IntakeSettlementAction::SteerExistingTask { task_id, directive } => {
                        match self
                            .steer_task_with_delivery_id(
                                &task_id,
                                &directive,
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
        let vis = ha_operators::fsm::lookup_scope_visibility(
            ha_types::ConsoleAgentRole::from_agent_key(agent_key),
        );
        let own_proj = ha_types::project_id_from_agent_key(agent_key);
        let reg = self.list_workspaces();
        let ws_facts: Vec<IntakeWorkspaceProjectFact<'_>> = reg
            .workspaces
            .iter()
            .flat_map(|w| {
                let mid = w.machine_id.as_deref();
                w.projects.iter().map(move |p| IntakeWorkspaceProjectFact {
                    workspace_name: &w.name,
                    project_id: &p.id,
                    project_name: &p.name,
                    cwd: &p.cwd,
                    machine_id: mid,
                })
            })
            .collect();
        let chat_entries = match cutoff {
            Some((cutoff_seq, _)) => self.read_chat_history_before_seq(Some(agent_key), cutoff_seq),
            None => self.read_chat_history(Some(agent_key)),
        };
        let session_boundary_ts = cutoff
            .is_none()
            .then(|| self.latest_session_boundary_ts(Some(agent_key)))
            .flatten();
        let all_tasks: Vec<TaskSnapshot> = self
            .list_tasks(if vis.can_see_foreign_projects {
                None
            } else {
                Some(own_proj)
            })
            .into_iter()
            .map(|t| t.snapshot)
            .collect();

        build_intake_context_reference_pure(
            agent_key,
            &ws_facts,
            &chat_entries,
            &all_tasks,
            cutoff.map(|(_, ts)| ts),
            session_boundary_ts.as_deref(),
        )
    }

    async fn run_real_intake_with_cutoff(
        &self,
        agent_key: &str,
        text: &str,
        images: &[ImageAttachment],
        cutoff: Option<(u64, &str)>,
        guard: Option<&ActiveIntakeGuard>,
    ) -> Result<IntakeParseResult, KernelError> {
        let static_sys = build_intake_system_prompt(agent_key);
        let dynamic_ref = self.build_intake_context_reference_with_cutoff(agent_key, cutoff);
        let (mut live_endpoint, mut live_provider_id, mut live_key_id) = crate::subjects::s10_provider_routing::resolve_live_intake_endpoint_via_chip(self, agent_key)
            .await
            .map_err(|_| IntakeFailure::Endpoint)?;
        use ha_operators::context_op::layers::{Layer, Layers, INTAKE_LAYERS};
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
            use ha_operators::fsm::{
                classify_turn_error_kind, TurnErrorDecision as Decision, TurnOp, TurnStepCounters,
            };
            let mut turn = TurnStepCounters::default();
            let mut timeout_streak = 0usize;
            let _owned_abort_tx;
            let mut owned_abort_rx;
            let intake_abort_rx = match guard {
                Some(g) => {
                    _owned_abort_tx = None;
                    owned_abort_rx = g.abort_rx();
                    &mut owned_abort_rx
                }
                None => {
                    let (tx, rx) = tokio::sync::watch::channel(false);
                    _owned_abort_tx = Some(tx);
                    owned_abort_rx = rx;
                    &mut owned_abort_rx
                }
            };
            loop {
                if *intake_abort_rx.borrow() {
                    break Err(RetryError {
                        code: "task.aborted".into(),
                        message: "用户已停止接入处理".into(),
                        retryable: false,
                    });
                }
                // Re-evaluate context budget against the active (possibly failover) endpoint.
                let budget = Budget::new(self.config.context_window_tokens, &live_endpoint, &[]);
                let cost = budget.tokens(&intake_messages);
                if budget.decide(Stage::Auxiliary, cost) == Action::Reject {
                    break Err(RetryError {
                        code: "context.budget".into(),
                        message: format!(
                            "intake 预计输入 {cost} tokens，超过可用预算 {}",
                            budget.limit
                        ),
                        retryable: false,
                    });
                }
                if let Err(reason) = turn.transition(TurnOp::CallModel) {
                    break Err(RetryError {
                        code: "intake.fsm".into(),
                        message: reason,
                        retryable: false,
                    });
                }
                let mut attempt_endpoint = live_endpoint.clone();
                attempt_endpoint.first_response_timeout_ms =
                    effective_intake_first_response_timeout_ms(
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
                let Some(congestion_permit) = self
                    .acquire_provider_congestion_permit(&live_provider_id, agent_key, intake_abort_rx)
                    .await
                else {
                    let _ = turn.transition(TurnOp::Abort);
                    break Err(RetryError {
                        code: "task.aborted".into(),
                        message: "用户已停止接入处理".into(),
                        retryable: false,
                    });
                };
                let t0 = std::time::Instant::now();
                    let call_res = self
                        .invoke_model_single_turn_cancellable(
                            &req,
                            &live_provider_id,
                            "intake",
                            true,
                            None,
                            false,
                            None,
                            Some(intake_abort_rx),
                            &mut |_| {},
                        )
                        .await;
                    drop(congestion_permit);
                    let elapsed_ms = t0.elapsed().as_millis() as u64;
                    let err = match call_res {
                        Ok((final_text, usage)) => {
                            self.record_provider_congestion_success(&live_provider_id);
                            self.record_provider_outcome(
                                &live_provider_id,
                                true,
                                elapsed_ms,
                                Some(&live_endpoint.model),
                                None,
                            );
                            break Ok((final_text, usage));
                        }
                        Err(e) => e,
                    };
                    let aborted_now = *intake_abort_rx.borrow();
                    let error_kind = classify_turn_error_kind(&err.code, &err.message);
                    let plan = turn.error_plan(error_kind, err.retryable, false, aborted_now);
                    let fb_candidate = if plan.needs_backup() {
                        crate::subjects::s10_provider_routing::resolve_next_healthy_intake_fallback_via_chip(self, 
                            agent_key,
                            &tried_providers,
                        )
                        .await
                        .ok()
                        .flatten()
                    } else {
                        None
                    };
                    let decision = plan.resolve(fb_candidate.is_some(), aborted_now);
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
                            let failed_provider_id = live_provider_id.clone();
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
                                    Some(&format!(
                                        "已切换备用线路 {live_provider_id}（原线路：{prev_err}）"
                                    )),
                                );
                            }
                            let delay_ms = self.record_provider_congestion_retry_feedback(
                                &failed_provider_id,
                                error_kind,
                                attempt,
                                2_000,
                                agent_key,
                            );
                            let aborted_during_sleep = tokio::select! {
                                biased;
                                _ = intake_abort_rx.wait_for(|v| *v) => true,
                                _ = tokio::time::sleep(std::time::Duration::from_millis(delay_ms)) => false,
                            };
                            if aborted_during_sleep {
                                let _ = turn.transition(TurnOp::Abort);
                                break Err(RetryError {
                                    code: "task.aborted".into(),
                                    message: "用户已停止接入处理".into(),
                                    retryable: false,
                                });
                            }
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
                            let delay_ms = self.record_provider_congestion_retry_feedback(
                                &live_provider_id,
                                error_kind,
                                attempt,
                                2_000,
                                agent_key,
                            );
                            let aborted_during_sleep = tokio::select! {
                                biased;
                                _ = intake_abort_rx.wait_for(|v| *v) => true,
                                _ = tokio::time::sleep(std::time::Duration::from_millis(delay_ms)) => false,
                            };
                            if aborted_during_sleep {
                                let _ = turn.transition(TurnOp::Abort);
                                break Err(RetryError {
                                    code: "task.aborted".into(),
                                    message: "用户已停止接入处理".into(),
                                    retryable: false,
                                });
                            }
                        }
                    }
                }
        };
        let (raw_text, usage) = match intake_res {
            Ok(pair) => pair,
            Err(e) => {
                if e.code == "task.aborted" {
                    return Err(KernelError::Invalid(e.message));
                }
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
                if e.code == "provider.invalid_url" {
                    return Err(KernelError::Invalid(format!(
                        "Provider 配置错误：{}",
                        e.message
                    )));
                }
                return Err(IntakeFailure::Upstream.into());
            }
        };

        let mut parsed = ha_operators::intake_op::parse_intake_result(&raw_text, text);
        let chat_agent_ok = intake_op::chat_agent(agent_key).ok();
        let repair_reason = {
            let mut tasks_for_repair = self.read_state().tasks.clone();
            if let ExplicitIntakeDecision::RouteTask { ref task_id, .. } = parsed.decision {
                if !tasks_for_repair.contains_key(task_id) {
                    if let Some(t) = self.get_task(task_id) {
                        tasks_for_repair.insert(task_id.clone(), t.snapshot);
                    }
                }
            }
            evaluate_intake_repair_need(chat_agent_ok.as_ref(), &parsed, &tasks_for_repair)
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
            repair_endpoint.first_response_timeout_ms =
                effective_intake_first_response_timeout_ms(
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
            let rep_res = self
                .invoke_model_single_turn_with_options(
                    &req,
                    &live_provider_id,
                    "intake_repair",
                    true,
                    None,
                    true,
                    None,
                    &mut |_| {},
                )
                .await;
            if let Ok((repaired_text, rep_usage)) = rep_res {
                parsed = ha_operators::intake_op::parse_intake_result(&repaired_text, text);
                (repaired_text, rep_usage)
            } else {
                (raw_text, usage)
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
    use ha_types::TaskStatus;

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

    async fn spawn_controllable_intake_server(
        always_fail: Arc<std::sync::atomic::AtomicBool>,
    ) -> (
        String,
        Arc<std::sync::atomic::AtomicUsize>,
        tokio::task::JoinHandle<()>,
    ) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let hits_bg = Arc::clone(&hits);
        let handle = tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let fail_now = always_fail.load(std::sync::atomic::Ordering::SeqCst);
                let hits_req = Arc::clone(&hits_bg);
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 65536];
                    let mut read_len = 0usize;
                    while read_len < buf.len() {
                        let Ok(n) = socket.read(&mut buf[read_len..]).await else {
                            return;
                        };
                        if n == 0 {
                            break;
                        }
                        read_len += n;
                        if buf[..read_len].windows(4).any(|w| w == b"\r\n\r\n") {
                            break;
                        }
                    }
                    hits_req.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    let (status_line, content_type, body) = if fail_now {
                        (
                            "500 Internal Server Error",
                            "application/json",
                            "{\"error\":{\"message\":\"mock 500\"}}".to_string(),
                        )
                    } else {
                        let json_reply =
                            serde_json::json!({ "kind": "answer", "answer": "steer ok" })
                                .to_string();
                        let evt = serde_json::json!({
                            "type": "response.completed",
                            "response": {
                                "status": "completed",
                                "output": [{
                                    "type": "message",
                                    "content": [{ "type": "output_text", "text": json_reply }]
                                }]
                            }
                        })
                        .to_string();
                        (
                            "200 OK",
                            "text/event-stream",
                            format!("data: {evt}\n\n"),
                        )
                    };
                    let resp = format!(
                        "HTTP/1.1 {status_line}\r\ncontent-type: {content_type}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = socket.write_all(resp.as_bytes()).await;
                    let _ = socket.shutdown().await;
                });
            }
        });
        (format!("http://127.0.0.1:{}", addr.port()), hits, handle)
    }

    fn setup_real_intake_test_runtime(data_root: &std::path::Path, base_url: &str) -> Arc<KernelRuntime> {
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(data_root.to_path_buf()),
            provider: Some("rcc".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);
        {
            let mut st = rt.write_state();
            st.provider_pool.insert(
                "mock-primary".into(),
                ha_config::ProviderPoolEntry {
                    id: "mock-primary".into(),
                    kind: "http".into(),
                    label: Some("mock-primary".into()),
                    enabled: true,
                    protocol: Some("responses".into()),
                    base_url: Some(base_url.to_string()),
                    api_key: None,
                    profile: None,
                    model: Some("gpt-5.4".into()),
                    models: vec!["gpt-5.4".into()],
                    headers: BTreeMap::new(),
                    effort: None,
                    prompt_mode: None,
                    custom_system_prompt: None,
                    timeout_ms: Some(5_000),
                    first_response_timeout_ms: 5_000,
                },
            );
            st.default_provider_id = Some("mock-primary".into());
            st.default_model_id = Some("gpt-5.4".into());
            st.subagent_defaults.insert(
                "explicit".into(),
                ha_config::SubagentDefaultConfig {
                    provider: Some("mock-primary".into()),
                    model: Some("gpt-5.4".into()),
                    failover_strategy: Some("disabled".into()),
                    ..Default::default()
                },
            );
        }
        rt
    }

    #[tokio::test]
    async fn active_intake_cancels_immediately_during_retry_backoff_on_stop_agent_and_stop_intake() {
        let dir = std::env::temp_dir().join(format!(
            "ha-intake-stop-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let always_fail = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let (base_url, _hits, srv) = spawn_controllable_intake_server(always_fail).await;
        let rt = setup_real_intake_test_runtime(&dir, &base_url);
        let ws = rt.create_workspace("stop-ws", &dir.to_string_lossy());
        let explicit = ha_types::default_explicit_agent_for_project(&ws.projects[0].id);

        // 1. Cancel via stop_agent_cascade while intake is sleeping inside retry backoff
        let rt1 = Arc::clone(&rt);
        let exp1 = explicit.clone();
        let handle1 = tokio::spawn(async move {
            rt1.receive_chat("please stop me", Some(&exp1), None, Vec::new())
                .await
        });
        let mut req_id = None;
        for _ in 0..80 {
            if let Some(rec) = rt.active_intakes_list().into_iter().find(|r| r.stage == "retrying") {
                req_id = Some(rec.request_id);
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        assert!(req_id.is_some(), "intake should enter retrying state quickly");

        let t_stop = std::time::Instant::now();
        let stop_res = rt.stop_agent_cascade(&explicit, "test-stop-agent").await;
        assert_eq!(stop_res["ok"], json!(true));
        assert_eq!(stop_res["stoppedIntakeIds"].as_array().unwrap().len(), 1);
        let res1 = tokio::time::timeout(std::time::Duration::from_secs(1), handle1)
            .await
            .expect("stop_agent_cascade must wake and cancel retry backoff immediately (<1s)")
            .unwrap();
        assert!(res1.is_err());
        assert!(t_stop.elapsed() < std::time::Duration::from_secs(1));
        assert!(rt.active_intakes_list().is_empty());

        // 2. Cancel via cancel_active_intake_by_id (UI Stop button) on a fresh runtime (no leftover congestion cooldown)
        let dir2 = std::env::temp_dir().join(format!(
            "ha-intake-stop2-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir2).unwrap();
        let rt2_base = setup_real_intake_test_runtime(&dir2, &base_url);
        let ws2 = rt2_base.create_workspace("stop-ws2", &dir2.to_string_lossy());
        let exp2 = ha_types::default_explicit_agent_for_project(&ws2.projects[0].id);
        let rt2 = Arc::clone(&rt2_base);
        let exp2_bg = exp2.clone();
        let handle2 = tokio::spawn(async move {
            rt2.receive_chat("stop via card button", Some(&exp2_bg), None, Vec::new())
                .await
        });
        let mut req_id2 = None;
        for _ in 0..80 {
            if let Some(rec) = rt2_base.active_intakes_list().into_iter().find(|r| r.stage == "retrying") {
                req_id2 = Some(rec.request_id);
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        let id2 = req_id2.expect("second intake should enter retrying state");
        let t_card_stop = std::time::Instant::now();
        assert!(rt2_base.cancel_active_intake_by_id(&id2, "ui-card-stop"));
        let res2 = tokio::time::timeout(std::time::Duration::from_secs(1), handle2)
            .await
            .expect("cancel_active_intake_by_id must cancel retry backoff immediately (<1s)")
            .unwrap();
        assert!(res2.is_err());
        assert!(t_card_stop.elapsed() < std::time::Duration::from_secs(1));
        assert!(rt2_base.active_intakes_list().is_empty());

        srv.abort();
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&dir2);
    }

    #[tokio::test]
    async fn concurrent_intake_for_same_agent_queues_fifo_and_steer_supersedes_without_dual_retry() {
        let dir = std::env::temp_dir().join(format!(
            "ha-intake-order-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let always_fail = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let (base_url, hits, srv) = spawn_controllable_intake_server(Arc::clone(&always_fail)).await;
        let rt = setup_real_intake_test_runtime(&dir, &base_url);
        let ws = rt.create_workspace("order-ws", &dir.to_string_lossy());
        let explicit = ha_types::default_explicit_agent_for_project(&ws.projects[0].id);

        // Request #1 enters retrying
        let rt1 = Arc::clone(&rt);
        let exp1 = explicit.clone();
        let handle1 = tokio::spawn(async move {
            rt1.receive_chat("first failing request", Some(&exp1), None, Vec::new())
                .await
        });
        for _ in 0..80 {
            if rt.active_intakes_list().iter().any(|r| r.stage == "retrying") {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        assert_eq!(rt.active_intakes_list().len(), 1);
        let hits_before_second = hits.load(std::sync::atomic::Ordering::SeqCst);

        // Request #2 (normal mode) while Request #1 is retrying MUST queue FIFO immediately
        let res2 = rt
            .receive_chat_with_provider("second normal request", Some(&explicit), None, Vec::new(), None, None)
            .await
            .expect("normal message during active intake should enqueue FIFO");
        assert_eq!(res2["decision"]["kind"], json!("queued"));
        assert_eq!(rt.list_queued_prompts(Some(&explicit)).len(), 1);
        assert_eq!(rt.active_intakes_list().len(), 1);
        assert_eq!(
            hits.load(std::sync::atomic::Ordering::SeqCst),
            hits_before_second,
            "FIFO queued message must never trigger a second concurrent retrying intake"
        );

        // Clear queued item so Request #3 (steer) won't flush an extra 500 request during assertion,
        // flip mock server to healthy 200 OK, and verify steer supersedes Request #1 cleanly.
        let _ = rt.clear_queued_prompts_for_agent(&explicit);
        always_fail.store(false, std::sync::atomic::Ordering::SeqCst);
        let res3 = rt
            .receive_chat_with_provider(
                "steer override",
                Some(&explicit),
                None,
                Vec::new(),
                None,
                Some("steer"),
            )
            .await
            .expect("steer request should supersede retrying request #1 and succeed");
        assert_eq!(res3["decision"]["kind"], json!("answer"));
        assert_eq!(res3["decision"]["answer"], json!("steer ok"));

        let res1 = tokio::time::timeout(std::time::Duration::from_secs(1), handle1)
            .await
            .expect("superseded request #1 must abort promptly (<1s)")
            .unwrap();
        assert!(res1.is_err());
        assert!(rt.active_intakes_list().is_empty());

        srv.abort();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
