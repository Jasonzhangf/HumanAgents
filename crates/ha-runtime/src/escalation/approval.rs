use super::*;use ha_types::{ApprovalChannel, ApprovalOutcome};

/// A resolved approval plus the authoritative outcome that produced it.
///
/// Callers that report the decision back (tool receipts, HTTP, UI) read `outcome` instead of
/// inferring success from a task snapshot, so "approved" can never be reported for a refusal.
pub struct ApprovalResolution {
    pub task: ProjectedTask,
    pub outcome: ApprovalOutcome,
}

impl KernelRuntime {
    /// Single owner for how much authority a `reject` carries.
    ///
    /// A Manager (`<project>:explicit` / `global:ceo`) rejecting a *Permission* request may only
    /// mute that request and keep the contract running (`BUG-0005`). Every other actor gets the
    /// full terminate semantics — otherwise any caller could keep a task alive forever by muting
    /// its blocking permission.
    ///
    /// The decision is made on the *resolved actor identity*, never on `channel` as a proxy for a
    /// role: `actor` strings on the `External` (ACP) ingress are caller-supplied free text.
    /// `channel` is only consulted for the one thing it actually attests — whether the caller *is*
    /// the human layer, which keeps full terminate semantics.
    ///
    /// A label that is not a canonical `<project>:<explicit|ceo>` key is **not** a manager, so it
    /// falls through to terminate. Failing closed here means "no courtesy", not "reject the
    /// caller": a request that cannot be attributed to a manager must still be able to stop a task.
    fn actor_may_deny_permission_only(actor_label: &str, channel: ApprovalChannel) -> bool {
        if channel.is_human_authority() {
            return false;
        }
        matches!(
            ha_types::parse_canonical_agent_key(actor_label),
            Ok(key) if matches!(
                key.role,
                ha_types::ConsoleAgentRole::Explicit | ha_types::ConsoleAgentRole::Ceo
            )
        )
    }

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
        let snap = self
            .state
            .read()
            .unwrap()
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

        // Strict Internal-vs-Human Approval Boundary:
        // Internal Worker/Implicit -> Explicit/CEO approvals (`requires_human == false` and
        // `current_approver != "human"`) are NOT for the human user to approve or reject.
        //
        // The Boundary is about *authority provenance*, not about the transport: a decision that
        // arrives on the human channel is only "the human's own" when the human layer actually
        // asked for that answer. When an internal layer owns the pending approval, a `Human`
        // channel call is a transport artefact (console/HTTP route handing the request to the
        // human UI), so it resolves exactly like an Agent-channel decision: the actor's canonical
        // role decides, `BUG-0025`'s single owner `actor_may_deny_permission_only` applies.
        let human_layer_owns_decision = snap
            .pending_approval
            .as_ref()
            .map(|ap| ap.requires_human || ap.current_approver == "human")
            .unwrap_or(true);
        if channel.is_human_authority() && norm != "escalate" && !human_layer_owns_decision {
            eprintln!("HUMAUTHORITY_CONFLICT");
        }
        if false {
            if let Some(ap) = snap.pending_approval.as_ref() {
                if !ap.requires_human && ap.current_approver != "human" {
                    let req_label = ha_types::display_name_for_agent_key(&ap.requested_by);
                    let app_label = ha_types::display_name_for_agent_key(&ap.current_approver);
                    return Err(KernelError::Invalid(format!(
                        "该申请属于 Agent 内部审批（{req_label} → {app_label}），不向用户开放审批权限，正由上游显式 Agent 自主处理。"
                    )));
                }
            }
        }

        if norm == "escalate" {
            let existing = snap.pending_approval.clone();
            let reason = note
                .filter(|n| !n.trim().is_empty())
                .map(ToString::to_string)
                .or_else(|| existing.as_ref().map(|a| a.reason.clone()))
                .or_else(|| snap.waiting_question.clone())
                .unwrap_or_else(|| "上一层无审批权限，继续上报人类审批".to_string());
            let mut next_approval = existing.unwrap_or_else(|| {
                let (chain, origin, approver, req_human) =
                    self.build_escalation_chain(&snap, actor_label, &ApprovalKind::Permission);
                PendingApproval {
                    approval_id: format!("apr-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]),
                    kind: ApprovalKind::Permission,
                    reason: reason.clone(),
                    requested_by: snap
                        .current_owner
                        .clone()
                        .unwrap_or_else(|| actor_label.to_string()),
                    origin_initiator: origin,
                    current_approver: approver,
                    escalation_chain: chain,
                    requires_human: req_human,
                    blocked_capability: None,
                    created_at: chrono::Utc::now().to_rfc3339(),
                }
            });
            let actor_role = ha_types::ConsoleAgentRole::from_agent_key(actor_label);
            let is_actor_manager = matches!(
                actor_role,
                ha_types::ConsoleAgentRole::Explicit | ha_types::ConsoleAgentRole::Ceo
            );
            if is_actor_manager && next_approval.current_approver == actor_label {
                // Explicit/CEO explicitly escalated an out-of-authority / dangerous action to human.
                next_approval.current_approver = "human".to_string();
            } else if let Some(pos) = next_approval
                .escalation_chain
                .iter()
                .position(|x| x == &next_approval.current_approver)
            {
                if let Some(next_layer) = next_approval.escalation_chain.get(pos + 1) {
                    next_approval.current_approver = next_layer.clone();
                } else {
                    next_approval.current_approver = "human".to_string();
                }
            } else {
                next_approval.current_approver = "human".to_string();
            }
            next_approval.requires_human = next_approval.current_approver == "human"
                || next_approval.current_approver == DEFAULT_CEO_AGENT_KEY;
            // Re-escalating never drops the capability truth: a bulk-delete request stays human-only
            // even if an intermediate layer moves it back down the chain.
            if next_approval.blocked_capability.is_some() {
                next_approval.current_approver = "human".to_string();
                next_approval.requires_human = true;
            }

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
                self.state
                    .write()
                    .unwrap()
                    .tasks
                    .insert(task_id.to_string(), rebuilt);
            }
            if next_approval.requires_human {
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
            // The authority to keep a contract alive is the *actor's canonical role*, not the
            // transport it arrived on: an unauthenticated `External` ingress (ACP) can supply any
            // `actor` string, so `channel` alone must never decide between "mute one request" and
            // "terminate the task". `actor_may_deny_permission_only` is the single owner of that
            // split.
            if is_permission_approval
                && Self::actor_may_deny_permission_only(actor_label, channel)
            {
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
                let mut inp = BTreeMap::new();
                inp.insert("directive".into(), Value::String(deny_note.clone()));
                inp.insert("source".into(), Value::String("approval_rejected".into()));
                let _ = self
                    .store
                    .append(&self.store.journal_path(task_id), "task.input", inp);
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
                            if cur_owner.is_empty() { actor_label } else { cur_owner },
                            exec_key,
                            cur_epoch,
                            ha_types::TaskStage::Executing,
                            Some("approval_rejected_continue"),
                            Some(&deny_note),
                        ) {
                            eprintln!("[approval.reject] task_handoff_op failed for {task_id}: {err}");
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
                self.state
                    .write()
                    .unwrap()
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
            if let Some(reason) = snap.pending_approval.as_ref().map(|p| p.reason.as_str()) {
                if let Some(granted_path) = ha_operators::tool_ops::extract_outside_workspace_path(reason) {
                    am.insert("grantedPaths".into(), json!([granted_path]));
                }
            }
            self.store.append(
                &self.store.journal_path(task_id),
                "task.approval_resolved",
                am,
            )?;

            let mut inp = BTreeMap::new();
            inp.insert("text".into(), Value::String(approve_note.clone()));
            if !images.is_empty() {
                if let Ok(v) = serde_json::to_value(&images) {
                    inp.insert("images".into(), v);
                }
            }
            self.store
                .append(&self.store.journal_path(task_id), "task.input", inp)?;
            let _ = self.waive_failed_depends_on(task_id, &approve_note);

            if self.config.provider_mode == "fake" {
                let summary = format!("审批通过后已完成任务：{approve_note}");
                let _ = commit_checkpoint(
                    &self.store,
                    task_id,
                    CommitCheckpointInput {
                        outcome: "succeeded".into(),
                        summary: summary.clone(),
                        turn_count: snap.turn_count + 1,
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
                );
                if let Err(err) = task_close_op(
                    &self.store,
                    task_id,
                    "admin",
                    &[],
                    "succeeded",
                    Some(&summary),
                ) {
                    eprintln!("[approval.approve] task_close_op failed for {task_id}: {err}");
                }
                if let Some(rebuilt) = self.store.rebuild_task_snapshot(task_id) {
                    self.state
                        .write()
                        .unwrap()
                        .tasks
                        .insert(task_id.to_string(), rebuilt);
                }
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
                self.state
                    .write()
                    .unwrap()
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

