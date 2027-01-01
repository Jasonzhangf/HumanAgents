// @evolution:slow-bedrock
use super::*;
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
        let completing_is_verifier = matches!(
            snap.subagent_role,
            Some(ha_types::SubagentRole::Reviewer | ha_types::SubagentRole::Auditor)
        );
        let action = ha_operators::fsm::evaluate_task_outcome_notification_table(
            ha_operators::fsm::TaskOutcomeNotifyFacts {
                is_user_facing_role,
                is_delegated_child,
                is_background_internal,
                status_bucket: bucket,
                requires_manager_acceptance: snap.requires_manager_acceptance,
                is_reviewer: completing_is_verifier,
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
                let is_reviewer = completing_is_verifier;
                let latest_verifier_receipt: Option<ha_types::ReviewReceipt> =
                    if completing_is_verifier {
                        parent_snap
                            .as_ref()
                            .and_then(|p| {
                                p.review_receipts
                                    .iter()
                                    .rev()
                                    .find(|r| r.reviewer_task_id == snap.task_id)
                                    .cloned()
                            })
                            .or_else(|| {
                                full_snap
                                    .as_ref()
                                    .unwrap_or(snap)
                                    .review_receipts
                                    .iter()
                                    .rev()
                                    .find(|r| r.reviewer_task_id == snap.task_id)
                                    .or_else(|| {
                                        full_snap
                                            .as_ref()
                                            .unwrap_or(snap)
                                            .review_receipts
                                            .last()
                                    })
                                    .cloned()
                            })
                    } else {
                        None
                    };
                let verifier_succeeded = !completing_is_verifier
                    || bucket == ha_operators::fsm::TaskOutcomeStatusBucket::SucceededOrClosed;
                let verdict_ok = if completing_is_verifier {
                    if !verifier_succeeded {
                        false
                    } else {
                        latest_verifier_receipt
                            .as_ref()
                            .map(|r| r.verdict.trim().eq_ignore_ascii_case("ok"))
                            .unwrap_or(
                                snap.delivery_outcome != Some(ha_types::DeliveryOutcome::Rejected),
                            )
                    }
                } else {
                    bucket == ha_operators::fsm::TaskOutcomeStatusBucket::SucceededOrClosed
                };
                let ticket_compatible = |a: Option<&str>, b: Option<&str>| -> bool {
                    match (
                        a.map(str::trim).filter(|s| !s.is_empty()),
                        b.map(str::trim).filter(|s| !s.is_empty()),
                    ) {
                        (Some(ta), Some(tb)) => ta == tb,
                        _ => true,
                    }
                };
                let (live_verifier_sibling, rework_worker_sibling, sibling_aliases) =
                    if let Some(pid) = parent_id {
                        let st = self.read_scheduler();
                        let mut all_siblings: Vec<TaskSnapshot> = st
                            .tasks
                            .values()
                            .filter(|t| {
                                !t.archived
                                    && (t.task_id == pid
                                        || t.parent_task_id.as_deref() == Some(pid))
                            })
                            .map(|t| t.as_ref().clone())
                            .collect();
                        all_siblings.sort_by(|a, b| {
                            let a_root = a.task_id == pid;
                            let b_root = b.task_id == pid;
                            b_root
                                .cmp(&a_root)
                                .then_with(|| a.created_at.cmp(&b.created_at))
                                .then_with(|| a.task_id.cmp(&b.task_id))
                        });
                        let aliases =
                            crate::swarm_board::assign_swarm_member_aliases(&all_siblings, pid);
                        let verifier_awaiting_rework = |t: &TaskSnapshot| -> bool {
                            t.status == ha_types::TaskStatus::Succeeded
                                && parent_snap
                                    .as_ref()
                                    .and_then(|p| {
                                        p.review_receipts
                                            .iter()
                                            .rev()
                                            .find(|r| r.reviewer_task_id == t.task_id)
                                    })
                                    .or_else(|| {
                                        t.review_receipts
                                            .iter()
                                            .rev()
                                            .find(|r| r.reviewer_task_id == t.task_id)
                                            .or_else(|| t.review_receipts.last())
                                    })
                                    .is_some_and(|r| !r.verdict.trim().eq_ignore_ascii_case("ok"))
                        };
                        let mut verifiers: Vec<TaskSnapshot> = all_siblings
                            .iter()
                            .filter(|t| {
                                t.task_id != snap.task_id
                                    && t.parent_task_id.as_deref() == Some(pid)
                                    && t.stage != Some(ha_types::TaskStage::Closed)
                                    && (!t.status.is_terminal() || verifier_awaiting_rework(t))
                                    && ticket_compatible(
                                        snap.ticket_id.as_deref(),
                                        t.ticket_id.as_deref(),
                                    )
                                    && matches!(
                                        t.subagent_role,
                                        Some(
                                            ha_types::SubagentRole::Reviewer
                                                | ha_types::SubagentRole::Auditor
                                        )
                                    )
                            })
                            .cloned()
                            .collect();
                        verifiers.sort_by(|a, b| {
                            let a_same_tkt =
                                snap.ticket_id.is_some() && a.ticket_id == snap.ticket_id;
                            let b_same_tkt =
                                snap.ticket_id.is_some() && b.ticket_id == snap.ticket_id;
                            b_same_tkt
                                .cmp(&a_same_tkt)
                                .then_with(|| b.updated_at.cmp(&a.updated_at))
                                .then_with(|| a.task_id.cmp(&b.task_id))
                        });
                        let mut workers: Vec<TaskSnapshot> = all_siblings
                            .iter()
                            .filter(|t| {
                                t.task_id != snap.task_id
                                    && t.parent_task_id.as_deref() == Some(pid)
                                    && ticket_compatible(
                                        snap.ticket_id.as_deref(),
                                        t.ticket_id.as_deref(),
                                    )
                                    && !matches!(
                                        t.subagent_role,
                                        Some(
                                            ha_types::SubagentRole::Reviewer
                                                | ha_types::SubagentRole::Auditor
                                        )
                                    )
                            })
                            .cloned()
                            .collect();
                        workers.sort_by(|a, b| {
                            let a_same_tkt =
                                snap.ticket_id.is_some() && a.ticket_id == snap.ticket_id;
                            let b_same_tkt =
                                snap.ticket_id.is_some() && b.ticket_id == snap.ticket_id;
                            b_same_tkt
                                .cmp(&a_same_tkt)
                                .then_with(|| b.updated_at.cmp(&a.updated_at))
                                .then_with(|| a.task_id.cmp(&b.task_id))
                        });
                        (
                            verifiers.into_iter().next(),
                            workers.into_iter().next(),
                            aliases,
                        )
                    } else {
                        (None, None, BTreeMap::new())
                    };
                let completion_route =
                    match ha_operators::project_center_op::evaluate_swarm_completion_route(
                        ha_operators::project_center_op::SwarmCompletionRouteFacts {
                            completing_is_verifier,
                            has_assigned_live_verifier: live_verifier_sibling.is_some(),
                            has_worker_target: verifier_succeeded && rework_worker_sibling.is_some(),
                            verdict_ok,
                        },
                    ) {
                        Ok(route) => route,
                        Err(err) => {
                            eprintln!(
                                "[finalize] evaluate_swarm_completion_route failed task={}: {err}",
                                snap.task_id
                            );
                            return;
                        }
                    };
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
                let outcome_word = match bucket {
                    ha_operators::fsm::TaskOutcomeStatusBucket::SucceededOrClosed => "succeeded",
                    ha_operators::fsm::TaskOutcomeStatusBucket::Failed => "failed",
                    ha_operators::fsm::TaskOutcomeStatusBucket::Blocked => "blocked",
                    ha_operators::fsm::TaskOutcomeStatusBucket::Stopped => "stopped",
                    ha_operators::fsm::TaskOutcomeStatusBucket::Live => "live",
                };
                let issuer_key = if !recipient_agent_key.trim().is_empty() {
                    recipient_agent_key.to_string()
                } else {
                    parent_id
                        .map(ToString::to_string)
                        .unwrap_or_else(|| "leader".to_string())
                };
                let board_proj = snap
                    .project_id
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| {
                        let p = ha_types::project_id_from_agent_key(holder);
                        if p.is_empty() {
                            ha_types::DEFAULT_GLOBAL_PROJECT_ID
                        } else {
                            p
                        }
                    });
                let mut done_mentions = Vec::new();
                if let Some(pid) = parent_id {
                    done_mentions.push(pid.to_string());
                }
                if !issuer_key.is_empty() && !done_mentions.iter().any(|m| m == &issuer_key) {
                    done_mentions.push(issuer_key.clone());
                }
                let clipped_detail = pipeline_runtime::operators::parse_gate::truncate_chars(
                    detail.trim(),
                    400,
                    "...",
                )
                .0;
                let ticket_tag = snap
                    .ticket_id
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .map(|tid| format!(" [{tid}]"))
                    .unwrap_or_default();
                let done_text = format!(
                    "@{} 子任务完成{ticket_tag}「{}」（{status_label} / {outcome_word}）\n摘要：{clipped_detail}",
                    issuer_key.trim_start_matches('@'),
                    snap.title
                );
                let is_cross_ticket = snap
                    .ticket_id
                    .as_deref()
                    .and_then(|tid| self.get_structured_ticket(tid))
                    .is_some_and(|t| {
                        t.from_project_id
                            .as_deref()
                            .is_some_and(|fp| !fp.is_empty() && fp != t.project_id)
                    });
                let receipt_summary_line = latest_verifier_receipt
                    .as_ref()
                    .map(|r| {
                        format!(
                            "审查回执：{id}（verdict={verdict}）— {summary}",
                            id = r.receipt_id,
                            verdict = r.verdict,
                            summary = pipeline_runtime::operators::parse_gate::truncate_chars(
                                r.summary.trim(),
                                280,
                                "...",
                            )
                            .0
                        )
                    });
                match completion_route {
                    ha_operators::project_center_op::SwarmCompletionRouteAction::NotifyVerifierAndParkWorker => {
                        if let Some(verifier) = live_verifier_sibling.as_ref() {
                            let verifier_alias = sibling_aliases
                                .get(&verifier.task_id)
                                .map(String::as_str)
                                .unwrap_or("reviewer");
                            let verify_mentions = vec![
                                verifier_alias.to_string(),
                                verifier.task_id.clone(),
                            ];
                            let verify_text = format!(
                                "@{verifier_alias} @{}{ticket_tag} Worker 完成「{}」（待验收）\n摘要：{clipped_detail}\n交付版本：v{}",
                                verifier.task_id, snap.title, snap.delivery_version
                            );
                            if let Err(err) = self.post_scoped_board_message(
                                crate::swarm_board::ScopedBoardPostInput {
                                    project_id: board_proj,
                                    root_task_id: parent_id.or(Some(snap.task_id.as_str())),
                                    ticket_id: snap.ticket_id.as_deref(),
                                    from_task_id: Some(&snap.task_id),
                                    from_name: &snap.title,
                                    from_role: holder,
                                    kind: "done",
                                    text: &verify_text,
                                    explicit_mentions: &verify_mentions,
                                    issuer: Some(&issuer_key),
                                    goal: Some(&snap.title),
                                    outcome: Some("ready_for_review"),
                                    is_cross_project_ticket: is_cross_ticket,
                                    wake_targets: false,
                                },
                            ) {
                                eprintln!(
                                    "[finalize] auto-post worker->verifier board entry failed task={}: {err}",
                                    snap.task_id
                                );
                            }
                            let verify_ev_id = format!("{delivery_event_id}:verify:{}", verifier.task_id);
                            let verify_notice = format!(
                                "[待独立验收] Worker「{}」（`{}`）已完成{ticket_tag}。\n{notice}\n请核验后提交 ReviewReceipt（verdict=\"ok\" 将自动通知 Lead 关单；发现缺陷请提交 verdict=\"rejected\" 将直接退回 Worker 返工）。",
                                snap.title, snap.task_id
                            );
                            if let Err(err) = self.wake_task_with_correlated_input(
                                &verifier.task_id,
                                &verify_notice,
                                "swarm_worker_ready_for_verify",
                                Some(&format!("Worker「{}」已完成，请独立验收", snap.title)),
                                "task_outcome",
                                Some(&verify_ev_id),
                            ) {
                                eprintln!(
                                    "[finalize] wake verifier {} for worker {} failed: {err}",
                                    verifier.task_id, snap.task_id
                                );
                            }
                            if snap.status != ha_types::TaskStatus::ReadyForReview
                                || snap.stage != Some(ha_types::TaskStage::ReadyForReview)
                            {
                                let handoff_owner = verifier
                                    .agent_key
                                    .as_deref()
                                    .unwrap_or(verifier.task_id.as_str());
                                let mut handoff_data = BTreeMap::new();
                                handoff_data.insert("toOwner".into(), json!(handoff_owner));
                                handoff_data.insert("stage".into(), json!("ready_for_review"));
                                handoff_data.insert(
                                    "progressNote".into(),
                                    json!(format!("已提交 @{verifier_alias} 验收，等待审查结论")),
                                );
                                if let Err(err) = self.store.append(
                                    &self.store.journal_path(&snap.task_id),
                                    "task.handoff",
                                    handoff_data,
                                ) {
                                    eprintln!(
                                        "[finalize] park worker {} in ReadyForReview failed: {err}",
                                        snap.task_id
                                    );
                                } else if let Some(rebuilt) =
                                    self.store.rebuild_task_snapshot(&snap.task_id)
                                {
                                    self.cache_task_snapshot(&snap.task_id, rebuilt);
                                }
                            }
                            return;
                        }
                    }
                    ha_operators::project_center_op::SwarmCompletionRouteAction::NotifyWorkerRework => {
                        if let Some(worker) = rework_worker_sibling.as_ref() {
                            let worker_alias = sibling_aliases
                                .get(&worker.task_id)
                                .map(String::as_str)
                                .unwrap_or("w1");
                            let findings = latest_verifier_receipt
                                .as_ref()
                                .map(|r| r.summary.trim())
                                .filter(|s| !s.is_empty())
                                .unwrap_or(detail);
                            let clipped_findings =
                                pipeline_runtime::operators::parse_gate::truncate_chars(
                                    findings, 400, "...",
                                )
                                .0;
                            let rework_mentions = vec![
                                worker_alias.to_string(),
                                worker.task_id.clone(),
                            ];
                            let rework_text = format!(
                                "@{worker_alias} @{}{ticket_tag} 验收未通过（changes_requested），请直接返工\n审查意见：{clipped_findings}",
                                worker.task_id
                            );
                            if let Err(err) = self.post_scoped_board_message(
                                crate::swarm_board::ScopedBoardPostInput {
                                    project_id: board_proj,
                                    root_task_id: parent_id.or(Some(snap.task_id.as_str())),
                                    ticket_id: snap.ticket_id.as_deref(),
                                    from_task_id: Some(&snap.task_id),
                                    from_name: &snap.title,
                                    from_role: holder,
                                    kind: "blocker",
                                    text: &rework_text,
                                    explicit_mentions: &rework_mentions,
                                    issuer: Some(&issuer_key),
                                    goal: Some(&worker.title),
                                    outcome: Some("changes_requested"),
                                    is_cross_project_ticket: is_cross_ticket,
                                    wake_targets: false,
                                },
                            ) {
                                eprintln!(
                                    "[finalize] auto-post verifier->worker rework board entry failed task={}: {err}",
                                    snap.task_id
                                );
                            }
                            if worker.stage == Some(ha_types::TaskStage::Closed)
                                && !worker.archived
                            {
                                if let Err(err) =
                                    self.reopen_task_by_actor(&worker.task_id, holder)
                                {
                                    eprintln!(
                                        "[finalize] reopen closed worker {} for rework failed: {err}",
                                        worker.task_id
                                    );
                                }
                            }
                            let rework_ev_id =
                                format!("{delivery_event_id}:rework:{}", worker.task_id);
                            let rework_notice = format!(
                                "[验收退回返工] Verifier「{}」（`{}`）要求返工{ticket_tag}：\n{findings}\n完成后框架将自动重新通知 Verifier 复检。",
                                snap.title, snap.task_id
                            );
                            if let Err(err) = self.wake_task_with_correlated_input(
                                &worker.task_id,
                                &rework_notice,
                                "swarm_verifier_rework",
                                Some(&format!("Verifier 退回返工：{clipped_findings}")),
                                "task_outcome",
                                Some(&rework_ev_id),
                            ) {
                                eprintln!(
                                    "[finalize] wake worker {} for rework failed: {err}",
                                    worker.task_id
                                );
                            }
                            return;
                        }
                    }
                    ha_operators::project_center_op::SwarmCompletionRouteAction::NotifyLeadVerified
                    | ha_operators::project_center_op::SwarmCompletionRouteAction::NotifyLeadDirect => {}
                }
                let is_verified_lead_close = completion_route
                    == ha_operators::project_center_op::SwarmCompletionRouteAction::NotifyLeadVerified;
                if is_verified_lead_close
                    && !done_mentions.iter().any(|m| m == "lead")
                {
                    done_mentions.push("lead".to_string());
                }
                let board_outcome = if is_verified_lead_close {
                    "verified_ok"
                } else {
                    outcome_word
                };
                let board_text = if is_verified_lead_close {
                    let receipt_suffix = receipt_summary_line
                        .as_deref()
                        .map(|line| format!("\n{line}"))
                        .unwrap_or_default();
                    format!(
                        "@lead @{}{ticket_tag} 验收通过（verdict=ok），请关单「{}」\n摘要：{clipped_detail}{receipt_suffix}",
                        issuer_key.trim_start_matches('@'),
                        snap.title
                    )
                } else {
                    done_text
                };
                let lead_notice = if is_verified_lead_close {
                    match receipt_summary_line.as_deref() {
                        Some(line) if !notice.contains(line) => format!("{notice}\n{line}"),
                        _ => notice,
                    }
                } else {
                    notice
                };
                if let Err(err) = self.post_scoped_board_message(
                    crate::swarm_board::ScopedBoardPostInput {
                        project_id: board_proj,
                        root_task_id: parent_id.or(Some(snap.task_id.as_str())),
                        ticket_id: snap.ticket_id.as_deref(),
                        from_task_id: Some(&snap.task_id),
                        from_name: &snap.title,
                        from_role: holder,
                        kind: "done",
                        text: &board_text,
                        explicit_mentions: &done_mentions,
                        issuer: Some(&issuer_key),
                        goal: Some(&snap.title),
                        outcome: Some(board_outcome),
                        is_cross_project_ticket: is_cross_ticket,
                        wake_targets: false,
                    },
                ) {
                    eprintln!(
                        "[finalize] auto-post child done board entry failed task={}: {err}",
                        snap.task_id
                    );
                }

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
                        // Option 1A: NEVER hold back a completed child's notification waiting for
                        // unrelated siblings. Wake the parent immediately (or defer-requeue if it
                        // is actively running).
                        match self.wake_task_with_correlated_input(
                            pid,
                            &lead_notice,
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
                                    &lead_notice,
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
    use ha_config::{resolve_kernel_config, ConfigOverrides};
    use ha_operators::task_ops::TaskCreateInput;
    use ha_types::{agent_key_for_project, ConsoleAgentRole, ManagedExecWakePolicy, SubagentRole};

    #[test]
    fn child_completion_posts_done_to_scoped_board_and_wakes_parent_without_wave_barrier() {
        let base_tmp = std::path::PathBuf::from(ha_types::test_tmp_root());
        std::fs::create_dir_all(&base_tmp).expect("create temp root");
        let tmp = tempfile::tempdir_in(&base_tmp).expect("create tempdir");
        let ws_dir = tmp.path().join("ws");
        std::fs::create_dir_all(&ws_dir).expect("create ws");

        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(tmp.path().to_path_buf()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);
        let ws = rt.create_workspace_with_machine("WB", ws_dir.to_str().unwrap(), None, None);
        let proj_id = ws.projects[0].id.clone();
        let explicit_key = agent_key_for_project(&proj_id, ConsoleAgentRole::Explicit);
        let implicit_key = agent_key_for_project(&proj_id, ConsoleAgentRole::Implicit);

        let parent = rt
            .create_task(
                TaskCreateInput {
                    title: "Parent".into(),
                    directive: "orchestrate".into(),
                    project_id: Some(proj_id.clone()),
                    creator_id: Some("user".into()),
                    initial_owner: Some(explicit_key.clone()),
                    agent_key: Some(explicit_key.clone()),
                    workspace_cwd: Some(ws_dir.to_string_lossy().into()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .expect("create parent")
            .snapshot;

        // Park parent as Waiting (idle) so wave-barrier used to defer its wakeup.
        rt.store
            .append(
                &rt.store.journal_path(&parent.task_id),
                "task.waiting",
                BTreeMap::from([("reason".into(), json!("waiting children"))]),
            )
            .expect("append task.waiting");
        if let Some(rebuilt) = rt.store.rebuild_task_snapshot(&parent.task_id) {
            rt.cache_task_snapshot(&parent.task_id, rebuilt);
        }

        let child_done = rt
            .create_task(
                TaskCreateInput {
                    title: "Worker Done".into(),
                    directive: "finish first".into(),
                    project_id: Some(proj_id.clone()),
                    creator_id: Some(explicit_key.clone()),
                    initial_owner: Some(implicit_key.clone()),
                    agent_key: Some(implicit_key.clone()),
                    parent_task_id: Some(parent.task_id.clone()),
                    subagent_role: Some(SubagentRole::Worker),
                    ticket_id: Some("tkt-wb-1".into()),
                    parent_wake_policy: Some(ManagedExecWakePolicy::All),
                    workspace_cwd: Some(ws_dir.to_string_lossy().into()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .expect("create child_done")
            .snapshot;

        // Live peer worker with parent_wake_policy=All must NOT hold back child_done notification.
        let _peer_still_running = rt
            .create_task(
                TaskCreateInput {
                    title: "Peer Still Running".into(),
                    directive: "still working".into(),
                    project_id: Some(proj_id.clone()),
                    creator_id: Some(explicit_key.clone()),
                    initial_owner: Some(implicit_key.clone()),
                    agent_key: Some(implicit_key.clone()),
                    parent_task_id: Some(parent.task_id.clone()),
                    subagent_role: Some(SubagentRole::Worker),
                    parent_wake_policy: Some(ManagedExecWakePolicy::All),
                    workspace_cwd: Some(ws_dir.to_string_lossy().into()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .expect("create peer")
            .snapshot;

        commit_checkpoint(
            &rt.store,
            &child_done.task_id,
            CommitCheckpointInput {
                outcome: "succeeded".into(),
                summary: "worker done summary".into(),
                turn_count: child_done.turn_count,
                compressed: None,
                recovery_state: None,
            },
        )
        .expect("commit child checkpoint");
        let finished_snap = rt
            .store
            .rebuild_task_snapshot(&child_done.task_id)
            .expect("rebuild finished child");
        rt.cache_task_snapshot(&child_done.task_id, finished_snap.clone());

        rt.dispatch_table_driven_outcome_notification(&finished_snap);

        assert!(
            !rt.read_mailbox()
                .pending_wave_wake_parents
                .contains(&parent.task_id),
            "wave barrier must never buffer parent in pending_wave_wake_parents"
        );
        let parent_after = rt.get_task(&parent.task_id).expect("parent after").snapshot;
        assert_eq!(
            parent_after.status,
            ha_types::TaskStatus::Queued,
            "parent must be woken immediately even while All sibling is still live"
        );

        let board = rt.read_scoped_board_filtered(crate::swarm_board::ScopedBoardQuery {
            project_id: &proj_id,
            root_task_id: None,
            since: None,
            seqs: None,
            limit: 50,
            include_roster: true,
            kind_filter: None,
            from_task_id_filter: None,
            board_filter: Some("assign_done"),
            viewer_mentions: None,
        });
        let msgs = board["messages"].as_array().expect("messages array");
        assert!(
            msgs.iter().any(|m| {
                m["kind"] == "done"
                    && m["ticketId"] == "tkt-wb-1"
                    && m["outcome"] == "succeeded"
                    && m["fromTaskId"] == child_done.task_id
                    && m["mentions"]
                        .as_array()
                        .is_some_and(|arr| arr.iter().any(|v| v == explicit_key.as_str()))
            }),
            "scoped board must contain auto-posted done entry mentioning @issuer with ticketId; got {board}"
        );
    }

    fn setup_swarm_fixture() -> (
        tempfile::TempDir,
        Arc<KernelRuntime>,
        String,
        String,
        String,
        String,
        TaskSnapshot,
    ) {
        let base_tmp = std::path::PathBuf::from(ha_types::test_tmp_root());
        std::fs::create_dir_all(&base_tmp).expect("create temp root");
        let tmp = tempfile::tempdir_in(&base_tmp).expect("create tempdir");
        let ws_dir = tmp.path().join("ws");
        std::fs::create_dir_all(&ws_dir).expect("create ws");
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(tmp.path().to_path_buf()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);
        let ws = rt.create_workspace_with_machine("Flow3", ws_dir.to_str().unwrap(), None, None);
        let proj_id = ws.projects[0].id.clone();
        let explicit_key = agent_key_for_project(&proj_id, ConsoleAgentRole::Explicit);
        let implicit_key = agent_key_for_project(&proj_id, ConsoleAgentRole::Implicit);
        let ws_str = ws_dir.to_string_lossy().to_string();

        let parent = rt
            .create_task(
                TaskCreateInput {
                    title: "Lead Parent".into(),
                    directive: "orchestrate".into(),
                    project_id: Some(proj_id.clone()),
                    creator_id: Some("user".into()),
                    initial_owner: Some(explicit_key.clone()),
                    agent_key: Some(explicit_key.clone()),
                    workspace_cwd: Some(ws_str.clone()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .expect("create parent")
            .snapshot;
        rt.store
            .append(
                &rt.store.journal_path(&parent.task_id),
                "task.waiting",
                BTreeMap::from([("reason".into(), json!("waiting children"))]),
            )
            .expect("park parent");
        if let Some(rebuilt) = rt.store.rebuild_task_snapshot(&parent.task_id) {
            rt.cache_task_snapshot(&parent.task_id, rebuilt);
        }
        (tmp, rt, proj_id, explicit_key, implicit_key, ws_str, parent)
    }

    #[test]
    fn worker_done_with_live_verifier_wakes_verifier_and_parks_worker_without_waking_lead() {
        let (_tmp, rt, proj_id, explicit_key, implicit_key, ws_str, parent) = setup_swarm_fixture();
        let worker = rt
            .create_task(
                TaskCreateInput {
                    title: "Worker Impl".into(),
                    directive: "implement feature".into(),
                    project_id: Some(proj_id.clone()),
                    creator_id: Some(explicit_key.clone()),
                    initial_owner: Some(implicit_key.clone()),
                    agent_key: Some(implicit_key.clone()),
                    parent_task_id: Some(parent.task_id.clone()),
                    subagent_role: Some(SubagentRole::Worker),
                    ticket_id: Some("tkt-3r-1".into()),
                    workspace_cwd: Some(ws_str.clone()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .expect("worker")
            .snapshot;
        let verifier = rt
            .create_task(
                TaskCreateInput {
                    title: "Verifier".into(),
                    directive: "verify feature".into(),
                    project_id: Some(proj_id.clone()),
                    creator_id: Some(explicit_key.clone()),
                    initial_owner: Some(implicit_key.clone()),
                    agent_key: Some(implicit_key),
                    parent_task_id: Some(parent.task_id.clone()),
                    subagent_role: Some(SubagentRole::Reviewer),
                    ticket_id: Some("tkt-3r-1".into()),
                    workspace_cwd: Some(ws_str),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .expect("verifier")
            .snapshot;
        rt.store
            .append(
                &rt.store.journal_path(&verifier.task_id),
                "task.waiting",
                BTreeMap::from([("reason".into(), json!("waiting worker"))]),
            )
            .expect("park verifier");
        if let Some(rebuilt) = rt.store.rebuild_task_snapshot(&verifier.task_id) {
            rt.cache_task_snapshot(&verifier.task_id, rebuilt);
        }

        commit_checkpoint(
            &rt.store,
            &worker.task_id,
            CommitCheckpointInput {
                outcome: "succeeded".into(),
                summary: "implemented patch".into(),
                turn_count: worker.turn_count,
                compressed: None,
                recovery_state: None,
            },
        )
        .expect("commit worker ckpt");
        let finished_worker = rt
            .store
            .rebuild_task_snapshot(&worker.task_id)
            .expect("rebuild worker");
        rt.cache_task_snapshot(&worker.task_id, finished_worker.clone());

        rt.dispatch_table_driven_outcome_notification(&finished_worker);

        let verifier_after = rt.get_task(&verifier.task_id).expect("verifier after").snapshot;
        let parent_after = rt.get_task(&parent.task_id).expect("parent after").snapshot;
        let worker_after = rt.get_task(&worker.task_id).expect("worker after").snapshot;
        assert_eq!(
            verifier_after.status,
            ha_types::TaskStatus::Queued,
            "live verifier must be woken directly"
        );
        assert_ne!(
            parent_after.status,
            ha_types::TaskStatus::Queued,
            "lead must NOT be woken prematurely while live verifier exists"
        );
        assert_eq!(
            worker_after.status,
            ha_types::TaskStatus::ReadyForReview,
            "worker must park in ReadyForReview awaiting verifier"
        );

        let board = rt.read_scoped_board_filtered(crate::swarm_board::ScopedBoardQuery {
            project_id: &proj_id,
            root_task_id: None,
            since: None,
            seqs: None,
            limit: 20,
            include_roster: false,
            kind_filter: None,
            from_task_id_filter: None,
            board_filter: None,
            viewer_mentions: None,
        });
        let msgs = board["messages"].as_array().expect("messages");
        assert!(
            msgs.iter().any(|m| {
                m["kind"] == "done"
                    && m["mentions"].as_array().is_some_and(|arr| {
                        arr.iter().any(|v| v == verifier.task_id.as_str())
                    })
            }),
            "scoped board must post done mentioning verifier; got {board}"
        );
    }

    #[test]
    fn verifier_changes_requested_wakes_worker_directly_without_waking_lead() {
        let (_tmp, rt, proj_id, explicit_key, implicit_key, ws_str, parent) = setup_swarm_fixture();
        let worker = rt
            .create_task(
                TaskCreateInput {
                    title: "Worker Target".into(),
                    directive: "implement".into(),
                    project_id: Some(proj_id.clone()),
                    creator_id: Some(explicit_key.clone()),
                    initial_owner: Some(implicit_key.clone()),
                    agent_key: Some(implicit_key.clone()),
                    parent_task_id: Some(parent.task_id.clone()),
                    subagent_role: Some(SubagentRole::Worker),
                    ticket_id: Some("tkt-3r-2".into()),
                    workspace_cwd: Some(ws_str.clone()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .expect("worker")
            .snapshot;
        // Simulate terminal/succeeded worker so wake-with-reopen safety is exercised.
        commit_checkpoint(
            &rt.store,
            &worker.task_id,
            CommitCheckpointInput {
                outcome: "succeeded".into(),
                summary: "first attempt".into(),
                turn_count: worker.turn_count,
                compressed: None,
                recovery_state: None,
            },
        )
        .expect("worker ckpt");
        if let Some(rebuilt) = rt.store.rebuild_task_snapshot(&worker.task_id) {
            rt.cache_task_snapshot(&worker.task_id, rebuilt);
        }

        let verifier = rt
            .create_task(
                TaskCreateInput {
                    title: "Verifier Reject".into(),
                    directive: "review".into(),
                    project_id: Some(proj_id.clone()),
                    creator_id: Some(explicit_key.clone()),
                    initial_owner: Some(implicit_key.clone()),
                    agent_key: Some(implicit_key),
                    parent_task_id: Some(parent.task_id.clone()),
                    subagent_role: Some(SubagentRole::Reviewer),
                    ticket_id: Some("tkt-3r-2".into()),
                    workspace_cwd: Some(ws_str),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .expect("verifier")
            .snapshot;
        let receipt = ha_types::ReviewReceipt {
            receipt_id: "rcpt-rework-1".into(),
            review_ticket_id: None,
            reviewer_task_id: verifier.task_id.clone(),
            reviewed_task_id: Some(parent.task_id.clone()),
            reviewed_delivery_version: Some(parent.delivery_version),
            reviewer_agent_key: explicit_key,
            reviewer_provider: None,
            reviewer_model: None,
            verdict: "changes_requested".into(),
            summary: "missing boundary check in parser".into(),
            report_path: None,
            issued_at: chrono::Utc::now().to_rfc3339(),
        };
        let receipt_map: BTreeMap<String, Value> = serde_json::from_value(json!(receipt))
            .expect("serialize reject receipt");
        rt.store
            .append(
                &rt.store.journal_path(&parent.task_id),
                "review.receipt",
                receipt_map,
            )
            .expect("append reject receipt");
        if let Some(rebuilt) = rt.store.rebuild_task_snapshot(&parent.task_id) {
            rt.cache_task_snapshot(&parent.task_id, rebuilt);
        }
        commit_checkpoint(
            &rt.store,
            &verifier.task_id,
            CommitCheckpointInput {
                outcome: "succeeded".into(),
                summary: "changes_requested".into(),
                turn_count: verifier.turn_count,
                compressed: None,
                recovery_state: None,
            },
        )
        .expect("verifier ckpt");
        let finished_verifier = rt
            .store
            .rebuild_task_snapshot(&verifier.task_id)
            .expect("rebuild verifier");
        rt.cache_task_snapshot(&verifier.task_id, finished_verifier.clone());

        rt.dispatch_table_driven_outcome_notification(&finished_verifier);

        let worker_after = rt.get_task(&worker.task_id).expect("worker after").snapshot;
        let parent_after = rt.get_task(&parent.task_id).expect("parent after").snapshot;
        assert_eq!(
            worker_after.status,
            ha_types::TaskStatus::Queued,
            "worker must be woken directly for rework even from Succeeded"
        );
        let verifier_after = rt.get_task(&verifier.task_id).expect("verifier after").snapshot;
        assert_eq!(
            verifier_after.status,
            ha_types::TaskStatus::Succeeded,
            "verifier must remain in its natural Succeeded state awaiting rework"
        );
        assert_ne!(
            verifier_after.stage,
            Some(ha_types::TaskStage::WaitingUser),
            "verifier must never fabricate TaskStage::WaitingUser"
        );
        assert_ne!(
            parent_after.status,
            ha_types::TaskStatus::Queued,
            "lead must NOT be woken on verifier changes_requested"
        );

        let board = rt.read_scoped_board_filtered(crate::swarm_board::ScopedBoardQuery {
            project_id: &proj_id,
            root_task_id: None,
            since: None,
            seqs: None,
            limit: 20,
            include_roster: false,
            kind_filter: None,
            from_task_id_filter: None,
            board_filter: None,
            viewer_mentions: None,
        });
        let msgs = board["messages"].as_array().expect("messages");
        assert!(
            msgs.iter().any(|m| {
                m["kind"] == "blocker"
                    && m["text"]
                        .as_str()
                        .is_some_and(|t| t.contains("missing boundary check"))
                    && m["mentions"].as_array().is_some_and(|arr| {
                        arr.iter().any(|v| v == worker.task_id.as_str())
                    })
            }),
            "scoped board must post blocker mentioning worker with findings; got {board}"
        );

        // Round-2: Scheduler dequeues Worker to run its rework turn, then Worker finishes rework
        // -> must find parked Verifier and re-wake it (NOT Lead).
        rt.write_scheduler().queue.retain(|q| q != &worker.task_id);
        commit_checkpoint(
            &rt.store,
            &worker.task_id,
            CommitCheckpointInput {
                outcome: "succeeded".into(),
                summary: "round-2 fixed boundary check".into(),
                turn_count: worker_after.turn_count + 1,
                compressed: None,
                recovery_state: None,
            },
        )
        .expect("worker round-2 ckpt");
        let worker_r2 = rt
            .store
            .rebuild_task_snapshot(&worker.task_id)
            .expect("rebuild worker r2");
        rt.cache_task_snapshot(&worker.task_id, worker_r2.clone());
        rt.dispatch_table_driven_outcome_notification(&worker_r2);

        let verifier_r2 = rt.get_task(&verifier.task_id).expect("verifier r2").snapshot;
        let parent_r2 = rt.get_task(&parent.task_id).expect("parent r2").snapshot;
        let worker_r2_after = rt.get_task(&worker.task_id).expect("worker r2 after").snapshot;
        assert_eq!(
            verifier_r2.status,
            ha_types::TaskStatus::Queued,
            "Round-2 worker completion must reopen and re-wake awaiting-rework verifier"
        );
        assert_ne!(
            verifier_r2.stage,
            Some(ha_types::TaskStage::WaitingUser),
            "Round-2 reopened verifier must never be stuck in TaskStage::WaitingUser"
        );
        assert_eq!(
            worker_r2_after.status,
            ha_types::TaskStatus::ReadyForReview,
            "Round-2 worker must park in ReadyForReview awaiting re-verification"
        );
        assert_ne!(
            parent_r2.status,
            ha_types::TaskStatus::Queued,
            "lead must NOT be woken prematurely during Round-2 re-verification"
        );
    }

    #[test]
    fn verifier_ok_posts_verified_done_and_wakes_lead_with_receipt() {
        let (_tmp, rt, proj_id, explicit_key, implicit_key, ws_str, parent) = setup_swarm_fixture();
        let verifier = rt
            .create_task(
                TaskCreateInput {
                    title: "Verifier Ok".into(),
                    directive: "review".into(),
                    project_id: Some(proj_id.clone()),
                    creator_id: Some(explicit_key.clone()),
                    initial_owner: Some(implicit_key.clone()),
                    agent_key: Some(implicit_key),
                    parent_task_id: Some(parent.task_id.clone()),
                    subagent_role: Some(SubagentRole::Reviewer),
                    ticket_id: Some("tkt-3r-3".into()),
                    workspace_cwd: Some(ws_str),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .expect("verifier")
            .snapshot;
        let receipt = ha_types::ReviewReceipt {
            receipt_id: "rcpt-ok-1".into(),
            review_ticket_id: None,
            reviewer_task_id: verifier.task_id.clone(),
            reviewed_task_id: Some(parent.task_id.clone()),
            reviewed_delivery_version: Some(parent.delivery_version),
            reviewer_agent_key: explicit_key,
            reviewer_provider: None,
            reviewer_model: None,
            verdict: "ok".into(),
            summary: "all checks green".into(),
            report_path: None,
            issued_at: chrono::Utc::now().to_rfc3339(),
        };
        let receipt_map: BTreeMap<String, Value> = serde_json::from_value(json!(receipt))
            .expect("serialize ok receipt");
        rt.store
            .append(
                &rt.store.journal_path(&parent.task_id),
                "review.receipt",
                receipt_map,
            )
            .expect("append ok receipt");
        if let Some(rebuilt) = rt.store.rebuild_task_snapshot(&parent.task_id) {
            rt.cache_task_snapshot(&parent.task_id, rebuilt);
        }
        commit_checkpoint(
            &rt.store,
            &verifier.task_id,
            CommitCheckpointInput {
                outcome: "succeeded".into(),
                summary: "looks good".into(),
                turn_count: verifier.turn_count,
                compressed: None,
                recovery_state: None,
            },
        )
        .expect("verifier ckpt");
        let finished_verifier = rt
            .store
            .rebuild_task_snapshot(&verifier.task_id)
            .expect("rebuild verifier");
        rt.cache_task_snapshot(&verifier.task_id, finished_verifier.clone());

        rt.dispatch_table_driven_outcome_notification(&finished_verifier);

        let parent_after = rt.get_task(&parent.task_id).expect("parent after").snapshot;
        assert_eq!(
            parent_after.status,
            ha_types::TaskStatus::Queued,
            "lead must be woken immediately on verifier verdict=ok"
        );
        let board = rt.read_scoped_board_filtered(crate::swarm_board::ScopedBoardQuery {
            project_id: &proj_id,
            root_task_id: None,
            since: None,
            seqs: None,
            limit: 20,
            include_roster: false,
            kind_filter: None,
            from_task_id_filter: None,
            board_filter: None,
            viewer_mentions: None,
        });
        let msgs = board["messages"].as_array().expect("messages");
        assert!(
            msgs.iter().any(|m| {
                m["kind"] == "done"
                    && m["outcome"] == "verified_ok"
                    && m["text"]
                        .as_str()
                        .is_some_and(|t| t.contains("rcpt-ok-1") && t.contains("verdict=ok"))
                    && m["mentions"].as_array().is_some_and(|arr| {
                        arr.iter().any(|v| v == "lead")
                    })
            }),
            "scoped board must post verified done mentioning @lead with receipt; got {board}"
        );
    }

    #[test]
    fn l0_worker_done_with_no_verifier_wakes_lead_directly() {
        let (_tmp, rt, proj_id, explicit_key, implicit_key, ws_str, parent) = setup_swarm_fixture();
        let worker = rt
            .create_task(
                TaskCreateInput {
                    title: "L0 Quick Worker".into(),
                    directive: "quick fix".into(),
                    project_id: Some(proj_id.clone()),
                    creator_id: Some(explicit_key.clone()),
                    initial_owner: Some(implicit_key.clone()),
                    agent_key: Some(implicit_key),
                    parent_task_id: Some(parent.task_id.clone()),
                    subagent_role: Some(SubagentRole::Worker),
                    ticket_id: Some("tkt-3r-4".into()),
                    workspace_cwd: Some(ws_str),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .expect("worker")
            .snapshot;

        commit_checkpoint(
            &rt.store,
            &worker.task_id,
            CommitCheckpointInput {
                outcome: "succeeded".into(),
                summary: "quick fix done".into(),
                turn_count: worker.turn_count,
                compressed: None,
                recovery_state: None,
            },
        )
        .expect("worker ckpt");
        let finished_worker = rt
            .store
            .rebuild_task_snapshot(&worker.task_id)
            .expect("rebuild worker");
        rt.cache_task_snapshot(&worker.task_id, finished_worker.clone());

        rt.dispatch_table_driven_outcome_notification(&finished_worker);

        let parent_after = rt.get_task(&parent.task_id).expect("parent after").snapshot;
        assert_eq!(
            parent_after.status,
            ha_types::TaskStatus::Queued,
            "L0 worker with no verifier must wake lead directly"
        );
        let board = rt.read_scoped_board_filtered(crate::swarm_board::ScopedBoardQuery {
            project_id: &proj_id,
            root_task_id: None,
            since: None,
            seqs: None,
            limit: 20,
            include_roster: false,
            kind_filter: None,
            from_task_id_filter: None,
            board_filter: None,
            viewer_mentions: None,
        });
        let msgs = board["messages"].as_array().expect("messages");
        assert!(
            msgs.iter().any(|m| {
                m["kind"] == "done"
                    && m["outcome"] == "succeeded"
                    && m["mentions"].as_array().is_some_and(|arr| {
                        arr.iter().any(|v| v == explicit_key.as_str())
                    })
            }),
            "scoped board must post done mentioning issuer directly; got {board}"
        );
    }

    #[test]
    fn verifier_failure_routes_to_lead_direct_even_with_worker_or_prior_ok_receipt() {
        // Case A: Verifier fails with no receipt and a sibling Worker present -> Lead direct, NOT Worker rework.
        {
            let (_tmp, rt, proj_id, explicit_key, implicit_key, ws_str, parent) =
                setup_swarm_fixture();
            let worker = rt
                .create_task(
                    TaskCreateInput {
                        title: "Worker Sibling".into(),
                        directive: "implement".into(),
                        project_id: Some(proj_id.clone()),
                        creator_id: Some(explicit_key.clone()),
                        initial_owner: Some(implicit_key.clone()),
                        agent_key: Some(implicit_key.clone()),
                        parent_task_id: Some(parent.task_id.clone()),
                        subagent_role: Some(SubagentRole::Worker),
                        ticket_id: Some("tkt-vfail-a".into()),
                        workspace_cwd: Some(ws_str.clone()),
                        ..Default::default()
                    },
                    false,
                    crate::CreateTrustLevel::Internal,
                )
                .expect("worker")
                .snapshot;
            commit_checkpoint(
                &rt.store,
                &worker.task_id,
                CommitCheckpointInput {
                    outcome: "succeeded".into(),
                    summary: "done".into(),
                    turn_count: worker.turn_count,
                    compressed: None,
                    recovery_state: None,
                },
            )
            .expect("worker ckpt");
            if let Some(rebuilt) = rt.store.rebuild_task_snapshot(&worker.task_id) {
                rt.cache_task_snapshot(&worker.task_id, rebuilt);
            }

            let verifier = rt
                .create_task(
                    TaskCreateInput {
                        title: "Verifier Crash".into(),
                        directive: "review".into(),
                        project_id: Some(proj_id.clone()),
                        creator_id: Some(explicit_key),
                        initial_owner: Some(implicit_key.clone()),
                        agent_key: Some(implicit_key),
                        parent_task_id: Some(parent.task_id.clone()),
                        subagent_role: Some(SubagentRole::Reviewer),
                        ticket_id: Some("tkt-vfail-a".into()),
                        workspace_cwd: Some(ws_str),
                        ..Default::default()
                    },
                    false,
                    crate::CreateTrustLevel::Internal,
                )
                .expect("verifier")
                .snapshot;
            rt.store
                .append(
                    &rt.store.journal_path(&verifier.task_id),
                    "task.failed",
                    BTreeMap::from([
                        ("code".into(), json!("provider.error")),
                        ("message".into(), json!("verifier crashed before receipt")),
                    ]),
                )
                .expect("fail verifier");
            let failed_verifier = rt
                .store
                .rebuild_task_snapshot(&verifier.task_id)
                .expect("rebuild failed verifier");
            rt.cache_task_snapshot(&verifier.task_id, failed_verifier.clone());

            rt.dispatch_table_driven_outcome_notification(&failed_verifier);

            let worker_after = rt.get_task(&worker.task_id).expect("worker after").snapshot;
            let parent_after = rt.get_task(&parent.task_id).expect("parent after").snapshot;
            assert_ne!(
                worker_after.status,
                ha_types::TaskStatus::Queued,
                "verifier failure must NOT send Worker into rework"
            );
            assert_eq!(
                parent_after.status,
                ha_types::TaskStatus::Queued,
                "verifier failure must wake Lead directly"
            );
        }

        // Case B: Verifier had a prior ok receipt, then fails -> Lead direct (outcome=failed), NOT NotifyLeadVerified.
        {
            let (_tmp, rt, proj_id, explicit_key, implicit_key, ws_str, parent) =
                setup_swarm_fixture();
            let verifier = rt
                .create_task(
                    TaskCreateInput {
                        title: "Verifier Prior Ok Then Fail".into(),
                        directive: "review".into(),
                        project_id: Some(proj_id.clone()),
                        creator_id: Some(explicit_key.clone()),
                        initial_owner: Some(implicit_key.clone()),
                        agent_key: Some(implicit_key),
                        parent_task_id: Some(parent.task_id.clone()),
                        subagent_role: Some(SubagentRole::Reviewer),
                        ticket_id: Some("tkt-vfail-b".into()),
                        workspace_cwd: Some(ws_str),
                        ..Default::default()
                    },
                    false,
                    crate::CreateTrustLevel::Internal,
                )
                .expect("verifier")
                .snapshot;
            let receipt = ha_types::ReviewReceipt {
                receipt_id: "rcpt-stale-ok".into(),
                review_ticket_id: None,
                reviewer_task_id: verifier.task_id.clone(),
                reviewed_task_id: Some(parent.task_id.clone()),
                reviewed_delivery_version: Some(parent.delivery_version),
                reviewer_agent_key: explicit_key,
                reviewer_provider: None,
                reviewer_model: None,
                verdict: "ok".into(),
                summary: "earlier round ok".into(),
                report_path: None,
                issued_at: chrono::Utc::now().to_rfc3339(),
            };
            let receipt_map: BTreeMap<String, Value> =
                serde_json::from_value(json!(receipt)).expect("serialize ok receipt");
            rt.store
                .append(
                    &rt.store.journal_path(&parent.task_id),
                    "review.receipt",
                    receipt_map,
                )
                .expect("append prior ok receipt");
            if let Some(rebuilt) = rt.store.rebuild_task_snapshot(&parent.task_id) {
                rt.cache_task_snapshot(&parent.task_id, rebuilt);
            }
            rt.store
                .append(
                    &rt.store.journal_path(&verifier.task_id),
                    "task.failed",
                    BTreeMap::from([
                        ("code".into(), json!("provider.error")),
                        ("message".into(), json!("verifier crashed on rerun")),
                    ]),
                )
                .expect("fail verifier");
            let failed_verifier = rt
                .store
                .rebuild_task_snapshot(&verifier.task_id)
                .expect("rebuild failed verifier");
            rt.cache_task_snapshot(&verifier.task_id, failed_verifier.clone());

            rt.dispatch_table_driven_outcome_notification(&failed_verifier);

            let parent_after = rt.get_task(&parent.task_id).expect("parent after").snapshot;
            assert_eq!(
                parent_after.status,
                ha_types::TaskStatus::Queued,
                "failed verifier must wake Lead directly"
            );
            let board = rt.read_scoped_board_filtered(crate::swarm_board::ScopedBoardQuery {
                project_id: &proj_id,
                root_task_id: None,
                since: None,
                seqs: None,
                limit: 20,
                include_roster: false,
                kind_filter: None,
                from_task_id_filter: None,
                board_filter: None,
                viewer_mentions: None,
            });
            let msgs = board["messages"].as_array().expect("messages");
            assert!(
                msgs.iter().any(|m| m["kind"] == "done" && m["outcome"] == "failed"),
                "failed verifier must NOT emit verified_ok; got {board}"
            );
            assert!(
                !msgs.iter().any(|m| m["outcome"] == "verified_ok"),
                "failed verifier with prior ok receipt must never emit verified_ok; got {board}"
            );
        }
    }

    #[test]
    fn cross_ticket_worker_does_not_route_to_unrelated_ticket_verifier() {
        let (_tmp, rt, proj_id, explicit_key, implicit_key, ws_str, parent) = setup_swarm_fixture();
        let verifier_tkt1 = rt
            .create_task(
                TaskCreateInput {
                    title: "Verifier Tkt1".into(),
                    directive: "review tkt-1".into(),
                    project_id: Some(proj_id.clone()),
                    creator_id: Some(explicit_key.clone()),
                    initial_owner: Some(implicit_key.clone()),
                    agent_key: Some(implicit_key.clone()),
                    parent_task_id: Some(parent.task_id.clone()),
                    subagent_role: Some(SubagentRole::Reviewer),
                    ticket_id: Some("tkt-1".into()),
                    workspace_cwd: Some(ws_str.clone()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .expect("verifier tkt1")
            .snapshot;
        rt.store
            .append(
                &rt.store.journal_path(&verifier_tkt1.task_id),
                "task.waiting",
                BTreeMap::from([("reason".into(), json!("waiting tkt-1"))]),
            )
            .expect("park verifier tkt1");
        if let Some(rebuilt) = rt.store.rebuild_task_snapshot(&verifier_tkt1.task_id) {
            rt.cache_task_snapshot(&verifier_tkt1.task_id, rebuilt);
        }

        let worker_tkt2 = rt
            .create_task(
                TaskCreateInput {
                    title: "L0 Worker Tkt2".into(),
                    directive: "finish tkt-2".into(),
                    project_id: Some(proj_id.clone()),
                    creator_id: Some(explicit_key),
                    initial_owner: Some(implicit_key.clone()),
                    agent_key: Some(implicit_key),
                    parent_task_id: Some(parent.task_id.clone()),
                    subagent_role: Some(SubagentRole::Worker),
                    ticket_id: Some("tkt-2".into()),
                    workspace_cwd: Some(ws_str),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .expect("worker tkt2")
            .snapshot;
        commit_checkpoint(
            &rt.store,
            &worker_tkt2.task_id,
            CommitCheckpointInput {
                outcome: "succeeded".into(),
                summary: "tkt-2 done".into(),
                turn_count: worker_tkt2.turn_count,
                compressed: None,
                recovery_state: None,
            },
        )
        .expect("worker tkt2 ckpt");
        let finished_tkt2 = rt
            .store
            .rebuild_task_snapshot(&worker_tkt2.task_id)
            .expect("rebuild tkt2");
        rt.cache_task_snapshot(&worker_tkt2.task_id, finished_tkt2.clone());

        rt.dispatch_table_driven_outcome_notification(&finished_tkt2);

        let verifier_after = rt
            .get_task(&verifier_tkt1.task_id)
            .expect("verifier after")
            .snapshot;
        let parent_after = rt.get_task(&parent.task_id).expect("parent after").snapshot;
        assert_ne!(
            verifier_after.status,
            ha_types::TaskStatus::Queued,
            "tkt-2 worker must NOT wake tkt-1 verifier"
        );
        assert_eq!(
            parent_after.status,
            ha_types::TaskStatus::Queued,
            "tkt-2 worker with no matching verifier must wake Lead directly"
        );
    }
}

