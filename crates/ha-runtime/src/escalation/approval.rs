use super::*;
use ha_operators::subjects::s6_escalation_intake::{
    s6_approval_resolution_plan, AdmittedApprovalResolutionPlan, ApprovalExecutorHandoffPlan,
    ApprovalResolutionRequest, ApprovalResolutionRequestBody,
    DEFAULT_S6_APPROVAL_RESOLUTION_POLICY_TABLE,
};
use ha_types::{ApprovalChannel, ApprovalOutcome};
use pipeline_runtime::ontology::CompositeChip;

/// A resolved approval plus the authoritative outcome that produced it.
///
/// Callers that report the decision back (tool receipts, HTTP, UI) read `outcome` instead of
/// inferring success from a task snapshot, so "approved" can never be reported for a refusal.
pub struct ApprovalResolution {
    pub task: ProjectedTask,
    pub outcome: ApprovalOutcome,
}

impl KernelRuntime {
    /// Resolve a pending approval or escalation:
    /// - `approve`: grant permission / feedback and resume execution on the same taskId.
    /// - `reject`: mark task as `failed` and close it (`stage = closed`), releasing any lease.
    /// - `escalate`: bump `current_approver` to the next layer in `escalation_chain` (up to `human`).
    ///
    /// `channel` is the ingress the decision arrived on and is the only source of human capability
    /// authority; `actor` is a descriptive label that never elevates it.
    pub async fn resolve_task_approval(
        self: &Arc<Self>,
        task_id: &str,
        decision: &str,
        actor: &str,
        note: Option<&str>,
        channel: ApprovalChannel,
    ) -> Result<ProjectedTask, KernelError> {
        Ok(self
            .resolve_task_approval_decision(task_id, decision, actor, note, channel)
            .await?
            .task)
    }

    /// Same as [`Self::resolve_task_approval`] but also returns what the decision actually did.
    pub async fn resolve_task_approval_decision(
        self: &Arc<Self>,
        task_id: &str,
        decision: &str,
        actor: &str,
        note: Option<&str>,
        channel: ApprovalChannel,
    ) -> Result<ApprovalResolution, KernelError> {
        self.resolve_task_approval_with_images(task_id, decision, actor, note, Vec::new(), channel)
            .await
    }

    pub(crate) async fn resolve_task_approval_with_images(
        self: &Arc<Self>,
        task_id: &str,
        decision: &str,
        actor: &str,
        note: Option<&str>,
        images: Vec<ImageAttachment>,
        channel: ApprovalChannel,
    ) -> Result<ApprovalResolution, KernelError> {
        self.resolve_task_approval_with_images_and_delivery_id(
            task_id, decision, actor, note, images, channel, None,
        )
        .await
    }

    fn apply_approval_executor_handoff(
        &self,
        task_id: &str,
        fallback_epoch: u64,
        handoff: Option<&ApprovalExecutorHandoffPlan>,
        log_tag: &str,
    ) {
        let Some(h) = handoff else {
            return;
        };
        let cur_epoch = self
            .store
            .rebuild_task_snapshot(task_id)
            .map(|s| s.owner_epoch)
            .unwrap_or(fallback_epoch);
        if let Err(err) = ha_operators::task_ops::task_handoff_op(
            &self.store,
            task_id,
            &h.from_owner,
            &h.to_executor,
            cur_epoch,
            ha_types::TaskStage::Executing,
            Some(h.reason),
            Some(&h.note),
        ) {
            eprintln!("[{log_tag}] task_handoff_op failed for {task_id}: {err}");
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn resolve_task_approval_with_images_and_delivery_id(
        self: &Arc<Self>,
        task_id: &str,
        decision: &str,
        actor: &str,
        note: Option<&str>,
        images: Vec<ImageAttachment>,
        channel: ApprovalChannel,
        delivery_event_id: Option<&str>,
    ) -> Result<ApprovalResolution, KernelError> {
        let snap = self
            .read_state()
            .tasks
            .get(task_id)
            .cloned()
            .ok_or_else(|| KernelError::UnknownTask(task_id.to_string()))?;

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
                })),
            )
            .map_err(KernelError::Invalid)?;

        let journal_path = self.store.journal_path(task_id);
        let outcome = match plan {
            AdmittedApprovalResolutionPlan::EscalateChain {
                next_approval,
                reason,
                actor_label,
                blocked_event_data,
                requires_human,
                wake_internal_approver,
            } => {
                self.store.append(&journal_path, "task.blocked", blocked_event_data)?;
                if let Some(rebuilt) = self.store.rebuild_task_snapshot(task_id) {
                    self.write_state().tasks.insert(task_id.to_string(), rebuilt);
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
                        &next_approval.current_approver,
                        &actor_label,
                        &reason,
                        "",
                    )?;
                }
                self.broadcast_update("task.escalation", json!({ "taskId": task_id }));
                ApprovalOutcome::Escalated
            }
            AdmittedApprovalResolutionPlan::RejectPermissionResume {
                deny_note,
                resolved_event_data,
                executor_handoff,
            } => {
                self.store.append(&journal_path, "task.approval_resolved", resolved_event_data)?;
                self.record_task_input(
                    task_id,
                    &deny_note,
                    "approval_rejected",
                    None,
                    &[],
                    true,
                )?;
                self.apply_approval_executor_handoff(
                    task_id,
                    snap.owner_epoch,
                    executor_handoff.as_ref(),
                    "approval.reject",
                );
                self.commit_task_state_and_broadcast(
                    task_id,
                    "task.updated",
                    json!({ "taskId": task_id, "decision": "permission_rejected_continue" }),
                );
                self.enqueue(task_id)?;
                ApprovalOutcome::Rejected
            }
            AdmittedApprovalResolutionPlan::RejectAndCloseTask {
                reject_reason,
                resolved_event_data,
            } => {
                let tx_opt = {
                    let mut st = self.write_state();
                    st.active.remove(task_id);
                    st.queue.retain(|id| id != task_id);
                    st.abort_txs.remove(task_id)
                };
                if let Some(tx) = tx_opt {
                    let _ = tx.send(true);
                }
                self.store.append(&journal_path, "task.approval_resolved", resolved_event_data)?;
                commit_checkpoint(
                    &self.store,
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
                let closed = task_close_op(
                    &self.store,
                    task_id,
                    "admin",
                    &[],
                    "failed",
                    Some(&reject_reason),
                )?;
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
                let _ = self.inspect_task_anomalies();
                self.drain_queue();
                ApprovalOutcome::Rejected
            }
            AdmittedApprovalResolutionPlan::RefuseAgentCapabilityHandoverToHuman {
                capability,
                blocked_event_data,
            } => {
                self.store.append(&journal_path, "task.blocked", blocked_event_data)?;
                self.commit_task_state_and_broadcast(
                    task_id,
                    "task.updated",
                    json!({ "taskId": task_id, "decision": "approve_refused_capability", "capability": capability }),
                );
                ApprovalOutcome::ApproveRefusedCapability(capability)
            }
            AdmittedApprovalResolutionPlan::ApproveExecution {
                actor_label,
                approve_note,
                approve_source,
                human_raw_note,
                granted_outside_path,
                resolved_event_data,
                auto_complete_fake_summary,
                executor_handoff,
            } => {
                if let (Some(pid), Some(gp)) =
                    (snap.project_id.as_deref(), granted_outside_path.as_deref())
                {
                    if let Err(err) = self.register_project_worktree_path(pid, gp) {
                        eprintln!(
                            "[ha-runtime][approval] failed to register granted worktree path {gp} for {pid} ({task_id}): {err}"
                        );
                    }
                }
                self.record_task_input_with_event_id(
                    task_id,
                    &approve_note,
                    approve_source,
                    human_raw_note.as_deref(),
                    &images,
                    false,
                    delivery_event_id,
                )?;
                self.store.append(&journal_path, "task.approval_resolved", resolved_event_data)?;

                if let Some(summary) = auto_complete_fake_summary {
                    commit_checkpoint(
                        &self.store,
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
                        &self.store,
                        task_id,
                        "admin",
                        &[],
                        "succeeded",
                        Some(&summary),
                    )?;
                    self.write_state()
                        .tasks
                        .insert(task_id.to_string(), closed.clone());
                    self.dispatch_table_driven_outcome_notification(&closed);
                    self.broadcast_update(
                        "task.updated",
                        json!({ "taskId": task_id, "decision": "approved" }),
                    );
                    self.notify_dag_reevaluation(task_id, "approval_approved");
                    let _ = self.inspect_task_anomalies();
                    self.drain_queue();
                } else {
                    self.apply_approval_executor_handoff(
                        task_id,
                        snap.owner_epoch,
                        executor_handoff.as_ref(),
                        "approval.approve",
                    );
                    if let Some(rebuilt) = self.store.rebuild_task_snapshot(task_id) {
                        self.write_state().tasks.insert(task_id.to_string(), rebuilt);
                    }
                    self.enqueue(task_id)?;
                    self.broadcast_update(
                        "task.updated",
                        json!({ "taskId": task_id, "decision": "approved" }),
                    );
                }
                ApprovalOutcome::Approved
            }
        };

        Ok(ApprovalResolution {
            task: self.get_task(task_id).unwrap(),
            outcome,
        })
    }
}
