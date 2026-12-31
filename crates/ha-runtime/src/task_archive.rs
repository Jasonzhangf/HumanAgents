use std::sync::Arc;
use crate::{KernelRuntime, ProjectedTask};
use ha_operators::subjects::s4_archive_dag_settlement::{
    build_evicted_task_summary_record, classify_heavy_task_blob_priority,
    matches_archived_task_query, merge_task_plan_steps_chronological, parse_close_outcome_code,
    plan_session_ttl_purge_candidates, plan_tier1_auto_archive_candidates,
    precheck_task_close_authority, reconcile_terminal_plan_steps,
    s2_storage_retention_sweep_plan, s4_task_close_settlement_plan, should_emit_storage_ceo_alert,
    trim_archived_snapshot_in_memory, CloseOutcomeCode, StorageRetentionContext,
    StorageRetentionSweepRequest, TaskCloseRejection, TaskCloseSettlementContext,
    TaskCloseSettlementOutput, TaskCloseSettlementRequest, DEFAULT_STORAGE_RETENTION_POLICY_TABLE,
};
use ha_types::KernelError;
use pipeline_runtime::ontology::CompositeChip;
use serde_json::{json, Value};
use std::collections::BTreeMap;

impl KernelRuntime {
    fn prune_terminal_task_maps_in_state(
        sched: &mut crate::TaskSchedulerState,
        mailbox: &mut crate::MailboxHubState,
        task_id: &str,
    ) {
        mailbox.last_notification_wake_at.remove(task_id);
        sched.task_error_backoff.remove(task_id);
        sched.approval_audits.remove(task_id);
        sched.done_notifies.remove(task_id);
        sched.pending_context_resets.remove(task_id);
        sched.pending_atomic_checkpoint_saves.remove(task_id);
        sched.checkpoint_loads_by_task.remove(task_id);
    }

    fn prune_external_task_caches(&self, task_id: &str) {
        self.task_live_stats
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(task_id);
        self.latest_usage_input_tokens
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|(tid, _), _| tid != task_id);
        self.latest_usage_reset_ms
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(task_id);
        self.live_turn_contexts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(task_id);
    }

    pub fn remove_task_entry(&self, task_id: &str) -> bool {
        let (existed, abort_tx, exec_txs, exec_changed) = {
            let mut st = self.write_scheduler();
            let mut mailbox = self.write_mailbox();
            let mut exec_pool = self.write_exec_pool();
            if st
                .tasks
                .values()
                .any(|t| t.task_id != task_id && t.parent_task_id.as_deref() == Some(task_id))
            {
                return false;
            }
            st.queue.retain(|id| id != task_id);
            st.pending_requeue.remove(task_id);
            Self::cancel_coalesced_notification_wake_in_state(&mut mailbox, task_id);
            st.active.remove(task_id);
            let abort_tx = st.abort_txs.remove(task_id);
            let (exec_txs, exec_changed) = Self::cancel_managed_exec_for_task_in_state(
                &mut exec_pool,
                task_id,
                "任务已移除，终止关联托管命令",
            );
            Self::prune_terminal_task_maps_in_state(&mut st, &mut mailbox, task_id);
            let existed = st.tasks.remove(task_id).is_some();
            (existed, abort_tx, exec_txs, exec_changed)
        };
        for tx in exec_txs {
            if let Err(_err) = tx.send(true) {
                // receiver already dropped
            }
        }
        if exec_changed {
            self.save_managed_exec_jobs();
        }
        if let Some(tx) = abort_tx {
            if let Err(_err) = tx.send(true) {
                // receiver already dropped
            }
        }
        if existed {
            self.prune_external_task_caches(task_id);
            self.purge_task_all_artifacts(task_id);
        }
        existed
    }

    /// Removes all disk artifacts belonging strictly to a single purged task across
    /// `tasks/<id>`, `index/ckpt-index-<id>.jsonl`, `artifacts/agy-images/<id>`,
    /// Pi task sessions, and AGY task sessions.
    pub(crate) fn purge_task_all_artifacts(&self, task_id: &str) {
        for dir in [
            self.store.task_dir(task_id),
            self.config
                .data_root
                .join("artifacts")
                .join("agy-images")
                .join(task_id),
        ] {
            if dir.exists() {
                if let Err(err) = ha_types::atomic_fs::remove_dir_all_if_exists(&dir) {
                    eprintln!("[retention] remove_dir_all {} failed: {err}", dir.display());
                }
            }
        }
        let ckpt_idx = self.store.checkpoint_index_path(task_id);
        if ckpt_idx.exists() {
            if let Err(err) = ha_types::atomic_fs::remove_file_if_exists(&ckpt_idx) {
                eprintln!("[retention] remove_file {} failed: {err}", ckpt_idx.display());
            }
        }
        self.clear_all_cli_backend_sessions(crate::plugins::CliSessionClearScope::Task(task_id));
    }

    fn extract_protected_checkpoint_tail_names(
        snap: &ha_types::TaskSnapshot,
    ) -> std::collections::HashSet<String> {
        let active_id = snap.active_checkpoint_id.as_deref();
        snap.checkpoints
            .iter()
            .filter(|c| active_id.is_some_and(|id| id == c.checkpoint_id))
            .chain(snap.checkpoint.iter())
            .filter_map(|c| {
                c.recovery_state
                    .as_ref()
                    .and_then(|r| r.pointer("/compactTail/artifactId"))
                    .and_then(Value::as_str)
                    .map(|id| format!("{id}.json"))
            })
            .collect()
    }

    fn prune_task_checkpoint_tails(
        &self,
        task_id: &str,
        keep_active_only: bool,
        now_epoch_secs: i64,
        retention_days: u64,
    ) -> usize {
        let tails_dir = self.store.task_dir(task_id).join("checkpoint-tails");
        let Ok(entries) = std::fs::read_dir(&tails_dir) else {
            return 0;
        };
        let tail_paths: Vec<std::path::PathBuf> = entries
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.extension().and_then(|e| e.to_str()) == Some("json"))
            .collect();
        if tail_paths.is_empty() {
            return 0;
        }
        let mut protected_ids: std::collections::HashSet<String> = if keep_active_only {
            self.read_scheduler()
                .tasks
                .get(task_id)
                .map(|snap| Self::extract_protected_checkpoint_tail_names(snap))
                .unwrap_or_default()
        } else {
            std::collections::HashSet::new()
        };
        // After a daemon restart, `slim_cold_task_snapshot` clears `checkpoints` and strips
        // `recovery_state` in RAM for non-`shared_main` stopped/terminal tasks. Rebuild from WAL
        // before pruning so active `compactTail` artifacts of reopenable tasks are never deleted.
        if keep_active_only && protected_ids.is_empty() {
            if let Some(rebuilt) = self.store.rebuild_task_snapshot(task_id) {
                protected_ids = Self::extract_protected_checkpoint_tail_names(&rebuilt);
            }
        }
        let cutoff = if keep_active_only {
            Some(
                std::time::UNIX_EPOCH
                    + std::time::Duration::from_secs(
                        (now_epoch_secs.max(0) as u64)
                            .saturating_sub(retention_days.max(1).saturating_mul(86_400)),
                    ),
            )
        } else {
            None
        };
        let mut pruned = 0usize;
        for path in tail_paths {
            if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
                if protected_ids.contains(name) {
                    continue;
                }
            }
            if let Some(cutoff_ts) = cutoff {
                let Ok(meta) = std::fs::metadata(&path) else {
                    continue;
                };
                let Ok(modified) = meta.modified() else {
                    continue;
                };
                if modified > cutoff_ts {
                    continue;
                }
            }
            if ha_types::atomic_fs::remove_file_if_exists(&path).is_ok() {
                pruned += 1;
            }
        }
        pruned
    }

    fn prune_terminal_task_checkpoint_tails(
        &self,
        now_epoch_secs: i64,
        retention_days: u64,
    ) -> usize {
        let candidates: Vec<(String, bool)> = {
            let st = self.read_scheduler();
            st.tasks
                .values()
                .filter(|snap| {
                    let is_terminal_or_archived = snap.archived
                        || snap.stage == Some(ha_types::TaskStage::Closed)
                        || snap.status.is_terminal();
                    is_terminal_or_archived
                        && !Self::is_shared_main_session_task(snap)
                        && !st.active.contains(&snap.task_id)
                        && !st.queue.iter().any(|q| q == &snap.task_id)
                })
                .map(|snap| (snap.task_id.clone(), snap.archived))
                .collect()
        };
        let mut total = 0usize;
        for (tid, is_archived) in candidates {
            total += self.prune_task_checkpoint_tails(
                &tid,
                !is_archived,
                now_epoch_secs,
                retention_days,
            );
        }
        total
    }

    fn prune_stale_managed_exec_logs(&self, now_epoch_secs: i64, retention_days: u64) -> usize {
        let logs_dir = self.config.data_root.join("logs").join("managed-exec");
        let Ok(entries) = std::fs::read_dir(&logs_dir) else {
            return 0;
        };
        let running_logs: std::collections::HashSet<String> = self
            .read_exec_pool()
            .managed_exec_jobs
            .values()
            .filter(|rec| rec.status == ha_types::ManagedExecStatus::Running)
            .map(|rec| format!("{}.log", rec.job_id))
            .collect();
        let cutoff = std::time::UNIX_EPOCH
            + std::time::Duration::from_secs(
                (now_epoch_secs.max(0) as u64)
                    .saturating_sub(retention_days.max(1).saturating_mul(86_400)),
            );
        let mut pruned = 0usize;
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("log") {
                continue;
            }
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if !name.starts_with("exec-") || running_logs.contains(name) {
                continue;
            }
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            let Ok(modified) = meta.modified() else {
                continue;
            };
            if modified <= cutoff && ha_types::atomic_fs::remove_file_if_exists(&path).is_ok() {
                pruned += 1;
            }
        }
        pruned
    }

    fn prune_shared_main_stale_checkpoint_tails(
        &self,
        task_id: &str,
        now_epoch_secs: i64,
        retention_days: u64,
    ) -> usize {
        if retention_days == 0 {
            return 0;
        }
        let tails_dir = self.store.task_dir(task_id).join("checkpoint-tails");
        let Ok(entries) = std::fs::read_dir(&tails_dir) else {
            return 0;
        };
        let protected_ids: std::collections::HashSet<String> = self
            .read_scheduler()
            .tasks
            .get(task_id)
            .map(|snap| {
                snap.checkpoints
                    .iter()
                    .filter(|c| c.branch_status == ha_types::CheckpointBranchStatus::Active)
                    .chain(snap.checkpoint.iter())
                    .filter_map(|c| {
                        c.recovery_state
                            .as_ref()
                            .and_then(|r| r.pointer("/compactTail/artifactId"))
                            .and_then(Value::as_str)
                            .map(|id| format!("{id}.json"))
                    })
                    .collect()
            })
            .unwrap_or_default();
        let cutoff = std::time::UNIX_EPOCH
            + std::time::Duration::from_secs(
                (now_epoch_secs as u64).saturating_sub(retention_days.saturating_mul(86_400)),
            );
        let mut pruned = 0usize;
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
                if protected_ids.contains(name) {
                    continue;
                }
            }
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            let Ok(modified) = meta.modified() else {
                continue;
            };
            if modified <= cutoff && ha_types::atomic_fs::remove_file_if_exists(&path).is_ok() {
                pruned += 1;
            }
        }
        pruned
    }

    pub fn set_task_archived(
        &self,
        task_id: &str,
        archived: bool,
    ) -> Result<crate::ProjectedTask, ha_types::KernelError> {
        let plan = {
            let st = self.read_scheduler();
            let snap = st
                .tasks
                .get(task_id)
                .ok_or_else(|| ha_types::KernelError::UnknownTask(task_id.to_string()))?;
            let op = if archived {
                ha_operators::fsm::TaskOp::Archive
            } else {
                ha_operators::fsm::TaskOp::Unarchive
            };
            ha_operators::fsm::evaluate_task_transition(
                snap,
                op,
                &ha_operators::fsm::TaskOpContext::default(),
            )
            .map_err(ha_types::KernelError::Invalid)?
        };
        self.store.append(
            &self.store.journal_path(task_id),
            plan.event_kind,
            BTreeMap::new(),
        )?;
        if let Some(mut rebuilt) = self.store.rebuild_task_snapshot(task_id) {
            if archived {
                trim_archived_snapshot_in_memory(
                    &mut rebuilt,
                    &DEFAULT_STORAGE_RETENTION_POLICY_TABLE,
                );
            }
            let (exec_txs, exec_changed) = {
                let mut st = self.write_scheduler();
                st.tasks.insert(task_id.to_string(), Arc::new(rebuilt));
                if archived {
                    let mut mailbox = self.write_mailbox();
                    let mut exec_pool = self.write_exec_pool();
                    Self::prune_terminal_task_maps_in_state(&mut st, &mut mailbox, task_id);
                    Self::cancel_managed_exec_for_task_in_state(
                        &mut exec_pool,
                        task_id,
                        "任务已归档，终止关联托管命令",
                    )
                } else {
                    (Vec::new(), false)
                }
            };
            for tx in exec_txs {
                if let Err(_err) = tx.send(true) {
                    // receiver already dropped
                }
            }
            if exec_changed {
                self.save_managed_exec_jobs();
            }
            if archived {
                self.prune_external_task_caches(task_id);
                self.remove_pending_atomic_checkpoint_save_file(task_id);
                let _pruned_tails = self.prune_task_checkpoint_tails(
                    task_id,
                    false,
                    chrono::Utc::now().timestamp(),
                    0,
                );
            }
        }
        self.broadcast_update("task.updated", json!({ "taskId": task_id, "archived": archived }));
        self.get_task(task_id)
            .ok_or_else(|| ha_types::KernelError::UnknownTask(task_id.to_string()))
    }

    pub fn search_archived_tasks(
        &self,
        query: &str,
        agent_key: Option<&str>,
    ) -> Vec<crate::ProjectedTask> {
        let q = query.trim().to_ascii_lowercase();
        if q.is_empty() {
            return Vec::new();
        }
        self.list_tasks_for_agent_raw(agent_key, true)
            .into_iter()
            .filter(|t| matches_archived_task_query(&t.snapshot, &q))
            .collect()
    }

    pub fn update_task_plan_steps(
        &self,
        task_id: &str,
        incoming: Vec<ha_types::PlanStep>,
    ) -> Result<crate::ProjectedTask, ha_types::KernelError> {
        let (is_locked_terminal, prev_steps) = {
            let st = self.read_scheduler();
            let snap = st
                .tasks
                .get(task_id)
                .ok_or_else(|| ha_types::KernelError::UnknownTask(task_id.to_string()))?;
            let locked = snap.stage == Some(ha_types::TaskStage::Closed)
                || matches!(
                    snap.status,
                    ha_types::TaskStatus::Failed | ha_types::TaskStatus::Stopped
                );
            (locked, snap.plan_steps.clone())
        };
        if is_locked_terminal {
            return self
                .get_task(task_id)
                .ok_or_else(|| ha_types::KernelError::UnknownTask(task_id.to_string()));
        }
        let (merged, any_done) = merge_task_plan_steps_chronological(prev_steps, incoming);
        let mut data = BTreeMap::new();
        if let Ok(v) = serde_json::to_value(&merged) {
            data.insert("steps".into(), v);
        }
        self.store
            .append(&self.store.journal_path(task_id), "task.plan_updated", data)?;
        if let Some(rebuilt) = self.store.rebuild_task_snapshot(task_id) {
            self.write_scheduler().tasks.insert(task_id.to_string(), Arc::new(rebuilt));
        }
        self.broadcast_update(
            "task.updated",
            json!({ "taskId": task_id, "planUpdated": true, "planSteps": merged }),
        );
        if any_done {
            self.notify_dag_reevaluation(task_id, "checklist_checked");
        }
        self.get_task(task_id)
            .ok_or_else(|| ha_types::KernelError::UnknownTask(task_id.to_string()))
    }

    pub(crate) fn reconcile_plan_steps_on_terminal(&self, task_id: &str, outcome: &str) {
        let reconciled = {
            let st = self.read_scheduler();
            st.tasks
                .get(task_id)
                .and_then(|t| reconcile_terminal_plan_steps(&t.plan_steps, outcome))
        };
        let Some(steps) = reconciled else {
            return;
        };
        let mut data = BTreeMap::new();
        if let Ok(v) = serde_json::to_value(&steps) {
            data.insert("steps".into(), v);
        }
        if self
            .store
            .append(&self.store.journal_path(task_id), "task.plan_updated", data)
            .is_ok()
        {
            if let Some(rebuilt) = self.store.rebuild_task_snapshot(task_id) {
                self.write_scheduler()
                    .tasks
                    .insert(task_id.to_string(), Arc::new(rebuilt));
            }
            self.broadcast_update(
                "task.updated",
                json!({ "taskId": task_id, "planUpdated": true, "planSteps": steps }),
            );
        }
    }

    pub fn get_task_detail(&self, task_id: &str, detail_id: &str) -> Option<Value> {
        let path = self.store.trace_path(task_id);
        for (max_entries, max_bytes) in [(200usize, 4 * 1024 * 1024u64), (600, 16 * 1024 * 1024)] {
            for entry in self.store.replay_tail(&path, max_entries, max_bytes).into_iter().rev() {
                if entry.kind == "turn.detail"
                    && (entry.data.get("detailId").and_then(Value::as_str) == Some(detail_id)
                        || entry.data.get("checkpointId").and_then(Value::as_str) == Some(detail_id))
                {
                    return Some(serde_json::to_value(&entry.data).unwrap_or(Value::Null));
                }
            }
        }
        None
    }


    pub fn close_task_by_actor_with_result(
        self: &std::sync::Arc<Self>,
        task_id: &str,
        actor: &str,
        outcome_str: &str,
        note: Option<&str>,
        delivery_outcome: Option<ha_types::DeliveryOutcome>,
    ) -> Result<ProjectedTask, KernelError> {
        let outcome_code = parse_close_outcome_code(outcome_str).map_err(KernelError::Invalid)?;
        let snap = self
            .read_scheduler()
            .tasks
            .get(task_id)
            .cloned()
            .ok_or_else(|| KernelError::UnknownTask(task_id.to_string()))?;

        let map_rejection = |rej: TaskCloseRejection| match rej {
            TaskCloseRejection::AlreadyClosedOrArchived { task_id } => {
                KernelError::Invalid(format!("任务 {task_id} 已关闭或已归档，不能重复关闭"))
            }
            TaskCloseRejection::Forbidden { task_id, caller_id } => {
                KernelError::TaskCloseForbidden { task_id, caller_id }
            }
            TaskCloseRejection::HasLiveDescendants { task_id, live_ids } => KernelError::Invalid(
                format!(
                    "无法关闭父任务 {task_id}：仍有 {} 个在途子孙任务未完成（{}）",
                    live_ids.len(),
                    live_ids.join(", ")
                ),
            ),
        };

        let existing_delivery = precheck_task_close_authority(&snap, actor).map_err(map_rejection)?;
        let has_verified_receipt = if outcome_code == CloseOutcomeCode::Succeeded {
            self.evaluate_task_delivery_acceptance(
                task_id,
                ha_operators::review_op::AcceptanceConsumer::TaskCloseSucceeded,
                delivery_outcome.or(existing_delivery),
            )
            .into_result()
            .map_err(KernelError::Invalid)?
            .is_some()
        } else {
            false
        };

        let precheck_live = {
            let st = self.read_scheduler();
            Self::collect_live_descendant_ids_in_state(&st, task_id)
        };
        let settlement = s4_task_close_settlement_plan()
            .run(
                &TaskCloseSettlementContext {
                    task: &snap,
                    actor,
                    live_descendant_ids: &precheck_live,
                },
                TaskCloseSettlementRequest {
                    outcome_code,
                    requested_delivery: delivery_outcome,
                    has_verified_receipt,
                },
            )
            .map_err(KernelError::Invalid)?;

        let (normalized_outcome, process_label, effective_delivery) = match settlement {
            TaskCloseSettlementOutput::Rejected(rej) => return Err(map_rejection(rej)),
            TaskCloseSettlementOutput::Admitted {
                normalized_outcome,
                process_label,
                effective_delivery,
                ..
            } => (normalized_outcome, process_label, effective_delivery),
        };

        self.reconcile_plan_steps_on_terminal(task_id, normalized_outcome);
        self.ensure_terminal_checkpoint_and_summary(
            task_id,
            normalized_outcome,
            note,
            process_label,
            &[],
        );

        let closed_for_notify: ha_types::TaskSnapshot;
        let (abort_tx, exec_txs, exec_changed) = {
            let mut st = self.write_scheduler();
            let mut mailbox = self.write_mailbox();
            let mut exec_pool = self.write_exec_pool();
            let live_children = Self::collect_live_descendant_ids_in_state(&st, task_id);
            if !live_children.is_empty() {
                return Err(map_rejection(TaskCloseRejection::HasLiveDescendants {
                    task_id: task_id.to_string(),
                    live_ids: live_children,
                }));
            }
            let closed = ha_operators::task_ops::task_close_with_delivery_op(
                &self.store,
                task_id,
                actor,
                &[],
                normalized_outcome,
                note,
                effective_delivery,
            )?;
            st.tasks.insert(task_id.to_string(), Arc::new(closed.clone()));
            closed_for_notify = closed;
            st.queue.retain(|id| id != task_id);
            st.pending_requeue.remove(task_id);
            Self::cancel_coalesced_notification_wake_in_state(&mut mailbox, task_id);
            st.active.remove(task_id);
            let (exec_txs, exec_changed) = Self::cancel_managed_exec_for_task_in_state(
                &mut exec_pool,
                task_id,
                "任务已关闭，终止关联托管命令",
            );
            Self::prune_terminal_task_maps_in_state(&mut st, &mut mailbox, task_id);
            (st.abort_txs.remove(task_id), exec_txs, exec_changed)
        };
        for tx in exec_txs {
            if let Err(_err) = tx.send(true) {
                // receiver already dropped
            }
        }
        if exec_changed {
            self.save_managed_exec_jobs();
        }
        if let Some(tx) = abort_tx {
            if let Err(_err) = tx.send(true) {
                // receiver already dropped
            }
        }
        self.release_cache_slot(task_id);
        self.prune_external_task_caches(task_id);
        self.cascade_close_reviewed_children(task_id, normalized_outcome);
        self.complete_inbox_items_by_ref(Some(task_id), None);
        self.broadcast_update(
            "task.updated",
            json!({ "taskId": task_id, "closed": true, "outcome": normalized_outcome }),
        );
        self.notify_dag_reevaluation(task_id, "task_closed");
        self.dispatch_table_driven_outcome_notification(&closed_for_notify);
        // Manual user close must run the same post-close hooks as `close_task`.
        self.schedule_post_close_background_hooks(closed_for_notify.clone(), normalized_outcome.to_string());
        self.ensure_ready_for_review_continuation(&closed_for_notify);
        self.wake_waiting_same_ticket_siblings_on_close(&closed_for_notify, normalized_outcome);
        if let Err(err) = self.wake_dependency_dependents(task_id) {
            eprintln!("[task_archive] wake_dependency_dependents failed for {task_id}: {err}");
        }
        if let Some(pid) = closed_for_notify.parent_task_id.as_deref() {
            self.flush_parent_coalesced_wake_if_last_child(pid);
        }
        self.drain_queue();
        self.get_task(task_id)
            .ok_or_else(|| KernelError::UnknownTask(task_id.to_string()))
    }

    pub fn evicted_summaries_path(&self) -> std::path::PathBuf {
        self.config.session_root.join("evicted-summaries.jsonl")
    }
    fn managed_sessions_bytes(&self) -> u64 {
        dir_size_bytes(&self.config.data_root.join("tasks"))
    }

    pub fn run_storage_retention_sweep(&self) -> Value {
        let limit_bytes = self.config.max_sessions_mb.saturating_mul(1024 * 1024);
        self.run_storage_retention_sweep_with_limits(limit_bytes, self.config.auto_archive_after_days)
    }

    pub fn run_storage_retention_sweep_with_limits(
        &self,
        max_sessions_bytes: u64,
        auto_archive_after_days: u64,
    ) -> Value {
        self.run_storage_retention_sweep_at(
            chrono::Utc::now(),
            max_sessions_bytes,
            auto_archive_after_days,
        )
    }

    /// Two-tier storage retention sweep powered by `S2StorageRetentionSweepPlan`.
    pub fn run_storage_retention_sweep_at(
        &self,
        now: chrono::DateTime<chrono::Utc>,
        max_sessions_bytes: u64,
        auto_archive_after_days: u64,
    ) -> Value {
        let mut archived_count = 0usize;
        let tier1_candidates = {
            let st = self.read_scheduler();
            plan_tier1_auto_archive_candidates(
                &st.tasks,
                now.timestamp(),
                auto_archive_after_days,
                &DEFAULT_STORAGE_RETENTION_POLICY_TABLE,
            )
        };
        for cand in tier1_candidates {
            self.record_checkpoint_to_stream_memory(
                &cand.project_id,
                &cand.task_id,
                "auto-archive",
                &cand.title,
                &cand.summary_text,
            );
            if self.set_task_archived(&cand.task_id, true).is_ok() {
                archived_count += 1;
            }
        }

        let ttl_plan = {
            let st = self.read_scheduler();
            plan_session_ttl_purge_candidates(
                &st.tasks,
                now.timestamp(),
                self.config.subagent_session_retention_days,
                self.config.global_session_retention_days,
                false,
            )
        };
        let mut purged_tasks_count = 0usize;
        for tid in ttl_plan.purge_task_ids {
            if self.remove_task_entry(&tid) {
                purged_tasks_count += 1;
            }
        }
        let mut pruned_shared_tails_count = 0usize;
        for tid in ttl_plan.shared_main_tail_prune_task_ids {
            pruned_shared_tails_count += self.prune_shared_main_stale_checkpoint_tails(
                &tid,
                now.timestamp(),
                self.config.global_session_retention_days,
            );
        }
        let subagent_retention_days = self.config.subagent_session_retention_days.max(1);
        let pruned_terminal_tails_count =
            self.prune_terminal_task_checkpoint_tails(now.timestamp(), subagent_retention_days);
        let pruned_managed_exec_logs_count =
            self.prune_stale_managed_exec_logs(now.timestamp(), subagent_retention_days);

        let total_bytes_before = self.managed_sessions_bytes();
        let mut current_bytes = total_bytes_before;
        let mut evicted_count = 0usize;
        let mut backed_up_count = 0usize;
        let mut reclaimed_bytes = 0u64;

        let sweep_plan = {
            let st = self.read_scheduler();
            let ctx = StorageRetentionContext {
                tasks: &st.tasks,
                max_sessions_mb: self.config.max_sessions_mb,
                has_backup_dir: self.config.sessions_backup_dir.is_some(),
                headless: self.config.headless,
                low_power: self.config.low_power,
                policy: &DEFAULT_STORAGE_RETENTION_POLICY_TABLE,
            };
            let res = s2_storage_retention_sweep_plan()
                .run(
                    &ctx,
                    StorageRetentionSweepRequest {
                        now_epoch_secs: now.timestamp(),
                        current_managed_bytes: total_bytes_before,
                        max_sessions_bytes,
                        auto_archive_after_days: 0,
                    },
                )
                .expect("S2StorageRetentionSweepPlan pure evaluation");
            res
        };

        if let Some(alert) = sweep_plan.alert_plan.as_ref() {
            self.broadcast_update(alert.broadcast_kind, alert.broadcast_payload.clone());
            self.report_storage_alert_to_ceo("存储上限与日志备份告警", &alert.alert_message);
        }

        if sweep_plan.can_reclaim_heavy_blobs {
            let summaries_path = self.evicted_summaries_path();
            if let Some(parent) = summaries_path.parent() {
                if let Err(err) = ha_types::atomic_fs::ensure_dir(parent) {
                    eprintln!("[ha-runtime][task_archive] create_dir_all evicted summaries parent failed: {err}");
                }
            }
            let backup_mount_ok = match self.config.sessions_backup_dir.as_ref() {
                Some(backup_root) => match ensure_backup_mount_ready(backup_root) {
                    Ok(()) => true,
                    Err(err_msg) => {
                        use std::sync::atomic::Ordering;
                        let now_secs = now.timestamp();
                        let prev = self.last_backup_mount_warn_epoch.load(Ordering::Relaxed);
                        if prev == 0 || now_secs.saturating_sub(prev) >= 3600 {
                            self.last_backup_mount_warn_epoch
                                .store(now_secs, Ordering::Relaxed);
                            eprintln!("[ha-runtime] {err_msg}");
                        }
                        self.report_storage_alert_to_ceo("重型日志备份挂载异常告警", &err_msg);
                        false
                    }
                },
                None => true,
            };

            if backup_mount_ok {
                let evicted_at_iso = chrono::Utc::now().to_rfc3339();
                for cand in sweep_plan.tier2_blob_candidates {
                    if current_bytes <= sweep_plan.target_bytes {
                        break;
                    }
                    let Some(snap) = self.read_scheduler().tasks.get(&cand.task_id).cloned() else {
                        continue;
                    };
                    if !snap.status.is_terminal() {
                        continue;
                    }
                    let task_dir = self.store.task_dir(&cand.task_id);
                    let heavy_blobs = collect_heavy_task_blobs(&task_dir);
                    let blob_bytes: u64 = heavy_blobs.iter().map(|p| dir_size_bytes(p)).sum();
                    if blob_bytes == 0 {
                        continue;
                    }

                    let mut backup_dest_str: Option<String> = None;
                    if let Some(backup_root) = self.config.sessions_backup_dir.as_ref() {
                        let dest_dir = backup_root.join(&cand.day_bucket).join(&cand.task_id);
                        if let Err(e) = copy_heavy_blobs_to_backup(&task_dir, &heavy_blobs, &dest_dir)
                        {
                            let err_msg = format!(
                                "重型日志备份失败（fail-closed，已保留本地副本未删除）：task={} -> {}，错误：{e}",
                                cand.task_id,
                                dest_dir.display()
                            );
                            eprintln!("[ha-runtime] {err_msg}");
                            self.report_storage_alert_to_ceo("重型日志备份失败告警", &err_msg);
                            break;
                        }
                        backup_dest_str = Some(dest_dir.display().to_string());
                        backed_up_count += 1;
                    }

                    let summary_rec = build_evicted_task_summary_record(
                        &snap,
                        blob_bytes,
                        &evicted_at_iso,
                        backup_dest_str.as_deref(),
                        &DEFAULT_STORAGE_RETENTION_POLICY_TABLE,
                    );
                    if ha_types::atomic_fs::append_jsonl_line(&summaries_path, &summary_rec).is_err()
                    {
                        break;
                    }

                    let mut freed_here = 0u64;
                    for p in &heavy_blobs {
                        let sz = dir_size_bytes(p);
                        let removed = if p.is_dir() {
                            ha_types::atomic_fs::remove_dir_all_if_exists(p).is_ok()
                        } else {
                            ha_types::atomic_fs::remove_file_if_exists(p).is_ok()
                        };
                        if removed {
                            freed_here = freed_here.saturating_add(sz);
                        }
                    }
                    if freed_here > 0 {
                        evicted_count += 1;
                        reclaimed_bytes = reclaimed_bytes.saturating_add(freed_here);
                        current_bytes = current_bytes.saturating_sub(freed_here);
                    }
                }
            }
        }

        json!({
            "ok": true,
            "archivedCount": archived_count,
            "purgedTasksCount": purged_tasks_count,
            "prunedSharedTailsCount": pruned_shared_tails_count,
            "prunedTerminalTailsCount": pruned_terminal_tails_count,
            "prunedManagedExecLogsCount": pruned_managed_exec_logs_count,
            "backedUpCount": backed_up_count,
            "evictedCount": evicted_count,
            "backupRequiredWarning": sweep_plan.backup_required_warning,
            "sessionsBackupDir": self.config.sessions_backup_dir.as_ref().map(|p| p.display().to_string()),
            "reclaimedBytes": reclaimed_bytes,
            "totalBytesBefore": total_bytes_before,
            "totalBytesAfter": self.managed_sessions_bytes(),
            "limitBytes": max_sessions_bytes,
            "autoArchiveAfterDays": auto_archive_after_days,
            "summariesPath": self.evicted_summaries_path().display().to_string(),
        })
    }

    fn report_storage_alert_to_ceo(&self, subject: &str, body: &str) {
        use std::sync::atomic::Ordering;
        let now_secs = chrono::Utc::now().timestamp();
        let prev = self.last_storage_alert_epoch.load(Ordering::Relaxed);
        if !should_emit_storage_ceo_alert(now_secs, prev, &DEFAULT_STORAGE_RETENTION_POLICY_TABLE) {
            return;
        }
        self.last_storage_alert_epoch.store(now_secs, Ordering::Relaxed);

        let full_text = format!("[{subject}] {body}");
        if let Err(err) = self.send_agent_comm(
            "system:storage-retention",
            ha_types::DEFAULT_CEO_AGENT_KEY,
            subject,
            body,
        ) {
            eprintln!("[ha-runtime][task_archive] send_agent_comm storage alert failed: {err}");
        }
        self.append_chat(
            "system",
            &full_text,
            Some(ha_types::DEFAULT_CEO_AGENT_KEY),
            None,
            &[],
        );

        if let Some(ceo_url) = self
            .config
            .ceo_url
            .as_deref()
            .map(|s| s.trim().trim_end_matches('/'))
            .filter(|s| !s.is_empty())
        {
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                let client = self.client.clone();
                let (url, payload) = Self::build_remote_agent_comm_op_request(
                    ceo_url,
                    "system:storage-retention",
                    ha_types::DEFAULT_CEO_AGENT_KEY,
                    subject,
                    body,
                );
                handle.spawn(async move {
                    if let Err(err) = client
                        .post(&url)
                        .timeout(std::time::Duration::from_secs(10))
                        .json(&payload)
                        .send()
                        .await
                    {
                        eprintln!("[ha-runtime][task_archive] remote storage alert post failed: {err}");
                    }
                });
            }
        }
    }

    pub(crate) fn spawn_storage_retention_loop(self: &std::sync::Arc<Self>) {
        if tokio::runtime::Handle::try_current().is_err() {
            return;
        }
        let rt = std::sync::Arc::clone(self);
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_secs(60)).await;
            loop {
                let rt_bg = std::sync::Arc::clone(&rt);
                if let Err(err) = tokio::task::spawn_blocking(move || {
                    drop(rt_bg.run_storage_retention_sweep());
                })
                .await
                {
                    eprintln!("[ha-runtime][task_archive] storage retention sweep task join failed: {err}");
                }
                tokio::time::sleep(std::time::Duration::from_secs(3600)).await;
            }
        });
    }
}

fn collect_heavy_task_blobs(task_dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    let Ok(entries) = std::fs::read_dir(task_dir) else {
        return Vec::new();
    };
    let mut ranked: Vec<(u8, std::path::PathBuf)> = entries
        .flatten()
        .filter_map(|ent| {
            let name = ent.file_name().to_string_lossy().to_string();
            classify_heavy_task_blob_priority(&name).map(|prio| (prio, ent.path()))
        })
        .collect();
    ranked.sort_by_key(|(prio, _)| *prio);
    ranked.into_iter().map(|(_, p)| p).collect()
}

const SYSTEM_MOUNT_CONTAINERS: &[&str] = &["/Volumes", "/mnt"];

fn resolve_mount_root_for_path(
    backup_root: &std::path::Path,
    home_dir: Option<&std::path::Path>,
) -> Option<(std::path::PathBuf, std::path::PathBuf)> {
    let mut containers: Vec<std::path::PathBuf> = SYSTEM_MOUNT_CONTAINERS
        .iter()
        .map(std::path::PathBuf::from)
        .collect();
    if let Some(home) = home_dir {
        containers.push(home.join("Mounts"));
    }
    for container in containers {
        if let Ok(rel) = backup_root.strip_prefix(&container) {
            if let Some(std::path::Component::Normal(mount_name)) = rel.components().next() {
                return Some((container.clone(), container.join(mount_name)));
            }
        }
    }
    None
}

#[cfg(unix)]
fn check_distinct_mount_devices(
    container: &std::path::Path,
    mount_root: &std::path::Path,
) -> Result<(), String> {
    use std::os::unix::fs::MetadataExt;
    let container_meta = std::fs::metadata(container)
        .map_err(|e| format!("备份挂载容器不可访问：{}（{e}）", container.display()))?;
    let mount_meta = std::fs::metadata(mount_root).map_err(|e| {
        format!(
            "备份挂载点不存在或未挂载（拒绝写入本地盘）：{}（{e}）",
            mount_root.display()
        )
    })?;
    if container_meta.dev() == mount_meta.dev() {
        return Err(format!(
            "备份目标位于未挂载的本地目录（{} 与 {} 处于同一设备 dev={}），拒绝向本机系统盘回写重型日志。",
            mount_root.display(),
            container.display(),
            mount_meta.dev()
        ));
    }
    Ok(())
}

fn ensure_backup_mount_ready(backup_root: &std::path::Path) -> Result<(), String> {
    let home = ha_types::home_dir();
    let Some((container, mount_root)) = resolve_mount_root_for_path(backup_root, home.as_deref())
    else {
        return Ok(());
    };
    #[cfg(unix)]
    {
        check_distinct_mount_devices(&container, &mount_root)
    }
    #[cfg(not(unix))]
    {
        drop((container, mount_root));
        Ok(())
    }
}

fn copy_file_bytes(src: &std::path::Path, dst: &std::path::Path) -> std::io::Result<u64> {
    use std::io::Write;
    let mut reader = std::fs::File::open(src)?;
    let mut writer = ha_types::atomic_fs::create_file(dst)?;
    let res = std::io::copy(&mut reader, &mut writer).and_then(|bytes| {
        writer.flush()?;
        Ok(bytes)
    });
    if res.is_err() {
        if let Err(err) = ha_types::atomic_fs::remove_file_if_exists(dst) {
            if err.kind() != std::io::ErrorKind::NotFound {
                eprintln!("[ha-runtime][task_archive] cleanup partial copy dst failed: {err}");
            }
        }
    }
    res
}

fn copy_heavy_blobs_to_backup(
    task_dir: &std::path::Path,
    blobs: &[std::path::PathBuf],
    dest_dir: &std::path::Path,
) -> std::io::Result<()> {
    ha_types::atomic_fs::ensure_dir(dest_dir)?;
    let journal_src = task_dir.join("journal.jsonl");
    if journal_src.is_file() {
        copy_file_bytes(&journal_src, &dest_dir.join("journal.jsonl"))?;
    }
    for blob in blobs {
        let Some(fname) = blob.file_name() else {
            continue;
        };
        let target = dest_dir.join(fname);
        if blob.is_dir() {
            ha_types::atomic_fs::copy_dir_recursive(blob, &target, false, true).map(|_| ())?;
        } else if blob.is_file() {
            copy_file_bytes(blob, &target)?;
        }
    }
    Ok(())
}

fn dir_size_bytes(path: &std::path::Path) -> u64 {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return 0;
    };
    if meta.file_type().is_symlink() {
        return 0;
    }
    if meta.is_file() {
        return meta.len();
    }
    let mut total = 0u64;
    if let Ok(entries) = std::fs::read_dir(path) {
        for ent in entries.flatten() {
            total = total.saturating_add(dir_size_bytes(&ent.path()));
        }
    }
    total
}

impl KernelRuntime {
    /// Wakes non-human-waiting `Waiting` user-facing sibling tasks sharing the same `ticket_id`
    /// and `project_id` when a top-level peer task (e.g. `:implicit` execution root) closes.
    pub(crate) fn wake_waiting_same_ticket_siblings_on_close(
        self: &std::sync::Arc<Self>,
        closed: &ha_types::TaskSnapshot,
        outcome: &str,
    ) {
        if closed.parent_task_id.is_some() {
            return;
        }
        let Some(ticket_id) = closed
            .ticket_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return;
        };
        let candidates: Vec<(String, String)> = {
            let st = self.read_scheduler();
            let queued: std::collections::HashSet<&str> =
                st.queue.iter().map(String::as_str).collect();
            st.tasks
                .values()
                .filter(|t| {
                    t.task_id != closed.task_id
                        && !t.archived
                        && t.stage != Some(ha_types::TaskStage::Closed)
                        && t.status == ha_types::TaskStatus::Waiting
                        && t.ticket_id.as_deref().map(str::trim) == Some(ticket_id)
                        && t.project_id == closed.project_id
                        && t.agent_key
                            .as_deref()
                            .is_some_and(ha_types::is_user_facing_agent_key)
                        && t.pending_approval.is_none()
                        && t.pending_ask.is_none()
                        && t.waiting_question.is_none()
                        && !st.active.contains(&t.task_id)
                        && !queued.contains(t.task_id.as_str())
                })
                .map(|t| (t.task_id.clone(), t.title.clone()))
                .collect()
        };
        for (sib_id, sib_title) in candidates {
            let delivery_id = format!(
                "ticket-peer-closed:{sib_id}:{}:{}",
                closed.task_id, closed.owner_epoch
            );
            let already_mem = self
                .read_patrol()
                .patrol_woken_parents
                .contains_key(&delivery_id);
            if already_mem
                || self
                    .store
                    .replay(&self.store.journal_path(&sib_id))
                    .iter()
                    .any(|e| {
                        e.kind == "task.input"
                            && e.data.get("deliveryEventId").and_then(Value::as_str)
                                == Some(delivery_id.as_str())
                    })
            {
                continue;
            }
            let summary = closed
                .checkpoint
                .as_ref()
                .map(|c| c.summary.trim())
                .filter(|s| !s.is_empty())
                .unwrap_or("无额外摘要");
            let notice = format!(
                "[同 Ticket 下游任务已关闭 · 请核查并收口]\n你关联的 Ticket `{ticket_id}` 下的并行/下游任务「{}」（{}）已关闭（outcome={outcome}）。\n摘要：{summary}\n\n请核查「{sib_title}」是否已可验收并调用 task.close 收口，或继续推进剩余工作。",
                closed.title, closed.task_id
            );
            let mut m = BTreeMap::new();
            m.insert("text".into(), Value::String(notice));
            m.insert("source".into(), Value::String("ticket_peer_closed".into()));
            m.insert("deliveryEventId".into(), Value::String(delivery_id.clone()));
            m.insert("ticketId".into(), Value::String(ticket_id.to_string()));
            m.insert(
                "closedPeerTaskId".into(),
                Value::String(closed.task_id.clone()),
            );
            if let Err(err) = self
                .store
                .append(&self.store.journal_path(&sib_id), "task.input", m)
            {
                eprintln!(
                    "[task_archive] wake_waiting_same_ticket_siblings_on_close append failed for {sib_id}: {err}"
                );
                continue;
            }
            self.write_patrol()
                .patrol_woken_parents
                .insert(delivery_id, "notified".to_string());
            self.clear_task_error_backoff(&sib_id);
            if let Err(err) = self.enqueue(&sib_id) {
                eprintln!(
                    "[task_archive] wake_waiting_same_ticket_siblings_on_close enqueue failed for {sib_id}: {err}"
                );
            }
        }
    }
}

#[cfg(test)]
mod ticket_peer_wake_tests {
    use super::*;

    #[test]
    fn wake_waiting_same_ticket_sibling_fires_once_on_close() {
        let temp_root = if std::path::Path::new("/Volumes/extension/tmp").exists() {
            std::path::PathBuf::from(ha_types::test_tmp_root())
        } else {
            std::env::temp_dir()
        };
        let tmp = tempfile::Builder::new()
            .prefix("ha-ticket-wake-")
            .tempdir_in(temp_root)
            .expect("create tempdir");
        let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
            data_root: Some(tmp.path().to_path_buf()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);

        let explicit = rt
            .create_task(
                ha_operators::task_ops::TaskCreateInput {
                    title: "Explicit Ticket Root".into(),
                    directive: "Track ticket".into(),
                    project_id: Some("proj-tkt".into()),
                    creator_id: Some("global:ceo".into()),
                    initial_owner: Some("proj-tkt:explicit".into()),
                    agent_key: Some("proj-tkt:explicit".into()),
                    ticket_id: Some("tkt-test-1".into()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .expect("create explicit");
        let mut explicit_waiting = explicit.snapshot.clone();
        explicit_waiting.status = ha_types::TaskStatus::Waiting;
        rt.write_scheduler()
            .tasks
            .insert(explicit_waiting.task_id.clone(), std::sync::Arc::new(explicit_waiting));

        let peer = rt
            .create_task(
                ha_operators::task_ops::TaskCreateInput {
                    title: "Implicit Ticket Peer".into(),
                    directive: "Execute ticket".into(),
                    project_id: Some("proj-tkt".into()),
                    creator_id: Some("proj-tkt:explicit".into()),
                    initial_owner: Some("proj-tkt:implicit".into()),
                    agent_key: Some("proj-tkt:implicit".into()),
                    ticket_id: Some("tkt-test-1".into()),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .expect("create peer");

        rt.wake_waiting_same_ticket_siblings_on_close(&peer.snapshot, "succeeded");
        let count_after_first = rt
            .store
            .replay(&rt.store.journal_path(&explicit.snapshot.task_id))
            .iter()
            .filter(|e| {
                e.kind == "task.input"
                    && e.data.get("source").and_then(Value::as_str) == Some("ticket_peer_closed")
            })
            .count();
        assert_eq!(count_after_first, 1);

        // Idempotent on repeat call.
        rt.wake_waiting_same_ticket_siblings_on_close(&peer.snapshot, "succeeded");
        let count_after_second = rt
            .store
            .replay(&rt.store.journal_path(&explicit.snapshot.task_id))
            .iter()
            .filter(|e| {
                e.kind == "task.input"
                    && e.data.get("source").and_then(Value::as_str) == Some("ticket_peer_closed")
            })
            .count();
        assert_eq!(count_after_second, 1);
    }
}

