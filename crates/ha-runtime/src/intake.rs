use crate::{ActiveIntakeRecord, CreateTrustLevel, KernelRuntime};
use ha_operators::intake_op::{
    self, ExplicitIntakeDecision, IntakeFailure, IntakeParseResult, ParsedSessionSlashCommand,
};
use ha_operators::retry_op::RetryError;
use ha_operators::subjects::s6_intake_settlement::{
    build_intake_context_reference_pure, build_intake_system_prompt,
    effective_intake_first_response_timeout_ms, evaluate_deterministic_intake_fastpath,
    evaluate_fake_intake_parse_result, evaluate_intake_repair_need, plan_session_slash,
    s6_intake_settlement, AdmittedIntakeSettlement, DeterministicIntakeFastPathDecision,
    DeterministicIntakeFastPathFacts, IntakeSettlementAction, IntakeSettlementContext,
    IntakeSettlementRequest, IntakeSettlementRequestBody, IntakeWorkspaceProjectFact,
    SessionSlashContext, SessionSlashMutationKind, SessionSlashPlanRequest,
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

#[doc(hidden)]
pub struct ActiveIntakeGuard {
    rt: Arc<KernelRuntime>,
    request_id: String,
    agent_key: String,
    session_id: String,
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
            let mut st = self.rt.write_scheduler();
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
        entry.insert("sessionId".into(), Value::String(self.session_id.clone()));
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
                "sessionId": self.session_id,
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
            let mut st = self.rt.write_scheduler();
            let exec_pool = self.rt.read_exec_pool();
            st.active_intakes.remove(&self.request_id);
            st.active_intake_aborts.remove(&self.request_id);
            KernelRuntime::refresh_agent_idle_since_in_state(&mut st, &exec_pool, &self.agent_key, None);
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
        entry.insert("sessionId".into(), Value::String(self.session_id.clone()));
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
                "sessionId": self.session_id,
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

    fn finish_failed(&mut self, err_msg: &str) {
        {
            let mut st = self.rt.write_scheduler();
            let exec_pool = self.rt.read_exec_pool();
            st.active_intakes.remove(&self.request_id);
            st.active_intake_aborts.remove(&self.request_id);
            KernelRuntime::refresh_agent_idle_since_in_state(&mut st, &exec_pool, &self.agent_key, None);
        }
        let entry = BTreeMap::from([
            ("requestId".into(), Value::String(self.request_id.clone())),
            ("agentKey".into(), Value::String(self.agent_key.clone())),
            ("sessionId".into(), Value::String(self.session_id.clone())),
            ("projectId".into(), Value::String(self.project_id.clone())),
            ("stage".into(), Value::String("failed".into())),
            ("error".into(), Value::String(err_msg.to_string())),
        ]);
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
                "sessionId": self.session_id,
                "projectId": self.project_id,
                "stage": "failed",
                "error": err_msg,
            }),
        );
        self.settled = true;
    }

    #[doc(hidden)]
    pub fn fail(mut self, err_msg: &str) {
        self.finish_failed(err_msg);
    }
}

impl Drop for ActiveIntakeGuard {
    fn drop(&mut self) {
        if !self.settled {
            self.finish_failed("aborted");
        }
    }
}

#[doc(hidden)]
pub enum PreparedIntakeAction {
    Deduped(Value),
    RequireIngressTransfer(Value),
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

#[doc(hidden)]
pub struct PreparedChatIntake {
    pub agent: ha_types::CanonicalAgentKey,
    pub session_id: String,
    pub text: String,
    pub images: Vec<ImageAttachment>,
    pub chosen_provider: Option<String>,
    pub chosen_model: Option<String>,
    pub delivery_event_id: Option<String>,
    pub selected_mcp_servers: Vec<String>,
    pub interactive_mode: Option<ha_types::InteractiveMode>,
    pub action: PreparedIntakeAction,
    pub guard: Option<ActiveIntakeGuard>,
}

pub struct ChatReceiveRequest<'a> {
    pub text: &'a str,
    pub agent_key: Option<&'a str>,
    pub session_id: Option<&'a str>,
    pub task_id: Option<&'a str>,
    pub images: Vec<ImageAttachment>,
    pub provider_id: Option<&'a str>,
    pub model_override: Option<&'a str>,
    pub mode: Option<&'a str>,
    pub interactive_mode: Option<ha_types::InteractiveMode>,
    pub delivery_event_id: Option<&'a str>,
    pub selected_mcp_servers: Vec<String>,
    pub confirm_transfer_ingress: bool,
}

#[doc(hidden)]
pub struct PrepareChatIntakeRequest<'a> {
    pub text: &'a str,
    pub agent_key: Option<&'a str>,
    pub session_id: Option<&'a str>,
    pub task_id: Option<&'a str>,
    pub images: Vec<ImageAttachment>,
    pub provider_id: Option<&'a str>,
    pub model_override: Option<&'a str>,
    pub mode: Option<&'a str>,
    pub interactive_mode: Option<ha_types::InteractiveMode>,
    pub delivery_event_id: Option<&'a str>,
    pub cutoff: Option<(u64, &'a str)>,
    pub confirm_transfer_ingress: bool,
}

struct RealIntakeRun<'a> {
    agent_key: &'a str,
    session_id: &'a str,
    text: &'a str,
    images: &'a [ImageAttachment],
    cutoff: Option<(u64, &'a str)>,
    guard: Option<&'a ActiveIntakeGuard>,
    interactive_mode: Option<ha_types::InteractiveMode>,
    explicit_provider_id: Option<&'a str>,
    explicit_model_override: Option<&'a str>,
}

/// Inputs for receiving a chat message with explicit provider selection and delivery id.
pub struct ReceiveChatProviderInput<'a> {
    pub text: &'a str,
    pub agent_key: Option<&'a str>,
    pub task_id: Option<&'a str>,
    pub images: Vec<ImageAttachment>,
    pub provider_id: Option<&'a str>,
    pub mode: Option<&'a str>,
    pub delivery_event_id: Option<&'a str>,
}

/// Inputs for receiving a chat message with selected MCP servers and delivery id.
pub struct ReceiveChatMcpInput<'a> {
    pub text: &'a str,
    pub agent_key: Option<&'a str>,
    pub task_id: Option<&'a str>,
    pub images: Vec<ImageAttachment>,
    pub provider_id: Option<&'a str>,
    pub mode: Option<&'a str>,
    pub delivery_event_id: Option<&'a str>,
    pub selected_mcp_servers: Vec<String>,
    pub interactive_mode: Option<ha_types::InteractiveMode>,
}

/// Inputs for admitting a chat intake route within a session.
pub struct AdmitChatIntakeRouteInput<'a> {
    pub text: &'a str,
    pub agent_key: Option<&'a str>,
    pub session_id: Option<&'a str>,
    pub task_id: Option<&'a str>,
    pub provider_id: Option<&'a str>,
    pub mode: Option<&'a str>,
    pub delivery_event_id: Option<&'a str>,
    pub is_replay_cutoff: bool,
    pub allow_slash_commands: bool,
    pub interactive_mode: Option<ha_types::InteractiveMode>,
}

impl KernelRuntime {
    pub(crate) fn intake_log_path(&self) -> PathBuf {
        self.config.data_root.join("intake-log.jsonl")
    }

    pub(crate) fn has_live_active_intake_for_agent_in_state(
        st: &crate::TaskSchedulerState,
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
        st: &mut crate::TaskSchedulerState,
        ids: &[String],
        reason: &str,
    ) -> Vec<(String, String, String, String)> {
        let mut signalled = Vec::new();
        let now = chrono::Utc::now().to_rfc3339();
        for req_id in ids {
            if let Some(tx) = st.active_intake_aborts.get(req_id) {
                if let Err(_err) = tx.send(true) {
                    // channel closed, ignore
                }
                if let Some(rec) = st.active_intakes.get_mut(req_id) {
                    rec.error = Some(reason.to_string());
                    rec.updated_at = now.clone();
                    signalled.push((
                        req_id.clone(),
                        rec.agent_key.clone(),
                        ha_types::normalize_session_id(rec.session_id.as_deref()),
                        rec.project_id.clone(),
                    ));
                }
            }
        }
        signalled
    }

    fn broadcast_cancelled_intakes(
        &self,
        signalled: Vec<(String, String, String, String)>,
        reason: &str,
    ) -> Vec<String> {
        if !signalled.is_empty() {
            self.bump_tasks_version();
            for (id, ak, sid, project_id) in &signalled {
                self.broadcast_update(
                    "intake.updated",
                    json!({
                        "requestId": id,
                        "agentKey": ak,
                        "sessionId": sid,
                        "projectId": project_id,
                        "stage": "stopping",
                        "error": reason,
                    }),
                );
            }
        }
        signalled.into_iter().map(|(id, _, _, _)| id).collect()
    }

    pub fn cancel_active_intake_by_id(&self, request_id: &str, reason: &str) -> bool {
        let req_id = request_id.trim();
        if req_id.is_empty() {
            return false;
        }
        let signalled = {
            let mut st = self.write_scheduler();
            Self::signal_abort_in_state(&mut st, &[req_id.to_string()], reason)
        };
        !self.broadcast_cancelled_intakes(signalled, reason).is_empty()
    }

    fn has_live_active_intake_for_session_in_state(
        st: &crate::TaskSchedulerState,
        agent_key: &str,
        session_id: &str,
    ) -> bool {
        let target_sid = ha_types::normalize_session_id(Some(session_id));
        st.active_intakes.values().any(|rec| {
            rec.agent_key == agent_key
                && ha_types::normalize_session_id(rec.session_id.as_deref()) == target_sid
                && !matches!(rec.stage.as_str(), "done" | "failed" | "cancelled")
        })
    }

    pub fn cancel_active_intakes_for_session(
        &self,
        agent_key: &str,
        session_id: &str,
        reason: &str,
    ) -> Vec<String> {
        let target_sid = ha_types::normalize_session_id(Some(session_id));
        let signalled = {
            let mut st = self.write_scheduler();
            let ids: Vec<String> = st
                .active_intakes
                .iter()
                .filter(|(_, rec)| {
                    rec.agent_key == agent_key
                        && ha_types::normalize_session_id(rec.session_id.as_deref()) == target_sid
                })
                .map(|(id, _)| id.clone())
                .collect();
            Self::signal_abort_in_state(&mut st, &ids, reason)
        };
        self.broadcast_cancelled_intakes(signalled, reason)
    }

    pub fn cancel_active_intakes_for_agent(&self, agent_key: &str, reason: &str) -> Vec<String> {
        let signalled = {
            let mut st = self.write_scheduler();
            let ids: Vec<String> = st
                .active_intakes
                .iter()
                .filter(|(_, rec)| rec.agent_key == agent_key)
                .map(|(id, _)| id.clone())
                .collect();
            Self::signal_abort_in_state(&mut st, &ids, reason)
        };
        self.broadcast_cancelled_intakes(signalled, reason)
    }

    pub fn cancel_all_active_intakes(&self, reason: &str) -> Vec<String> {
        let signalled = {
            let mut st = self.write_scheduler();
            let ids: Vec<String> = st.active_intakes.keys().cloned().collect();
            Self::signal_abort_in_state(&mut st, &ids, reason)
        };
        self.broadcast_cancelled_intakes(signalled, reason)
    }

    fn admit_and_begin_active_intake(
        self: &Arc<Self>,
        request_id: String,
        agent_key: &str,
        session_id: &str,
        project_id: &str,
        text: &str,
        is_slash_or_replay: bool,
        requested_mode_is_steer: bool,
    ) -> Result<Option<ActiveIntakeGuard>, KernelError> {
        use ha_operators::subjects::s6_escalation_intake::{
            evaluate_intake_concurrency_admission, IntakeConcurrencyAction,
            IntakeConcurrencyRequest,
        };

        let norm_sid = ha_types::normalize_session_id(Some(session_id));
        let now = chrono::Utc::now().to_rfc3339();
        let rec = ActiveIntakeRecord {
            request_id: request_id.clone(),
            agent_key: agent_key.to_string(),
            session_id: Some(norm_sid.clone()),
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
            let mut st = self.write_scheduler();
            let has_active =
                Self::has_live_active_intake_for_session_in_state(&st, agent_key, &norm_sid);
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
                        .filter(|(_, r)| {
                            r.agent_key == agent_key
                                && ha_types::normalize_session_id(r.session_id.as_deref())
                                    == norm_sid
                        })
                        .map(|(id, _)| id.clone())
                        .collect();
                    let aborted = Self::signal_abort_in_state(
                        &mut st,
                        &existing_ids,
                        "已被新的转向请求取代",
                    );
                    st.active_intakes.insert(request_id.clone(), rec);
                    st.active_intake_aborts.insert(request_id.clone(), abort_tx);
                    Self::mark_agent_busy_in_state(&mut st, agent_key);
                    aborted
                }
                IntakeConcurrencyAction::AllowWithoutIntakeSlot
                | IntakeConcurrencyAction::AcquireExclusiveIntakeSlot => {
                    st.active_intakes.insert(request_id.clone(), rec);
                    st.active_intake_aborts.insert(request_id.clone(), abort_tx);
                    Self::mark_agent_busy_in_state(&mut st, agent_key);
                    Vec::new()
                }
            }
        };
        for (old_id, old_agent, old_sid, old_proj) in superseded {
            self.broadcast_update(
                "intake.updated",
                json!({
                    "requestId": old_id,
                    "agentKey": old_agent,
                    "sessionId": old_sid,
                    "projectId": old_proj,
                    "stage": "stopping",
                    "error": "已被新的转向请求取代",
                }),
            );
        }
        let mut entry = BTreeMap::new();
        entry.insert("requestId".into(), Value::String(request_id.clone()));
        entry.insert("agentKey".into(), Value::String(agent_key.to_string()));
        entry.insert("sessionId".into(), Value::String(norm_sid.clone()));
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
                "sessionId": norm_sid,
                "projectId": project_id,
                "stage": "accepted",
                "attempt": 0,
            }),
        );
        Ok(Some(ActiveIntakeGuard {
            rt: Arc::clone(self),
            request_id,
            agent_key: agent_key.to_string(),
            session_id: norm_sid,
            project_id: project_id.to_string(),
            abort_rx,
            settled: false,
        }))
    }

    fn collect_project_cwds_map(&self) -> HashMap<String, String> {
        let st = self.read_workspaces();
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
        mut task_input: TaskCreateInput,
    ) -> Result<Value, KernelError> {
        let target_sid = self.resolve_external_ingress_session_id(target_explicit_agent);
        task_input.session_id = Some(target_sid.clone());
        let images_ref = task_input.images.clone();
        let provider_ref = task_input.provider_id.clone();
        self.append_chat_with_delivery_id_and_provider_in_session(crate::projection::ChatAppendInSession {
            role: "user",
            content: forwarded_user_chat,
            agent_key: Some(target_explicit_agent),
            task_id: None,
            images: &images_ref,
            delivery_event_id: None,
            provider_id: provider_ref.as_deref(),
            session_id: Some(&target_sid),
        })?;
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

        pub fn is_agent_busy_for_user_input(&self, agent_key: &str) -> bool {
        if self.admit_chat_intake_preemption(agent_key)
            == ha_types::ChatPreemptionDisposition::SerializeWait
        {
            return true;
        }
        let st = self.read_scheduler();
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
            let state = self.read_scheduler();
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
                self.receive_chat_with_mcp_and_delivery_id(ReceiveChatMcpInput { text: &item.text, agent_key: Some(&item.agent_key), task_id: item.task_id.as_deref(), images: item.images, provider_id: item.provider_id.as_deref(), mode: Some("steer"), delivery_event_id: Some(&ev_id), selected_mcp_servers: item.selected_mcp_servers, interactive_mode: item.interactive_mode })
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
                    .write_mailbox()
                    .flushing_user_fifo_agents
                    .remove(&self.agent_key);
            }
        }
        let acquired = {
            let mut st = self.write_mailbox();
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
                .receive_chat_with_mcp_and_delivery_id(ReceiveChatMcpInput { text: &front.text, agent_key: Some(agent_key), task_id: front.task_id.as_deref(), images: front.images.clone(), provider_id: front.provider_id.as_deref(), mode: Some("flush"), delivery_event_id: Some(&ev_id), selected_mcp_servers: front.selected_mcp_servers.clone(), interactive_mode: front.interactive_mode })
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
        self.receive_chat_with_provider_and_delivery_id(ReceiveChatProviderInput { text: text, agent_key: agent_key, task_id: task_id, images: images, provider_id: provider_id, mode: mode, delivery_event_id: None })
        .await
    }

    pub async fn receive_chat_with_provider_and_delivery_id(
        self: &Arc<Self>,
        input: ReceiveChatProviderInput<'_>,
    ) -> Result<Value, KernelError> {
        let ReceiveChatProviderInput { text, agent_key, task_id, images, provider_id, mode, delivery_event_id } = input;
        self.receive_chat_with_mcp_and_delivery_id(ReceiveChatMcpInput {
            text,
            agent_key,
            task_id,
            images,
            provider_id,
            mode,
            delivery_event_id,
            selected_mcp_servers: Vec::new(),
            interactive_mode: None,
        })
        .await
    }

    pub async fn receive_chat_with_mcp_and_delivery_id(
        self: &Arc<Self>,
        input: ReceiveChatMcpInput<'_>,
    ) -> Result<Value, KernelError> {
        self.receive_chat_with_session(ChatReceiveRequest {
            text: input.text,
            agent_key: input.agent_key,
            session_id: None,
            task_id: input.task_id,
            images: input.images,
            provider_id: input.provider_id,
            model_override: None,
            mode: input.mode,
            interactive_mode: input.interactive_mode,
            delivery_event_id: input.delivery_event_id,
            selected_mcp_servers: input.selected_mcp_servers,
            confirm_transfer_ingress: false,
        })
        .await
    }

    pub async fn receive_chat_with_session(
        self: &Arc<Self>,
        req: ChatReceiveRequest<'_>,
    ) -> Result<Value, KernelError> {
        let mut prepared = self
            .prepare_chat_intake_in_session(PrepareChatIntakeRequest {
                text: req.text,
                agent_key: req.agent_key,
                session_id: req.session_id,
                task_id: req.task_id,
                images: req.images,
                provider_id: req.provider_id,
                model_override: req.model_override,
                mode: req.mode,
                interactive_mode: req.interactive_mode,
                delivery_event_id: req.delivery_event_id,
                cutoff: None,
                confirm_transfer_ingress: req.confirm_transfer_ingress,
            })
            .await?;
        prepared.selected_mcp_servers =
            ha_operators::mcp_op::normalize_mcp_server_selection(&req.selected_mcp_servers);
        self.execute_chat_intake(prepared).await
    }

    fn resolve_selected_mcp_header(
        &self,
        workspace_cwd: Option<&str>,
        selected_mcp_servers: &[String],
        role: ha_types::ConsoleAgentRole,
        subagent_role: Option<ha_types::SubagentRole>,
        is_design_agent: bool,
        has_write_scope: bool,
    ) -> Option<String> {
        let policy = ha_operators::mcp_op::resolve_mcp_role_access_policy(
            role,
            subagent_role,
            is_design_agent,
            has_write_scope,
        );
        if policy == ha_operators::mcp_op::McpRoleAccessPolicy::Denied {
            return None;
        }
        let normalized = ha_operators::mcp_op::normalize_mcp_server_selection(selected_mcp_servers);
        if normalized.is_empty() {
            return None;
        }
        let ws_path = workspace_cwd
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(std::path::Path::new);
        let matched: Vec<ha_types::McpServerCatalogEntry> = ha_config::load_static_mcp_catalog(
            &self.config.data_root,
            ws_path,
            &self.config.mcp_sources,
        )
        .into_iter()
        .filter(|entry| normalized.iter().any(|name| name == &entry.name))
        .collect();
        ha_operators::mcp_op::format_turn_enabled_mcp_servers_header(&matched)
    }

    fn merge_task_enabled_mcp_servers(
        &self,
        task_id: &str,
        selected_mcp_servers: &[String],
    ) -> Result<(), KernelError> {
        let normalized = ha_operators::mcp_op::normalize_mcp_server_selection(selected_mcp_servers);
        if normalized.is_empty() {
            return Ok(());
        }
        let Some(existing) = self.get_task(task_id) else {
            return Ok(());
        };
        let mut merged = existing.snapshot.enabled_mcp_servers.clone();
        merged.extend(normalized);
        let merged = ha_operators::mcp_op::normalize_mcp_server_selection(&merged);
        if merged == existing.snapshot.enabled_mcp_servers {
            return Ok(());
        }
        let jpath = self.store.journal_path(task_id);
        let mut data = std::collections::BTreeMap::new();
        data.insert("enabledMcpServers".into(), json!(merged));
        self.store
            .append(&jpath, "task.updated", data)
            .map_err(|e| {
                KernelError::Io(std::io::Error::other(format!(
                    "persist enabledMcpServers failed: {e}"
                )))
            })?;
        let mut updated = existing.snapshot;
        updated.enabled_mcp_servers = merged;
        self.cache_task_snapshot(task_id, updated);
        Ok(())
    }

    pub async fn execute_session_slash_command_in_session(
        self: &Arc<Self>,
        agent_key: &str,
        session_id: &str,
        cmd: &ParsedSessionSlashCommand,
        _provider_id: Option<&str>,
    ) -> Result<Value, KernelError> {
        let requested_sid = ha_types::normalize_session_id(Some(session_id));
        let slash_policy = ha_types::lookup_chat_session_role_policy_by_key(agent_key);
        let eff_sid = if slash_policy.default_entry == ha_types::ChatSessionDefaultEntryMode::AlwaysMain
            || ha_types::is_sole_main_session_policy(slash_policy)
        {
            ha_types::DEFAULT_MAIN_SESSION_ID.to_string()
        } else {
            requested_sid
        };
        let kind = ha_operators::intake_op::session_slash_command_rule_for_session(cmd.kind)
            .chat_kind;
        let chat_history = self.read_chat_history_for_session(Some(agent_key), Some(&eff_sid));
        let all_tasks: Vec<TaskSnapshot> = self
            .list_tasks(None)
            .into_iter()
            .map(|t| t.snapshot)
            .collect();
        let shared_main_tasks: Vec<(String, Option<String>)> = {
            let st = self.read_scheduler();
            st.tasks
                .values()
                .filter(|t| {
                    !t.archived
                        && t.agent_key.as_deref() == Some(agent_key)
                        && ha_types::normalize_session_id(t.session_id.as_deref()) == eff_sid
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
        let session_is_busy = {
            let st = self.read_scheduler();
            let disp = ha_operators::subjects::s6_escalation_intake::evaluate_chat_preemption_for_session_iter(
                agent_key,
                Some(&eff_sid),
                st.active.iter().filter_map(|aid| st.tasks.get(aid).map(|v| v.as_ref())),
            );
            disp == ha_types::ChatPreemptionDisposition::SerializeWait
                || Self::has_live_active_intake_for_session_in_state(&st, agent_key, &eff_sid)
        };
        let slash_ctx = SessionSlashContext {
            chat_history: &chat_history,
            all_tasks: &all_tasks,
            shared_main_tasks: &shared_main_tasks,
            agent_is_busy: session_is_busy,
        };
        let plan = plan_session_slash(
            &slash_ctx,
            SessionSlashPlanRequest {
                agent_key: agent_key.to_string(),
                kind,
                args: cmd.args.clone(),
                candidate_session_id,
            },
        )
        .map_err(KernelError::Invalid)?;

        let chat_path = self.chat_path_for_session(Some(agent_key), Some(&eff_sid));
        match plan.0.mutation {
            SessionSlashMutationKind::Noop => {
                let mut resp = plan.0.response_json;
                if let Some(obj) = resp.as_object_mut() {
                    obj.insert("sessionId".into(), Value::String(eff_sid));
                }
                Ok(resp)
            }
            SessionSlashMutationKind::Compact {
                chat_entry_data,
                shared_task_writes,
                mut chat_broadcast,
                mut task_broadcast,
            } => {
                self.store.append(&chat_path, "chat.compact", chat_entry_data)?;
                for write_spec in shared_task_writes {
                    self.commit_context_fold_boundary(
                        &write_spec.task_id,
                        Some(agent_key),
                        ha_operators::subjects::s5_turn_context_plan::FoldCommitReceipt {
                            event_kind: ha_operators::subjects::s5_turn_context_plan::context_op::layers::FOLD_EVENT,
                            payload: write_spec.entry_data,
                        },
                        Some(0),
                    )
                    .map_err(|e| KernelError::Invalid(e.to_string()))?;
                }
                self.bump_tasks_version();
                if let Some(obj) = chat_broadcast.as_object_mut() {
                    obj.insert("sessionId".into(), Value::String(eff_sid.clone()));
                }
                if let Some(obj) = task_broadcast.as_object_mut() {
                    obj.insert("sessionId".into(), Value::String(eff_sid.clone()));
                }
                self.broadcast_update("chat.message", chat_broadcast);
                self.broadcast_update("task.updated", task_broadcast);
                let mut resp = plan.0.response_json;
                if let Some(obj) = resp.as_object_mut() {
                    obj.insert("sessionId".into(), Value::String(eff_sid));
                }
                Ok(resp)
            }
            SessionSlashMutationKind::ResetSession {
                stop_reason,
                shared_task_ids_to_archive,
                chat_entry_kind,
                chat_entry_data,
                mut chat_broadcast,
                mut task_broadcast,
            } => {
                drop(self.stop_session_cascade(agent_key, &eff_sid, stop_reason).await);
                if let Err(err) = self.clear_queued_prompts_for_session(agent_key, &eff_sid) {
                    eprintln!("[ha-runtime][intake] clear_queued_prompts_for_session failed: {err}");
                }
                if ha_types::is_main_session_id(&eff_sid)
                    && ha_operators::fsm::resolve_agent_session_task_scope(agent_key)
                        != ha_operators::fsm::AgentSessionTaskScopeMode::IsolatedDirectSession
                {
                    drop(self.clear_project_internal_subrole_pauses(
                        ha_types::project_id_from_agent_key(agent_key),
                        false,
                    ));
                }
                for tid in &shared_task_ids_to_archive {
                    self.clear_live_turn_context(tid);
                    if let Err(err) = self.set_task_archived(tid, true) {
                        eprintln!("[ha-runtime][intake] set_task_archived failed: {err}");
                    }
                }
                self.store.append(&chat_path, chat_entry_kind, chat_entry_data)?;
                self.reset_session_metadata(agent_key, &eff_sid);
                self.bump_tasks_version();
                if let Some(obj) = chat_broadcast.as_object_mut() {
                    obj.insert("sessionId".into(), Value::String(eff_sid.clone()));
                }
                if let Some(obj) = task_broadcast.as_object_mut() {
                    obj.insert("sessionId".into(), Value::String(eff_sid.clone()));
                }
                self.broadcast_update("chat.message", chat_broadcast);
                self.broadcast_update("task.updated", task_broadcast);
                let mut resp = plan.0.response_json;
                if let Some(obj) = resp.as_object_mut() {
                    obj.insert("sessionId".into(), Value::String(eff_sid));
                }
                Ok(resp)
            }
            SessionSlashMutationKind::CreateSession {
                session_id: new_sid,
                title,
                is_sub_session,
                ..
            } => {
                let previous_active_sid = self.resolve_external_ingress_session_id(agent_key);
                let rec = self.create_chat_session_with_id(
                    agent_key,
                    Some(&new_sid),
                    title.as_deref(),
                    Some(is_sub_session),
                )?;
                let mut archived_previous_sid: Option<String> = None;
                if slash_policy.mode == ha_types::ChatSessionRolePolicyMode::SingleActive
                    && previous_active_sid != rec.session_id
                {
                    match self.archive_chat_session(agent_key, &previous_active_sid).await {
                        Ok(_) => archived_previous_sid = Some(previous_active_sid.clone()),
                        Err(err) => {
                            eprintln!(
                                "[ha-runtime][intake] /new created {} but failed to archive previous active session {}: {err}",
                                rec.session_id, previous_active_sid
                            );
                        }
                    }
                }
                let mut resp = plan.0.response_json;
                if let Some(obj) = resp.as_object_mut() {
                    obj.insert("sessionId".into(), Value::String(rec.session_id.clone()));
                    obj.insert("session".into(), serde_json::to_value(&rec).unwrap_or(Value::Null));
                    if let Some(prev) = archived_previous_sid {
                        obj.insert("archivedPreviousSessionId".into(), Value::String(prev));
                    }
                }
                Ok(resp)
            }
        }
    }

    #[doc(hidden)]
    pub async fn prepare_chat_intake_in_session(
        self: &Arc<Self>,
        req: PrepareChatIntakeRequest<'_>,
    ) -> Result<PreparedChatIntake, KernelError> {
        let PrepareChatIntakeRequest {
            text,
            agent_key,
            session_id,
            task_id,
            images,
            provider_id,
            model_override,
            mode,
            interactive_mode,
            delivery_event_id,
            cutoff,
            confirm_transfer_ingress,
        } = req;
        let chosen_model = model_override
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let normalized_delivery_id = delivery_event_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let request_id = normalized_delivery_id
            .clone()
            .unwrap_or_else(|| format!("intake-{}", uuid::Uuid::new_v4().simple()));

        let resolved_session_id = {
            let ak_preview = agent_key.unwrap_or(DEFAULT_CEO_AGENT_KEY);
            self.resolve_effective_session_id(ak_preview, session_id)
        };
        if cutoff.is_none() {
            let ak_preview = agent_key.unwrap_or(DEFAULT_CEO_AGENT_KEY);
            let policy = ha_types::lookup_chat_session_role_policy_by_key(ak_preview);
            let is_slash_new = matches!(
                text.trim().split_whitespace().next(),
                Some("/new")
            );
            let current_ingress_sid = self.resolve_external_ingress_session_id(ak_preview);
            let (has_other_active_ingress, prompt_payload) =
                self.ingress_transfer_prompt_payload(ak_preview, &resolved_session_id);
            let ingress_decision = ha_operators::fsm::evaluate_session_chat_intake_ingress(
                ha_operators::fsm::SessionChatIntakeIngressFacts {
                    role_uses_transferable_ingress: policy.transferable_single_ingress,
                    target_is_current_ingress: current_ingress_sid == resolved_session_id,
                    has_other_active_ingress,
                    confirm_transfer_ingress,
                    is_slash_new,
                },
            );
            match ingress_decision {
                ha_operators::fsm::SessionChatIntakeIngressDecision::RequireTransferConfirmation => {
                    let agent = intake_op::chat_agent(ak_preview)?;
                    let chosen_provider = provider_id
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToString::to_string);
                    let mut payload = prompt_payload;
                    if let Some(obj) = payload.as_object_mut() {
                        obj.insert("ok".into(), Value::Bool(false));
                    }
                    return Ok(PreparedChatIntake {
                        agent,
                        session_id: resolved_session_id,
                        text: text.to_string(),
                        images,
                        chosen_provider,
                        chosen_model,
                        delivery_event_id: normalized_delivery_id,
                        selected_mcp_servers: Vec::new(),
                        interactive_mode,
                        action: PreparedIntakeAction::RequireIngressTransfer(payload),
                        guard: None,
                    });
                }
                ha_operators::fsm::SessionChatIntakeIngressDecision::TransferIngressAndAllow => {
                    let _revived = self.revive_chat_session(ak_preview, &resolved_session_id, true)?;
                }
                ha_operators::fsm::SessionChatIntakeIngressDecision::Allow
                | ha_operators::fsm::SessionChatIntakeIngressDecision::AllowSlashNewTransfer => {}
            }
        }
        if cutoff.is_none() {
            let st = self.read_scheduler();
            if let Some(cached) = st.completed_intake_results.get(&request_id) {
                let agent = intake_op::chat_agent(agent_key.unwrap_or(DEFAULT_CEO_AGENT_KEY))?;
                let chosen_provider = provider_id
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string);
                return Ok(PreparedChatIntake {
                    agent,
                    session_id: resolved_session_id,
                    text: text.to_string(),
                    images,
                    chosen_provider,
                    chosen_model,
                    delivery_event_id: normalized_delivery_id,
                    selected_mcp_servers: Vec::new(),
                    interactive_mode,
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

        let images = crate::turn_loop::context::stage_chat_image_attachments(
            &self.config.data_root,
            images,
        );

        let (admitted_agent, admitted_chosen_provider, admitted_delivery_event_id, _preemption, admitted_dispatch) =
            self.admit_chat_intake_route_in_session(AdmitChatIntakeRouteInput { text: text, agent_key: agent_key, session_id: Some(&resolved_session_id), task_id: task_id, provider_id: provider_id, mode: mode, delivery_event_id: normalized_delivery_id.as_deref(), is_replay_cutoff: cutoff.is_some(), allow_slash_commands: cutoff.is_none(), interactive_mode: interactive_mode })?.into_parts();
        if interactive_mode.is_some_and(|im| !im.supports_agent_role(admitted_agent.role)) {
            return Err(KernelError::Invalid(
                "agentMode=tech_master 仅支持交互 Agent（global:ceo / <project>:explicit）".into(),
            ));
        }

        if let ha_types::ChatIntakeDispatchKind::SlashCommand { kind, args, .. } = admitted_dispatch
        {
            return Ok(PreparedChatIntake {
                agent: admitted_agent,
                session_id: resolved_session_id,
                text: text.to_string(),
                images,
                chosen_provider: admitted_chosen_provider,
                chosen_model,
                delivery_event_id: admitted_delivery_event_id,
                selected_mcp_servers: Vec::new(),
                interactive_mode,
                action: PreparedIntakeAction::SlashCommand { kind, args },
                guard: None,
            });
        }

        let eff_agent = admitted_agent.canonical.as_str().to_string();
        let eff_session_id = resolved_session_id;
        let agent = admitted_agent;
        let chosen_provider = admitted_chosen_provider;
        let normalized_delivery_id = admitted_delivery_event_id;
        let requested_mode_is_steer = mode
            .map(str::trim)
            .is_some_and(|m| m.eq_ignore_ascii_case("steer"));
        let Some(guard) = self.admit_and_begin_active_intake(
            request_id,
            &eff_agent,
            &eff_session_id,
            &agent.project_id,
            text,
            cutoff.is_some(),
            requested_mode_is_steer,
        )?
        else {
            return Ok(PreparedChatIntake {
                agent,
                session_id: eff_session_id,
                text: text.to_string(),
                images,
                chosen_provider,
                chosen_model,
                delivery_event_id: normalized_delivery_id,
                selected_mcp_servers: Vec::new(),
                interactive_mode,
                action: PreparedIntakeAction::Enqueue {
                    task_id: task_id.map(ToString::to_string),
                },
                guard: None,
            });
        };

        let (parsed, guard) = match admitted_dispatch {
            ha_types::ChatIntakeDispatchKind::SlashCommand { kind, args, .. } => {
                return Ok(PreparedChatIntake {
                    agent,
                    session_id: eff_session_id,
                    text: text.to_string(),
                    images,
                    chosen_provider,
                    chosen_model,
                    delivery_event_id: normalized_delivery_id,
                    selected_mcp_servers: Vec::new(),
                    interactive_mode,
                    action: PreparedIntakeAction::SlashCommand { kind, args },
                    guard: None,
                });
            }
            ha_types::ChatIntakeDispatchKind::ResumeWaiting { waiting_task_id } => {
                guard.update_stage("routing", 0, Some(&waiting_task_id), None);
                return Ok(PreparedChatIntake {
                    agent,
                    session_id: eff_session_id,
                    text: text.to_string(),
                    images,
                    chosen_provider,
                    chosen_model,
                    delivery_event_id: normalized_delivery_id,
                    selected_mcp_servers: Vec::new(),
                    interactive_mode,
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
                    session_id: eff_session_id,
                    text: text.to_string(),
                    images,
                    chosen_provider,
                    chosen_model,
                    delivery_event_id: normalized_delivery_id,
                    selected_mcp_servers: Vec::new(),
                    interactive_mode,
                    action: PreparedIntakeAction::Enqueue { task_id },
                    guard: Some(guard),
                });
            }
            ha_types::ChatIntakeDispatchKind::SteerTask { task_id } => {
                guard.update_stage("routing", 0, Some(&task_id), None);
                (
                    IntakeParseResult {
                        decision: ExplicitIntakeDecision::RouteTask {
                            task_id,
                            action: "steer".into(),
                            directive: text.into(),
                        },
                        session_title: None,
                    },
                    guard,
                )
            }
            ha_types::ChatIntakeDispatchKind::DirectLocalDispatch { title } => {
                self.dispatch_or_classify_intake(
                    DeterministicIntakeFastpathInput {
                        agent: &agent,
                        has_session_binding: !eff_session_id.trim().is_empty(),
                        eff_session_id: &eff_session_id,
                        explicit_task_id: task_id,
                        text,
                        explicit_mode_is_steer: requested_mode_is_steer,
                        cutoff,
                        dispatch_title_override: Some(title),
                    },
                    &images,
                    interactive_mode,
                    chosen_provider.as_deref(),
                    chosen_model.as_deref(),
                    guard,
                )
                .await?
            }
            ha_types::ChatIntakeDispatchKind::ClassifyNewOrSteer => {
                self.dispatch_or_classify_intake(
                    DeterministicIntakeFastpathInput {
                        agent: &agent,
                        has_session_binding: !eff_session_id.trim().is_empty(),
                        eff_session_id: &eff_session_id,
                        explicit_task_id: task_id,
                        text,
                        explicit_mode_is_steer: requested_mode_is_steer,
                        cutoff,
                        dispatch_title_override: None,
                    },
                    &images,
                    interactive_mode,
                    chosen_provider.as_deref(),
                    chosen_model.as_deref(),
                    guard,
                )
                .await?
            }
        };

        let mut tasks_map = std::collections::HashMap::new();
        if let ExplicitIntakeDecision::RouteTask { ref task_id, .. } = parsed.decision {
            if let Some(t) = self.read_scheduler().tasks.get(task_id).cloned() {
                tasks_map.insert(task_id.clone(), t);
            } else if let Some(t) = self.get_task(task_id) {
                tasks_map.insert(task_id.clone(), Arc::new(t.snapshot));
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
                session_id: Some(eff_session_id.clone()),
                user_text: text.to_string(),
                images: images.clone(),
                chosen_provider: chosen_provider.clone(),
                chosen_model: chosen_model.clone(),
                delivery_event_id: normalized_delivery_id.clone(),
                interactive_mode,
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
            session_id: eff_session_id,
            text: text.to_string(),
            images,
            chosen_provider,
            chosen_model,
            delivery_event_id: normalized_delivery_id,
            selected_mcp_servers: Vec::new(),
            interactive_mode,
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
            session_id: eff_session_id,
            text,
            images,
            chosen_provider,
            chosen_model,
            delivery_event_id,
            selected_mcp_servers,
            interactive_mode,
            action,
            mut guard,
        } = prepared;
        let eff_agent = agent.canonical.as_str();
        match action {
            PreparedIntakeAction::Deduped(val)
            | PreparedIntakeAction::RequireIngressTransfer(val) => Ok(val),
            PreparedIntakeAction::SlashCommand { kind, args } => {
                let slash_rule =
                    ha_operators::intake_op::session_slash_command_rule_for_chat(kind);
                let (slash_kind, command) = (slash_rule.kind, slash_rule.command);
                self.execute_session_slash_command_in_session(
                    eff_agent,
                    &eff_session_id,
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
                            self.store.replay(&self.chat_path_for_session(Some(eff_agent), Some(&eff_session_id))),
                        )
                        .iter()
                        .any(|entry| {
                            entry.data.get("deliveryEventId").and_then(Value::as_str) == Some(id)
                        })
                    });
                if !already_projected {
                    if let Err(err) = self.append_chat_with_delivery_id_and_provider_in_session(
                        crate::projection::ChatAppendInSession {
                            role: "user",
                            content: &text,
                            agent_key: Some(eff_agent),
                            task_id: Some(&waiting_tid),
                            images: &images,
                            delivery_event_id: delivery_event_id.as_deref(),
                            provider_id: chosen_provider.as_deref(),
                            session_id: Some(&eff_session_id),
                        },
                    ) {
                        if let Some(g) = guard.take() {
                            g.fail(&err.to_string());
                        }
                        return Err(err);
                    }
                }
                if let Err(err) = self.merge_task_enabled_mcp_servers(&waiting_tid, &selected_mcp_servers) {
                    if let Some(g) = guard.take() {
                        g.fail(&err.to_string());
                    }
                    return Err(err);
                }
                if let Err(err) = self.sync_task_interactive_mode(&waiting_tid, interactive_mode) {
                    if let Some(g) = guard.take() {
                        g.fail(&err.to_string());
                    }
                    return Err(err);
                }
                let resume_snap = self.get_task(&waiting_tid).map(|t| t.snapshot);
                let resume_text = match resume_snap.as_ref().and_then(|s| {
                    let holder = s.agent_key.as_deref().unwrap_or(eff_agent);
                    self.resolve_selected_mcp_header(
                        s.workspace_cwd.as_deref(),
                        &selected_mcp_servers,
                        ha_types::ConsoleAgentRole::from_agent_key(holder),
                        s.policy_subagent_role(),
                        s.is_design_member(),
                        !s.write_scope.is_empty(),
                    )
                }) {
                    Some(hdr) => format!("{hdr}\n\n{text}"),
                    None => text.clone(),
                };
                match self
                    .resolve_task_approval_with_images_and_delivery_id(crate::escalation::ResolveApprovalInput {
                        task_id: &waiting_tid,
                        decision: "approve",
                        actor: "human",
                        note: Some(&resume_text),
                        images,
                        channel: ha_types::ApprovalChannel::Human,
                        delivery_event_id: delivery_event_id.as_deref(),
                        grant_write_scope: Vec::new(),
                        remember_for_project: false,
                    })
                    .await
                {
                    Ok(resolved) => {
                        let mut res = json!({
                            "sessionId": eff_session_id,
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
                match self.enqueue_user_prompt_with_session_and_mcp(crate::workspace::EnqueuePromptRequest {
                    agent_key: eff_agent,
                    session_id: Some(&eff_session_id),
                    text: &text,
                    images,
                    provider_id: chosen_provider.as_deref(),
                    task_id: task_id.as_deref(),
                    selected_mcp_servers,
                    interactive_mode,
                }) {
                    Ok(item) => {
                        let mut res = json!({
                            "sessionId": eff_session_id,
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
                if let Err(err) = self.append_chat_with_delivery_id_and_provider_in_session(
                    crate::projection::ChatAppendInSession {
                        role: "user",
                        content: &text,
                        agent_key: Some(&plan.eff_agent_key),
                        task_id: plan.user_chat_task_id.as_deref(),
                        images: &images,
                        delivery_event_id: delivery_event_id.as_deref(),
                        provider_id: chosen_provider.as_deref(),
                        session_id: Some(&eff_session_id),
                    },
                ) {
                    if let Some(g) = guard.take() {
                        g.fail(&err.to_string());
                    }
                    return Err(err);
                }

                if let Some(ref new_name) = plan.rename_own_project_to {
                    self.auto_rename_project_if_unlocked(&plan.own_project_id, new_name);
                }

                match plan.action {
                    IntakeSettlementAction::Answer {
                        answer,
                        auto_project_name,
                    } => {
                        if let Err(err) = self.append_chat_with_delivery_id_and_provider_in_session(
                            crate::projection::ChatAppendInSession {
                                role: "assistant",
                                content: &answer,
                                agent_key: Some(&plan.eff_agent_key),
                                task_id: None,
                                images: &[],
                                delivery_event_id: None,
                                provider_id: None,
                                session_id: Some(&eff_session_id),
                            },
                        ) {
                            if let Some(g) = guard.take() {
                                g.fail(&err.to_string());
                            }
                            return Err(err);
                        }
                        let mut res = json!({
                            "sessionId": eff_session_id,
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
                        mut task_input,
                    } => {
                        if !selected_mcp_servers.is_empty() {
                            task_input.enabled_mcp_servers = selected_mcp_servers.clone();
                            let target_ak = task_input.agent_key.as_deref().unwrap_or(&target_explicit_agent);
                            if let Some(hdr) = self.resolve_selected_mcp_header(
                                task_input.workspace_cwd.as_deref(),
                                &selected_mcp_servers,
                                ha_types::ConsoleAgentRole::from_agent_key(target_ak),
                                ha_types::policy_subagent_role_for(
                                    task_input.interactive_mode,
                                    task_input.subagent_role,
                                ),
                                false,
                                !task_input.write_scope.is_empty(),
                            ) {
                                task_input.directive = format!("{hdr}\n\n{}", task_input.directive);
                            }
                        }
                        if task_input.provider_id.is_none() {
                            task_input.provider_id = chosen_provider.clone();
                        }
                        if task_input.model_override.is_none() {
                            task_input.model_override = chosen_model.clone();
                        }
                        match self.execute_cross_project_dispatch_plan(
                            &plan.eff_agent_key,
                            &target_project_id,
                            &target_explicit_agent,
                            &forwarded_user_chat,
                            system_ack_chat,
                            task_input,
                        ) {
                        Ok(mut res) => {
                            if let Some(obj) = res.as_object_mut() {
                                obj.insert("sessionId".into(), Value::String(eff_session_id));
                            }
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
                    IntakeSettlementAction::RelayAskUser {
                        mut task_input,
                        ask_user_args,
                    } => {
                        if !selected_mcp_servers.is_empty() {
                            task_input.enabled_mcp_servers = selected_mcp_servers.clone();
                            let target_ak = task_input.agent_key.as_deref().unwrap_or(&plan.eff_agent_key);
                            if let Some(hdr) = self.resolve_selected_mcp_header(
                                task_input.workspace_cwd.as_deref(),
                                &selected_mcp_servers,
                                ha_types::ConsoleAgentRole::from_agent_key(target_ak),
                                ha_types::policy_subagent_role_for(
                                    task_input.interactive_mode,
                                    task_input.subagent_role,
                                ),
                                false,
                                !task_input.write_scope.is_empty(),
                            ) {
                                task_input.directive = format!("{hdr}\n\n{}", task_input.directive);
                            }
                        }
                        if task_input.provider_id.is_none() {
                            task_input.provider_id = chosen_provider.clone();
                        }
                        if task_input.model_override.is_none() {
                            task_input.model_override = chosen_model.clone();
                        }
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
                            if let Err(err) = self.append_chat_with_delivery_id_and_provider_in_session(
                                crate::projection::ChatAppendInSession {
                                    role: "assistant",
                                    content: &question,
                                    agent_key: Some(&plan.eff_agent_key),
                                    task_id: Some(&tid),
                                    images: &[],
                                    delivery_event_id: None,
                                    provider_id: None,
                                    session_id: Some(&eff_session_id),
                                },
                            ) {
                                if let Some(g) = guard.take() {
                                    g.fail(&err.to_string());
                                }
                                return Err(err);
                            }
                        }
                        let mut res = json!({
                            "sessionId": eff_session_id,
                            "decision": { "kind": "relay", "question": question },
                            "task": waiting
                        });
                        if let Some(g) = guard.take() {
                            g.complete(&mut res, Some(&tid));
                        }
                        Ok(res)
                    }
                    IntakeSettlementAction::DispatchLocal { mut task_input } => {
                        if !selected_mcp_servers.is_empty() {
                            task_input.enabled_mcp_servers = selected_mcp_servers.clone();
                            let target_ak = task_input.agent_key.as_deref().unwrap_or(&plan.eff_agent_key);
                            if let Some(hdr) = self.resolve_selected_mcp_header(
                                task_input.workspace_cwd.as_deref(),
                                &selected_mcp_servers,
                                ha_types::ConsoleAgentRole::from_agent_key(target_ak),
                                ha_types::policy_subagent_role_for(
                                    task_input.interactive_mode,
                                    task_input.subagent_role,
                                ),
                                false,
                                !task_input.write_scope.is_empty(),
                            ) {
                                task_input.directive = format!("{hdr}\n\n{}", task_input.directive);
                            }
                        }
                        if task_input.provider_id.is_none() {
                            task_input.provider_id = chosen_provider.clone();
                        }
                        if task_input.model_override.is_none() {
                            task_input.model_override = chosen_model.clone();
                        }
                        match self.create_task(task_input, true, CreateTrustLevel::Internal) {
                            Ok(created) => {
                                let tid = created.snapshot.task_id.clone();
                                // Reused main-session tasks do not persist `input.enabled_mcp_servers`
                                // on the ReuseExisting route; merge the explicit per-command MCP
                                // selection onto the reused task so its tool admission sees it.
                                if let Err(err) = self.merge_task_enabled_mcp_servers(&tid, &selected_mcp_servers)
                                {
                                    if let Some(g) = guard.take() {
                                        g.fail(&err.to_string());
                                    }
                                    return Err(err);
                                }
                                let mut res =
                                    json!({ "sessionId": eff_session_id, "decision": { "kind": "dispatch" }, "task": created });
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
                    IntakeSettlementAction::AmendExistingTask { task_id, directive } => {
                        if let Err(err) = self.merge_task_enabled_mcp_servers(&task_id, &selected_mcp_servers) {
                            if let Some(g) = guard.take() {
                                g.fail(&err.to_string());
                            }
                            return Err(err);
                        }
                        let amend_snap = self.get_task(&task_id).map(|t| t.snapshot);
                        let effective_directive = match amend_snap.as_ref().and_then(|s| {
                            let holder = s.agent_key.as_deref().unwrap_or(&plan.eff_agent_key);
                            self.resolve_selected_mcp_header(
                                s.workspace_cwd.as_deref(),
                                &selected_mcp_servers,
                                ha_types::ConsoleAgentRole::from_agent_key(holder),
                                s.policy_subagent_role(),
                                s.is_design_member(),
                                !s.write_scope.is_empty(),
                            )
                        }) {
                            Some(hdr) => format!("{hdr}\n\n{directive}"),
                            None => directive,
                        };
                        match self
                            .deliver_followup_input_with_delivery_id(
                                &task_id,
                                &effective_directive,
                                images,
                                delivery_event_id.as_deref(),
                            )
                            .await
                        {
                            Ok(delivered) => {
                                let patch_seq = delivered.snapshot.active_goal_patch_seq;
                                let mut res = json!({
                                    "sessionId": eff_session_id,
                                    "decision": {
                                        "kind": "followup",
                                        "taskId": task_id,
                                        "patchSeq": patch_seq
                                    },
                                    "task": delivered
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
                    IntakeSettlementAction::SteerExistingTask { task_id, directive } => {
                        if let Err(err) = self.merge_task_enabled_mcp_servers(&task_id, &selected_mcp_servers) {
                            if let Some(g) = guard.take() {
                                g.fail(&err.to_string());
                            }
                            return Err(err);
                        }
                        let steer_snap = self.get_task(&task_id).map(|t| t.snapshot);
                        let effective_directive = match steer_snap.as_ref().and_then(|s| {
                            let holder = s.agent_key.as_deref().unwrap_or(&plan.eff_agent_key);
                            self.resolve_selected_mcp_header(
                                s.workspace_cwd.as_deref(),
                                &selected_mcp_servers,
                                ha_types::ConsoleAgentRole::from_agent_key(holder),
                                s.policy_subagent_role(),
                                s.is_design_member(),
                                !s.write_scope.is_empty(),
                            )
                        }) {
                            Some(hdr) => format!("{hdr}\n\n{directive}"),
                            None => directive,
                        };
                        match self
                            .steer_task_with_delivery_id(
                                &task_id,
                                &effective_directive,
                                images,
                                delivery_event_id.as_deref(),
                            )
                            .await
                        {
                            Ok(steered) => {
                                let mut res = json!({
                                    "sessionId": eff_session_id,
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
    pub fn build_intake_context_reference_with_cutoff_in_session(
        &self,
        agent_key: &str,
        session_id: Option<&str>,
        cutoff: Option<(u64, &str)>,
    ) -> String {
        let eff_sid = ha_types::normalize_session_id(session_id);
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
            Some((cutoff_seq, _)) => self.read_chat_history_before_seq_for_session(
                Some(agent_key),
                Some(&eff_sid),
                cutoff_seq,
            ),
            None => self.read_chat_history_for_session(Some(agent_key), Some(&eff_sid)),
        };
        let session_boundary_ts = cutoff
            .is_none()
            .then(|| self.latest_session_boundary_ts_for_session(Some(agent_key), Some(&eff_sid)))
            .flatten();
        let all_tasks: Vec<TaskSnapshot> = self
            .list_tasks(if vis.can_see_foreign_projects {
                None
            } else {
                Some(own_proj)
            })
            .into_iter()
            .map(|t| t.snapshot)
            .filter(|t| {
                t.agent_key.as_deref() != Some(agent_key)
                    || ha_types::normalize_session_id(t.session_id.as_deref()) == eff_sid
            })
            .collect();

        let mut context = build_intake_context_reference_pure(
            agent_key,
            &ws_facts,
            &chat_entries,
            &all_tasks,
            cutoff.map(|(_, ts)| ts),
            session_boundary_ts.as_deref(),
        );
        context.push_str(&crate::session_task_tags::format_session_task_tags_block(
            agent_key,
            &eff_sid,
            &all_tasks,
        ));
        context
    }

    async fn run_real_intake_with_cutoff_in_session(
        &self,
        run: RealIntakeRun<'_>,
    ) -> Result<IntakeParseResult, KernelError> {
        let RealIntakeRun {
            agent_key,
            session_id,
            text,
            images,
            cutoff,
            guard,
            interactive_mode,
            explicit_provider_id,
            explicit_model_override,
        } = run;
        let eff_sid = ha_types::normalize_session_id(Some(session_id));
        let mut static_sys = build_intake_system_prompt(agent_key);
        static_sys.push_str(crate::session_task_tags::INTAKE_PARALLEL_TAG_GUIDANCE);
        let dynamic_ref = self.build_intake_context_reference_with_cutoff_in_session(
            agent_key,
            Some(&eff_sid),
            cutoff,
        );
        let (mut live_endpoint, mut live_provider_id, mut live_key_id) = crate::provider_router::resolve_live_intake_endpoint_for_mode_via_chip(
            self,
            agent_key,
            interactive_mode,
            explicit_provider_id,
            explicit_model_override,
        )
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
        let intake_session_id = Some(format!("ha-intake-{agent_key}-{eff_sid}"));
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
                const MAX_INTAKE_FIRST_RESPONSE_TIMEOUT_MS: u64 = 15_000;
                let bounded_intake_base_ms = if live_endpoint.first_response_timeout_ms == 0 {
                    MAX_INTAKE_FIRST_RESPONSE_TIMEOUT_MS
                } else {
                    live_endpoint
                        .first_response_timeout_ms
                        .min(MAX_INTAKE_FIRST_RESPONSE_TIMEOUT_MS)
                };
                let mut attempt_endpoint = live_endpoint.clone();
                attempt_endpoint.first_response_timeout_ms =
                    effective_intake_first_response_timeout_ms(
                        bounded_intake_base_ms,
                        timeout_streak,
                    )
                    .min(MAX_INTAKE_FIRST_RESPONSE_TIMEOUT_MS);
                let req = ModelRequest {
                    endpoint: attempt_endpoint,
                    messages: intake_messages.clone(),
                    tools: Vec::new(),
                    stream: true,
                    cache_key: intake_cache_key.clone(),
                    session_id: intake_session_id.clone(),
                    conversation_id: None,
                };
                let Some(congestion_permit) = self
                    .acquire_provider_congestion_permit(&live_provider_id, agent_key, intake_abort_rx)
                    .await
                else {
                    if let Err(err) = turn.transition(TurnOp::Abort) {
                        eprintln!("[ha-runtime][intake] turn transition Abort failed: {err}");
                    }
                    break Err(RetryError {
                        code: "task.aborted".into(),
                        message: "用户已停止接入处理".into(),
                        retryable: false,
                    });
                };
                let t0 = std::time::Instant::now();
                    let call_res = self
                        .invoke_model_single_turn_cancellable(crate::SingleTurnCancellableInput {
                            req: &req,
                            provider_id: &live_provider_id,
                            purpose: "intake",
                            bypass_startup_gate: true,
                            budget_stage: None,
                            record_health: false,
                            retry_budget: None,
                            abort_rx: Some(intake_abort_rx),
                            on_text_delta: &mut |_| {},
                        })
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
                    let plan = turn.error_plan_with_tunables(error_kind, err.retryable, false, aborted_now, 1, 1);
                    let fb_candidate = if plan.needs_backup() {
                        crate::provider_router::resolve_next_healthy_intake_fallback_via_chip(self, 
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
                        Decision::Failover { delay_secs } => {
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
                            if delay_secs > 0 {
                                let delay_ms = self.record_provider_congestion_retry_feedback(
                                    &failed_provider_id,
                                    error_kind,
                                    attempt,
                                    delay_secs.saturating_mul(1_000),
                                    agent_key,
                                );
                                let aborted_during_sleep = tokio::select! {
                                    biased;
                                    _ = intake_abort_rx.wait_for(|v| *v) => true,
                                    _ = tokio::time::sleep(std::time::Duration::from_millis(delay_ms)) => false,
                                };
                                if aborted_during_sleep {
                                    if let Err(err) = turn.transition(TurnOp::Abort) {
                                        eprintln!("[ha-runtime][intake] turn transition Abort failed: {err}");
                                    }
                                    break Err(RetryError {
                                        code: "task.aborted".into(),
                                        message: "用户已停止接入处理".into(),
                                        retryable: false,
                                    });
                                }
                            }
                        }
                        Decision::Retry => {
                            let retry_plan = ha_operators::subjects::s6_escalation_intake::plan_intake_retry(
                                &err.code,
                                timeout_streak,
                            );
                            timeout_streak = retry_plan.timeout_streak;
                            let attempt = turn.retry_budget.used();
                            if let Some(g) = guard {
                                g.update_stage("retrying", attempt as u32, None, Some(&err.message));
                            }
                            let delay_ms = self.record_provider_congestion_retry_feedback(
                                &live_provider_id,
                                error_kind,
                                attempt,
                                retry_plan.base_delay_ms,
                                agent_key,
                            ).min(1_000);
                            let aborted_during_sleep = tokio::select! {
                                biased;
                                _ = intake_abort_rx.wait_for(|v| *v) => true,
                                _ = tokio::time::sleep(std::time::Duration::from_millis(delay_ms)) => false,
                            };
                            if aborted_during_sleep {
                                if let Err(err) = turn.transition(TurnOp::Abort) {
                                    eprintln!("[ha-runtime][intake] turn transition Abort failed: {err}");
                                }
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
            let mut tasks_for_repair = std::collections::HashMap::new();
            if let ExplicitIntakeDecision::RouteTask { ref task_id, .. } = parsed.decision {
                if let Some(t) = self.read_scheduler().tasks.get(task_id).cloned() {
                    tasks_for_repair.insert(task_id.clone(), t);
                } else if let Some(t) = self.get_task(task_id) {
                    tasks_for_repair.insert(task_id.clone(), Arc::new(t.snapshot));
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
                conversation_id: None,
            };
            let rep_res = self
                .invoke_model_single_turn_with_options(crate::SingleTurnOptionsInput {
                    req: &req,
                    provider_id: &live_provider_id,
                    purpose: "intake_repair",
                    bypass_startup_gate: true,
                    budget_stage: None,
                    record_health: true,
                    retry_budget: None,
                    on_text_delta: &mut |_| {},
                })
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

struct DeterministicIntakeFastpathInput<'a> {
    agent: &'a ha_types::CanonicalAgentKey,
    has_session_binding: bool,
    eff_session_id: &'a str,
    explicit_task_id: Option<&'a str>,
    text: &'a str,
    explicit_mode_is_steer: bool,
    cutoff: Option<(u64, &'a str)>,
    dispatch_title_override: Option<String>,
}

struct IntakeFastpathFallbackInput<'a> {
    agent: &'a ha_types::CanonicalAgentKey,
    has_session_binding: bool,
    eff_session_id: &'a str,
    explicit_task_id: Option<&'a str>,
    text: &'a str,
    images: &'a [ImageAttachment],
    explicit_mode_is_steer: bool,
    cutoff: Option<(u64, &'a str)>,
    dispatch_title_override: Option<String>,
    guard: &'a ActiveIntakeGuard,
    interactive_mode: Option<ha_types::InteractiveMode>,
    chosen_provider: Option<&'a str>,
    chosen_model: Option<&'a str>,
}

impl KernelRuntime {
    fn tag_route_result_if_mentioned(
        &self,
        agent: &ha_types::CanonicalAgentKey,
        eff_session_id: &str,
        text: &str,
        explicit_mode_is_steer: bool,
    ) -> Option<IntakeParseResult> {
        let target_slot = ha_types::effective_session_slot_key(
            agent.canonical.as_str(),
            Some(eff_session_id),
        );
        let st = self.read_scheduler();
        let candidates: Vec<(String, Vec<String>)> = st
            .tasks
            .values()
            .filter(|t| {
                !t.archived
                    && t.subagent_role.is_none()
                    && t.parent_task_id.is_none()
                    && t.stage != Some(ha_types::TaskStage::Closed)
                    && t.status.is_live()
                    && ha_types::task_projection_core::effective_runtime_session_slot(t.as_ref())
                        == target_slot
                    && intake_op::can_steer(agent, t.as_ref())
            })
            .map(|t| {
                (
                    t.task_id.clone(),
                    crate::session_task_tags::task_active_goal_tags(t.as_ref()),
                )
            })
            .collect();
        let matched = crate::session_task_tags::mentioned_tag_task_ids(text, &candidates);
        if matched.len() != 1 {
            return None;
        }
        Some(IntakeParseResult {
            decision: ExplicitIntakeDecision::RouteTask {
                task_id: matched.into_iter().next().unwrap_or_default(),
                action: if explicit_mode_is_steer {
                    "steer".to_string()
                } else {
                    "amend".to_string()
                },
                directive: text.to_string(),
            },
            session_title: None,
        })
    }

    fn resolve_deterministic_intake_fastpath(
        &self,
        input: DeterministicIntakeFastpathInput<'_>,
    ) -> Result<Option<IntakeParseResult>, KernelError> {
        let DeterministicIntakeFastpathInput {
            agent,
            has_session_binding,
            eff_session_id,
            explicit_task_id,
            text,
            explicit_mode_is_steer,
            cutoff,
            dispatch_title_override,
        } = input;
        let target_slot = ha_types::effective_session_slot_key(
            agent.canonical.as_str(),
            Some(eff_session_id),
        );
        let cutoff_dt =
            cutoff.and_then(|(_, ts)| chrono::DateTime::parse_from_rfc3339(ts).ok());
        let st = self.read_scheduler();
        let before_cutoff = |t: &TaskSnapshot| match (cutoff, cutoff_dt) {
            (None, _) => true,
            (Some((_, c_ts)), Some(c_dt)) => chrono::DateTime::parse_from_rfc3339(&t.created_at)
                .ok()
                .map(|t_dt| t_dt < c_dt)
                .unwrap_or_else(|| t.created_at.as_str() < c_ts),
            (Some((_, c_ts)), None) => t.created_at.as_str() < c_ts,
        };
        let is_live_steerable_root = |t: &TaskSnapshot| {
            !t.archived
                && t.subagent_role.is_none()
                && t.stage != Some(ha_types::TaskStage::Closed)
                && t.status.is_live()
                && intake_op::can_steer(agent, t)
                && before_cutoff(t)
        };
        let explicit_bound_tid = explicit_task_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .filter(|tid| {
                st.tasks
                    .get(*tid)
                    .is_some_and(|t| is_live_steerable_root(t.as_ref()))
            })
            .map(ToString::to_string);
        let mut active_slot_root_ids: Vec<String> = st
            .tasks
            .values()
            .filter(|t| {
                ha_types::task_projection_core::effective_runtime_session_slot(t) == target_slot
                    && is_live_steerable_root(t.as_ref())
            })
            .map(|t| t.task_id.clone())
            .collect();
        active_slot_root_ids.sort();
        let tag_candidates: Vec<(String, Vec<String>)> = active_slot_root_ids
            .iter()
            .filter_map(|tid| {
                st.tasks.get(tid).map(|task| {
                    (
                        tid.clone(),
                        crate::session_task_tags::task_active_goal_tags(task.as_ref()),
                    )
                })
            })
            .collect();
        let mentioned_tag_tids =
            crate::session_task_tags::mentioned_tag_task_ids(text, &tag_candidates);
        if mentioned_tag_tids.len() > 1 {
            return Ok(None);
        }
        if let Some(tag_tid) = mentioned_tag_tids.into_iter().next() {
            return Ok(Some(IntakeParseResult {
                decision: ExplicitIntakeDecision::RouteTask {
                    task_id: tag_tid,
                    action: if explicit_mode_is_steer {
                        "steer".to_string()
                    } else {
                        "amend".to_string()
                    },
                    directive: text.to_string(),
                },
                session_title: None,
            }));
        }
        let is_global_ceo_routing = ha_operators::fsm::lookup_scope_visibility(
            ha_types::ConsoleAgentRole::from_agent_key(agent.canonical.as_str()),
        )
        .can_route_cross_project;
        let decision = evaluate_deterministic_intake_fastpath(DeterministicIntakeFastPathFacts {
            has_bound_steerable_task: explicit_bound_tid.is_some(),
            competing_active_root_tasks: active_slot_root_ids.len(),
            has_session_binding,
            is_global_ceo_routing,
            explicit_mode_is_steer,
        })
        .map_err(KernelError::Invalid)?;
        // A single active root task without an explicit binding must still be classified by the
        // intake LLM: a genuinely separate user requirement should dispatch a new tagged
        // parallel task, while a supplement/follow-up routes back to the existing task.
        if matches!(
            decision,
            DeterministicIntakeFastPathDecision::RouteBoundRootTaskAmend
        ) && explicit_bound_tid.is_none()
            && active_slot_root_ids.len() == 1
            && !explicit_mode_is_steer
        {
            return Ok(None);
        }
        let resolved_tid = explicit_bound_tid.or_else(|| {
            (active_slot_root_ids.len() == 1).then(|| active_slot_root_ids.remove(0))
        });
        match decision {
            DeterministicIntakeFastPathDecision::RouteBoundRootTaskSteer => Ok(resolved_tid.map(
                |task_id| IntakeParseResult {
                    decision: ExplicitIntakeDecision::RouteTask {
                        task_id,
                        action: "steer".to_string(),
                        directive: text.to_string(),
                    },
                    session_title: None,
                },
            )),
            DeterministicIntakeFastPathDecision::RouteBoundRootTaskAmend => Ok(resolved_tid.map(
                |task_id| IntakeParseResult {
                    decision: ExplicitIntakeDecision::RouteTask {
                        task_id,
                        action: "amend".to_string(),
                        directive: text.to_string(),
                    },
                    session_title: None,
                },
            )),
            DeterministicIntakeFastPathDecision::DispatchIdleSession => {
                Ok(Some(IntakeParseResult {
                    decision: ExplicitIntakeDecision::Dispatch {
                        title: dispatch_title_override
                            .unwrap_or_else(|| ha_types::PENDING_REQUIREMENT_TITLE.to_string()),
                        directive: text.to_string(),
                        target_agent_key: None,
                    },
                    session_title: None,
                }))
            }
            DeterministicIntakeFastPathDecision::FallbackLlmClassify => Ok(None),
        }
    }

    async fn dispatch_or_classify_intake(
        &self,
        fastpath_args: DeterministicIntakeFastpathInput<'_>,
        images: &[ImageAttachment],
        interactive_mode: Option<ha_types::InteractiveMode>,
        chosen_provider: Option<&str>,
        chosen_model: Option<&str>,
        guard: ActiveIntakeGuard,
    ) -> Result<(IntakeParseResult, ActiveIntakeGuard), KernelError> {
        guard.update_stage("routing", 0, None, None);
        if self.config.provider_mode == "fake" {
            if let Some(tag_routed) = self.tag_route_result_if_mentioned(
                fastpath_args.agent,
                fastpath_args.eff_session_id,
                fastpath_args.text,
                fastpath_args.explicit_mode_is_steer,
            ) {
                return Ok((tag_routed, guard));
            }
            let parsed = match fastpath_args.dispatch_title_override {
                Some(title) => IntakeParseResult {
                    decision: ExplicitIntakeDecision::Dispatch {
                        title,
                        directive: fastpath_args.text.into(),
                        target_agent_key: None,
                    },
                    session_title: None,
                },
                None => evaluate_fake_intake_parse_result(fastpath_args.text),
            };
            return Ok((parsed, guard));
        }
        match self
            .resolve_intake_fastpath_or_fallback(IntakeFastpathFallbackInput {
                agent: fastpath_args.agent,
                has_session_binding: fastpath_args.has_session_binding,
                eff_session_id: fastpath_args.eff_session_id,
                explicit_task_id: fastpath_args.explicit_task_id,
                text: fastpath_args.text,
                images,
                explicit_mode_is_steer: fastpath_args.explicit_mode_is_steer,
                cutoff: fastpath_args.cutoff,
                dispatch_title_override: fastpath_args.dispatch_title_override,
                guard: &guard,
                interactive_mode,
                chosen_provider,
                chosen_model,
            })
            .await
        {
            Ok(res) => Ok((res, guard)),
            Err(err) => {
                guard.fail(&err.to_string());
                Err(err)
            }
        }
    }

    fn resolve_intake_upstream_degraded_fallback(
        &self,
        agent: &ha_types::CanonicalAgentKey,
        eff_session_id: &str,
        explicit_task_id: Option<&str>,
        text: &str,
        explicit_mode_is_steer: bool,
        cutoff: Option<(u64, &str)>,
        dispatch_title_override: Option<String>,
    ) -> IntakeParseResult {
        let target_slot = ha_types::effective_session_slot_key(
            agent.canonical.as_str(),
            Some(eff_session_id),
        );
        let cutoff_dt =
            cutoff.and_then(|(_, ts)| chrono::DateTime::parse_from_rfc3339(ts).ok());
        let st = self.read_scheduler();
        let before_cutoff = |t: &TaskSnapshot| match (cutoff, cutoff_dt) {
            (None, _) => true,
            (Some((_, c_ts)), Some(c_dt)) => chrono::DateTime::parse_from_rfc3339(&t.created_at)
                .ok()
                .map(|t_dt| t_dt < c_dt)
                .unwrap_or_else(|| t.created_at.as_str() < c_ts),
            (Some((_, c_ts)), None) => t.created_at.as_str() < c_ts,
        };
        let is_live_steerable_root = |t: &TaskSnapshot| {
            !t.archived
                && t.subagent_role.is_none()
                && t.stage != Some(ha_types::TaskStage::Closed)
                && t.status.is_live()
                && intake_op::can_steer(agent, t)
                && before_cutoff(t)
        };
        let explicit_bound_tid = explicit_task_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .filter(|tid| {
                st.tasks
                    .get(*tid)
                    .is_some_and(|t| is_live_steerable_root(t.as_ref()))
            })
            .map(ToString::to_string);
        let best_tid = explicit_bound_tid.or_else(|| {
            st.tasks
                .values()
                .filter(|t| {
                    ha_types::task_projection_core::effective_runtime_session_slot(t) == target_slot
                        && is_live_steerable_root(t.as_ref())
                })
                .max_by(|a, b| {
                    a.updated_at
                        .cmp(&b.updated_at)
                        .then_with(|| a.task_id.cmp(&b.task_id))
                })
                .map(|t| t.task_id.clone())
        });
        let decision = match best_tid {
            Some(task_id) => ExplicitIntakeDecision::RouteTask {
                task_id,
                action: if explicit_mode_is_steer {
                    "steer".to_string()
                } else {
                    "amend".to_string()
                },
                directive: text.to_string(),
            },
            None => ExplicitIntakeDecision::Dispatch {
                title: dispatch_title_override
                    .unwrap_or_else(|| ha_types::PENDING_REQUIREMENT_TITLE.to_string()),
                directive: text.to_string(),
                target_agent_key: None,
            },
        };
        IntakeParseResult {
            decision,
            session_title: None,
        }
    }

    async fn resolve_intake_fastpath_or_fallback(
        &self,
        input: IntakeFastpathFallbackInput<'_>,
    ) -> Result<IntakeParseResult, KernelError> {
        let IntakeFastpathFallbackInput {
            agent,
            has_session_binding,
            eff_session_id,
            explicit_task_id,
            text,
            images,
            explicit_mode_is_steer,
            cutoff,
            dispatch_title_override,
            guard,
            interactive_mode,
            chosen_provider,
            chosen_model,
        } = input;
        let fallback_title = dispatch_title_override.clone();
        let fastpath = self.resolve_deterministic_intake_fastpath(
            DeterministicIntakeFastpathInput {
                agent,
                has_session_binding,
                eff_session_id,
                explicit_task_id,
                text,
                explicit_mode_is_steer,
                cutoff,
                dispatch_title_override,
            },
        )?;
        match fastpath {
            Some(direct) => Ok(direct),
            None => {
                let upstream_err_msg = KernelError::from(IntakeFailure::Upstream).to_string();
                match self
                    .run_real_intake_with_cutoff_in_session(RealIntakeRun {
                        agent_key: agent.canonical.as_str(),
                        session_id: eff_session_id,
                        text,
                        images,
                        cutoff,
                        guard: Some(guard),
                        interactive_mode,
                        explicit_provider_id: chosen_provider,
                        explicit_model_override: chosen_model,
                    })
                    .await
                {
                    Ok(parsed) => Ok(parsed),
                    Err(err) if err.to_string() == upstream_err_msg => {
                        eprintln!(
                            "[ha-runtime][intake] LLM intake router degraded for {} (session={}): falling back deterministically",
                            agent.canonical,
                            eff_session_id
                        );
                        Ok(self.resolve_intake_upstream_degraded_fallback(
                            agent,
                            eff_session_id,
                            explicit_task_id,
                            text,
                            explicit_mode_is_steer,
                            cutoff,
                            fallback_title,
                        ))
                    }
                    Err(err) => Err(err),
                }
            }
        }
    }

    fn admit_chat_intake_preemption(&self, agent_key: &str) -> ha_types::ChatPreemptionDisposition {
        let st = self.read_scheduler();
        ha_operators::subjects::s6_escalation_intake::evaluate_chat_preemption_for_agent_iter(
            agent_key,
            st.active.iter().filter_map(|aid| st.tasks.get(aid).map(|v| v.as_ref())),
        )
    }

    fn admit_chat_intake_route_in_session(
        &self,
        input: AdmitChatIntakeRouteInput<'_>,
    ) -> Result<ha_types::AdmittedChatIntakeRoute, ha_types::KernelError> {
        let AdmitChatIntakeRouteInput {
            text,
            agent_key,
            session_id,
            task_id,
            provider_id,
            mode,
            delivery_event_id,
            is_replay_cutoff,
            allow_slash_commands,
            interactive_mode,
        } = input;
        use pipeline_runtime::ontology::CompositeChip;

        let parsed_agent = ha_operators::intake_op::chat_agent(
            agent_key.unwrap_or(ha_types::DEFAULT_CEO_AGENT_KEY),
        )
        .ok();
        let norm_sid = session_id.map(|s| ha_types::normalize_session_id(Some(s)));
        let target_task = task_id.and_then(|id| self.get_task(id)).map(|t| t.snapshot);
        let target_task_belongs_to_agent_project = match (&target_task, &parsed_agent) {
            (Some(t), Some(a)) => self.task_belongs_to_project(t, &a.project_id),
            _ => false,
        };
        let (active_tasks, target_isolated_direct_session_owner): (
            Vec<ha_types::TaskSnapshot>,
            Option<String>,
        ) = {
            let st = self.read_scheduler();
            let active = st
                .active
                .iter()
                .filter_map(|aid| st.tasks.get(aid).map(|v| v.as_ref().clone()))
                .collect();
            let tm_owner = target_task
                .as_ref()
                .and_then(|t| Self::resolve_isolated_direct_session_owner_in_state(&st, t));
            (active, tm_owner)
        };
        let agent_live_tasks = match parsed_agent.as_ref() {
            Some(a) if !is_replay_cutoff && task_id.is_none() => self
                .list_tasks_for_agent(Some(a.canonical.as_str()))
                .into_iter()
                .map(|t| t.snapshot)
                .filter(|t| {
                    norm_sid.as_deref().is_none_or(|sid| {
                        ha_types::normalize_session_id(t.session_id.as_deref()) == sid
                    })
                })
                .collect(),
            _ => Vec::new(),
        };
        let effective_mode = ha_operators::intake_op::resolve_effective_chat_mode(
            mode,
            is_replay_cutoff,
            self.config.provider_mode == "fake",
            self.busy_input_mode(),
        );
        let ctx = ha_types::ChatIntakeContext {
            session_id: norm_sid,
            target_task,
            target_task_id: task_id.map(ToString::to_string),
            target_task_belongs_to_agent_project,
            target_isolated_direct_session_owner,
            active_tasks,
            agent_live_tasks,
            is_fake_provider: self.config.provider_mode == "fake",
            mode: effective_mode,
            interactive_mode,
            is_replay_cutoff,
            disable_slash_commands: !allow_slash_commands,
        };
        let res = ha_operators::subjects::s6_escalation_intake::s6_chat_intake_route()
            .run(
                &ctx,
                ha_types::ChatIntakeRouteRequest {
                    text,
                    raw_agent_key: agent_key,
                    provider_id,
                    delivery_event_id,
                },
            )
            .map_err(ha_types::KernelError::Invalid);
        res
    }
}
