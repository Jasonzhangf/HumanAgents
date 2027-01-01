// @evolution:slow-bedrock
use super::*;
use crate::RecordTaskInput;
use pipeline_runtime::ontology::CompositeChip;
use std::sync::Arc;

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
                self.write_scheduler().tasks.insert(task_id.into(), Arc::new(closed));
            }
        }
        Ok(())
    }

    #[doc(hidden)]
    pub fn finalize_turn(
        self: &Arc<Self>,
        task_id: &str,
        live_turn_out: Option<crate::LiveTurnContext>,
    ) {
        let mut final_snap_for_notify: Option<TaskSnapshot> = None;
        if let Some(rebuilt) = self.store.rebuild_task_snapshot(task_id) {
            let status_row = ha_operators::status_projection_op::classify_task_status(rebuilt.status);
            let ended_terminally = rebuilt.stage == Some(ha_types::TaskStage::Closed)
                || status_row.ended_terminally_by_status;
            let rebuilt_ckpt_count = rebuilt.checkpoints.len();
            let committed_new_checkpoint = live_turn_out
                .as_ref()
                .is_some_and(|ctx| rebuilt_ckpt_count > ctx.checkpoint_count);
            let retain_pct = self
                .bedrock_tunables()
                .context
                .live_context_retain_watermark_percent
                .clamp(15, 85) as usize;
            let watermark_tokens = (self.config.context_window_tokens * retain_pct) / 100;
            let latest_input_tokens = rebuilt
                .agent_key
                .as_deref()
                .and_then(|ak| self.latest_task_usage_input_tokens(task_id, ak))
                .or_else(|| {
                    live_turn_out.as_ref().map(|ctx| {
                        ctx.messages
                            .iter()
                            .map(|m| m.content.chars().count() / 4)
                            .sum::<usize>() as u64
                    })
                })
                .unwrap_or(0);
            let exceeds_context_watermark = (latest_input_tokens as usize) >= watermark_tokens;
            let retain_live_turn_ctx =
                ha_operators::subjects::s5_turn_settlement::should_retain_live_turn_context(
                    ha_operators::subjects::s5_turn_settlement::LiveTurnContextRetentionInput {
                        is_shared_main: Self::is_shared_main_session_task(&rebuilt),
                        stage_is_closed: rebuilt.stage == Some(ha_types::TaskStage::Closed),
                        status_is_terminal: status_row.ended_terminally_by_status,
                        status_is_succeeded: rebuilt.status == ha_types::TaskStatus::Succeeded,
                        committed_new_checkpoint,
                        exceeds_context_watermark,
                    },
                );
            // Result producers own the commit. Cleanup must never manufacture
            // a result for a wait, rollback, interrupted or already closed turn.
            // A semantic save committed after the live layout was built owns recovery.
            // Never stamp pre-compaction messages with the new checkpoint cursor.
            let unseen_compaction = committed_new_checkpoint
                && rebuilt.checkpoint.as_ref().is_some_and(|ck| {
                    ck.compaction_status == ha_types::CheckpointCompactionStatus::Compacted
                });
            let mut to_store = rebuilt;
            if ended_terminally {
                Self::slim_cold_task_snapshot(&mut to_store);
            }
            final_snap_for_notify = Some(to_store.clone());
            self.write_scheduler()
                .tasks
                .insert(task_id.to_string(), Arc::new(to_store));
            self.bump_tasks_version();
            if !retain_live_turn_ctx || unseen_compaction {
                // Terminal turns OR checkpoints at/above the 45% context watermark clear live
                // history so context resets to System + Tools + Checkpoints cleanly.
                self.clear_live_turn_context(task_id);
            } else if let Some(mut ctx) = live_turn_out {
                // Non-terminal turns below the 45% watermark (including cooperative `turn.end` /
                // `steer` checkpoints) retain warm live prefix to preserve cross-turn KV cache.
                ctx.checkpoint_count = rebuilt_ckpt_count;
                ctx.seen_journal_len =
                    self.compute_next_seen_journal_len(task_id, ctx.seen_journal_len);
                self.save_live_turn_context(task_id, ctx);
            }
        }
        {
            let mut st = self.write_scheduler();
            let exec = self.read_exec_pool();
            st.active.remove(task_id);
            st.active_started_at.remove(task_id);
            st.abort_txs.remove(task_id);
            if let Some(ak) = final_snap_for_notify
                .as_ref()
                .and_then(|s| s.agent_key.clone())
            {
                Self::refresh_agent_idle_since_in_state(&mut st, &exec, &ak, None);
            }
        }
        self.dispatch_post_turn_extension_hooks(task_id, final_snap_for_notify.as_ref());
        if let Some(snap) = final_snap_for_notify {
            if ha_operators::fsm::should_complete_claimed_inbox_on_turn_finalize(
                snap.status,
                snap.stage == Some(ha_types::TaskStage::Closed),
            ) {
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
            let ended_dead = snap.stage == Some(ha_types::TaskStage::Closed)
                || snap.status.is_terminal();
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
            && self.read_scheduler().tasks.values().any(|candidate| {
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
                // occurred before checkpoint creation use the matching durable Journal sequence
                // (`task.failed` or `task.error` for `Failed`, whichever is latest).
                let delivery_kinds =
                    ha_operators::fsm::object_coupling_table::resolve_outcome_delivery_journal_kinds(
                        bucket,
                    );
                let journal_delivery_id = (!delivery_kinds.is_empty())
                    .then(|| {
                        let entries = self.store.replay(&self.store.journal_path(&snap.task_id));
                        entries
                            .iter()
                            .rev()
                            .find(|event| delivery_kinds.contains(&event.kind.as_str()))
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
                    })
                    .flatten();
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
                    self.read_scheduler()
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
                        let defer_for_wave_barrier = snap.parent_wake_policy
                            == Some(ha_types::ManagedExecWakePolicy::All)
                            && bucket == ha_operators::fsm::TaskOutcomeStatusBucket::SucceededOrClosed
                            && {
                                let st = self.read_scheduler();
                                let parent_idle = !st.active.contains(pid)
                                    && !st.queue.iter().any(|q| q == pid)
                                    && st.tasks.get(pid).is_some_and(|p| {
                                        !p.archived
                                            && p.stage != Some(ha_types::TaskStage::Closed)
                                            && !p.status.is_terminal()
                                    });
                                let completing_is_reviewer =
                                    snap.subagent_role == Some(ha_types::SubagentRole::Reviewer);
                                let has_other_live_sibling = st.tasks.values().any(|child| {
                                    !child.archived
                                        && child.task_id != snap.task_id
                                        && child.parent_task_id.as_deref() == Some(pid)
                                        && child.parent_wake_policy
                                            == Some(ha_types::ManagedExecWakePolicy::All)
                                        && (completing_is_reviewer
                                            || child.subagent_role
                                                != Some(ha_types::SubagentRole::Reviewer))
                                        && !matches!(
                                            child.stage,
                                            Some(
                                                ha_types::TaskStage::Closed
                                                    | ha_types::TaskStage::ReadyForReview
                                            )
                                        )
                                        && !child.status.is_terminal()
                                });
                                parent_idle && has_other_live_sibling
                            };
                        if defer_for_wave_barrier {
                            match self.record_task_input_with_event_id(RecordTaskInput { task_id: pid, text: &notice, source: "task_outcome", raw_user_text: None, images: &[], use_directive_field: false, delivery_event_id: Some(&delivery_event_id) }) {
                                Ok(appended) => {
                                    if appended.is_some() {
                                        let mut upd = BTreeMap::new();
                                        upd.insert("progressNote".into(), Value::String(progress.clone()));
                                        if let Err(err) = self.store.append(
                                            &self.store.journal_path(pid),
                                            "task.updated",
                                            upd,
                                        ) {
                                            eprintln!(
                                                "[finalize] wave progressNote append failed for {pid}: {err}"
                                            );
                                        }
                                        if let Some(rebuilt) = self.store.rebuild_task_snapshot(pid) {
                                            self.write_scheduler()
                                                .tasks
                                                .insert(pid.to_string(), Arc::new(rebuilt));
                                        }
                                    }
                                    self.write_mailbox()
                                        .pending_wave_wake_parents
                                        .insert(pid.to_string());
                                    // Close race if the final sibling settled concurrently.
                                    self.flush_parent_coalesced_wake_if_last_child(pid);
                                    woken = true;
                                }
                                Err(error) => eprintln!(
                                    "ERROR: failed to buffer wave outcome {} for parent {} (delivery {}): {error}",
                                    snap.task_id, pid, delivery_event_id
                                ),
                            }
                        } else {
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
                                if let Err(err) = self.wake_dependency_dependents(&snap.task_id) {
                                    eprintln!(
                                        "[ha-runtime][wake] wake_dependency_dependents(tid={}) failed: {err}",
                                        snap.task_id
                                    );
                                }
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
                            let delivered =
                                self.wake_idle_ticket_holder_for_delivery_ex_preferred(
                                    creator,
                                    snap.project_id.as_deref(),
                                    "delegated_task_outcome",
                                    &notice,
                                    Some(&delivery_event_id),
                                    true,
                                    snap.origin_task_id.as_deref(),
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
                            let delivered =
                                self.wake_idle_ticket_holder_for_delivery_ex_preferred(
                                    &target_explicit,
                                    snap.project_id.as_deref(),
                                    "anomaly_escalation_to_explicit",
                                    &escalation_notice,
                                    Some(&delivery_event_id),
                                    true,
                                    snap.origin_task_id.as_deref(),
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
                    ha_operators::fsm::TaskOutcomeStatusBucket::Failed => {
                        let entries = self.store.replay(&self.store.journal_path(&snap.task_id));
                        let latest_err = entries
                            .iter()
                            .rev()
                            .find(|e| e.kind == "task.error" || e.kind == "task.failed");
                        let err_msg = snap
                            .error
                            .as_ref()
                            .map(|e| e.message.trim())
                            .filter(|s| !s.is_empty())
                            .or_else(|| {
                                latest_err
                                    .and_then(|e| e.data.get("message").and_then(Value::as_str))
                                    .map(str::trim)
                                    .filter(|s| !s.is_empty())
                            })
                            .unwrap_or(detail);
                        let err_code = snap
                            .error
                            .as_ref()
                            .map(|e| e.code.as_str())
                            .or_else(|| {
                                latest_err.and_then(|e| e.data.get("code").and_then(Value::as_str))
                            });
                        let err_provider = latest_err
                            .and_then(|e| e.data.get("providerId").and_then(Value::as_str));
                        let err_model =
                            latest_err.and_then(|e| e.data.get("model").and_then(Value::as_str));
                        let retryable = snap.error.as_ref().is_some_and(|e| e.retryable);
                        let recovery_class = snap
                            .error
                            .as_ref()
                            .and_then(|e| e.recovery_class)
                            .or_else(|| {
                                latest_err
                                    .and_then(|e| e.data.get("recoveryClass"))
                                    .and_then(ha_types::parse_error_recovery_class)
                            })
                            .unwrap_or_else(|| {
                                ha_operators::fsm::error_fsm_op::classify_error_recovery_class(
                                    err_code.unwrap_or(""),
                                    err_msg,
                                    retryable,
                                )
                            });
                        (
                            ha_operators::fsm::error_fsm_op::format_user_facing_failure_notice(
                                &snap.title,
                                err_msg,
                                err_code,
                                err_provider,
                                err_model,
                                recovery_class,
                            ),
                            Some(err_msg.chars().take(160).collect()),
                        )
                    }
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

    /// Dispatches optional runtime extension hooks (patrol job finalization, Layer-1 memory
    /// scan, and memory-audit watermark updates) after core turn finalization completes.
    /// Kept isolated from core WAL/snapshot settlement so extension subsystems remain separable.
    fn dispatch_post_turn_extension_hooks(&self, task_id: &str, final_snap: Option<&TaskSnapshot>) {
        let is_patrol_job_task =
            final_snap.is_some_and(|snap| self.on_patrol_task_turn_finalized(snap));
        if !is_patrol_job_task {
            // Memory Agent post-task scan: record Layer 1 stream memory for normal tasks
            // (patrol job tasks commit memory strictly on delta/change via on_patrol_task_turn_finalized).
            drop(self.scan_completed_task_for_memory(task_id));
        }
        if let Some(snap) = final_snap {
            if snap.task_category == ha_types::TaskCategory::MemoryAudit
                && snap.status == ha_types::TaskStatus::Succeeded
            {
                self.record_completed_memory_audit_watermarks(snap);
            }
        }
    }
}

#[cfg(test)]
mod wave_barrier_tests {
    use super::*;

    fn mk_child(
        task_id: &str,
        parent_id: &str,
        role: Option<ha_types::SubagentRole>,
        wake_policy: Option<ha_types::ManagedExecWakePolicy>,
    ) -> ha_types::TaskSnapshot {
        let mut snap: ha_types::TaskSnapshot = serde_json::from_value(serde_json::json!({
            "taskId": task_id,
            "projectId": "proj-wb",
            "parentTaskId": parent_id,
            "agentKey": "proj-wb:implicit",
            "currentOwner": "proj-wb:implicit",
            "ownerEpoch": 1,
            "title": task_id,
            "directive": "work",
            "status": "running",
            "createdAt": "2026-12-31T00:00:00Z",
            "updatedAt": "2026-12-31T00:01:00Z"
        }))
        .unwrap();
        snap.subagent_role = role;
        snap.parent_wake_policy = wake_policy;
        snap
    }

    #[test]
    fn wave_barrier_ignores_non_all_and_unrelated_reviewer_siblings() {
        let parent_id = "task-parent";
        let worker_done = mk_child(
            "task-w1",
            parent_id,
            Some(ha_types::SubagentRole::Worker),
            Some(ha_types::ManagedExecWakePolicy::All),
        );
        let unrelated_reviewer = mk_child(
            "task-rev",
            parent_id,
            Some(ha_types::SubagentRole::Reviewer),
            None,
        );
        let peer_all_worker = mk_child(
            "task-w2",
            parent_id,
            Some(ha_types::SubagentRole::Worker),
            Some(ha_types::ManagedExecWakePolicy::All),
        );
        let completing_is_reviewer =
            worker_done.subagent_role == Some(ha_types::SubagentRole::Reviewer);

        let should_defer = |siblings: &[&ha_types::TaskSnapshot]| {
            siblings.iter().any(|child| {
                !child.archived
                    && child.task_id != worker_done.task_id
                    && child.parent_task_id.as_deref() == Some(parent_id)
                    && child.parent_wake_policy == Some(ha_types::ManagedExecWakePolicy::All)
                    && (completing_is_reviewer
                        || child.subagent_role != Some(ha_types::SubagentRole::Reviewer))
                    && !matches!(
                        child.stage,
                        Some(ha_types::TaskStage::Closed | ha_types::TaskStage::ReadyForReview)
                    )
                    && !child.status.is_terminal()
            })
        };

        assert!(
            !should_defer(&[&unrelated_reviewer]),
            "unrelated parent_wake_policy=None reviewer must NOT block wave-barrier wake"
        );
        assert!(
            should_defer(&[&peer_all_worker]),
            "live parent_wake_policy=All peer worker must still defer parent wake"
        );
    }
}

