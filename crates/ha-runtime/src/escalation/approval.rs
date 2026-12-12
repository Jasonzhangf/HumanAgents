use super::*;
use ha_types::{ApprovalChannel, ApprovalOutcome};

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

        let norm = decision.trim().to_ascii_lowercase();
        let actor_label = if actor.trim().is_empty() {
            "human"
        } else {
            actor.trim()
        };

        // Single authoritative FSM gate (`TaskOp::ApproveApproval` / `RejectApproval` / `EscalateApproval`):
        // validates task state, pending approval presence, and internal-vs-human channel authority.
        let fsm_op = match norm.as_str() {
            "escalate" => ha_operators::fsm::TaskOp::EscalateApproval,
            "reject" | "rejected" => ha_operators::fsm::TaskOp::RejectApproval,
            _ => ha_operators::fsm::TaskOp::ApproveApproval,
        };
        if let Err(reason) = ha_operators::fsm::evaluate_task_transition(
            &snap,
            fsm_op,
            &ha_operators::fsm::TaskOpContext {
                approval_channel: Some(channel),
                ..Default::default()
            },
        ) {
            return Err(KernelError::Invalid(reason));
        }

        if norm == "escalate" {
            let mut next_approval = snap.pending_approval.clone().ok_or_else(|| {
                KernelError::Invalid(
                    "当前任务不存在待处理的审批请求，框架拒绝凭空补造审批".to_string(),
                )
            })?;
            let reason = note
                .map(str::trim)
                .filter(|n| !n.is_empty())
                .map(ToString::to_string)
                .or_else(|| {
                    let existing_reason = next_approval.reason.trim();
                    (!existing_reason.is_empty()).then(|| existing_reason.to_string())
                })
                .ok_or_else(|| {
                    KernelError::Invalid(
                        "升级审批缺少明确的审批原因（note），框架不自动填充默认文案".to_string(),
                    )
                })?;
            next_approval.reason = reason.clone();
            // Pure table-driven escalation step: strictly advances along `escalation_chain`
            // (Implicit -> ProjectExplicit -> GlobalCeo -> Human), removing the legacy hardcoded
            // shortcut that skipped `global:ceo` straight to `human`.
            let step = ha_operators::fsm::resolve_next_approval_escalation(
                &next_approval.current_approver,
                &next_approval.escalation_chain,
                next_approval.blocked_capability.is_some(),
            )
            .map_err(KernelError::Invalid)?;
            next_approval.current_approver = step.next_approver.clone();
            next_approval.requires_human = step.requires_human;

            let mut m = BTreeMap::new();
            m.insert("reason".into(), Value::String(reason.clone()));
            m.insert(
                "proxyAgent".into(),
                Value::String(next_approval.origin_initiator.clone()),
            );
            if let Ok(v) = serde_json::to_value(&next_approval) {
                m.insert("approval".into(), v);
            }
            self.store
                .append(&self.store.journal_path(task_id), "task.blocked", m)?;
            if let Some(rebuilt) = self.store.rebuild_task_snapshot(task_id) {
                self.write_state()
                    .tasks
                    .insert(task_id.to_string(), rebuilt);
            }
            if step.requires_human {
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
            } else if step.wake_internal_approver {
                // Close the escalation wakeup loop: immediately wake the next internal approver
                // (e.g. `global:ceo` or `proj:explicit`) so escalated approvals never sit idle.
                self.wake_manager_for_approval_triage(
                    &snap,
                    &next_approval.current_approver,
                    actor_label,
                    &reason,
                    "",
                )?;
            }
            self.broadcast_update("task.escalation", json!({ "taskId": task_id }));
            return Ok(ApprovalResolution {
                task: self.get_task(task_id).unwrap(),
                outcome: ApprovalOutcome::Escalated,
            });
        }

        if norm == "reject" || norm == "rejected" {
            let is_permission_approval = snap
                .pending_approval
                .as_ref()
                .map(|a| a.kind == ApprovalKind::Permission)
                .unwrap_or(false);
            // BUG-0005: When a Manager (`:explicit` / `:ceo`) rejects a subtask's Permission
            // request, deny ONLY that permission and resume the task with the rejection note
            // instead of killing and closing a still-valid execution contract.
            //
            // That contract is internal only: it belongs to the Agent channel. An `External`
            // ingress (ACP) is a separate protocol and MUST keep the full termination authority of
            // a reject — otherwise an ACP client could never stop a task, only mute one request.
            let is_agent_channel = matches!(channel, ApprovalChannel::Agent);
            if is_agent_channel && is_permission_approval {
                let deny_note = note
                    .filter(|n| !n.trim().is_empty())
                    .map(|n| format!("权限申请被 {actor_label} 拒绝（仅拒绝本次越权申请，任务继续执行）：{n}"))
                    .unwrap_or_else(|| {
                        format!("权限申请被 {actor_label} 拒绝（请改用工作区内合规方案继续执行）")
                    });
                let mut rm = BTreeMap::new();
                rm.insert("decision".into(), Value::String("rejected".into()));
                rm.insert("actor".into(), Value::String(actor_label.to_string()));
                rm.insert("note".into(), Value::String(deny_note.clone()));
                self.store.append(
                    &self.store.journal_path(task_id),
                    "task.approval_resolved",
                    rm,
                )?;
                let _ = self.record_task_input(
                    task_id,
                    &deny_note,
                    "approval_rejected",
                    None,
                    &[],
                    true,
                );
                if let Some(exec_key) = snap.agent_key.as_deref() {
                    let cur_owner = snap.current_owner.as_deref().unwrap_or("");
                    if !exec_key.trim().is_empty() && cur_owner != exec_key {
                        let cur_epoch = self
                            .store
                            .rebuild_task_snapshot(task_id)
                            .map(|s| s.owner_epoch)
                            .unwrap_or(snap.owner_epoch);
                        if let Err(err) = ha_operators::task_ops::task_handoff_op(
                            &self.store,
                            task_id,
                            if cur_owner.is_empty() {
                                actor_label
                            } else {
                                cur_owner
                            },
                            exec_key,
                            cur_epoch,
                            ha_types::TaskStage::Executing,
                            Some("approval_rejected_continue"),
                            Some(&deny_note),
                        ) {
                            eprintln!(
                                "[approval.reject] task_handoff_op failed for {task_id}: {err}"
                            );
                        }
                    }
                }
                self.commit_task_state_and_broadcast(
                    task_id,
                    "task.updated",
                    json!({ "taskId": task_id, "decision": "permission_rejected_continue" }),
                );
                let _ = self.enqueue(task_id);
                return Ok(ApprovalResolution {
                    task: self.get_task(task_id).unwrap(),
                    outcome: ApprovalOutcome::Rejected,
                });
            }

            let reject_reason = note
                .filter(|n| !n.trim().is_empty())
                .map(|n| format!("审批被 {actor_label} 明确拒绝：{n}"))
                .unwrap_or_else(|| format!("审批被 {actor_label} 明确拒绝，任务执行失败并关闭"));

            let tx_opt = {
                let mut st = self.write_state();
                st.active.remove(task_id);
                st.queue.retain(|id| id != task_id);
                st.abort_txs.remove(task_id)
            };
            if let Some(tx) = tx_opt {
                let _ = tx.send(true);
            }

            let mut rm = BTreeMap::new();
            rm.insert("decision".into(), Value::String("rejected".into()));
            rm.insert("actor".into(), Value::String(actor_label.to_string()));
            rm.insert(
                "channel".into(),
                serde_json::to_value(channel).unwrap_or_else(|_| Value::String("agent".into())),
            );
            rm.insert("note".into(), Value::String(reject_reason.clone()));
            if let Some(eid) = delivery_event_id.map(str::trim).filter(|s| !s.is_empty()) {
                rm.insert("deliveryEventId".into(), Value::String(eid.to_string()));
            }
            self.store.append(
                &self.store.journal_path(task_id),
                "task.approval_resolved",
                rm,
            )?;

            let _ = commit_checkpoint(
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
            );
            if let Err(err) = task_close_op(
                &self.store,
                task_id,
                "admin",
                &[],
                "failed",
                Some(&reject_reason),
            ) {
                eprintln!("[approval.reject] task_close_op failed for {task_id}: {err}");
            }
            if let Some(rebuilt) = self.store.rebuild_task_snapshot(task_id) {
                self.write_state()
                    .tasks
                    .insert(task_id.to_string(), rebuilt);
            }
            let origin = snap
                .pending_approval
                .as_ref()
                .map(|a| a.origin_initiator.clone())
                .unwrap_or_else(|| self.resolve_origin_initiator(&snap));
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
            return Ok(ApprovalResolution {
                task: self.get_task(task_id).unwrap(),
                outcome: ApprovalOutcome::Rejected,
            });
        }

        if norm == "approve" || norm == "approved" {
            let capability = snap
                .pending_approval
                .as_ref()
                .and_then(|p| p.blocked_capability);
            // Human capability authority comes from the ingress (`channel`), never from a caller-
            // supplied `actor` string: an external channel can claim `actor="human"` but still
            // cannot grant a human-only capability.
            let is_human_actor = channel.is_human_authority();
            // A capability request (`BulkDelete`) CANNOT be granted by any agent layer: the sandbox
            // guard stays the enforcement point, so resuming execution on an agent approval only
            // reproduces "approve → retry → blocked". Hand it to the human layer instead.
            if let (Some(cap), false) = (capability, is_human_actor) {
                let mut next = snap
                    .pending_approval
                    .clone()
                    .expect("capability refusals always originate from a pending approval");
                next.current_approver = "human".to_string();
                next.requires_human = true;
                next.blocked_capability = Some(cap);

                // BUG-0033: a refused approval must still reach the executor. Otherwise the approver
                // performs an operation with zero effect on the requester while the request silently
                // changes hands — the "approve → retry → blocked" loop in its least visible form.
                //
                // It is deliberately WITHOUT `enqueue`: a human-only capability has no agent-layer
                // granter, so re-dispatching here would only make the executor retry a deletion the
                // guard keeps refusing. The approver's call is a handover, not a resume.
                //
                // `context.rs` labels every `task.input` as "最新回复/输入", which reads as human input.
                // So the notice carries its own origin and does NOT reuse `human_resolution_directive()`:
                // that copy presupposes a human already decided, and here nobody has decided yet.
                let refusal_notice = format!(
                    "[系统 · 审批能力拒绝通知] {actor_label} 的 `approval.approve` 未授予 {cap:?} 能力，\
                     本次请示已移交人类审批队列，人类尚未处理，不要把它当作人类放行。\n{}\n\
                     请不要再重试该删除命令；保留目标目录，在收口说明中登记为待人类清理。其余工作继续推进。",
                    cap.agent_approval_limitation()
                );

                // ONE journal event, therefore one commit. Writing `task.input` and `task.blocked`
                // separately would leave a window where the directive is on the journal but the
                // handover (pending approval, approver=human) is not — the request would then be
                // neither on the human's desk nor waiting on the executor. `task.blocked` carries
                // the handover, and the snapshot projection derives the executor directive from it,
                // so `context.rs` still replays it into the next turn.
                //
                // `images` are deliberately absent: only a human-channel call carries them, and a
                // human channel never reaches this branch (it is the one channel that CAN grant, and
                // is handled below).
                let mut m = BTreeMap::new();
                m.insert("reason".into(), Value::String(next.reason.clone()));
                m.insert(
                    "executorDirective".into(),
                    Value::String(refusal_notice.clone()),
                );
                m.insert("question".into(), Value::String(next.reason.clone()));
                m.insert("proxyAgent".into(), Value::String("human".into()));
                m.insert(
                    "approvalRefusedReason".into(),
                    Value::String(cap.agent_approval_limitation().to_string()),
                );
                if let Ok(v) = serde_json::to_value(&next) {
                    m.insert("approval".into(), v);
                }
                self.store
                    .append(&self.store.journal_path(task_id), "task.blocked", m)?;
                self.commit_task_state_and_broadcast(
                    task_id,
                    "task.updated",
                    json!({ "taskId": task_id, "decision": "approve_refused_capability", "capability": cap }),
                );
                // The call itself was accepted (the request is now on the human's desk), but the
                // approval did NOT grant anything. Report that truth instead of `approved`.
                return Ok(ApprovalResolution {
                    task: self.get_task(task_id).unwrap(),
                    outcome: ApprovalOutcome::ApproveRefusedCapability(cap),
                });
            }

            let mut approve_note = note
                .filter(|n| !n.trim().is_empty())
                .map(ToString::to_string)
                .unwrap_or_else(|| format!("已由 {actor_label} 审批通过，继续执行"));
            // Even the human does not gain the capability: the guard keeps enforcing. Tell the task
            // to stop retrying the refused command instead of looping against the same wall.
            if capability.is_some() {
                approve_note = format!(
                    "{approve_note}\n{}",
                    capability
                        .map(|c| c.human_resolution_directive())
                        .unwrap_or_default()
                );
            }

            let mut am = BTreeMap::new();
            am.insert("decision".into(), Value::String("approved".into()));
            am.insert("actor".into(), Value::String(actor_label.to_string()));
            am.insert(
                "channel".into(),
                serde_json::to_value(channel).unwrap_or_else(|_| Value::String("agent".into())),
            );
            // Approval resolves the request; it never grants the capability. Record that explicitly
            // so no reader of this journal entry can mistake "approved" for "deletion was allowed".
            am.insert("grantedDeletion".into(), Value::Bool(false));
            am.insert("note".into(), Value::String(approve_note.clone()));
            if let Some(eid) = delivery_event_id.map(str::trim).filter(|s| !s.is_empty()) {
                am.insert("deliveryEventId".into(), Value::String(eid.to_string()));
            }
            if let Some(reason) = snap.pending_approval.as_ref().map(|p| p.reason.as_str()) {
                if let Some(granted_path) =
                    ha_operators::tool_ops::extract_outside_workspace_path(reason)
                {
                    am.insert("grantedPaths".into(), json!([granted_path]));
                    if let Some(pid) = snap.project_id.as_deref() {
                        let _ = self.register_project_worktree_path(pid, &granted_path);
                    }
                }
            }
            let approve_source = if matches!(channel, ApprovalChannel::Human) {
                "answer"
            } else {
                "approval_approved"
            };
            let _ = self.record_task_input_with_event_id(
                task_id,
                &approve_note,
                approve_source,
                if matches!(channel, ApprovalChannel::Human) {
                    note.map(str::trim).filter(|s| !s.is_empty())
                } else {
                    None
                },
                &images,
                false,
                delivery_event_id,
            )?;
            // Persist the idempotent task input before clearing the pending approval. If the
            // following approval event fails, replaying the same delivery ID will reuse this
            // input and still finish the approval lifecycle.
            self.store.append(
                &self.store.journal_path(task_id),
                "task.approval_resolved",
                am,
            )?;
            let _ = self.waive_failed_depends_on(task_id, &approve_note);

            if self.config.provider_mode == "fake" {
                let summary = format!("审批通过后已完成任务：{approve_note}");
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
                return Ok(ApprovalResolution {
                    task: self.get_task(task_id).unwrap(),
                    outcome: ApprovalOutcome::Approved,
                });
            }

            // Restore execution ownership back to the task's executor (`agent_key`, e.g. `:implicit`)
            // when approval was held by an upstream approver (`:explicit` / `:ceo`), so the resumed
            // implicit task never stalls in the queue behind Explicit Agent's single-runtime lock.
            if let Some(exec_key) = snap.agent_key.as_deref() {
                let cur_owner = snap.current_owner.as_deref().unwrap_or("");
                if !exec_key.trim().is_empty()
                    && cur_owner != exec_key
                    && ha_types::ConsoleAgentRole::from_agent_key(exec_key)
                        == ha_types::ConsoleAgentRole::Implicit
                {
                    let cur_epoch = self
                        .store
                        .rebuild_task_snapshot(task_id)
                        .map(|s| s.owner_epoch)
                        .unwrap_or(snap.owner_epoch);
                    if let Err(err) = ha_operators::task_ops::task_handoff_op(
                        &self.store,
                        task_id,
                        if cur_owner.is_empty() {
                            actor_label
                        } else {
                            cur_owner
                        },
                        exec_key,
                        cur_epoch,
                        ha_types::TaskStage::Executing,
                        Some("approval_approved_return_to_executor"),
                        Some(&approve_note),
                    ) {
                        eprintln!("[approval.approve] task_handoff_op failed for {task_id}: {err}");
                    }
                }
            }

            if let Some(rebuilt) = self.store.rebuild_task_snapshot(task_id) {
                self.write_state()
                    .tasks
                    .insert(task_id.to_string(), rebuilt);
            }
            self.enqueue(task_id)?;
            self.broadcast_update(
                "task.updated",
                json!({ "taskId": task_id, "decision": "approved" }),
            );
            return Ok(ApprovalResolution {
                task: self.get_task(task_id).unwrap(),
                outcome: ApprovalOutcome::Approved,
            });
        }

        Err(KernelError::Invalid(format!(
            "unsupported approval decision: {decision} (expected approve, reject, or escalate)"
        )))
    }
}
