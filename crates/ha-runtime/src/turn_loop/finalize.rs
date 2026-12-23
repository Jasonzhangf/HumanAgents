use std::sync::Arc;
use super::*;
use pipeline_runtime::ontology::CompositeChip;

fn is_valid_dispatcher_agent_key(candidate: &str, holder: &str) -> bool {
    let c = candidate.trim();
    !c.is_empty() && c != "user" && c != holder && c.contains(':')
}

impl KernelRuntime {
    /// Streaming callbacks have no Result channel. End the step with a durable
    /// failure and surface a separate journal error even if storage is down.
    pub(crate) fn report_checkpoint_failure(&self, task_id: &str, err: &ha_types::KernelError) {
        let message = format!("checkpoint 写入失败：{err}");
        let failure = BTreeMap::from([
            ("code".into(), json!("checkpoint.write_failed")),
            ("message".into(), json!(message)),
        ]);
        if let Err(write_err) = self.store.append(&self.store.journal_path(task_id), "task.failed", failure) {
            eprintln!("task {task_id}: {message}, failure journal: {write_err}");
        }
        self.broadcast_update("task.state_anomaly", json!({
            "taskId": task_id, "reason": "checkpoint.write_failed", "message": message,
        }));
    }

    pub(super) fn run_fake_turn(
        self: &Arc<Self>,
        task_id: &str,
        snap: &TaskSnapshot,
        holder: &str,
    ) -> Result<(), ha_types::KernelError> {
        let path = self.store.journal_path(task_id);
        let input = self.store.replay_fold(&path, None, |latest, entry| {
            if entry.kind == "task.input" {
                *latest = entry.data.get("rawUserText").or_else(|| entry.data.get("text"))
                    .or_else(|| entry.data.get("directive")).and_then(Value::as_str).map(str::to_owned);
            }
        });
        let directive = input.as_deref().unwrap_or(&snap.directive);
        let record_response = |text: &str| {
            self.store.append(&path, "model.text", BTreeMap::from([("text".into(), json!(text))]))
        };
        if directive.contains("[block]") {
            let reason = "需要权限审批：执行受限操作需上级或发起人批准";
            record_response(reason)?;
            self.escalate_task_blocked(
                task_id,
                ha_types::ApprovalKind::Permission,
                reason,
                holder,
            )?;
        } else if directive.contains("[ask]") {
            let reason = "请确认输出格式";
            record_response(reason)?;
            self.escalate_task_blocked(
                task_id,
                ha_types::ApprovalKind::Feedback,
                reason,
                holder,
            )?;
        } else {
            let retry = directive.contains("[retry]");
            if retry {
                for attempt in 1..=2u64 {
                    let mut rm = BTreeMap::new();
                    rm.insert("attempt".into(), Value::from(attempt));
                    rm.insert("delayMs".into(), Value::from(10u64));
                    rm.insert("error".into(), Value::String("transient 429".into()));
                    self.store.append(&path, "task.retry", rm)?;
                }
            }
            let summary = format!("已完成指令：{directive}");
            record_response(&summary)?;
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
                        process: Some(if retry {
                            "已自动退避重试 2 次并完成".into()
                        } else {
                            "rust-fake-provider".into()
                        }),
                        result: Some(summary.clone()),
                        key_facts: Vec::new(),
                        artifacts: Vec::new(),
                        file_changes: Vec::new(),
                    }),
                    recovery_state: None,
                },
            )?;
            if self.live_child_ids(task_id).is_empty() {
                let closed = task_close_op(
                    &self.store,
                    task_id,
                    "admin",
                    &[],
                    "succeeded",
                    Some(&summary),
                )?;
                self.write_state().tasks.insert(task_id.into(), Arc::new(closed));
            }
        }
        Ok(())
    }

    pub(crate) fn finalize_turn(
        self: &Arc<Self>,
        task_id: &str,
        live_turn_out: Option<crate::LiveTurnContext>,
    ) {
        let mut final_snap_for_notify: Option<TaskSnapshot> = None;
        if let Some(rebuilt) = self.store.rebuild_task_snapshot(task_id) {
            let status_row = ha_operators::status_projection_op::classify_task_status(rebuilt.status);
            let ended_terminally = rebuilt.stage == Some(ha_types::TaskStage::Closed)
                || status_row.ended_terminally_by_status;
            let is_shared_main = Self::is_shared_main_session_task(&rebuilt);
            let retain_warm_main_ctx =
                ha_operators::subjects::s5_turn_settlement::should_retain_warm_context(
                    is_shared_main,
                    rebuilt.archived,
                    rebuilt.status == ha_types::TaskStatus::Failed,
                );
            // Result producers own the commit. Cleanup must never manufacture
            // a result for a wait, rollback, interrupted or already closed turn.
            let rebuilt_ckpt_count = rebuilt.checkpoints.len();
            let mut to_store = rebuilt;
            if ended_terminally {
                Self::slim_cold_task_snapshot(&mut to_store);
            }
            final_snap_for_notify = Some(to_store.clone());
            self.write_state()
                .tasks
                .insert(task_id.to_string(), Arc::new(to_store));
            self.bump_tasks_version();
            if ended_terminally && !retain_warm_main_ctx {
                // Dedicated task ended terminally (or shared main session archived/Failed):
                // clear live turn context so disk never retains cold task histories.
                self.clear_live_turn_context(task_id);
            } else if let Some(mut ctx) = live_turn_out {
                // Non-terminal pause OR shared Explicit/CEO Main Session completing a turn
                // (`turn.end` / `task.close` -> reopened on next chat/ticket): persist warm
                // prefix so subsequent turns resume byte-identically (`can_resume_live = true`),
                // clamping `seen_journal_len` before any mid-turn external `task.input` arrival.
                ctx.checkpoint_count = rebuilt_ckpt_count;
                ctx.seen_journal_len =
                    self.compute_next_seen_journal_len(task_id, ctx.seen_journal_len);
                self.save_live_turn_context(task_id, ctx);
            }
        }
        {
            let mut st = self.write_state();
            st.active.remove(task_id);
            st.active_started_at.remove(task_id);
            st.abort_txs.remove(task_id);
            if let Some(ak) = final_snap_for_notify
                .as_ref()
                .and_then(|s| s.agent_key.clone())
            {
                Self::refresh_agent_idle_since_in_state(&mut st, &ak, None);
            }
        }
        let is_patrol_job_task = final_snap_for_notify
            .as_ref()
            .is_some_and(|snap| self.on_patrol_task_turn_finalized(snap));
        if !is_patrol_job_task {
            // Memory Agent post-task scan: record Layer 1 stream memory for normal tasks
            // (patrol job tasks commit memory strictly on delta/change via on_patrol_task_turn_finalized).
            drop(self.scan_completed_task_for_memory(task_id));
        }
        if let Some(snap) = final_snap_for_notify {
            if snap.stage == Some(ha_types::TaskStage::Closed)
                || matches!(
                    snap.status,
                    ha_types::TaskStatus::Succeeded | ha_types::TaskStatus::ReadyForReview
                )
            {
                if let Err(err) = self.complete_inbox_items_claimed_by(&snap.task_id) {
                    eprintln!(
                        "[finalize] auto complete claimed inbox items failed task={}: {err}",
                        snap.task_id
                    );
                }
            }
            if snap.dispatch_purpose.as_ref().is_some_and(|dp| {
                dp.kind == ha_types::DispatchPurposeKind::DeadUpstreamAudit
            }) {
                self.maybe_handoff_dead_upstream_audit_cleanup(&snap);
            }
            if snap.task_category == ha_types::TaskCategory::MemoryAudit
                && snap.status == ha_types::TaskStatus::Succeeded
            {
                self.record_completed_memory_audit_watermarks(&snap);
            }
            let ended_dead = snap.stage == Some(ha_types::TaskStage::Closed)
                || snap.status.is_terminal();
            if ended_dead {
                self.cascade_stop_live_descendants_on_parent_death(
                    &snap.task_id,
                    snap.status,
                    snap.stage == Some(ha_types::TaskStage::Closed),
                    snap.error
                        .as_ref()
                        .map(|e| e.message.as_str())
                        .unwrap_or("parent_terminal"),
                );
            }
            self.dispatch_table_driven_outcome_notification(&snap);
            if snap.status == ha_types::TaskStatus::ReadyForReview {
                self.ensure_ready_for_review_continuation(&snap);
            }
            if ended_dead
                || matches!(
                    snap.status,
                    ha_types::TaskStatus::Succeeded | ha_types::TaskStatus::ReadyForReview
                )
            {
                if let Err(err) = self.wake_dependency_dependents(&snap.task_id) {
                    eprintln!(
                        "[finalize] wake_dependency_dependents failed task={}: {err}",
                        snap.task_id
                    );
                }
                if let Some(pid) = snap.parent_task_id.as_deref() {
                    self.flush_parent_coalesced_wake_if_last_child(pid);
                }
            }
        }
        self.broadcast_update("task.updated", json!({ "taskId": task_id }));
    }

    /// Stage-2 handoff orchestrated through `S4_DEAD_UPSTREAM_CLEANUP_HANDOFF` (`DEAD_UPSTREAM_CLEANUP_HANDOFF_TABLE`).
    fn maybe_handoff_dead_upstream_audit_cleanup(self: &Arc<Self>, snap: &TaskSnapshot) {
        let plan = match crate::task_lifecycle::admit_dead_upstream_cleanup_handoff(
            self,
            &snap.task_id,
        ) {
            Ok(plan) => plan,
            Err(err) => {
                eprintln!(
                    "[finalize] dead-upstream cleanup handoff gate error task={}: {err}",
                    snap.task_id
                );
                return;
            }
        };
        let ha_types::AdmittedDeadUpstreamCleanupHandoff::DispatchCleanup(plan) = plan else {
            return;
        };
        let project_id = plan.project_id;
        let cwd = self.find_project_cwd(&project_id);
        match self.create_task(
            ha_operators::task_ops::TaskCreateInput {
                title: plan.title,
                directive: plan.directive,
                project_id: Some(project_id.clone()),
                creator_id: Some("user".to_string()),
                initial_owner: Some(plan.target_agent_key.clone()),
                agent_key: Some(plan.target_agent_key),
                workspace_cwd: cwd,
                task_kind: Some(ha_types::TaskKind::Fast),
                dispatch_purpose: Some(plan.dispatch_purpose),
                delivery_event_id: Some(plan.delivery_event_id),
                ..Default::default()
            },
            true,
            crate::CreateTrustLevel::Internal,
        ) {
            Ok(created) => {
                self.broadcast_update(
                    "task.updated",
                    json!({
                        "projectId": project_id,
                        "deadUpstreamAuditTaskId": plan.audit_task_id,
                        "deadUpstreamCleanupTaskId": created.snapshot.task_id,
                    }),
                );
            }
            Err(err) => {
                eprintln!(
                    "dead-upstream cleanup handoff failed for audit {}: {err}",
                    plan.audit_task_id
                );
            }
        }
    }

    /// Single-owner table-driven outcome notification driven by `TASK_OUTCOME_NOTIFICATION_TABLE`:
    /// - Manager acceptance, Reviewer receipt, failure, and standalone delegated results wake the
    ///   current owner via `S4_TASK_WAKEUP`; successful intermediate results with an automatic
    ///   successor are consumed by S4 without starting another Manager reasoning turn.
    /// - User-facing Explicit/CEO task stopping on `Succeeded`/`Failed`/`Blocked`/`Stopped`
    ///   guarantees a visible user-facing accounting summary in chat (deduplicated).
    pub(crate) fn dispatch_table_driven_outcome_notification(
        self: &Arc<Self>,
        snap: &TaskSnapshot,
    ) {
        let holder = snap
            .agent_key
            .as_deref()
            .or(snap.current_owner.as_deref())
            .unwrap_or("");
        if holder.trim().is_empty() {
            return;
        }
        let role = ConsoleAgentRole::from_agent_key(holder);
        let is_user_facing_role = ha_operators::status_projection_op::is_user_facing_role(role);
        let is_background_internal = snap.is_design_member()
            || snap.task_category == ha_types::TaskCategory::MemoryAudit
            || matches!(role, ConsoleAgentRole::Memory);
        let is_delegated_child = snap
            .parent_task_id
            .as_deref()
            .map(|p| !p.trim().is_empty())
            .unwrap_or(false)
            || snap
                .creator_id
                .as_deref()
                .map(|c| is_valid_dispatcher_agent_key(c, holder))
                .unwrap_or(false);
        let bucket = ha_operators::fsm::TaskOutcomeStatusBucket::classify(
            snap.status,
            snap.stage == Some(ha_types::TaskStage::Closed),
        );
        let has_automatic_successor = bucket
            == ha_operators::fsm::TaskOutcomeStatusBucket::SucceededOrClosed
            && self.read_state().tasks.values().any(|candidate| {
                !candidate.archived
                    && candidate.depends_on.iter().any(|dependency| dependency == &snap.task_id)
                    && ha_operators::dag_sched_op::dependency_edge_readiness(
                        snap,
                        candidate.dependency_requirements
                            .get(&snap.task_id)
                            .copied()
                            .unwrap_or_default(),
                    ) == ha_operators::dag_sched_op::DependencyReadiness::Satisfied
                    && matches!(
                        candidate.status,
                        ha_types::TaskStatus::Created
                            | ha_types::TaskStatus::Queued
                            | ha_types::TaskStatus::Running
                            | ha_types::TaskStatus::Waiting
                    )
            });
        let action = ha_operators::fsm::evaluate_task_outcome_notification_table(
            ha_operators::fsm::TaskOutcomeNotifyFacts {
                is_user_facing_role,
                is_delegated_child,
                is_background_internal,
                status_bucket: bucket,
                requires_manager_acceptance: snap.requires_manager_acceptance,
                is_reviewer: snap.subagent_role == Some(ha_types::SubagentRole::Reviewer),
                has_automatic_successor,
            },
        );

        let status_label = match bucket {
            ha_operators::fsm::TaskOutcomeStatusBucket::SucceededOrClosed => "已完成",
            ha_operators::fsm::TaskOutcomeStatusBucket::Failed => "执行失败",
            ha_operators::fsm::TaskOutcomeStatusBucket::Blocked => "受阻卡住",
            ha_operators::fsm::TaskOutcomeStatusBucket::Stopped => "已停止",
            ha_operators::fsm::TaskOutcomeStatusBucket::Live => return,
        };
        let full_snap = self.store.rebuild_task_snapshot(&snap.task_id);
        let compressed_result_full: Option<String> = full_snap
            .as_ref()
            .into_iter()
            .chain(std::iter::once(snap))
            .find_map(|s| {
                s.checkpoint
                    .as_ref()
                    .filter(|c| c.turn_count == s.turn_count)
                    .and_then(|c| c.compressed.as_ref())
                    .and_then(|cc| cc.result.as_deref())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(|s| s.chars().take(6_000).collect())
            });
        let detail: &str = snap
            .pending_approval
            .as_ref()
            .map(|p| p.reason.trim())
            .filter(|s| !s.is_empty())
            .or_else(|| {
                snap.error
                    .as_ref()
                    .map(|e| e.message.trim())
                    .filter(|s| !s.is_empty())
            })
            .or(compressed_result_full.as_deref())
            .or_else(|| {
                snap.checkpoint
                    .as_ref()
                    .filter(|c| c.turn_count == snap.turn_count)
                    .map(|c| c.summary.trim())
                    .filter(|s| !s.is_empty())
            })
            .or_else(|| {
                snap.progress_note
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            })
            .unwrap_or("无附加摘要");

        match action {
            ha_operators::fsm::TaskOutcomeNotifyAction::None => {}
            ha_operators::fsm::TaskOutcomeNotifyAction::WakeParentToReport => {
                // `escalate_task_blocked_internal` already persisted the approval and woke its
                // `current_approver` (typically `<project>:explicit`). Do not double-wake or log
                // a spurious missing-checkpoint error here.
                if bucket == ha_operators::fsm::TaskOutcomeStatusBucket::Blocked
                    && snap.pending_approval.is_some()
                {
                    return;
                }
                // Successful delivery uses its checkpoint identity. Failures/blocks/stops that
                // occurred before checkpoint creation use the matching durable Journal sequence.
                let journal_delivery_id =
                    ha_operators::fsm::resolve_outcome_delivery_journal_kind(bucket)
                        .and_then(|kind| {
                            let entries = self.store.replay(&self.store.journal_path(&snap.task_id));
                            entries
                                .iter()
                                .rev()
                                .find(|event| event.kind == kind)
                                .or_else(|| {
                                    (bucket == ha_operators::fsm::TaskOutcomeStatusBucket::Stopped)
                                        .then(|| {
                                            entries
                                                .iter()
                                                .rev()
                                                .find(|event| event.kind == "task.handoff")
                                        })
                                        .flatten()
                                })
                                .map(|event| format!("{}:{}:{}", snap.task_id, event.kind, event.seq))
                        });
                let delivery_event_id = journal_delivery_id.or_else(|| {
                    snap.checkpoint
                        .as_ref()
                        .map(|checkpoint| checkpoint.checkpoint_id.clone())
                        .filter(|id| !id.trim().is_empty())
                });
                let Some(delivery_event_id) = delivery_event_id else {
                    eprintln!("ERROR: completed delegated task {} has no checkpoint delivery identity", snap.task_id);
                    return;
                };
                let parent_id = snap
                    .parent_task_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let parent_snap = parent_id.and_then(|pid| {
                    self.read_state()
                        .tasks
                        .get(pid)
                        .cloned()
                        .or_else(|| self.store.rebuild_task_snapshot(pid).map(Arc::new))
                });
                if let Some(ref p) = parent_snap {
                    if snap
                        .parent_branch_epoch
                        .is_some_and(|ep| ep != p.branch_epoch)
                    {
                        eprintln!(
                            "[finalize] fence stale branch child wakeup: child={} child_epoch={:?} parent={} parent_epoch={}",
                            snap.task_id, snap.parent_branch_epoch, p.task_id, p.branch_epoch
                        );
                        return;
                    }
                }
                let recipient_agent_key = parent_snap
                    .as_ref()
                    .and_then(|p| p.agent_key.as_deref().or(p.current_owner.as_deref()))
                    .or(snap.creator_id.as_deref())
                    .unwrap_or("");
                let recipient_is_user_facing =
                    ha_types::is_user_facing_agent_key(recipient_agent_key);
                let is_reviewer = snap.subagent_role == Some(ha_types::SubagentRole::Reviewer);
                let current_receipt = if is_reviewer
                    && bucket == ha_operators::fsm::TaskOutcomeStatusBucket::SucceededOrClosed
                {
                    parent_id
                        .and_then(|parent_id| {
                            self.store
                                .rebuild_task_snapshot(parent_id)
                                .map(|parent| (parent_id, parent))
                        })
                        .and_then(|(parent_id, parent)| {
                            parent.review_receipts.last().cloned().and_then(|receipt| {
                                (receipt.reviewer_task_id == snap.task_id
                                    && receipt.reviewed_task_id.as_deref() == Some(parent_id)
                                    && receipt
                                        .reviewed_delivery_version
                                        .is_some_and(|v| v <= parent.delivery_version))
                                .then_some((parent.delivery_version, receipt))
                            })
                        })
                } else {
                    None
                };
                let child_snap_ref = full_snap.as_ref().unwrap_or(snap);
                let changed_files = ha_operators::review_op::collect_task_changed_paths_pure(
                    child_snap_ref,
                    std::iter::empty::<&TaskSnapshot>(),
                );
                let latest_verification_pair = (!is_reviewer)
                    .then(|| child_snap_ref.latest_verification.clone())
                    .flatten();
                let review_tier_label = if !is_reviewer && !changed_files.is_empty() {
                    ha_operators::review_op::classify_review_tier_from_paths(
                        &changed_files,
                        latest_verification_pair.as_ref().is_some_and(|(ok, _)| *ok),
                    )
                    .ok()
                    .map(|tier| tier.label())
                } else {
                    None
                };
                let notice_ctx = ha_operators::subjects::s5_close_turn_execution_plan::DelegatedOutcomeNoticeContext {
                    task_id: &snap.task_id,
                    task_title: &snap.title,
                    holder,
                    status_label,
                    detail,
                    current_delivery_version: current_receipt.as_ref().map(|(ver, _)| *ver),
                    receipt: current_receipt.as_ref().map(|(_, rec)| rec),
                    changed_files: &changed_files,
                    latest_verification: latest_verification_pair.as_ref().map(|(_, s)| s.as_str()),
                    review_tier_label,
                };
                let notice = ha_operators::subjects::s5_close_turn_execution_plan::s5_delegated_outcome_notice_plan()
                    .run(
                        &notice_ctx,
                        ha_operators::subjects::s5_close_turn_execution_plan::DelegatedOutcomeNoticeRequest {
                            is_reviewer,
                            has_current_receipt: current_receipt.is_some(),
                            recipient_is_user_facing,
                            has_parent_task_id: parent_id.is_some(),
                        },
                    )
                    .expect("S5DelegatedOutcomeNoticePlan is pure");
                let mut woken = false;
                let mut parent_has_delivery = false;
                let mut parent_cannot_wake = parent_id.is_none();
                if let Some(pid) = parent_id {
                    let parent_snap = self.get_task(pid).map(|t| t.snapshot);
                    parent_cannot_wake = parent_snap.as_ref().is_none_or(|p| {
                        p.archived
                            || p.stage == Some(ha_types::TaskStage::Closed)
                            || p.status.is_terminal()
                    });
                    parent_has_delivery = parent_snap.as_ref().is_some_and(|p| {
                        p.consumed_delivery_ids
                            .iter()
                            .any(|id| id == &delivery_event_id)
                    }) || self
                        .store
                        .replay(&self.store.journal_path(pid))
                        .iter()
                        .any(|event| {
                            event.kind == "task.input"
                                && event.data.get("deliveryEventId").and_then(Value::as_str)
                                    == Some(delivery_event_id.as_str())
                        });
                    if !parent_cannot_wake {
                        let progress = ha_operators::subjects::s11_session_live_projection::build_parent_child_outcome_progress_note(
                            &snap.title,
                            status_label,
                            detail,
                            current_receipt
                                .as_ref()
                                .map(|_| "独立审查结论已交回")
                                .or_else(|| {
                                    (bucket == ha_operators::fsm::TaskOutcomeStatusBucket::SucceededOrClosed)
                                        .then_some("结果已交回验收")
                                }),
                        );
                        match self.wake_task_with_correlated_input(
                            pid,
                            &notice,
                            "delegated_task_outcome",
                            Some(&progress),
                            "task_outcome",
                            Some(&delivery_event_id),
                        ) {
                            Ok(delivered) => woken = delivered,
                            Err(error) => eprintln!(
                                "ERROR: failed to return task outcome {} to parent {} (delivery {}): {error}",
                                snap.task_id, pid, delivery_event_id
                            ),
                        }
                        parent_has_delivery |= self
                            .store
                            .replay(&self.store.journal_path(pid))
                            .iter()
                            .any(|event| {
                                event.kind == "task.input"
                                    && event.data.get("deliveryEventId").and_then(Value::as_str)
                                        == Some(delivery_event_id.as_str())
                            });
                    }
                    // Parent already consumed this delivery while closed: close child synchronously.
                    if parent_cannot_wake && parent_has_delivery {
                        let close_outcome = if bucket
                            == ha_operators::fsm::TaskOutcomeStatusBucket::SucceededOrClosed
                        {
                            "succeeded"
                        } else {
                            "failed"
                        };
                        let close_delivery = if close_outcome == "succeeded" {
                            ha_types::DeliveryOutcome::HandedOff
                        } else {
                            ha_types::DeliveryOutcome::Rejected
                        };
                        let summary = format!(
                            "父任务 {pid} 已消费交付 {delivery_event_id}，子任务同步关闭。"
                        );
                        match ha_operators::task_ops::task_close_with_delivery_op(
                            &self.store,
                            &snap.task_id,
                            "admin",
                            &[],
                            close_outcome,
                            Some(&summary),
                            Some(close_delivery),
                        ) {
                            Ok(closed) => {
                                self.cache_task_snapshot(&snap.task_id, closed.clone());
                                self.broadcast_update(
                                    "task.updated",
                                    json!({
                                        "taskId": snap.task_id,
                                        "status": serde_json::to_value(closed.status).unwrap_or(Value::Null),
                                        "stage": closed.stage.and_then(|s| serde_json::to_value(s).ok()),
                                        "closedAfterParentConsumedDelivery": delivery_event_id,
                                    }),
                                );
                                let _ = self.wake_dependency_dependents(&snap.task_id);
                                self.flush_parent_coalesced_wake_if_last_child(pid);
                                woken = true;
                            }
                            Err(error) => eprintln!(
                                "ERROR: failed to close child {} after parent {} consumed delivery {}: {error}",
                                snap.task_id, pid, delivery_event_id
                            ),
                        }
                    }
                }
                if !woken && !parent_has_delivery {
                    let valid_creator = snap
                        .creator_id
                        .as_deref()
                        .map(str::trim)
                        .filter(|c| is_valid_dispatcher_agent_key(c, holder));
                    let project_id = snap
                        .project_id
                        .as_deref()
                        .map(str::trim)
                        .filter(|p| !p.is_empty())
                        .unwrap_or_else(|| ha_types::project_id_from_agent_key(holder));
                    let target_explicit = if project_id.is_empty()
                        || ha_types::is_global_project(project_id)
                    {
                        DEFAULT_CEO_AGENT_KEY.to_string()
                    } else {
                        ha_types::default_explicit_agent_for_project(project_id)
                    };
                    let is_anomaly_bucket = matches!(
                        bucket,
                        ha_operators::fsm::TaskOutcomeStatusBucket::Failed
                            | ha_operators::fsm::TaskOutcomeStatusBucket::Blocked
                    );
                    let fallback = ha_operators::fsm::resolve_anomaly_escalation_fallback(
                        valid_creator.is_some(),
                        parent_cannot_wake,
                        is_anomaly_bucket,
                        holder == target_explicit,
                    );
                    match fallback {
                        ha_operators::fsm::AnomalyEscalationFallback::UseCreator => {
                            let creator = valid_creator.expect("valid creator when UseCreator");
                            let delivered = self.wake_idle_ticket_holder_for_delivery(
                                creator,
                                snap.project_id.as_deref(),
                                "delegated_task_outcome",
                                &notice,
                                Some(&delivery_event_id),
                            );
                            if !delivered {
                                eprintln!(
                                    "ERROR: no active delivery route for task outcome {} to creator {} (delivery {}); child journal retains the result",
                                    snap.task_id, creator, delivery_event_id
                                );
                            }
                        }
                        ha_operators::fsm::AnomalyEscalationFallback::EscalateProjectExplicit => {
                            let escalation_notice = format!(
                                "[后台异常升级 · 请交互 Agent 处置并交代用户]\n后台任务「{}」（`{}`）状态为「{}」，且无活跃父任务接手处理。\n详情：{detail}\n\n请交互 Agent（`{target_explicit}`）接管研判，决定重试/改派或向用户明确说明。",
                                snap.title, snap.task_id, status_label
                            );
                            let delivered = self.wake_idle_ticket_holder_for_delivery(
                                &target_explicit,
                                snap.project_id.as_deref(),
                                "anomaly_escalation_to_explicit",
                                &escalation_notice,
                                Some(&delivery_event_id),
                            );
                            if !delivered {
                                eprintln!(
                                    "ERROR: no active delivery route for anomaly escalation {} to explicit {} (delivery {}); task journal retains the result",
                                    snap.task_id, target_explicit, delivery_event_id
                                );
                            }
                        }
                        ha_operators::fsm::AnomalyEscalationFallback::None => {}
                    }
                }
            }
            ha_operators::fsm::TaskOutcomeNotifyAction::ReportDirectlyToUser => {
                if bucket == ha_operators::fsm::TaskOutcomeStatusBucket::SucceededOrClosed
                    && snap.stage != Some(ha_types::TaskStage::Closed)
                    && self.has_inflight_delegations(&snap.task_id)
                {
                    return;
                }
                // Only auto-post a visible status accounting when the Explicit/CEO session
                // stopped due to Failed / Blocked / Stopped, OR finished without posting a
                // conclusion message yet. Deduplicate strictly against recent chat messages.
                let outcome_str = match bucket {
                    ha_operators::fsm::TaskOutcomeStatusBucket::SucceededOrClosed => "succeeded",
                    ha_operators::fsm::TaskOutcomeStatusBucket::Failed => "failed",
                    ha_operators::fsm::TaskOutcomeStatusBucket::Blocked => "blocked",
                    ha_operators::fsm::TaskOutcomeStatusBucket::Stopped => "stopped",
                    ha_operators::fsm::TaskOutcomeStatusBucket::Live => return,
                };
                let (report, summary_opt) = match bucket {
                    ha_operators::fsm::TaskOutcomeStatusBucket::SucceededOrClosed => {
                        let compressed_result = full_snap
                            .as_ref()
                            .into_iter()
                            .chain(std::iter::once(snap))
                            .find_map(|s| {
                                s.checkpoint
                                    .as_ref()
                                    .filter(|c| c.turn_count == s.turn_count)
                                    .and_then(|c| c.compressed.as_ref())
                                    .and_then(|cc| cc.result.as_deref())
                                    .map(str::trim)
                                    .filter(|s| !s.is_empty())
                                    .map(ToString::to_string)
                            });
                        let journal_entries =
                            self.store.replay(&self.store.journal_path(&snap.task_id));
                        let turn_slice = match journal_entries.iter().rposition(|e| e.kind == "task.started") {
                            Some(pos) => &journal_entries[pos + 1..],
                            None => journal_entries.as_slice(),
                        };
                        let latest_model_text = || {
                            turn_slice
                                .iter()
                                .rev()
                                .find(|e| e.kind == "model.text")
                                .and_then(|e| {
                                    e.data
                                        .get("text")
                                        .and_then(Value::as_str)
                                        .map(str::trim)
                                        .filter(|s| !s.is_empty())
                                        .map(ToString::to_string)
                                })
                        };
                        let ckpt_summary = full_snap
                            .as_ref()
                            .into_iter()
                            .chain(std::iter::once(snap))
                            .find_map(|s| {
                                s.checkpoint
                                    .as_ref()
                                    .map(|c| c.summary.trim())
                                    .filter(|s| !s.is_empty())
                                    .map(ToString::to_string)
                            });
                        let body = compressed_result
                            .or_else(latest_model_text)
                            .unwrap_or_else(|| {
                                if detail == "无附加摘要" {
                                    format!("任务「{}」已完成。", snap.title)
                                } else {
                                    detail.to_string()
                                }
                            });
                        (body, ckpt_summary)
                    }
                    ha_operators::fsm::TaskOutcomeStatusBucket::Failed => (
                        format!("【任务失败交代】任务「{}」因异常停止：{detail}", snap.title),
                        Some(detail.chars().take(160).collect()),
                    ),
                    ha_operators::fsm::TaskOutcomeStatusBucket::Blocked => (
                        format!("【任务受阻交代】任务「{}」当前受阻：{detail}", snap.title),
                        Some(detail.chars().take(160).collect()),
                    ),
                    ha_operators::fsm::TaskOutcomeStatusBucket::Stopped => {
                        if detail.eq_ignore_ascii_case("steered")
                            || detail.contains("已停止：steered")
                            || detail.contains("steered")
                        {
                            return;
                        }
                        (
                            format!("【任务已停止】任务「{}」已停止：{detail}", snap.title),
                            Some(detail.chars().take(160).collect()),
                        )
                    }
                    ha_operators::fsm::TaskOutcomeStatusBucket::Live => return,
                };
                let auth_snap = full_snap.as_ref().unwrap_or(snap);
                let meta = self.build_task_conclusion_meta(
                    auth_snap,
                    outcome_str,
                    summary_opt.as_deref(),
                );
                self.append_task_conclusion_chat_with_meta(
                    &report,
                    holder,
                    &snap.task_id,
                    Some(&meta),
                );
            }
        }
    }
}

#[cfg(test)]
mod universal_dispatch_return_tests {
    use super::*;
    use ha_config::{resolve_kernel_config, ConfigOverrides};
    use ha_operators::task_ops::TaskCreateInput;
    use ha_types::{SubagentRole, TaskStatus};
    use std::path::PathBuf;

    fn make_rt(tag: &str) -> (Arc<KernelRuntime>, PathBuf) {
        let base_tmp = PathBuf::from("/Volumes/extension/tmp/humanagent");
        std::fs::create_dir_all(&base_tmp).unwrap();
        let dir = base_tmp.join(format!("finalize-return-{tag}-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        (KernelRuntime::new(cfg, true), dir)
    }

    fn cleanup_test_dir(dir: &std::path::Path) {
        let _cleanup = std::fs::remove_dir_all(dir);
    }

    fn append_done_checkpoint(rt: &Arc<KernelRuntime>, tid: &str, ckpt_id: &str) -> TaskSnapshot {
        rt.store
            .append(
                &rt.store.journal_path(tid),
                "checkpoint",
                [
                    ("checkpointId".into(), json!(ckpt_id)),
                    ("title".into(), json!("Done")),
                    ("summary".into(), json!("Completed cleanly")),
                    ("outcome".into(), json!("succeeded")),
                    ("turnCount".into(), json!(1)),
                ]
                .into(),
            )
            .unwrap();
        let mut snap = rt.store.rebuild_task_snapshot(tid).unwrap();
        snap.status = TaskStatus::Succeeded;
        snap
    }

    #[tokio::test]
    async fn finalize_wakes_exact_dispatcher_for_tech_master_patrol_and_standalone_creator() {
        let (rt, dir) = make_rt("all-roles");
        let ws = rt.create_workspace_with_machine("Finalize WS", &dir.display().to_string(), None, None);
        let proj_id = ws.projects[0].id.clone();
        rt.pause_project(&proj_id).await;
        let tm_key = format!("{proj_id}:tech_master");
        let imp_key = format!("{proj_id}:implicit");
        let patrol_key = format!("{proj_id}:patrol");

        // 1. TechMaster dry-run shadow child wakes parent TechMaster task.
        let tm_parent = rt
            .create_task(
                TaskCreateInput {
                    title: "TM parent".into(),
                    directive: "upgrade skill".into(),
                    project_id: Some(proj_id.clone()),
                    initial_owner: Some(tm_key.clone()),
                    agent_key: Some(tm_key.clone()),
                    manager_id: Some(tm_key.clone()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot
            .task_id;
        let dr = rt
            .manage_hot_override_json_with_caller(
                "web-search",
                &json!({
                    "action": "dry_run",
                    "kind": "skill",
                    "id": "web-search",
                    "content": "---\nname: web-search\ndescription: test\n---\n# Test",
                    "mode": "overlay",
                    "directive": "compare"
                }),
                Some(&tm_parent),
            )
            .unwrap();
        let shadow_tid = dr["shadowTaskId"].as_str().unwrap().to_string();
        let ckpt_shadow = format!("ckpt-shadow-{}", uuid::Uuid::new_v4().simple());
        let shadow_snap = append_done_checkpoint(&rt, &shadow_tid, &ckpt_shadow);
        rt.dispatch_table_driven_outcome_notification(&shadow_snap);
        assert!(rt
            .store
            .replay(&rt.store.journal_path(&tm_parent))
            .iter()
            .any(|e| {
                e.kind == "task.input"
                    && e.data.get("source").and_then(Value::as_str) == Some("task_outcome")
                    && e.data.get("deliveryEventId").and_then(Value::as_str)
                        == Some(ckpt_shadow.as_str())
            }));

        // 2. Patrol parent wakes from delegated worker child.
        let patrol_parent = rt
            .create_task(
                TaskCreateInput {
                    title: "Patrol parent".into(),
                    directive: "patrol".into(),
                    project_id: Some(proj_id.clone()),
                    initial_owner: Some(patrol_key.clone()),
                    agent_key: Some(patrol_key.clone()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot
            .task_id;
        let patrol_child = rt
            .create_task(
                TaskCreateInput {
                    title: "Patrol child".into(),
                    directive: "check".into(),
                    project_id: Some(proj_id.clone()),
                    parent_task_id: Some(patrol_parent.clone()),
                    initial_owner: Some(imp_key.clone()),
                    agent_key: Some(imp_key.clone()),
                    creator_id: Some(patrol_key.clone()),
                    subagent_role: Some(SubagentRole::Worker),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot
            .task_id;
        let ckpt_patrol = format!("ckpt-patrol-{}", uuid::Uuid::new_v4().simple());
        let patrol_snap = append_done_checkpoint(&rt, &patrol_child, &ckpt_patrol);
        rt.dispatch_table_driven_outcome_notification(&patrol_snap);
        assert!(rt
            .store
            .replay(&rt.store.journal_path(&patrol_parent))
            .iter()
            .any(|e| {
                e.kind == "task.input"
                    && e.data.get("deliveryEventId").and_then(Value::as_str)
                        == Some(ckpt_patrol.as_str())
            }));

        // 3. Standalone child with only creator_id = proj:tech_master wakes TechMaster main session.
        let standalone = rt
            .create_task(
                TaskCreateInput {
                    title: "Standalone TM child".into(),
                    directive: "research".into(),
                    project_id: Some(proj_id.clone()),
                    initial_owner: Some(imp_key.clone()),
                    agent_key: Some(imp_key.clone()),
                    creator_id: Some(tm_key.clone()),
                    subagent_role: Some(SubagentRole::TechMaster),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot
            .task_id;
        let ckpt_solo = format!("ckpt-solo-{}", uuid::Uuid::new_v4().simple());
        let solo_snap = append_done_checkpoint(&rt, &standalone, &ckpt_solo);
        rt.dispatch_table_driven_outcome_notification(&solo_snap);
        assert!(rt
            .store
            .replay(&rt.store.journal_path(&tm_parent))
            .iter()
            .any(|e| {
                e.kind == "task.input"
                    && e.data.get("deliveryEventId").and_then(Value::as_str)
                        == Some(ckpt_solo.as_str())
            }));

        cleanup_test_dir(&dir);
    }

    #[tokio::test]
    async fn finalize_derives_journal_delivery_id_skips_approval_double_wake_and_escalates_orphans_to_explicit() {
        let (rt, dir) = make_rt("anomaly-escalation");
        let ws = rt.create_workspace_with_machine("Anomaly WS", &dir.display().to_string(), None, None);
        let proj_id = ws.projects[0].id.clone();
        rt.pause_project(&proj_id).await;
        let exp_key = format!("{proj_id}:explicit");
        let imp_key = format!("{proj_id}:implicit");

        // Explicit main session anchor.
        let exp_task = rt
            .create_task(
                TaskCreateInput {
                    title: "Explicit main".into(),
                    directive: "serve user".into(),
                    project_id: Some(proj_id.clone()),
                    initial_owner: Some(exp_key.clone()),
                    agent_key: Some(exp_key.clone()),
                    manager_id: Some(exp_key.clone()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot
            .task_id;

        // 1. Delegated task stopped WITHOUT checkpoint still derives task.stopped delivery ID and wakes parent.
        let imp_parent = rt
            .create_task(
                TaskCreateInput {
                    title: "Lead parent".into(),
                    directive: "lead".into(),
                    project_id: Some(proj_id.clone()),
                    initial_owner: Some(imp_key.clone()),
                    agent_key: Some(imp_key.clone()),
                    creator_id: Some(exp_key.clone()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot
            .task_id;
        let stopped_child = rt
            .create_task(
                TaskCreateInput {
                    title: "Stopped child no ckpt".into(),
                    directive: "work".into(),
                    project_id: Some(proj_id.clone()),
                    parent_task_id: Some(imp_parent.clone()),
                    initial_owner: Some(imp_key.clone()),
                    agent_key: Some(imp_key.clone()),
                    creator_id: Some(imp_key.clone()),
                    subagent_role: Some(SubagentRole::Worker),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot
            .task_id;
        let stop_entry = rt
            .store
            .append(
                &rt.store.journal_path(&stopped_child),
                "task.stopped",
                [("reason".into(), json!("manual stop"))].into(),
            )
            .unwrap();
        let mut stopped_snap = rt.store.rebuild_task_snapshot(&stopped_child).unwrap();
        stopped_snap.status = TaskStatus::Stopped;
        stopped_snap.checkpoint = None;
        rt.dispatch_table_driven_outcome_notification(&stopped_snap);
        let expected_stop_id = format!("{stopped_child}:task.stopped:{}", stop_entry.seq);
        assert!(rt
            .store
            .replay(&rt.store.journal_path(&imp_parent))
            .iter()
            .any(|e| {
                e.kind == "task.input"
                    && e.data.get("deliveryEventId").and_then(Value::as_str)
                        == Some(expected_stop_id.as_str())
            }));

        // 2. Blocked with pending_approval skips duplicate wakeup in finalize.
        let blocked_child = rt
            .create_task(
                TaskCreateInput {
                    title: "Blocked child approval".into(),
                    directive: "work".into(),
                    project_id: Some(proj_id.clone()),
                    parent_task_id: Some(imp_parent.clone()),
                    initial_owner: Some(imp_key.clone()),
                    agent_key: Some(imp_key.clone()),
                    creator_id: Some(imp_key.clone()),
                    subagent_role: Some(SubagentRole::Worker),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot
            .task_id;
        let blk_entry = rt
            .store
            .append(
                &rt.store.journal_path(&blocked_child),
                "task.blocked",
                [
                    ("reason".into(), json!("needs approval")),
                    (
                        "approval".into(),
                        json!({
                            "approvalId": "apr-test-1",
                            "kind": "feedback",
                            "reason": "needs approval",
                            "requestedBy": imp_key,
                            "originInitiator": exp_key,
                            "currentApprover": exp_key,
                            "escalationChain": [imp_key, exp_key],
                            "createdAt": "2026-12-23T01:00:00Z",
                            "requiresHuman": false
                        }),
                    ),
                ]
                .into(),
            )
            .unwrap();
        let blocked_snap = rt.store.rebuild_task_snapshot(&blocked_child).unwrap();
        let expected_blk_id = format!("{blocked_child}:task.blocked:{}", blk_entry.seq);
        rt.dispatch_table_driven_outcome_notification(&blocked_snap);
        assert!(!rt
            .store
            .replay(&rt.store.journal_path(&imp_parent))
            .iter()
            .any(|e| {
                e.kind == "task.input"
                    && e.data.get("deliveryEventId").and_then(Value::as_str)
                        == Some(expected_blk_id.as_str())
            }));

        // 3. Non-delegated :implicit failure escalates to <project>:explicit.
        let orphan_imp = rt
            .create_task(
                TaskCreateInput {
                    title: "Orphan implicit lead".into(),
                    directive: "lead".into(),
                    project_id: Some(proj_id.clone()),
                    initial_owner: Some(imp_key.clone()),
                    agent_key: Some(imp_key.clone()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot
            .task_id;
        let fail_entry = rt
            .store
            .append(
                &rt.store.journal_path(&orphan_imp),
                "task.failed",
                [("message".into(), json!("admission crashed"))].into(),
            )
            .unwrap();
        let orphan_snap = rt.store.rebuild_task_snapshot(&orphan_imp).unwrap();
        let expected_fail_id = format!("{orphan_imp}:task.failed:{}", fail_entry.seq);
        rt.dispatch_table_driven_outcome_notification(&orphan_snap);
        assert!(rt
            .store
            .replay(&rt.store.journal_path(&exp_task))
            .iter()
            .any(|e| {
                e.kind == "task.input"
                    && e.data.get("deliveryEventId").and_then(Value::as_str)
                        == Some(expected_fail_id.as_str())
            }));

        // 4. list_pending_approvals_for_agent excludes bare Waiting+Executing tasks.
        let waiting_exec = rt
            .create_task(
                TaskCreateInput {
                    title: "Waiting executing".into(),
                    directive: "wait for child".into(),
                    project_id: Some(proj_id.clone()),
                    initial_owner: Some(imp_key.clone()),
                    agent_key: Some(imp_key.clone()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot
            .task_id;
        rt.store
            .append(
                &rt.store.journal_path(&waiting_exec),
                "task.updated",
                [
                    ("status".into(), json!("waiting")),
                    ("stage".into(), json!("executing")),
                ]
                .into(),
            )
            .unwrap();
        if let Some(rebuilt) = rt.store.rebuild_task_snapshot(&waiting_exec) {
            rt.write_state().tasks.insert(waiting_exec.clone(), Arc::new(rebuilt));
        }
        let approvals = rt.list_pending_approvals_for_agent(Some(&exp_key));
        assert!(
            !approvals.iter().any(|p| p.snapshot.task_id == waiting_exec),
            "bare Waiting+Executing task must not leak into approvals"
        );

        cleanup_test_dir(&dir);
    }
}
