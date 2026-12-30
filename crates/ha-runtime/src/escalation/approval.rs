use std::sync::Arc;
use super::*;
use ha_operators::subjects::s6_escalation_intake::{
    s6_approval_resolution_plan, AdmittedApprovalResolutionPlan, ApprovalExecutorHandoffPlan,
    ApprovalResolutionRequest, ApprovalResolutionRequestBody,
    DEFAULT_S6_APPROVAL_RESOLUTION_POLICY_TABLE,
};
use ha_types::{ApprovalChannel, ApprovalOutcome};
use pipeline_runtime::ontology::CompositeChip;
use pipeline_runtime::operators::parse_gate;

/// A resolved approval plus the authoritative outcome that produced it.
///
/// Callers that report the decision back (tool receipts, HTTP, UI) read `outcome` instead of
/// inferring success from a task snapshot, so "approved" can never be reported for a refusal.
pub struct ApprovalResolution {
    pub task: ProjectedTask,
    pub outcome: ApprovalOutcome,
}

struct TaskJournalInputPayload<'a> {
    text: &'a str,
    source: &'a str,
    raw_user_text: Option<&'a str>,
    images: &'a [ImageAttachment],
    use_directive_field: bool,
    delivery_event_id: Option<&'a str>,
}

/// Inputs for resolving a pending task approval with images and delivery id.
pub(crate) struct ResolveApprovalInput<'a> {
    pub task_id: &'a str,
    pub decision: &'a str,
    pub actor: &'a str,
    pub note: Option<&'a str>,
    pub images: Vec<ImageAttachment>,
    pub channel: ApprovalChannel,
    pub delivery_event_id: Option<&'a str>,
    pub grant_write_scope: Vec<String>,
    pub remember_for_project: bool,
}

impl KernelRuntime {
    /// Resolve a pending approval or escalation and return the structured decision outcome:
    /// - `approve`: grant permission / feedback and resume execution on the same taskId.
    /// - `reject`: mark task as `failed` and close it (`stage = closed`), releasing any lease.
    /// - `escalate`: bump `current_approver` to the next layer in `escalation_chain` (up to `human`).
    pub async fn resolve_task_approval_decision(
        self: &Arc<Self>,
        task_id: &str,
        decision: &str,
        actor: &str,
        note: Option<&str>,
        channel: ApprovalChannel,
    ) -> Result<ApprovalResolution, KernelError> {
        self.resolve_task_approval_decision_with_scope(
            task_id,
            decision,
            actor,
            note,
            Vec::new(),
            channel,
        )
        .await
    }

    pub async fn resolve_task_approval_decision_with_scope(
        self: &Arc<Self>,
        task_id: &str,
        decision: &str,
        actor: &str,
        note: Option<&str>,
        grant_write_scope: Vec<String>,
        channel: ApprovalChannel,
    ) -> Result<ApprovalResolution, KernelError> {
        self.resolve_task_approval_decision_with_scope_and_remember(
            task_id,
            decision,
            actor,
            note,
            grant_write_scope,
            false,
            channel,
        )
        .await
    }

    pub async fn resolve_task_approval_decision_with_scope_and_remember(
        self: &Arc<Self>,
        task_id: &str,
        decision: &str,
        actor: &str,
        note: Option<&str>,
        grant_write_scope: Vec<String>,
        remember_for_project: bool,
        channel: ApprovalChannel,
    ) -> Result<ApprovalResolution, KernelError> {
        self.resolve_task_approval_with_images_and_delivery_id(ResolveApprovalInput {
            task_id,
            decision,
            actor,
            note,
            images: Vec::new(),
            channel,
            delivery_event_id: None,
            grant_write_scope,
            remember_for_project,
        })
        .await
    }

    fn build_task_input_fields(
        text: &str,
        source: &str,
        raw_user_text: Option<&str>,
        images: &[ImageAttachment],
        use_directive_field: bool,
        delivery_event_id: Option<&str>,
    ) -> Result<(BTreeMap<String, Value>, bool), KernelError> {
        let spec = ha_operators::fsm::classify_task_input_source(
            Some(source),
            source == "steer",
            source == "answer",
        )?;
        let text_key = if use_directive_field { "directive" } else { "text" };
        let mut fields = BTreeMap::from([
            (text_key.into(), json!(text)),
            ("source".into(), json!(spec.source)),
            ("isHumanOrigin".into(), json!(spec.is_human_origin)),
        ]);
        if let Some(id) = delivery_event_id {
            fields.insert("deliveryEventId".into(), json!(id));
        }
        if spec.source == "steer" {
            fields.insert("isSteer".into(), json!(true));
        } else if spec.source == "answer" {
            fields.insert("isAnswer".into(), json!(true));
        }
        if let Some(raw) = parse_gate::first_non_empty(&[raw_user_text.as_deref()]) {
            fields.insert("rawUserText".into(), Value::String(raw.to_string()));
        }
        if !images.is_empty() {
            if let Ok(v) = serde_json::to_value(images) {
                fields.insert("images".into(), v);
            }
        }
        Ok((fields, spec.mirror_to_chat))
    }

    fn append_task_input_in_journal(
        &self,
        journal: &dyn ha_types::JournalSink,
        task_id: &str,
        snap: &TaskSnapshot,
        payload: TaskJournalInputPayload<'_>,
    ) -> Result<Option<(ha_types::JournalEntry, bool)>, KernelError> {
        let TaskJournalInputPayload {
            text,
            source,
            raw_user_text,
            images,
            use_directive_field,
            delivery_event_id,
        } = payload;
        let jpath = journal.journal_path(task_id);
        let clean_ev = parse_gate::first_non_empty(&[delivery_event_id.as_deref()]);
        if let Some(ev_id) = clean_ev {
            let already_consumed = snap.consumed_delivery_ids.iter().any(|x| x == ev_id);
            let already_persisted = self.store.replay(&jpath).iter().any(|entry| {
                entry.kind == "task.input"
                    && entry.data.get("deliveryEventId").and_then(Value::as_str) == Some(ev_id)
            });
            if already_consumed || already_persisted {
                return Ok(None);
            }
        }
        let (fields, mirror_to_chat) = Self::build_task_input_fields(
            text,
            source,
            raw_user_text,
            images,
            use_directive_field,
            clean_ev,
        )?;
        let entry = journal.append(&jpath, "task.input", fields)?;
        Ok(Some((entry, mirror_to_chat)))
    }

    fn apply_approval_executor_handoff(
        journal: &dyn ha_types::JournalSink,
        task_id: &str,
        expected_epoch: u64,
        handoff: Option<&ApprovalExecutorHandoffPlan>,
    ) -> Result<Option<TaskSnapshot>, KernelError> {
        let Some(h) = handoff else {
            return Ok(None);
        };
        let cur_epoch = journal
            .rebuild_task_snapshot(task_id)
            .map(|s| s.owner_epoch)
            .unwrap_or(expected_epoch);
        if cur_epoch != expected_epoch {
            return Err(KernelError::CasConflict {
                task_id: task_id.to_string(),
                expected: expected_epoch,
                actual: cur_epoch,
            });
        }
        let handoff_snap = ha_operators::task_ops::task_handoff_op(
            journal,
            task_id,
            &h.from_owner,
            &h.to_executor,
            cur_epoch,
            ha_types::TaskStage::Executing,
            Some(h.reason),
            Some(&h.note),
        )?;
        Ok(Some(handoff_snap))
    }

    pub(crate) async fn resolve_task_approval_with_images_and_delivery_id(
        self: &Arc<Self>,
        input: ResolveApprovalInput<'_>,
    ) -> Result<ApprovalResolution, KernelError> {
        let ResolveApprovalInput {
            task_id,
            decision,
            actor,
            note,
            images,
            channel,
            delivery_event_id,
            grant_write_scope,
            remember_for_project,
        } = input;
        struct EscalateChainEffect {
            snap: TaskSnapshot,
            rebuilt: Option<TaskSnapshot>,
            next_approval: ha_types::PendingApproval,
            reason: String,
            actor_label: String,
            requires_human: bool,
            wake_internal_approver: bool,
        }
        struct RejectPermissionResumeEffect {
            snap: TaskSnapshot,
            input_entry: Option<(ha_types::JournalEntry, bool)>,
            deny_note: String,
        }
        struct RejectAndCloseTaskEffect {
            snap: TaskSnapshot,
            closed: TaskSnapshot,
            reject_reason: String,
        }
        struct ApproveExecutionEffect {
            snap: TaskSnapshot,
            rebuilt: Option<TaskSnapshot>,
            input_entry: Option<(ha_types::JournalEntry, bool)>,
            approve_note: String,
            human_raw_note: Option<String>,
            granted_outside_path: Option<String>,
            updated_write_scope: Option<Vec<String>>,
            auto_completed_closed: Option<TaskSnapshot>,
        }
        enum JournalCommitEffect {
            EscalateChain(Box<EscalateChainEffect>),
            RejectPermissionResume(Box<RejectPermissionResumeEffect>),
            RejectAndCloseTask(Box<RejectAndCloseTaskEffect>),
            RefuseAgentCapabilityHandoverToHuman {
                capability: ha_types::BlockedCapability,
            },
            ApproveExecution(Box<ApproveExecutionEffect>),
        }

        let initial_snap = self
            .read_scheduler()
            .tasks
            .get(task_id)
            .cloned()
            .ok_or_else(|| KernelError::UnknownTask(task_id.to_string()))?;
        let initial_epoch = initial_snap.owner_epoch;
        let initial_approval_id = initial_snap
            .pending_approval
            .as_ref()
            .map(|a| a.approval_id.clone());

        let effect = self.store.with_task_journal(task_id, |journal| {
            let snap = journal
                .rebuild_task_snapshot(task_id)
                .ok_or_else(|| KernelError::UnknownTask(task_id.to_string()))?;
            if snap.owner_epoch != initial_epoch {
                return Err(KernelError::CasConflict {
                    task_id: task_id.to_string(),
                    expected: initial_epoch,
                    actual: snap.owner_epoch,
                });
            }
            let current_approval_id = snap
                .pending_approval
                .as_ref()
                .map(|a| a.approval_id.as_str());
            if initial_approval_id.as_deref() != current_approval_id {
                return Err(KernelError::Invalid(
                    "pending approval state changed concurrently".into(),
                ));
            }

            let plan = s6_approval_resolution_plan()
                .run(
                    &DEFAULT_S6_APPROVAL_RESOLUTION_POLICY_TABLE,
                    ApprovalResolutionRequest(Box::new(ApprovalResolutionRequestBody {
                        snap: snap.clone(),
                        raw_decision: decision.to_string(),
                        actor: actor.to_string(),
                        note: note.map(ToString::to_string),
                        channel,
                        delivery_event_id: delivery_event_id.map(ToString::to_string),
                        is_fake_provider: self.config.provider_mode == "fake",
                        grant_write_scope,
                    })),
                )
                .map_err(KernelError::Invalid)?;

            let journal_path = journal.journal_path(task_id);
            match plan {
                AdmittedApprovalResolutionPlan::EscalateChain {
                    next_approval,
                    reason,
                    actor_label,
                    blocked_event_data,
                    requires_human,
                    wake_internal_approver,
                } => {
                    journal.append(&journal_path, "task.blocked", blocked_event_data)?;
                    let rebuilt = journal.rebuild_task_snapshot(task_id);
                    Ok(JournalCommitEffect::EscalateChain(Box::new(EscalateChainEffect {
                        snap,
                        rebuilt,
                        next_approval,
                        reason,
                        actor_label,
                        requires_human,
                        wake_internal_approver,
                    })))
                }
                AdmittedApprovalResolutionPlan::RejectPermissionResume {
                    deny_note,
                    resolved_event_data,
                    executor_handoff,
                } => {
                    journal.append(&journal_path, "task.approval_resolved", resolved_event_data)?;
                    let input_entry = self.append_task_input_in_journal(
                        journal,
                        task_id,
                        &snap,
                        TaskJournalInputPayload {
                            text: &deny_note,
                            source: "approval_rejected",
                            raw_user_text: None,
                            images: &[],
                            use_directive_field: true,
                            delivery_event_id: None,
                        },
                    )?;
                    Self::apply_approval_executor_handoff(
                        journal,
                        task_id,
                        snap.owner_epoch,
                        executor_handoff.as_ref(),
                    )?;
                    Ok(JournalCommitEffect::RejectPermissionResume(Box::new(
                        RejectPermissionResumeEffect {
                            snap,
                            input_entry,
                            deny_note,
                        },
                    )))
                }
                AdmittedApprovalResolutionPlan::RejectAndCloseTask {
                    reject_reason,
                    resolved_event_data,
                } => {
                    commit_checkpoint(
                        journal,
                        task_id,
                        CommitCheckpointInput {
                            outcome: "failed".into(),
                            summary: reject_reason.clone(),
                            turn_count: snap.turn_count,
                            compressed: Some(CompressedCheckpoint {
                                summary: reject_reason.clone(),
                                purpose: Some(snap.title.clone()),
                                process: Some("审批被明确拒绝".into()),
                                result: Some(reject_reason.clone()),
                                key_facts: Vec::new(),
                                artifacts: Vec::new(),
                                file_changes: Vec::new(),
                            }),
                            recovery_state: None,
                        },
                    )?;
                    journal.append(&journal_path, "task.approval_resolved", resolved_event_data)?;
                    let closed = journal
                        .rebuild_task_snapshot(task_id)
                        .ok_or_else(|| KernelError::UnknownTask(task_id.to_string()))?;
                    Ok(JournalCommitEffect::RejectAndCloseTask(Box::new(
                        RejectAndCloseTaskEffect {
                            snap,
                            closed,
                            reject_reason,
                        },
                    )))
                }
                AdmittedApprovalResolutionPlan::RefuseAgentCapabilityHandoverToHuman {
                    capability,
                    blocked_event_data,
                } => {
                    journal.append(&journal_path, "task.blocked", blocked_event_data)?;
                    Ok(JournalCommitEffect::RefuseAgentCapabilityHandoverToHuman { capability })
                }
                AdmittedApprovalResolutionPlan::ApproveExecution {
                    actor_label,
                    approve_note,
                    approve_source,
                    human_raw_note,
                    granted_outside_path,
                    updated_write_scope,
                    resolved_event_data,
                    auto_complete_fake_summary,
                    executor_handoff,
                } => {
                    let input_entry = self.append_task_input_in_journal(
                        journal,
                        task_id,
                        &snap,
                        TaskJournalInputPayload {
                            text: &approve_note,
                            source: approve_source,
                            raw_user_text: human_raw_note.as_deref(),
                            images: &images,
                            use_directive_field: false,
                            delivery_event_id,
                        },
                    )?;
                    journal.append(&journal_path, "task.approval_resolved", resolved_event_data)?;
                    if let Some(ref merged_scope) = updated_write_scope {
                        let scope_fields = BTreeMap::from([
                            ("writeScope".into(), json!(merged_scope)),
                            ("updatedBy".into(), json!(actor_label)),
                            ("writeScopeGrantedByApproval".into(), json!(true)),
                        ]);
                        journal.append(&journal_path, "task.updated", scope_fields)?;
                    }

                    if let Some(summary) = auto_complete_fake_summary {
                        commit_checkpoint(
                            journal,
                            task_id,
                            CommitCheckpointInput {
                                outcome: "succeeded".into(),
                                summary: summary.clone(),
                                turn_count: snap.turn_count,
                                compressed: Some(CompressedCheckpoint {
                                    summary: summary.clone(),
                                    purpose: Some(snap.title.clone()),
                                    process: Some(format!("经 {actor_label} 审批放行后完成")),
                                    result: Some(summary.clone()),
                                    key_facts: Vec::new(),
                                    artifacts: Vec::new(),
                                    file_changes: Vec::new(),
                                }),
                                recovery_state: None,
                            },
                        )?;
                        let closed = task_close_op(
                            journal,
                            task_id,
                            "admin",
                            &[],
                            "succeeded",
                            Some(&summary),
                        )?;
                        Ok(JournalCommitEffect::ApproveExecution(Box::new(
                            ApproveExecutionEffect {
                                snap,
                                rebuilt: None,
                                input_entry,
                                approve_note,
                                human_raw_note,
                                granted_outside_path,
                                updated_write_scope,
                                auto_completed_closed: Some(closed),
                            },
                        )))
                    } else {
                        Self::apply_approval_executor_handoff(
                            journal,
                            task_id,
                            snap.owner_epoch,
                            executor_handoff.as_ref(),
                        )?;
                        let rebuilt = journal.rebuild_task_snapshot(task_id);
                        Ok(JournalCommitEffect::ApproveExecution(Box::new(
                            ApproveExecutionEffect {
                                snap,
                                rebuilt,
                                input_entry,
                                approve_note,
                                human_raw_note,
                                granted_outside_path,
                                updated_write_scope,
                                auto_completed_closed: None,
                            },
                        )))
                    }
                }
            }
        })??;

        let outcome = match effect {
            JournalCommitEffect::EscalateChain(eff) => {
                let EscalateChainEffect {
                    snap,
                    rebuilt,
                    next_approval,
                    reason,
                    actor_label,
                    requires_human,
                    wake_internal_approver,
                } = *eff;
                if let Some(rebuilt) = rebuilt {
                    self.write_scheduler().tasks.insert(task_id.to_string(), Arc::new(rebuilt));
                }
                if requires_human {
                    let notice = format!(
                        "任务「{}」({task_id}) 已由 {actor_label} 上报人类审批：{reason}",
                        snap.title
                    );
                    self.append_chat(
                        "assistant",
                        &notice,
                        Some(&next_approval.origin_initiator),
                        Some(task_id),
                        &[],
                    );
                } else if wake_internal_approver {
                    self.wake_manager_for_approval_triage(
                        &snap,
                        &next_approval.approval_id,
                        &next_approval.current_approver,
                        &actor_label,
                        &reason,
                        "",
                    )?;
                }
                self.broadcast_update("task.escalation", json!({ "taskId": task_id }));
                ApprovalOutcome::Escalated
            }
            JournalCommitEffect::RejectPermissionResume(eff) => {
                let RejectPermissionResumeEffect {
                    snap,
                    input_entry,
                    deny_note,
                } = *eff;
                if channel.is_human_authority() {
                    self.record_human_rejection_for_learning(&snap);
                }
                if let Some((entry, mirror_to_chat)) = input_entry {
                    self.record_task_real_progress(task_id, "task.input", None, &entry.ts, None);
                    if mirror_to_chat {
                        self.mirror_task_input_to_chat(task_id, &snap, &deny_note, None, &[]);
                    }
                }
                self.commit_task_state_and_broadcast(
                    task_id,
                    "task.updated",
                    json!({ "taskId": task_id, "decision": "permission_rejected_continue" }),
                );
                self.enqueue(task_id)?;
                ApprovalOutcome::Rejected
            }
            JournalCommitEffect::RejectAndCloseTask(eff) => {
                let RejectAndCloseTaskEffect {
                    snap,
                    closed,
                    reject_reason,
                } = *eff;
                if channel.is_human_authority() {
                    self.record_human_rejection_for_learning(&snap);
                }
                let tx_opt = {
                    let mut st = self.write_scheduler();
                    st.active.remove(task_id);
                    st.queue.retain(|id| id != task_id);
                    st.abort_txs.remove(task_id)
                };
                if let Some(tx) = tx_opt {
                    if let Err(_err) = tx.send(true) {
                        // receiver already dropped
                    }
                }
                let closed_for_notify = closed.clone();
                self.cache_task_snapshot(task_id, closed);
                let origin = match snap.pending_approval.as_ref() {
                    Some(a) => a.origin_initiator.clone(),
                    None => self.try_resolve_origin_initiator(&snap)?,
                };
                self.append_chat(
                    "system",
                    &format!("任务「{}」({task_id}) 已关闭：{reject_reason}", snap.title),
                    Some(&origin),
                    Some(task_id),
                    &[],
                );
                self.broadcast_update(
                    "task.updated",
                    json!({ "taskId": task_id, "decision": "rejected" }),
                );
                self.notify_dag_reevaluation(task_id, "approval_rejected");
                self.dispatch_table_driven_outcome_notification(&closed_for_notify);
                self.ensure_ready_for_review_continuation(&closed_for_notify);
                if let Err(err) = self.wake_dependency_dependents(task_id) {
                    eprintln!("[ha-runtime][wake] wake_dependency_dependents(tid={task_id}) failed: {err}");
                }
                if let Some(pid) = closed_for_notify.parent_task_id.as_deref() {
                    self.flush_parent_coalesced_wake_if_last_child(pid);
                }
                self.drain_queue();
                ApprovalOutcome::Rejected
            }
            JournalCommitEffect::RefuseAgentCapabilityHandoverToHuman { capability } => {
                self.commit_task_state_and_broadcast(
                    task_id,
                    "task.updated",
                    json!({ "taskId": task_id, "decision": "approve_refused_capability", "capability": capability }),
                );
                ApprovalOutcome::ApproveRefusedCapability(capability)
            }
            JournalCommitEffect::ApproveExecution(eff) => {
                let ApproveExecutionEffect {
                    snap,
                    rebuilt,
                    input_entry,
                    approve_note,
                    human_raw_note,
                    granted_outside_path,
                    updated_write_scope,
                    auto_completed_closed,
                } = *eff;
                if channel.is_human_authority() {
                    self.record_human_approval_for_learning(
                        &snap,
                        granted_outside_path.as_deref(),
                        human_raw_note.as_deref().or(note),
                        remember_for_project,
                    );
                }
                if let (Some(pid), Some(gp)) =
                    (snap.project_id.as_deref(), granted_outside_path.as_deref())
                {
                    if let Err(err) = self.register_project_worktree_path(pid, gp) {
                        eprintln!(
                            "[ha-runtime][approval] failed to register granted worktree path {gp} for {pid} ({task_id}): {err}"
                        );
                    }
                }
                if let Some((entry, mirror_to_chat)) = input_entry {
                    self.record_task_real_progress(task_id, "task.input", None, &entry.ts, None);
                    if mirror_to_chat {
                        self.mirror_task_input_to_chat(
                            task_id,
                            &snap,
                            &approve_note,
                            human_raw_note.as_deref(),
                            &images,
                        );
                    }
                }

                if let Some(closed) = auto_completed_closed {
                    self.write_scheduler()
                        .tasks
                        .insert(task_id.to_string(), Arc::new(closed.clone()));
                    self.dispatch_table_driven_outcome_notification(&closed);
                    self.ensure_ready_for_review_continuation(&closed);
                    let mut payload = json!({ "taskId": task_id, "decision": "approved" });
                    if let Some(ref merged_scope) = updated_write_scope {
                        payload["writeScope"] = json!(merged_scope);
                    }
                    self.broadcast_update("task.updated", payload);
                    self.notify_dag_reevaluation(task_id, "approval_approved");
                    if let Err(err) = self.wake_dependency_dependents(task_id) {
                    eprintln!("[ha-runtime][wake] wake_dependency_dependents(tid={task_id}) failed: {err}");
                }
                    if let Some(pid) = closed.parent_task_id.as_deref() {
                        self.flush_parent_coalesced_wake_if_last_child(pid);
                    }
                    self.drain_queue();
                } else {
                    if let Some(rebuilt) = rebuilt {
                        self.write_scheduler().tasks.insert(task_id.to_string(), Arc::new(rebuilt));
                    }
                    self.enqueue(task_id)?;
                    let mut payload = json!({ "taskId": task_id, "decision": "approved" });
                    if let Some(ref merged_scope) = updated_write_scope {
                        payload["writeScope"] = json!(merged_scope);
                    }
                    self.broadcast_update("task.updated", payload);
                }
                ApprovalOutcome::Approved
            }
        };

        let task = self
            .get_task(task_id)
            .ok_or_else(|| KernelError::UnknownTask(task_id.to_string()))?;
        Ok(ApprovalResolution { task, outcome })
    }
}
