use super::*;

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
                self.write_state().tasks.insert(task_id.into(), closed);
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
            let retain_warm_main_ctx = {
                #[derive(Clone, Copy)]
                struct WarmRetentionRule {
                    shared_main: bool,
                    archived: bool,
                    failed: bool,
                    retain: bool,
                }
                const WARM_CONTEXT_RETENTION_TABLE: &[WarmRetentionRule] = &[
                    WarmRetentionRule {
                        shared_main: true,
                        archived: false,
                        failed: false,
                        retain: true,
                    },
                    WarmRetentionRule {
                        shared_main: true,
                        archived: false,
                        failed: true,
                        retain: false,
                    },
                    WarmRetentionRule {
                        shared_main: true,
                        archived: true,
                        failed: false,
                        retain: false,
                    },
                    WarmRetentionRule {
                        shared_main: true,
                        archived: true,
                        failed: true,
                        retain: false,
                    },
                    WarmRetentionRule {
                        shared_main: false,
                        archived: false,
                        failed: false,
                        retain: false,
                    },
                    WarmRetentionRule {
                        shared_main: false,
                        archived: false,
                        failed: true,
                        retain: false,
                    },
                    WarmRetentionRule {
                        shared_main: false,
                        archived: true,
                        failed: false,
                        retain: false,
                    },
                    WarmRetentionRule {
                        shared_main: false,
                        archived: true,
                        failed: true,
                        retain: false,
                    },
                ];
                let failed = rebuilt.status == ha_types::TaskStatus::Failed;
                appsdk_table_engine::find_rule(WARM_CONTEXT_RETENTION_TABLE, |r| {
                    r.shared_main == is_shared_main
                        && r.archived == rebuilt.archived
                        && r.failed == failed
                })
                .expect("WARM_CONTEXT_RETENTION_TABLE is mutually exclusive and total")
                .map(|r| r.retain)
                .expect("WARM_CONTEXT_RETENTION_TABLE covers all combinations")
            };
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
                .insert(task_id.to_string(), to_store);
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
            st.abort_txs.remove(task_id);
        }
        let is_patrol_job_task = final_snap_for_notify
            .as_ref()
            .is_some_and(|snap| self.on_patrol_task_turn_finalized(snap));
        if !is_patrol_job_task {
            // Memory Agent post-task scan: record Layer 1 stream memory for normal tasks
            // (patrol job tasks commit memory strictly on delta/change via on_patrol_task_turn_finalized).
            let _ = self.scan_completed_task_for_memory(task_id);
        }
        if let Some(snap) = final_snap_for_notify {
            self.maybe_handoff_dead_upstream_audit_cleanup(&snap);
            self.dispatch_table_driven_outcome_notification(&snap);
        }
        self.broadcast_update("task.updated", json!({ "taskId": task_id }));
    }

    /// Stage-2 handoff orchestrated through `S4_DEAD_UPSTREAM_CLEANUP_HANDOFF` (`DEAD_UPSTREAM_CLEANUP_HANDOFF_TABLE`).
    fn maybe_handoff_dead_upstream_audit_cleanup(self: &Arc<Self>, snap: &TaskSnapshot) {
        let plan = match crate::subjects::s4_execution::admit_dead_upstream_cleanup_handoff(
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
                .map(|c| {
                    let c = c.trim();
                    !c.is_empty()
                        && c != "user"
                        && c != holder
                        && matches!(
                            ConsoleAgentRole::from_agent_key(c),
                            ConsoleAgentRole::Ceo | ConsoleAgentRole::Explicit
                        )
                })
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
            .or_else(|| compressed_result_full.as_deref())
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
                // Successful delivery uses its checkpoint identity. A failure that was durably
                // recorded before checkpoint creation uses the failed Journal sequence instead.
                let failure_event_id = (bucket
                    == ha_operators::fsm::TaskOutcomeStatusBucket::Failed)
                    .then(|| {
                        self.store
                            .replay(&self.store.journal_path(&snap.task_id))
                            .into_iter()
                            .rev()
                            .find(|event| event.kind == "task.failed")
                            .map(|event| format!("{}:task.failed:{}", snap.task_id, event.seq))
                    })
                    .flatten();
                let delivery_event_id = failure_event_id.or_else(|| {
                    snap.checkpoint
                        .as_ref()
                        .map(|checkpoint| checkpoint.checkpoint_id.clone())
                        .filter(|id| !id.trim().is_empty())
                });
                let Some(delivery_event_id) = delivery_event_id else {
                    eprintln!("ERROR: completed delegated task {} has no checkpoint delivery identity", snap.task_id);
                    return;
                };
                // Hybrid Swarm Board peer handoff: when Worker->Reviewer or Reviewer(rejected)->Worker
                // already woke the peer directly for this exact deliveryEventId (`wokeLeader=false`),
                // do NOT wake the Leader parent until final verdict/blocker/10-round breaker.
                let handled_by_peer_handoff = self
                    .store
                    .replay(&self.store.journal_path(&snap.task_id))
                    .iter()
                    .rev()
                    .any(|event| {
                        event.kind == "board.peer_handoff"
                            && event.data.get("deliveryEventId").and_then(Value::as_str)
                                == Some(delivery_event_id.as_str())
                            && event.data.get("wokeLeader").and_then(Value::as_bool) == Some(false)
                    });
                if handled_by_peer_handoff {
                    return;
                }
                let notice = if snap.subagent_role == Some(ha_types::SubagentRole::Reviewer) {
                    let current_receipt = if bucket
                        == ha_operators::fsm::TaskOutcomeStatusBucket::SucceededOrClosed
                    {
                        snap.parent_task_id
                            .as_deref()
                            .and_then(|parent_id| {
                                self.store
                                    .rebuild_task_snapshot(parent_id)
                                    .map(|parent| (parent_id, parent))
                            })
                            .and_then(|(parent_id, parent)| {
                                parent.review_receipts.last().cloned().and_then(|receipt| {
                                    (receipt.reviewer_task_id == snap.task_id
                                        && receipt.reviewed_task_id.as_deref()
                                            == Some(parent_id)
                                        && receipt.reviewed_delivery_version
                                            == Some(parent.delivery_version))
                                    .then_some((parent.delivery_version, receipt))
                                })
                            })
                    } else {
                        None
                    };
                    match current_receipt {
                        Some((current_version, receipt)) => json!({
                            "kind": "review_handoff",
                            "reviewerTaskId": snap.task_id,
                            "currentDeliveryVersion": current_version,
                            "reviewedDeliveryVersion": receipt.reviewed_delivery_version,
                            "receipt": receipt,
                        })
                        .to_string(),
                        None => format!(
                            "[派发任务结果通知]\nReviewer 子任务「{}」（{}，执行方 {}）已进入「{}」状态。\n结果/原因：{}",
                            snap.title, snap.task_id, holder, status_label, detail
                        ),
                    }
                } else if snap
                    .parent_task_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .is_some()
                {
                    format!(
                        "[派发任务结果通知 · 必须向用户交代]\n子任务「{}」（{}，执行方 {}）已进入「{}」状态。\n执行方完整交付结果：\n{}\n\n请立即核对以上结果并推进父任务收口：\n1. 若已可向用户交付，请先调用 `task.close(outcome=\"succeeded\", summary=\"一句简短总结\", userReply=\"...\")` 正式结束用户任务；\n2. `userReply` 必须按【结论摘要】【执行来龙去脉（说明谁承接执行、做了什么、审查/验证情况）】【核心结果与证据】【遗留问题与下一步】写全，严禁只回一句简短摘要。\n3. 若子任务失败/受阻/停止，请决定重试改派或向用户清晰说明原因与下一步。",
                        snap.title, snap.task_id, holder, status_label, detail
                    )
                } else {
                    format!(
                        "[派发任务结果通知 · 必须向用户交代]\n你派发的并行任务「{}」（{}，执行方 {}）已进入「{}」状态。\n执行方完整交付结果：\n{}\n\n请向用户汇报结论并按需收口：\n1. 若已可向用户交付，请先调用 `task.close(outcome=\"succeeded\", summary=\"一句简短总结\", userReply=\"...\")` 完成本轮交付；\n2. `userReply` 必须按【结论摘要】【执行来龙去脉（说明谁承接执行、做了什么、审查/验证情况）】【核心结果与证据】【遗留问题与下一步】写全，严禁只回一句简短摘要。\n3. 若任务失败/受阻/停止，请决定重试改派或向用户清晰说明原因与下一步。",
                        snap.title, snap.task_id, holder, status_label, detail
                    )
                };
                let mut woken = false;
                let parent_id = snap
                    .parent_task_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let mut parent_has_delivery = false;
                if let Some(pid) = parent_id {
                    let progress = format!("子任务 {} {}", snap.task_id, status_label);
                    parent_has_delivery = self
                        .store
                        .replay(&self.store.journal_path(pid))
                        .iter()
                        .any(|event| {
                            event.kind == "task.input"
                                && event.data.get("deliveryEventId").and_then(Value::as_str)
                                    == Some(delivery_event_id.as_str())
                        });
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
                if !woken && !parent_has_delivery {
                    if let Some(creator) = snap
                        .creator_id
                        .as_deref()
                        .map(str::trim)
                        .filter(|c| {
                            !c.is_empty()
                                && *c != "user"
                                && *c != holder
                                && matches!(
                                    ConsoleAgentRole::from_agent_key(c),
                                    ConsoleAgentRole::Ceo | ConsoleAgentRole::Explicit
                                )
                        })
                    {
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
                }
            }
            ha_operators::fsm::TaskOutcomeNotifyAction::ReportDirectlyToUser => {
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
                        let latest_model_text = || {
                            self.store
                                .replay(&self.store.journal_path(&snap.task_id))
                                .into_iter()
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
                        let snap_output = full_snap
                            .as_ref()
                            .into_iter()
                            .chain(std::iter::once(snap))
                            .find_map(|s| {
                                let out = s.output.trim();
                                (!out.is_empty()).then(|| out.to_string())
                            });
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
                            .or(snap_output)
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
mod tests {
    use super::*;
    use ha_config::{resolve_kernel_config, ConfigOverrides};

    #[tokio::test]
    async fn reviewer_turn_end_returns_receipt_facts_in_parent_task_input() {
        struct TestRoot(std::path::PathBuf);
        impl Drop for TestRoot {
            fn drop(&mut self) {
                std::fs::remove_dir_all(&self.0).expect("remove review context runtime");
            }
        }
        let dir = TestRoot(
            std::env::temp_dir().join(format!("ha-review-context-{}", uuid::Uuid::new_v4())),
        );
        std::fs::create_dir_all(&dir.0).unwrap();
        let rt = KernelRuntime::new(
            resolve_kernel_config(Some(ConfigOverrides {
                data_root: Some(dir.0.clone()),
                provider: Some("fake".into()),
                ..Default::default()
            })),
            false,
        );
        let ws = rt.create_workspace("review context", &dir.0.to_string_lossy());
        let project = &ws.projects[0].id;
        let explicit = ha_types::default_explicit_agent_for_project(project);
        let implicit = ha_types::default_implicit_agent_for_project(project);
        let parent = rt.create_task(crate::TaskCreateInput {
            title: "Reviewed delivery".into(), directive: "Deliver and review this change".into(),
            project_id: Some(project.clone()), creator_id: Some(explicit),
            agent_key: Some(implicit.clone()), initial_owner: Some(implicit.clone()),
            task_kind: Some(ha_types::TaskKind::Work), ..Default::default()
        }, false, crate::CreateTrustLevel::Internal).unwrap().snapshot;
        rt.store.append(&rt.store.journal_path(&parent.task_id), "task.updated",
            BTreeMap::from([("deliveryVersion".into(), Value::from(1))])).unwrap();

        let reviewer_created = rt.handle_kernel_tool(&parent.task_id, &parent, &implicit, &ha_types::ToolCall {
            call_id: "spawn-reviewer".into(), name: "task.create".into(),
            arguments: BTreeMap::from([
                ("title".into(), json!("Independent review")),
                ("directive".into(), json!("Review version one")),
                ("subagentRole".into(), json!("reviewer")),
            ]),
        }, &[]).await.unwrap();
        assert!(reviewer_created.ok, "{}", reviewer_created.output);
        let reviewer_id = serde_json::from_str::<Value>(&reviewer_created.output).unwrap()["taskId"]
            .as_str().unwrap().to_string();
        let reviewer = rt.store.rebuild_task_snapshot(&reviewer_id).unwrap();

        let standby = rt.handle_kernel_tool(&parent.task_id, &parent, &implicit, &ha_types::ToolCall {
            call_id: "parent-standby".into(), name: "turn.end".into(),
            arguments: BTreeMap::from([
                ("outcome".into(), json!("succeeded")),
                ("summary".into(), json!("等待独立审查")),
            ]),
        }, &[]).await.unwrap();
        assert!(standby.ok, "{}", standby.output);

        let report = rt.handle_kernel_tool(&reviewer_id, &reviewer, &implicit, &ha_types::ToolCall {
            call_id: "review-report".into(), name: "review.write_report".into(),
            arguments: BTreeMap::from([("content".into(), json!("# Review\\n\\nRequired behavior passed. Verdict: ok."))]),
        }, &[]).await.unwrap();
        assert!(report.ok, "{}", report.output);
        let report_path = serde_json::from_str::<Value>(&report.output).unwrap()["reportPath"]
            .as_str().unwrap().to_string();
        let ended = rt.handle_kernel_tool(&reviewer_id, &reviewer, &implicit, &ha_types::ToolCall {
            call_id: "review-end".into(), name: "turn.end".into(),
            arguments: BTreeMap::from([
                ("outcome".into(), json!("succeeded")),
                ("deliveryOutcome".into(), json!("verified_delivered")),
                ("verdict".into(), json!("ok")),
                ("reportPath".into(), json!(report_path)),
                ("summary".into(), json!("Required behavior passed.")),
            ]),
        }, &[]).await.unwrap();
        assert!(ended.ok, "{}", ended.output);
        rt.ensure_terminal_checkpoint_and_summary(&reviewer_id, "succeeded", Some("Required behavior passed."), "test", &[]);
        rt.finalize_turn(&reviewer_id, None);

        assert!(
            rt.store
                .replay(&rt.store.journal_path(&parent.task_id))
                .iter()
                .any(|event| event.kind == "task.input"),
            "review completion must persist a parent input"
        );
        let input_text = rt.store.replay(&rt.store.journal_path(&parent.task_id)).into_iter()
            .find(|event| event.kind == "task.input")
            .and_then(|event| event.data.get("text").and_then(Value::as_str).map(str::to_owned))
            .unwrap();
        let projection: Value = serde_json::from_str(&input_text).unwrap();
        let resumed_parent = rt.store.rebuild_task_snapshot(&parent.task_id).unwrap();
        let (mut messages, mut layout) = rt.assemble_turn_context(
            &parent.task_id,
            &resumed_parent,
            &implicit,
            ConsoleAgentRole::Implicit,
        ).unwrap();
        let budget = ha_operators::context_op::budget::Budget::for_window(131072, 0, &[]);
        rt.append_pending_swarm_inputs(&parent.task_id, &mut layout, &mut messages, &budget, None).unwrap();
        assert!(messages.iter().any(|message| message.content.contains(&input_text)),
            "structured review handoff must reach resumed context");
        let receipt = resumed_parent.review_receipts.last().unwrap();
        assert_eq!(projection["receipt"], serde_json::to_value(receipt).unwrap());
        assert_eq!(projection["reviewerTaskId"], reviewer_id);
        assert_eq!(projection["currentDeliveryVersion"], 1);
        assert_eq!(projection["reviewedDeliveryVersion"], 1);
        assert_eq!(receipt.report_path.as_deref(), Some(report_path.as_str()));
    }

    #[tokio::test]
    async fn standby_parent_finalizes_without_notifying_ancestor_and_child_return_wakes_it() {
        let dir = std::env::temp_dir().join(format!("ha-standby-finalize-{}", uuid::Uuid::new_v4()));
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()), provider: Some("fake".into()), ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, false);
        // Keep the admitted wakeup observable before the fake provider runs.
        rt.write_state().startup_inference_gate.paused = true;
        let ws = rt.create_workspace("standby", &dir.to_string_lossy());
        let project = &ws.projects[0].id;
        let explicit = ha_types::default_explicit_agent_for_project(project);
        let implicit = ha_types::default_implicit_agent_for_project(project);
        let make_task = |name: &str, owner: &str, parent: Option<String>, role| {
            rt.create_task(crate::TaskCreateInput {
                title: name.into(), directive: name.into(), project_id: Some(project.clone()),
                creator_id: Some(explicit.clone()), initial_owner: Some(owner.into()),
                agent_key: Some(owner.into()), parent_task_id: parent, subagent_role: role,
                task_kind: Some(ha_types::TaskKind::Fast), ..Default::default()
            }, false, crate::CreateTrustLevel::Internal).unwrap().snapshot
        };
        let root = make_task("原会话", &explicit, None, None);
        let parent = make_task("编排", &implicit, Some(root.task_id.clone()), None);
        let child = make_task("Worker", &implicit, Some(parent.task_id.clone()), Some(ha_types::SubagentRole::Worker));
        let turn_end = |id: &str| ToolCall {
            call_id: id.into(), name: "turn.end".into(),
            arguments: BTreeMap::from([("outcome".into(), json!("succeeded")), ("summary".into(), json!(id))]),
        };
        let end = rt.handle_kernel_tool(&parent.task_id, &parent, &implicit, &turn_end("父待命"), &[]).await.unwrap();
        assert!(end.ok, "{}", end.output);
        rt.write_state().active.insert(parent.task_id.clone());
        rt.finalize_turn(&parent.task_id, None);
        let waiting = rt.get_task(&parent.task_id).unwrap().snapshot;
        assert_eq!(waiting.status, ha_types::TaskStatus::Waiting);
        assert!(!rt.read_state().active.contains(&parent.task_id));
        assert!(!rt.store.replay(&rt.store.journal_path(&root.task_id)).iter().any(|e| e.kind == "task.input"),
            "standby must not notify the original session that the parent completed");
        let end = rt.handle_kernel_tool(&child.task_id, &child, &implicit, &turn_end("Worker 完成"), &[]).await.unwrap();
        assert!(end.ok, "{}", end.output);
        // The direct tool consumer above does not run the live-turn checkpoint finalizer.
        rt.ensure_terminal_checkpoint_and_summary(&child.task_id, "succeeded", Some("Worker 完成"), "test", &[]);
        rt.finalize_turn(&child.task_id, None);
        let delivered_child = rt.store.rebuild_task_snapshot(&child.task_id).unwrap();
        let parent_journal = rt.store.replay(&rt.store.journal_path(&parent.task_id));
        let returned_inputs: Vec<_> = parent_journal
            .iter()
            .filter(|event| event.kind == "task.input")
            .collect();
        assert_eq!(returned_inputs.len(), 1, "one completed delivery must wake its parent once");
        assert_eq!(
            returned_inputs[0].data.get("deliveryEventId").and_then(Value::as_str),
            Some(delivered_child.checkpoint.as_ref().unwrap().checkpoint_id.as_str()),
            "parent wake must persist the structured delivery identity"
        );
        assert_eq!(rt.get_task(&parent.task_id).unwrap().snapshot.status, ha_types::TaskStatus::Queued);
        drop(rt);

        // Recovery has no process-local signature. Replaying finalization must still consume the
        // already persisted deliveryEventId and must not add another parent input.
        let rt = KernelRuntime::new(resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()), provider: Some("fake".into()), ..Default::default()
        })), false);
        let recovered_child = rt.store.rebuild_task_snapshot(&child.task_id).unwrap();
        rt.finalize_turn(&child.task_id, None);
        let replayed_inputs = rt.store.replay(&rt.store.journal_path(&parent.task_id)).into_iter()
            .filter(|event| event.kind == "task.input")
            .collect::<Vec<_>>();
        assert_eq!(replayed_inputs.len(), 1, "restart replay must not duplicate a completed delivery");
        assert_eq!(
            replayed_inputs[0].data.get("deliveryEventId").and_then(Value::as_str),
            Some(recovered_child.checkpoint.as_ref().unwrap().checkpoint_id.as_str())
        );
        rt.notify_dag_reevaluation(&child.task_id, "task_completed");
        assert!(rt.list_inbox_items(Some(&explicit), None, true).is_empty(),
            "DAG observation must not create a second progress notification in the agent inbox");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn delegated_failure_wakes_waiting_explicit_parent_and_explicit_failure_reports_to_user()
    {
        let dir = std::env::temp_dir()
            .join(format!("ha-finalize-notify-{}", uuid::Uuid::new_v4().simple()));
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);

        // 1) Parent waits through the real turn.end path; the child's failure is durable in its
        // Journal before a terminal checkpoint exists, as after a crash between those writes.
        let parent = rt
            .create_task(
                crate::TaskCreateInput {
                    title: "主会话任务".into(),
                    directive: "推进交付".into(),
                    project_id: Some("proj-demo".into()),
                    creator_id: Some("user".into()),
                    initial_owner: Some("proj-demo:explicit".into()),
                    agent_key: Some("proj-demo:explicit".into()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;
        let parent_id = parent.task_id.clone();
        let child = rt
            .create_task(
                crate::TaskCreateInput {
                    title: "子执行任务".into(),
                    directive: "执行编译".into(),
                    project_id: Some("proj-demo".into()),
                    parent_task_id: Some(parent_id.clone()),
                    creator_id: Some("proj-demo:explicit".into()),
                    initial_owner: Some("proj-demo:implicit".into()),
                    agent_key: Some("proj-demo:implicit".into()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;
        let turn_end = ToolCall {
            call_id: "parent-standby".into(),
            name: "turn.end".into(),
            arguments: BTreeMap::from([
                ("outcome".into(), json!("succeeded")),
                ("summary".into(), json!("已派发，等候结果")),
            ]),
        };
        let ended = rt.handle_kernel_tool(&parent_id, &parent, "proj-demo:explicit", &turn_end, &[]).await.unwrap();
        assert!(ended.ok, "{}", ended.output);
        rt.commit_task_state_and_broadcast(&parent_id, "task.updated", json!({})).unwrap();
        assert_eq!(rt.store.rebuild_task_snapshot(&parent_id).unwrap().status, ha_types::TaskStatus::Waiting);

        let failure = rt.store.append(
            &rt.store.journal_path(&child.task_id),
            "task.failed",
            BTreeMap::from([
                ("code".into(), json!("build.failed")),
                ("message".into(), json!("编译失败：缺少依赖")),
                ("retryable".into(), json!(false)),
            ]),
        ).unwrap();
        let failed_child = rt.store.rebuild_task_snapshot(&child.task_id).unwrap();
        assert_eq!(failed_child.status, ha_types::TaskStatus::Failed);
        assert!(failed_child.checkpoint.is_none(), "fixture must represent failure persisted before checkpoint");
        rt.write_state().tasks.insert(child.task_id.clone(), failed_child.clone());

        rt.dispatch_table_driven_outcome_notification(&failed_child);

        let woken_parent = rt.read_state().tasks.get(&parent_id).cloned().unwrap();
        assert!(
            matches!(
                woken_parent.status,
                ha_types::TaskStatus::Queued | ha_types::TaskStatus::Running
            ),
            "failed delegated child must immediately wake Succeeded Explicit parent, got {:?}",
            woken_parent.status
        );

        let parent_inputs = rt.store.replay(&rt.store.journal_path(&parent_id)).into_iter()
            .filter(|event| event.kind == "task.input")
            .collect::<Vec<_>>();
        let failure_delivery_id = format!("{}:task.failed:{}", child.task_id, failure.seq);
        assert_eq!(parent_inputs.len(), 1, "a failed child must wake its waiting parent once");
        assert_eq!(parent_inputs[0].data.get("deliveryEventId").and_then(Value::as_str), Some(failure_delivery_id.as_str()));
        assert!(parent_inputs[0].data.get("text").and_then(Value::as_str).is_some_and(|text| text.contains("编译失败：缺少依赖")));

        // Restart finalization may add the missing failed checkpoint. It must keep the Journal
        // failure identity, preserve Failed, and avoid reopening a second parent delivery.
        drop(rt);
        let rt = KernelRuntime::new(resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            ..Default::default()
        })), true);
        let recovered_child = rt.store.rebuild_task_snapshot(&child.task_id).unwrap();
        rt.write_state().tasks.insert(child.task_id.clone(), recovered_child.clone());
        rt.finalize_turn(&child.task_id, None);
        let recovered_child = rt.store.rebuild_task_snapshot(&child.task_id).unwrap();
        assert_eq!(recovered_child.status, ha_types::TaskStatus::Failed);
        assert_ne!(recovered_child.checkpoint.as_ref().map(|checkpoint| checkpoint.outcome.as_str()), Some("succeeded"));
        let parent_inputs = rt.store.replay(&rt.store.journal_path(&parent_id)).into_iter()
            .filter(|event| event.kind == "task.input")
            .collect::<Vec<_>>();
        assert_eq!(parent_inputs.len(), 1, "recovery must not duplicate the failed delivery or revive a terminal parent");

        // 2) Persist a real explicit-task failure. The terminal task reports to the user and
        // remains terminal when the same outcome is observed again.
        rt.store.append(
            &rt.store.journal_path(&parent_id),
            "task.failed",
            BTreeMap::from([
                ("code".into(), json!("provider.timeout")),
                ("message".into(), json!("上游模型超时")),
                ("retryable".into(), json!(false)),
            ]),
        ).unwrap();
        let failed_explicit = rt.store.rebuild_task_snapshot(&parent_id).unwrap();
        assert_eq!(failed_explicit.status, ha_types::TaskStatus::Failed);
        rt.write_state().tasks.insert(parent_id.clone(), failed_explicit.clone());
        rt.dispatch_table_driven_outcome_notification(&failed_explicit);
        rt.dispatch_table_driven_outcome_notification(&failed_explicit);

        let chat = rt.read_chat_history(Some("proj-demo:explicit"));
        assert!(
            chat.iter().any(|e| {
                e.data.get("role").and_then(|v| v.as_str()) == Some("assistant")
                    && e.data
                        .get("content")
                        .and_then(|v| v.as_str())
                        .is_some_and(|c| c.contains("【任务失败交代】") && c.contains("上游模型超时"))
            }),
            "failed Explicit session must post a user-facing accounting summary in chat"
        );
        assert_eq!(rt.store.rebuild_task_snapshot(&parent_id).unwrap().status, ha_types::TaskStatus::Failed,
            "reporting a failed Explicit task must not reopen its terminal state");

        drop(rt);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn shared_explicit_main_session_retains_live_turn_context_across_succeeded_and_closed_reopen() {
        let dir = std::env::temp_dir()
            .join(format!("ha-main-kv-retain-{}", uuid::Uuid::new_v4().simple()));
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);

        let explicit_key = "proj-kv:explicit".to_string();
        let main_snap = rt
            .create_task(
                crate::TaskCreateInput {
                    title: "显式主会话".into(),
                    directive: "初始用户请求".into(),
                    project_id: Some("proj-kv".into()),
                    creator_id: Some("user".into()),
                    initial_owner: Some(explicit_key.clone()),
                    agent_key: Some(explicit_key.clone()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;
        let tid = main_snap.task_id.clone();

        // Exercise the result producer. Finalization must not manufacture a checkpoint.
        rt.store.append(&rt.store.journal_path(&tid), "task.started", BTreeMap::new()).unwrap();
        let closed = rt.handle_kernel_tool(&tid, &main_snap, &explicit_key, &ToolCall {
            call_id: "finish-turn".into(),
            name: "task.close".into(),
            arguments: BTreeMap::from([
                ("summary".into(), json!("第一轮完成")),
                ("userReply".into(), json!("### 结论摘要\n第一轮已完成。")),
            ]),
        }, &[]).await.unwrap();
        assert!(closed.ok, "{}", closed.output);
        assert_eq!(rt.store.rebuild_task_snapshot(&tid).unwrap().checkpoints.len(), 1);
        let frozen_system = KernelRuntime::assemble_static_prompt_for_role(
            ConsoleAgentRole::Explicit, None, main_snap.workspace_cwd.as_deref(),
        );
        let warm_ctx = crate::LiveTurnContext {
            inbox: Default::default(),
            holder: explicit_key.clone(),
            role: ConsoleAgentRole::Explicit,
            workspace_cwd: main_snap.workspace_cwd.clone(),
            checkpoint_count: 1,
            seen_journal_len: 2,
            messages: vec![
                ModelMessage {
                    role: MessageRole::System,
                    content: frozen_system.clone(),
                    images: Vec::new(),
                    tool_calls: Vec::new(),
                    tool_call_id: None,
                },
                ModelMessage {
                    role: MessageRole::User,
                    content: "初始用户请求".into(),
                    images: Vec::new(),
                    tool_calls: Vec::new(),
                    tool_call_id: None,
                },
                ModelMessage {
                    role: MessageRole::Assistant,
                    content: "第一轮回复".into(),
                    images: Vec::new(),
                    tool_calls: Vec::new(),
                    tool_call_id: None,
                },
            ],
        };
        rt.finalize_turn(&tid, Some(warm_ctx));
        assert!(
            rt.live_turn_context_path(&tid).is_file(),
            "shared Explicit Main Session MUST retain live-turn-context.json across succeeded close"
        );

        // Now user sends follow-up message #2 -> reopens the shared Main Session and appends task.input
        let reused = rt
            .reuse_or_reopen_session(
                &tid,
                ha_types::TaskStatus::Succeeded,
                true,
                "第二轮追问",
                "继续分析缓存命中率",
                None,
                &[],
                "复用唯一显式主 Session",
                "chat_reuse",
            )
            .unwrap()
            .snapshot;
        assert!(reused.last_input_is_human_origin);

        let (assembled, _) = rt.assemble_turn_context(
            &tid,
            &reused,
            &explicit_key,
            ConsoleAgentRole::Explicit,
        ).unwrap();
        assert_eq!(
            assembled[0].content,
            frozen_system,
            "reopened Explicit Main Session MUST resume warm KV-cache prefix instead of rebuilding cold"
        );
        assert!(
            assembled
                .iter()
                .any(|m| m.content.contains("继续分析缓存命中率")),
            "follow-up user input must be appended cleanly at the tail of the warm prefix"
        );

        assert!(
            assembled
                .iter()
                .any(|m| m.role == MessageRole::Assistant && m.content == "第一轮回复"),
            "shared Explicit Main Session MUST preserve prior turn assistant reply on warm resume"
        );
        let reply_idx = assembled
            .iter()
            .position(|m| m.role == MessageRole::Assistant && m.content == "第一轮回复")
            .unwrap();
        let followup_idx = assembled
            .iter()
            .position(|m| m.content.contains("继续分析缓存命中率"))
            .unwrap();
        assert!(
            followup_idx > reply_idx,
            "new user follow-up must be appended after the locked warm prefix and prior assistant reply"
        );

        // Explicit clear / reset MUST rebuild cold from committed checkpoints.
        rt.clear_live_turn_context(&tid);
        let (rebuilt_cold, _) = rt.assemble_turn_context(
            &tid,
            &reused,
            &explicit_key,
            ConsoleAgentRole::Explicit,
        ).unwrap();
        assert!(!rebuilt_cold.iter().any(|m| m.role == MessageRole::Assistant && m.content == "第一轮回复"));
        assert!(rebuilt_cold.iter().any(|m| m.content.contains(&reused.checkpoints.last().unwrap().checkpoint_id)));

        // By contrast, a dedicated `:implicit` worker task ending in Succeeded MUST still clear disk context
        let imp_snap = rt
            .create_task(
                crate::TaskCreateInput {
                    title: "专用隐式任务".into(),
                    directive: "执行单次构建".into(),
                    project_id: Some("proj-kv".into()),
                    creator_id: Some(explicit_key.clone()),
                    initial_owner: Some("proj-kv:implicit".into()),
                    agent_key: Some("proj-kv:implicit".into()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;
        let imp_tid = imp_snap.task_id.clone();
        let _ = task_close_op(&rt.store, &imp_tid, "admin", &[], "succeeded", Some("构建完成")).unwrap();
        rt.finalize_turn(
            &imp_tid,
            Some(crate::LiveTurnContext {
                inbox: Default::default(),
                holder: "proj-kv:implicit".into(),
                role: ConsoleAgentRole::Implicit,
                workspace_cwd: None,
                checkpoint_count: 1,
                seen_journal_len: 2,
                messages: vec![ModelMessage {
                    role: MessageRole::System,
                    content: "IMP_SYS".into(),
                    images: Vec::new(),
                    tool_calls: Vec::new(),
                    tool_call_id: None,
                }],
            }),
        );
        assert!(
            !rt.live_turn_context_path(&imp_tid).exists(),
            "dedicated non-shared worker task must clear live-turn-context.json on terminal close"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn twelve_thousand_char_conclusion_preserved_intact_in_finalize_and_chat_history() {
        let dir = std::env::temp_dir()
            .join(format!("ha-finalize-long-{}", uuid::Uuid::new_v4().simple()));
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);

        // Case A: 12,000-char model.text + 240-char checkpoint.summary (compressed.result = None)
        let explicit_a = "proj-long-a:explicit".to_string();
        let task_a = rt
            .create_task(
                crate::TaskCreateInput {
                    title: "长文本交付A".into(),
                    directive: "生成长报告A".into(),
                    project_id: Some("proj-long-a".into()),
                    creator_id: Some("user".into()),
                    initial_owner: Some(explicit_a.clone()),
                    agent_key: Some(explicit_a.clone()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;
        let long_a = "A".repeat(12_000);
        let short_summary = "S".repeat(240);
        rt.store
            .append(
                &rt.store.journal_path(&task_a.task_id),
                "model.text",
                BTreeMap::from([("text".into(), json!(long_a))]),
            )
            .unwrap();
        commit_checkpoint(
            &rt.store,
            &task_a.task_id,
            CommitCheckpointInput {
                outcome: "succeeded".into(),
                summary: short_summary.clone(),
                turn_count: task_a.turn_count,
                compressed: Some(CompressedCheckpoint {
                    summary: short_summary.clone(),
                    purpose: Some(task_a.title.clone()),
                    process: Some("test".into()),
                    result: None,
                    key_facts: Vec::new(),
                    artifacts: Vec::new(),
                    file_changes: Vec::new(),
                }),
                recovery_state: None,
            },
        )
        .unwrap();
        task_close_op(&rt.store, &task_a.task_id, "admin", &[], "succeeded", Some(&short_summary)).unwrap();
        rt.finalize_turn(&task_a.task_id, None);

        let chat_a = rt.read_chat_history(Some(&explicit_a));
        let conclusion_a = chat_a
            .iter()
            .rev()
            .find(|e| e.data.get("isTaskConclusion").and_then(Value::as_bool) == Some(true))
            .and_then(|e| e.data.get("content").and_then(Value::as_str))
            .expect("conclusion message must be written for task A");
        assert_eq!(conclusion_a.len(), 12_000, "model.text 12k deliverable must not be truncated to 240-char summary");
        assert_eq!(conclusion_a, long_a);

        // Case B: 12,000-char checkpoint.compressed.result + 240-char checkpoint.summary
        let explicit_b = "proj-long-b:explicit".to_string();
        let task_b = rt
            .create_task(
                crate::TaskCreateInput {
                    title: "长文本交付B".into(),
                    directive: "生成长报告B".into(),
                    project_id: Some("proj-long-b".into()),
                    creator_id: Some("user".into()),
                    initial_owner: Some(explicit_b.clone()),
                    agent_key: Some(explicit_b.clone()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;
        let long_b = "B".repeat(12_000);
        commit_checkpoint(
            &rt.store,
            &task_b.task_id,
            CommitCheckpointInput {
                outcome: "succeeded".into(),
                summary: short_summary.clone(),
                turn_count: task_b.turn_count,
                compressed: Some(CompressedCheckpoint {
                    summary: short_summary.clone(),
                    purpose: Some(task_b.title.clone()),
                    process: Some("test".into()),
                    result: Some(long_b.clone()),
                    key_facts: Vec::new(),
                    artifacts: Vec::new(),
                    file_changes: Vec::new(),
                }),
                recovery_state: None,
            },
        )
        .unwrap();
        task_close_op(&rt.store, &task_b.task_id, "admin", &[], "succeeded", Some(&short_summary)).unwrap();
        rt.finalize_turn(&task_b.task_id, None);

        let chat_b = rt.read_chat_history(Some(&explicit_b));
        let conclusion_b = chat_b
            .iter()
            .rev()
            .find(|e| e.data.get("isTaskConclusion").and_then(Value::as_bool) == Some(true))
            .and_then(|e| e.data.get("content").and_then(Value::as_str))
            .expect("conclusion message must be written for task B");
        assert_eq!(conclusion_b.len(), 12_000, "compressed.result 12k deliverable must survive slim_cold_task_snapshot");
        assert_eq!(conclusion_b, long_b);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn detached_peer_outcome_wakes_closed_or_active_explicit_shared_session_idempotently() {
        let dir = std::env::temp_dir()
            .join(format!("ha-finalize-detached-{}", uuid::Uuid::new_v4().simple()));
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);

        let proj_id = "proj-detached-wake".to_string();
        let explicit_key = format!("{proj_id}:explicit");
        let implicit_key = format!("{proj_id}:implicit");

        // Closed/idle persistent Explicit main session
        let exp_main = rt
            .create_task(
                crate::TaskCreateInput {
                    title: "第一批需求".into(),
                    directive: "处理需求".into(),
                    project_id: Some(proj_id.clone()),
                    creator_id: Some("user".into()),
                    initial_owner: Some(explicit_key.clone()),
                    agent_key: Some(explicit_key.clone()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;
        let exp_tid = exp_main.task_id.clone();
        task_close_op(&rt.store, &exp_tid, &explicit_key, &[], "succeeded", Some("idle"))
            .unwrap();
        if let Some(rebuilt) = rt.store.rebuild_task_snapshot(&exp_tid) {
            rt.write_state().tasks.insert(exp_tid.clone(), rebuilt);
        }

        // Detached parallel Implicit peer #1 (failed while Explicit is closed)
        let peer_fail = rt
            .create_task(
                crate::TaskCreateInput {
                    title: "并行失败任务".into(),
                    directive: "exec".into(),
                    project_id: Some(proj_id.clone()),
                    parent_task_id: None,
                    creator_id: Some(explicit_key.clone()),
                    initial_owner: Some(implicit_key.clone()),
                    agent_key: Some(implicit_key.clone()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;
        rt.store
            .append(
                &rt.store.journal_path(&peer_fail.task_id),
                "task.failed",
                BTreeMap::from([
                    ("code".into(), json!("sim_err")),
                    ("message".into(), json!("模拟执行失败以验证结果回传唤醒")),
                ]),
            )
            .unwrap();
        if let Some(rebuilt) = rt.store.rebuild_task_snapshot(&peer_fail.task_id) {
            rt.write_state().tasks.insert(peer_fail.task_id.clone(), rebuilt);
        }
        rt.finalize_turn(&peer_fail.task_id, None);
        let exp_after_fail = rt.get_task(&exp_tid).unwrap().snapshot;
        assert_ne!(
            exp_after_fail.stage,
            Some(ha_types::TaskStage::Closed),
            "detached peer failure MUST reopen and wake closed shared Explicit main session"
        );
        let fail_notice_count = rt
            .store
            .replay(&rt.store.journal_path(&exp_tid))
            .into_iter()
            .filter(|e| {
                e.kind == "task.input"
                    && e.data
                        .get("text")
                        .and_then(Value::as_str)
                        .is_some_and(|t| {
                            t.contains(&peer_fail.task_id) && t.contains("你派发的并行任务")
                        })
            })
            .count();
        assert_eq!(fail_notice_count, 1);

        // Detached parallel Implicit peer #2 (succeeds while Explicit is ACTIVE in state.active)
        let peer_ok = rt
            .create_task(
                crate::TaskCreateInput {
                    title: "并行成功任务".into(),
                    directive: "exec".into(),
                    project_id: Some(proj_id.clone()),
                    parent_task_id: None,
                    creator_id: Some(explicit_key.clone()),
                    initial_owner: Some(implicit_key.clone()),
                    agent_key: Some(implicit_key.clone()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;
        commit_checkpoint(
            &rt.store,
            &peer_ok.task_id,
            CommitCheckpointInput {
                outcome: "succeeded".into(),
                summary: "并行交付已完成".into(),
                turn_count: 1,
                compressed: Some(CompressedCheckpoint {
                    summary: "并行交付已完成".into(),
                    purpose: Some("完成任务".into()),
                    process: Some("done".into()),
                    result: Some("全部验证通过".into()),
                    key_facts: Vec::new(),
                    artifacts: Vec::new(),
                    file_changes: Vec::new(),
                }),
                recovery_state: None,
            },
        )
        .unwrap();
        task_close_op(
            &rt.store,
            &peer_ok.task_id,
            "admin",
            &[],
            "succeeded",
            Some("并行交付已完成"),
        )
        .unwrap();
        if let Some(rebuilt) = rt.store.rebuild_task_snapshot(&peer_ok.task_id) {
            rt.write_state().tasks.insert(peer_ok.task_id.clone(), rebuilt);
        }
        rt.write_state().active.insert(exp_tid.clone());
        rt.finalize_turn(&peer_ok.task_id, None);
        let ok_notice_count = rt
            .store
            .replay(&rt.store.journal_path(&exp_tid))
            .into_iter()
            .filter(|e| {
                e.kind == "task.input"
                    && e.data
                        .get("text")
                        .and_then(Value::as_str)
                        .is_some_and(|t| {
                            t.contains(&peer_ok.task_id) && t.contains("你派发的并行任务")
                        })
            })
            .count();
        assert_eq!(
            ok_notice_count, 1,
            "detached peer outcome while Explicit is active MUST be recorded via task.input instead of dropped"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn dead_upstream_audit_cleanup_handoff_is_idempotent_and_ignores_failed_audits() {
        let dir = std::env::temp_dir()
            .join(format!("ha-finalize-dead-audit-{}", uuid::Uuid::new_v4().simple()));
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);

        let proj_id = "proj-dead-audit-handoff".to_string();
        let explicit_key = ha_types::default_explicit_agent_for_project(&proj_id);
        let auditor_key =
            ha_types::agent_key_for_project(&proj_id, ha_types::ConsoleAgentRole::Auditor);
        let audit_purpose = ha_types::DispatchPurpose {
            kind: ha_types::DispatchPurposeKind::DeadUpstreamAudit,
            source_task_id: None,
            target_id: Some(proj_id.clone()),
            scope_ids: vec!["task-ds-1".to_string()],
        };

        // 1. Succeeded DeepAudit task hands off Stage-2 cleanup to Explicit idempotently
        let ok_audit = rt
            .create_task(
                crate::TaskCreateInput {
                    title: "死上游深度审计".into(),
                    directive: "请只读核查".into(),
                    project_id: Some(proj_id.clone()),
                    creator_id: Some("user".into()),
                    initial_owner: Some(auditor_key.clone()),
                    agent_key: Some(auditor_key.clone()),
                    subagent_role: Some(ha_types::SubagentRole::Auditor),
                    task_category: Some(ha_types::TaskCategory::DeepAudit),
                    dispatch_purpose: Some(audit_purpose.clone()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;
        commit_checkpoint(
            &rt.store,
            &ok_audit.task_id,
            CommitCheckpointInput {
                outcome: "succeeded".into(),
                summary: "判定 task-up-1 可关闭清理".into(),
                turn_count: 1,
                compressed: Some(CompressedCheckpoint {
                    summary: "审计结论：可关闭清理 task-up-1".into(),
                    purpose: Some("死上游审计".into()),
                    process: Some("read-only check".into()),
                    result: Some("| task-up-1 | 可关闭清理 | 已由新任务接替 |".into()),
                    key_facts: Vec::new(),
                    artifacts: Vec::new(),
                    file_changes: Vec::new(),
                }),
                recovery_state: None,
            },
        )
        .unwrap();
        task_close_op(
            &rt.store,
            &ok_audit.task_id,
            "admin",
            &[],
            "succeeded",
            Some("审计结论：可关闭清理 task-up-1"),
        )
        .unwrap();
        if let Some(rebuilt) = rt.store.rebuild_task_snapshot(&ok_audit.task_id) {
            rt.write_state().tasks.insert(ok_audit.task_id.clone(), rebuilt);
        }

        // Calling finalize_turn twice must only create one Stage-2 cleanup task
        rt.finalize_turn(&ok_audit.task_id, None);
        rt.finalize_turn(&ok_audit.task_id, None);
        let cleanup_event_id =
            ha_operators::project_center_op::format_dead_upstream_cleanup_event_id(&ok_audit.task_id);
        let matching_cleanups: Vec<_> = rt
            .list_tasks(Some(&proj_id))
            .into_iter()
            .filter(|t| {
                t.snapshot.dispatch_purpose.as_ref().is_some_and(|dp| {
                    dp.kind == ha_types::DispatchPurposeKind::DeadUpstreamCleanup
                        && dp.source_task_id.as_deref() == Some(ok_audit.task_id.as_str())
                }) || t
                    .snapshot
                    .consumed_delivery_ids
                    .iter()
                    .any(|x| x == &cleanup_event_id)
            })
            .collect();
        assert_eq!(matching_cleanups.len(), 1);
        assert_eq!(
            matching_cleanups[0].snapshot.agent_key.as_deref(),
            Some(explicit_key.as_str())
        );

        // 2. Failed DeepAudit task must NOT create any Stage-2 cleanup handoff task
        let fail_audit = rt
            .create_task(
                crate::TaskCreateInput {
                    title: "死上游深度审计失败".into(),
                    directive: "请只读核查".into(),
                    project_id: Some(proj_id.clone()),
                    creator_id: Some("user".into()),
                    initial_owner: Some(auditor_key.clone()),
                    agent_key: Some(auditor_key.clone()),
                    subagent_role: Some(ha_types::SubagentRole::Auditor),
                    task_category: Some(ha_types::TaskCategory::DeepAudit),
                    dispatch_purpose: Some(audit_purpose),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;
        task_close_op(
            &rt.store,
            &fail_audit.task_id,
            "admin",
            &[],
            "failed",
            Some("审计执行异常"),
        )
        .unwrap();
        if let Some(rebuilt) = rt.store.rebuild_task_snapshot(&fail_audit.task_id) {
            rt.write_state().tasks.insert(fail_audit.task_id.clone(), rebuilt);
        }
        rt.finalize_turn(&fail_audit.task_id, None);
        let fail_event_id = ha_operators::project_center_op::format_dead_upstream_cleanup_event_id(
            &fail_audit.task_id,
        );
        assert!(
            !rt.list_tasks(Some(&proj_id)).iter().any(|t| {
                t.snapshot.dispatch_purpose.as_ref().is_some_and(|dp| {
                    dp.kind == ha_types::DispatchPurposeKind::DeadUpstreamCleanup
                        && dp.source_task_id.as_deref() == Some(fail_audit.task_id.as_str())
                }) || t
                    .snapshot
                    .consumed_delivery_ids
                    .iter()
                    .any(|x| x == &fail_event_id)
            }),
            "failed DeepAudit task must never trigger cleanup handoff"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
