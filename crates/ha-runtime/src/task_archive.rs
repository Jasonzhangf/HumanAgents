use crate::{KernelRuntime, ProjectedTask};
use ha_types::KernelError;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};

impl KernelRuntime {
    fn prune_terminal_task_maps_in_state(st: &mut crate::RuntimeState, task_id: &str) {
        st.last_notification_wake_at.remove(task_id);
        st.recent_turn_starts.remove(task_id);
        st.task_error_backoff.remove(task_id);
        st.approval_audits.remove(task_id);
        st.done_notifies.remove(task_id);
    }

    fn prune_external_task_caches(&self, task_id: &str) {
        self.task_live_stats
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(task_id);
        self.live_turn_contexts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(task_id);
    }

    pub fn remove_task_entry(&self, task_id: &str) -> bool {
        let (existed, abort_tx) = {
            let mut st = self.write_state();
            let has_children = st
                .tasks
                .values()
                .any(|t| t.task_id != task_id && t.parent_task_id.as_deref() == Some(task_id));
            if has_children {
                return false;
            }
            st.queue.retain(|id| id != task_id);
            st.pending_requeue.remove(task_id);
            Self::cancel_coalesced_notification_wake_in_state(&mut st, task_id);
            st.active.remove(task_id);
            let abort_tx = st.abort_txs.remove(task_id);
            Self::prune_terminal_task_maps_in_state(&mut st, task_id);
            let existed = st.tasks.remove(task_id).is_some();
            (existed, abort_tx)
        };
        if let Some(tx) = abort_tx {
            let _ = tx.send(true);
        }
        if existed {
            self.prune_external_task_caches(task_id);
            let _ = std::fs::remove_dir_all(self.store.task_dir(task_id));
        }
        existed
    }

    /// Persist archive/unarchive state into the task's Organ Journal.
    /// Strictly gated by `task_fsm_op::evaluate_task_transition` (`TaskOp::Archive` / `Unarchive`).
    pub fn set_task_archived(
        &self,
        task_id: &str,
        archived: bool,
    ) -> Result<crate::ProjectedTask, ha_types::KernelError> {
        let plan = {
            let st = self.read_state();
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
        let _ = self
            .store
            .append(&self.store.journal_path(task_id), plan.event_kind, BTreeMap::new())?;
        if let Some(mut rebuilt) = self.store.rebuild_task_snapshot(task_id) {
            if archived {
                rebuilt.images.clear();
                if rebuilt.output.chars().count() > 512 {
                    rebuilt.output = rebuilt.output.chars().take(512).collect();
                }
            }
            {
                let mut st = self.write_state();
                st.tasks.insert(task_id.to_string(), rebuilt);
                if archived {
                    Self::prune_terminal_task_maps_in_state(&mut st, task_id);
                }
            }
            if archived {
                self.prune_external_task_caches(task_id);
            }
        }
        self.broadcast_update(
            "task.updated",
            json!({ "taskId": task_id, "archived": archived }),
        );
        Ok(self.get_task(task_id).unwrap())
    }

    /// Search archived tasks by keyword (case-insensitive match on title, taskId, directive, or summary).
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
            .filter(|t| t.snapshot.archived)
            .filter(|t| {
                t.snapshot.task_id.to_ascii_lowercase().contains(&q)
                    || t.snapshot.title.to_ascii_lowercase().contains(&q)
                    || t.snapshot.directive.to_ascii_lowercase().contains(&q)
                    || t.snapshot
                        .checkpoint
                        .as_ref()
                        .map(|c| c.summary.to_ascii_lowercase().contains(&q))
                        .unwrap_or(false)
            })
            .collect()
    }

    /// Update live task checklist steps, preserving edited history (`previous_title`)
    /// and keeping dropped steps visibly marked as `removed`.
    pub fn update_task_plan_steps(
        &self,
        task_id: &str,
        incoming: Vec<ha_types::PlanStep>,
    ) -> Result<crate::ProjectedTask, ha_types::KernelError> {
        let prev_steps = {
            let st = self.read_state();
            let snap = st
                .tasks
                .get(task_id)
                .ok_or_else(|| ha_types::KernelError::UnknownTask(task_id.to_string()))?;
            snap.plan_steps.clone()
        };

        let mut incoming_merged: Vec<ha_types::PlanStep> = Vec::with_capacity(incoming.len());
        let mut seen_ids = HashSet::new();

        for (idx, mut step) in incoming.into_iter().enumerate() {
            if step.id.trim().is_empty() {
                step.id = format!("step-{}", idx + 1);
            }
            seen_ids.insert(step.id.clone());
            if let Some(old) = prev_steps.iter().find(|p| p.id == step.id) {
                if old.title != step.title && step.previous_title.is_none() {
                    step.previous_title = Some(old.title.clone());
                    if let Ok(next_st) = ha_operators::fsm::evaluate_plan_step_transition(
                        &step.status,
                        ha_operators::fsm::PlanStepOp::Edit,
                    ) {
                        step = ha_types::PlanStep {
                            status: next_st,
                            ..step
                        };
                    }
                } else if step.previous_title.is_none() {
                    step.previous_title = old.previous_title.clone();
                }
            }
            incoming_merged.push(step);
        }

        // Place superseded/removed historical steps BEFORE active/pending steps so the
        // checklist always reads chronologically top-to-bottom (history -> done -> active -> pending).
        let mut merged: Vec<ha_types::PlanStep> =
            Vec::with_capacity(incoming_merged.len() + prev_steps.len());
        for old in prev_steps {
            if !seen_ids.contains(&old.id) {
                let removed_status = ha_operators::fsm::evaluate_plan_step_transition(
                    &old.status,
                    ha_operators::fsm::PlanStepOp::Remove,
                )
                .unwrap_or(ha_types::PlanStepStatus::Removed);
                merged.push(ha_types::PlanStep {
                    id: old.id,
                    title: old.title,
                    status: removed_status,
                    previous_title: old.previous_title,
                });
            }
        }
        merged.extend(incoming_merged);

        let mut data = BTreeMap::new();
        if let Ok(v) = serde_json::to_value(&merged) {
            data.insert("steps".into(), v);
        }
        let _ = self
            .store
            .append(&self.store.journal_path(task_id), "task.plan_updated", data)?;
        if let Some(rebuilt) = self.store.rebuild_task_snapshot(task_id) {
            self.write_state().tasks.insert(task_id.to_string(), rebuilt);
        }
        self.broadcast_update(
            "task.updated",
            json!({ "taskId": task_id, "planUpdated": true }),
        );
        if merged.iter().any(|s| s.status == ha_types::PlanStepStatus::Done) {
            self.notify_dag_reevaluation(task_id, "checklist_checked");
        }
        Ok(self.get_task(task_id).unwrap())
    }

    /// Reconcile any still-open plan steps (`pending` / `in_progress` / `edited`) when a task
    /// terminates so a finished/closed task never displays dangling unfinished checklist items.
    pub(crate) fn reconcile_plan_steps_on_terminal(&self, task_id: &str, outcome: &str) {
        let current_steps = {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
            st.tasks.get(task_id).map(|t| t.plan_steps.clone())
        };
        let Some(mut steps) = current_steps else {
            return;
        };
        let mut changed = false;
        let task_succeeded = outcome == "succeeded";
        for step in &mut steps {
            if let Some(next_st) = ha_operators::fsm::reconcile_plan_step_on_task_terminal(
                &step.status,
                task_succeeded,
            ) {
                *step = ha_types::PlanStep {
                    status: next_st,
                    ..step.clone()
                };
                changed = true;
            }
        }
        if !changed {
            return;
        }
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
                self.state
                    .write()
                    .unwrap_or_else(|e| e.into_inner())
                    .tasks
                    .insert(task_id.to_string(), rebuilt);
            }
        }
    }

    pub fn get_task_detail(&self, task_id: &str, detail_id: &str) -> Option<Value> {
        let path = self.store.trace_path(task_id);
        for (max_entries, max_bytes) in [(200usize, 4 * 1024 * 1024u64), (600, 16 * 1024 * 1024)] {
            let trace = self.store.replay_tail(&path, max_entries, max_bytes);
            for entry in trace.into_iter().rev() {
                if entry.kind == "turn.detail" {
                    let id_match = entry
                        .data
                        .get("detailId")
                        .and_then(|v| v.as_str())
                        .map(|s| s == detail_id)
                        .unwrap_or(false)
                        || entry
                            .data
                            .get("checkpointId")
                            .and_then(|v| v.as_str())
                            .map(|s| s == detail_id)
                            .unwrap_or(false);
                    if id_match {
                        return Some(serde_json::to_value(&entry.data).unwrap_or(Value::Null));
                    }
                }
            }
        }
        None
    }

    pub fn close_task_by_actor(
        self: &std::sync::Arc<Self>,
        task_id: &str,
        actor: &str,
        note: Option<&str>,
    ) -> Result<ProjectedTask, KernelError> {
        self.close_task_by_actor_with_outcome(task_id, actor, note, None)
    }

    pub fn close_task_by_actor_with_outcome(
        self: &std::sync::Arc<Self>,
        task_id: &str,
        actor: &str,
        note: Option<&str>,
        outcome: Option<ha_types::DeliveryOutcome>,
    ) -> Result<ProjectedTask, KernelError> {
        self.close_task_by_actor_with_result(task_id, actor, "succeeded", note, outcome)
    }

    pub fn close_task_by_actor_with_result(
        self: &std::sync::Arc<Self>,
        task_id: &str,
        actor: &str,
        outcome_str: &str,
        note: Option<&str>,
        delivery_outcome: Option<ha_types::DeliveryOutcome>,
    ) -> Result<ProjectedTask, KernelError> {
        let normalized_outcome = match outcome_str.trim().to_ascii_lowercase().as_str() {
            "succeeded" => "succeeded",
            "failed" => "failed",
            "stopped" => "stopped",
            other => {
                return Err(KernelError::Invalid(format!(
                    "无效的 task.close outcome：{other}（仅支持 succeeded | failed | stopped）"
                )));
            }
        };
        let snap = self
            .read_state()
            .tasks
            .get(task_id)
            .cloned()
            .ok_or_else(|| KernelError::UnknownTask(task_id.to_string()))?;
        if snap.archived || snap.stage == Some(ha_types::TaskStage::Closed) {
            return Err(KernelError::Invalid(format!(
                "任务 {task_id} 已关闭或已归档，不能重复关闭"
            )));
        }
        if !ha_operators::task_ops::can_actor_close_task(&snap, actor, &[]) {
            return Err(KernelError::TaskCloseForbidden {
                task_id: task_id.to_string(),
                caller_id: actor.to_string(),
            });
        }
        let delivery = if normalized_outcome == "succeeded" {
            delivery_outcome.or(snap.delivery_outcome)
        } else {
            Some(ha_types::DeliveryOutcome::Rejected)
        };
        let verified_receipt = if normalized_outcome == "succeeded" {
            self.evaluate_task_delivery_acceptance(
                task_id,
                ha_operators::review_op::AcceptanceConsumer::TaskCloseSucceeded,
                delivery,
            )
            .into_result()
            .map_err(KernelError::Invalid)?
        } else {
            None
        };
        let precheck_live = {
            let st = self.read_state();
            Self::collect_live_descendant_ids_in_state(&st, task_id)
        };
        if !precheck_live.is_empty() {
            return Err(KernelError::Invalid(format!(
                "无法关闭父任务 {task_id}：仍有 {} 个在途子孙任务未完成（{}）",
                precheck_live.len(),
                precheck_live.join(", ")
            )));
        }
        let process_label = if normalized_outcome == "succeeded" {
            "完成验收并关闭任务"
        } else {
            "关闭非成功终态任务"
        };
        let effective_delivery = if normalized_outcome == "succeeded"
            && verified_receipt.is_some()
            && delivery != Some(ha_types::DeliveryOutcome::Rejected)
        {
            Some(ha_types::DeliveryOutcome::VerifiedDelivered)
        } else {
            delivery
        };
        self.reconcile_plan_steps_on_terminal(task_id, normalized_outcome);
        self.ensure_terminal_checkpoint_and_summary(
            task_id,
            normalized_outcome,
            note,
            process_label,
            &[],
        );
        // Atomic parent-close vs child-create invariant: check live descendants, commit `task.closed`,
        // and update in-memory task state under one write lock so a concurrent `create_task`
        // cannot slip a live child under a closing parent.
        let abort_tx = {
            let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
            let live_children = Self::collect_live_descendant_ids_in_state(&st, task_id);
            if !live_children.is_empty() {
                return Err(KernelError::Invalid(format!(
                    "无法关闭父任务 {task_id}：仍有 {} 个在途子孙任务未完成（{}）",
                    live_children.len(),
                    live_children.join(", ")
                )));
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
            st.tasks.insert(task_id.to_string(), closed);
            st.queue.retain(|id| id != task_id);
            st.pending_requeue.remove(task_id);
            Self::cancel_coalesced_notification_wake_in_state(&mut st, task_id);
            st.active.remove(task_id);
            Self::prune_terminal_task_maps_in_state(&mut st, task_id);
            st.abort_txs.remove(task_id)
        };
        if let Some(tx) = abort_tx {
            let _ = tx.send(true);
        }
        self.prune_external_task_caches(task_id);
        self.cascade_close_reviewed_children(task_id, normalized_outcome);
        self.complete_inbox_items_by_ref(Some(task_id), None);
        self.broadcast_update(
            "task.updated",
            json!({ "taskId": task_id, "closed": true, "outcome": normalized_outcome }),
        );
        self.notify_dag_reevaluation(task_id, "task_closed");
        self.drain_queue();
        let _ = self.inspect_task_anomalies();
        self.get_task(task_id)
            .ok_or_else(|| KernelError::UnknownTask(task_id.to_string()))
    }

    pub fn evicted_summaries_path(&self) -> std::path::PathBuf {
        self.config.session_root.join("evicted-summaries.jsonl")
    }

    pub fn list_evicted_task_summaries(&self, limit: usize) -> Vec<Value> {
        let path = self.evicted_summaries_path();
        let Ok(raw) = std::fs::read_to_string(&path) else {
            return Vec::new();
        };
        let mut items: Vec<Value> = raw
            .lines()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .collect();
        items.reverse();
        items.truncate(limit);
        items
    }

    fn managed_sessions_bytes(&self) -> u64 {
        // Only measure `tasks/` — the directory Tier 2 actually manages and reclaims.
        // Counting unmanaged legacy `sessions/` caused infinite eviction of freshly completed tasks
        // whenever legacy `sessions/` exceeded `max_sessions_mb`.
        dir_size_bytes(&self.config.data_root.join("tasks"))
    }

    /// Runs the configured two-tier storage retention sweep:
    /// 1) Auto-archive terminal tasks older than `auto_archive_after_days`.
    /// 2) When `session_root` exceeds `max_sessions_mb`, summarize and evict oldest terminal tasks
    ///    down to 80% watermark (never touching live, queued, or waiting/blocked tasks).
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

    pub fn run_storage_retention_sweep_at(
        &self,
        now: chrono::DateTime<chrono::Utc>,
        max_sessions_bytes: u64,
        auto_archive_after_days: u64,
    ) -> Value {
        let mut archived_count = 0usize;

        // Tier 1: Auto-archive old terminal tasks to release in-memory images & long outputs.
        // Anchor age against the persisted terminal completion timestamp (`closed_at` / checkpoint
        // `created_at` / `updated_at`) rather than post-completion metadata mutations.
        if auto_archive_after_days > 0 {
            let cutoff = now - chrono::Duration::days(auto_archive_after_days as i64);
            let archive_candidates: Vec<String> = {
                let st = self.read_state();
                st.tasks
                    .values()
                    .filter(|t| !t.archived && t.status.is_terminal())
                    .filter(|t| {
                        chrono::DateTime::parse_from_rfc3339(terminal_activity_timestamp(t))
                            .map(|dt| dt.with_timezone(&chrono::Utc) <= cutoff)
                            .unwrap_or(false)
                    })
                    .map(|t| t.task_id.clone())
                    .collect()
            };
            for tid in archive_candidates {
                let snap_opt = {
                    let st = self.read_state();
                    st.tasks.get(&tid).cloned()
                };
                if let Some(snap) = snap_opt {
                    let pid = snap
                        .project_id
                        .as_deref()
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or(ha_types::DEFAULT_GLOBAL_PROJECT_ID);
                    let distilled = distill_evicted_task_summary(&snap, 0);
                    let summary_text = distilled
                        .get("summary")
                        .and_then(|v| v.as_str())
                        .unwrap_or(&snap.title);
                    self.record_checkpoint_to_stream_memory(
                        pid,
                        &tid,
                        "auto-archive",
                        &snap.title,
                        summary_text,
                    );
                }
                if self.set_task_archived(&tid, true).is_ok() {
                    archived_count += 1;
                }
            }
        }

        // Tier 2: Non-destructive heavy-blob retention.
        // HARD INVARIANT: Lightweight task records (`journal.jsonl` containing user input,
        // core Checkpoint events, modified files, and final delivery report) are NEVER deleted.
        // Only heavy execution blobs (`trace.jsonl`, `live-turn-context.json`, large tool outputs)
        // are ever moved to backup or pruned.
        let total_bytes_before = self.managed_sessions_bytes();
        let mut current_bytes = total_bytes_before;
        let mut evicted_count = 0usize;
        let mut backed_up_count = 0usize;
        let mut reclaimed_bytes = 0u64;
        let mut backup_required_warning = false;
        let is_constrained_mode = self.config.headless || self.config.low_power;

        if max_sessions_bytes > 0 && current_bytes > max_sessions_bytes {
            if self.config.sessions_backup_dir.is_none() {
                backup_required_warning = true;
                let alert_msg = if is_constrained_mode {
                    let mode_name = if self.config.headless { "headless" } else { "low_power" };
                    let msg = format!(
                        "无头/低功耗节点（模式：{mode_name}）本地重型执行日志已达 {} MB（上限 {} MB），且未配置独立备份目录。系统即将优先清理最旧任务的大体积工具输出与 trace 日志（任务记录、用户输入、Checkpoint、修改文件清单与最终报告永久保留）。如需保留全部重型日志，请配置 [storage].sessions_backup_dir。",
                        current_bytes / (1024 * 1024),
                        self.config.max_sessions_mb
                    );
                    self.broadcast_update(
                        "runtime.storage_heavy_logs_pruning",
                        json!({
                            "totalBytes": current_bytes,
                            "limitBytes": max_sessions_bytes,
                            "maxSessionsMb": self.config.max_sessions_mb,
                            "mode": mode_name,
                            "message": msg
                        }),
                    );
                    msg
                } else {
                    // Primary node without backup dir: WARN loudly and NEVER silently delete!
                    let msg = format!(
                        "主节点本地 sessions 占用已达 {} MB（上限 {} MB），且未配置备份目录，系统已拒绝静默删除。请立即配置 [storage].sessions_backup_dir 以按天无损搬移备份。",
                        current_bytes / (1024 * 1024),
                        self.config.max_sessions_mb
                    );
                    self.broadcast_update(
                        "runtime.storage_backup_required",
                        json!({
                            "totalBytes": current_bytes,
                            "limitBytes": max_sessions_bytes,
                            "maxSessionsMb": self.config.max_sessions_mb,
                            "message": msg
                        }),
                    );
                    msg
                };
                self.report_storage_alert_to_ceo("存储上限与日志备份告警", &alert_msg);
            }
            let can_reclaim_heavy_blobs =
                self.config.sessions_backup_dir.is_some() || is_constrained_mode;
            let target_bytes = (max_sessions_bytes.saturating_mul(80)) / 100;
            let summaries_path = self.evicted_summaries_path();
            if let Some(parent) = summaries_path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }

            // In production (>= 10 MiB cap), protect terminal tasks finished within the last 24 hours
            // so freshly completed tasks keep full traces available for immediate inspection.
            let protect_recent_cutoff = if max_sessions_bytes >= 10 * 1024 * 1024 {
                Some(now - chrono::Duration::hours(24))
            } else {
                None
            };
            let backup_mount_ok = match self.config.sessions_backup_dir.as_ref() {
                Some(backup_root) => match ensure_backup_mount_ready(backup_root) {
                    Ok(()) => true,
                    Err(err_msg) => {
                        eprintln!("[ha-runtime] {err_msg}");
                        self.report_storage_alert_to_ceo("重型日志备份挂载异常告警", &err_msg);
                        false
                    }
                },
                None => true,
            };
            if can_reclaim_heavy_blobs && backup_mount_ok {
                let mut candidates: Vec<(bool, String, String)> = {
                    let st = self.read_state();
                    st.tasks
                        .values()
                        .filter(|t| t.status.is_terminal())
                        .filter(|t| {
                            let Some(cutoff) = protect_recent_cutoff else {
                                return true;
                            };
                            chrono::DateTime::parse_from_rfc3339(terminal_activity_timestamp(t))
                                .map(|dt| dt.with_timezone(&chrono::Utc) <= cutoff)
                                .unwrap_or(true)
                        })
                        .map(|t| {
                            (
                                !t.archived,
                                terminal_activity_timestamp(t).to_string(),
                                t.task_id.clone(),
                            )
                        })
                        .collect()
                };
                // Archived tasks first (`false < true`), then oldest terminal timestamp first
                candidates.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));

                for (_, _, tid) in candidates {
                    if current_bytes <= target_bytes {
                        break;
                    }
                    let snap_opt = {
                        let st = self.read_state();
                        st.tasks.get(&tid).cloned()
                    };
                    let Some(snap) = snap_opt else {
                        continue;
                    };
                    if !snap.status.is_terminal() {
                        continue;
                    }
                    let task_dir = self.store.task_dir(&tid);
                    let heavy_blobs = collect_heavy_task_blobs(&task_dir);
                    if heavy_blobs.is_empty() {
                        continue;
                    }
                    let mut blob_bytes = 0u64;
                    for p in &heavy_blobs {
                        blob_bytes = blob_bytes.saturating_add(dir_size_bytes(p));
                    }
                    if blob_bytes == 0 {
                        continue;
                    }

                    let mut backup_dest_str: Option<String> = None;
                    if let Some(backup_root) = self.config.sessions_backup_dir.as_ref() {
                        let term_ts = terminal_activity_timestamp(&snap);
                        let day_bucket = term_ts
                            .get(..10)
                            .filter(|d| d.len() == 10 && d.as_bytes()[4] == b'-' && d.as_bytes()[7] == b'-')
                            .map(|s| s.to_string())
                            .unwrap_or_else(|| now.format("%Y-%m-%d").to_string());
                        let dest_dir = backup_root.join(&day_bucket).join(&tid);
                        if let Err(e) = copy_heavy_blobs_to_backup(&task_dir, &heavy_blobs, &dest_dir) {
                            let err_msg = format!(
                                "重型日志备份失败（fail-closed，已保留本地副本未删除）：task={} -> {}，错误：{}",
                                tid,
                                dest_dir.display(),
                                e
                            );
                            eprintln!("[ha-runtime] {err_msg}");
                            self.report_storage_alert_to_ceo("重型日志备份失败告警", &err_msg);
                            // Fail closed: NEVER delete local heavy blobs if backup copy failed!
                            break;
                        }
                        backup_dest_str = Some(dest_dir.display().to_string());
                        backed_up_count += 1;
                    }

                    let mut summary_rec = distill_evicted_task_summary(&snap, blob_bytes);
                    if let Some(obj) = summary_rec.as_object_mut() {
                        if let Some(bp) = backup_dest_str.as_ref() {
                            obj.insert("backupPath".into(), Value::String(bp.clone()));
                            obj.insert("action".into(), Value::String("heavy_logs_moved_to_backup".into()));
                        } else {
                            obj.insert("action".into(), Value::String("heavy_logs_pruned_task_preserved".into()));
                        }
                    }
                    if append_jsonl_line(&summaries_path, &summary_rec).is_err() {
                        // Fail closed: never prune if record persistence fails
                        break;
                    }

                    // Delete ONLY the heavy blobs — `journal.jsonl` and `RuntimeState.tasks` stay intact!
                    let mut freed_here = 0u64;
                    for p in &heavy_blobs {
                        let sz = dir_size_bytes(p);
                        let removed = if p.is_dir() {
                            std::fs::remove_dir_all(p).is_ok()
                        } else {
                            std::fs::remove_file(p).is_ok()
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

        let total_bytes_after = self.managed_sessions_bytes();
        json!({
            "ok": true,
            "archivedCount": archived_count,
            "backedUpCount": backed_up_count,
            "evictedCount": evicted_count,
            "backupRequiredWarning": backup_required_warning,
            "sessionsBackupDir": self.config.sessions_backup_dir.as_ref().map(|p| p.display().to_string()),
            "reclaimedBytes": reclaimed_bytes,
            "totalBytesBefore": total_bytes_before,
            "totalBytesAfter": total_bytes_after,
            "limitBytes": max_sessions_bytes,
            "autoArchiveAfterDays": auto_archive_after_days,
            "summariesPath": self.evicted_summaries_path().display().to_string(),
        })
    }

    /// Report headless/primary storage warnings or backup failures to CEO so the user can always see them
    /// (local CEO inbox + visible system chat message, plus best-effort relay to remote `ceo_url` on headless workers).
    fn report_storage_alert_to_ceo(&self, subject: &str, body: &str) {
        use std::sync::atomic::Ordering;
        let now_secs = chrono::Utc::now().timestamp();
        let prev = self.last_storage_alert_epoch.load(Ordering::Relaxed);
        if prev > 0 && now_secs - prev < 6 * 3600 {
            return;
        }
        self.last_storage_alert_epoch.store(now_secs, Ordering::Relaxed);

        let full_text = format!("[{subject}] {body}");
        let _ = self.send_agent_comm(
            "system:storage-retention",
            ha_types::DEFAULT_CEO_AGENT_KEY,
            subject,
            body,
        );
        self.append_chat(
            "system",
            &full_text,
            Some(ha_types::DEFAULT_CEO_AGENT_KEY),
            None,
            &[],
        );

        // If this headless/worker node is attached to a remote CEO, relay the alert to remote CEO's inbox/chat.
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
                    let _ = client
                        .post(&url)
                        .timeout(std::time::Duration::from_secs(10))
                        .json(&payload)
                        .send()
                        .await;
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
                let _ = tokio::task::spawn_blocking(move || {
                    let _ = rt_bg.run_storage_retention_sweep();
                })
                .await;
                tokio::time::sleep(std::time::Duration::from_secs(3600)).await;
            }
        });
    }
}

/// Returns ONLY heavy execution log / tool-output entries inside a task directory,
/// ordered by cleanup priority (tool outputs first, then `trace.jsonl`, `live-turn-context.json`, `*.log`).
/// NEVER returns `journal.jsonl` (which holds user inputs, Checkpoints, changed files, and delivery reports).
/// Resolves a task's authoritative terminal completion timestamp so post-completion metadata
/// events (such as Tier-1 `task.archived` bumping `updated_at`) never mask its true completion
/// age or day bucket (`YYYY-MM-DD`).
fn terminal_activity_timestamp(snap: &ha_types::TaskSnapshot) -> &str {
    snap.closed_at
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            snap.checkpoint
                .as_ref()
                .map(|c| c.created_at.as_str())
                .filter(|s| !s.trim().is_empty())
        })
        .unwrap_or(snap.updated_at.as_str())
}

fn collect_heavy_task_blobs(task_dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    let Ok(entries) = std::fs::read_dir(task_dir) else {
        return Vec::new();
    };
    let mut tool_outputs = Vec::new();
    let mut trace_and_ctx = Vec::new();
    let mut other_logs = Vec::new();
    for ent in entries.flatten() {
        let name = ent.file_name().to_string_lossy().to_string();
        if name == "journal.jsonl" || name == "snapshot.json" {
            continue;
        }
        let path = ent.path();
        if matches!(name.as_str(), "tool-outputs" | "tool_outputs")
            || (name.starts_with("tool-") && name.ends_with(".txt"))
        {
            tool_outputs.push(path);
        } else if matches!(name.as_str(), "trace.jsonl" | "live-turn-context.json") {
            trace_and_ctx.push(path);
        } else if name.ends_with(".log") {
            other_logs.push(path);
        }
    }
    tool_outputs.extend(trace_and_ctx);
    tool_outputs.extend(other_logs);
    tool_outputs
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
    let container_meta = std::fs::metadata(container).map_err(|e| {
        format!(
            "备份挂载容器不可访问：{}（{e}）",
            container.display()
        )
    })?;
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
    let home = std::env::var_os("HOME").map(std::path::PathBuf::from);
    let Some((container, mount_root)) =
        resolve_mount_root_for_path(backup_root, home.as_deref())
    else {
        return Ok(());
    };
    #[cfg(unix)]
    {
        check_distinct_mount_devices(&container, &mount_root)
    }
    #[cfg(not(unix))]
    {
        let _ = (container, mount_root);
        Ok(())
    }
}

/// Streams raw file bytes without copying POSIX permissions/extended attributes so
/// destinations on macOS `smbfs` (which rejects `fchmod`/xattr propagation with EPERM)
/// succeed reliably; removes any partial destination file on error.
fn copy_file_bytes(src: &std::path::Path, dst: &std::path::Path) -> std::io::Result<u64> {
    use std::io::Write;
    let mut reader = std::fs::File::open(src)?;
    let mut writer = std::fs::File::create(dst)?;
    let res = std::io::copy(&mut reader, &mut writer).and_then(|bytes| {
        writer.flush()?;
        Ok(bytes)
    });
    if res.is_err() {
        let _ = std::fs::remove_file(dst);
    }
    res
}

fn copy_heavy_blobs_to_backup(
    task_dir: &std::path::Path,
    blobs: &[std::path::PathBuf],
    dest_dir: &std::path::Path,
) -> std::io::Result<()> {
    std::fs::create_dir_all(dest_dir)?;
    // Also copy a backup snapshot of `journal.jsonl` alongside the heavy blobs so the backup folder is self-contained.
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
            copy_dir_recursive(blob, &target)?;
        } else if blob.is_file() {
            copy_file_bytes(blob, &target)?;
        }
    }
    Ok(())
}

fn copy_dir_recursive(src: &std::path::Path, dst: &std::path::Path) -> std::io::Result<()> {
    if !src.exists() {
        return Ok(());
    }
    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let file_type = entry.file_type()?;
        if file_type.is_symlink() {
            continue;
        }
        let target = dst.join(entry.file_name());
        if file_type.is_dir() {
            copy_dir_recursive(&entry.path(), &target)?;
        } else if file_type.is_file() {
            copy_file_bytes(&entry.path(), &target)?;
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

fn distill_evicted_task_summary(snap: &ha_types::TaskSnapshot, reclaimed_bytes: u64) -> Value {
    let mut parts = Vec::new();
    if let Some(ref ck) = snap.checkpoint {
        if !ck.title.trim().is_empty() {
            parts.push(ck.title.trim().to_string());
        }
        if !ck.summary.trim().is_empty() && ck.summary.trim() != ck.title.trim() {
            parts.push(ck.summary.trim().to_string());
        }
    }
    let out_clean = snap.output.trim();
    if parts.is_empty() && !out_clean.is_empty() {
        let clipped: String = out_clean.chars().take(360).collect();
        parts.push(clipped);
    }
    if parts.is_empty() && !snap.directive.trim().is_empty() {
        let clipped: String = snap.directive.trim().chars().take(240).collect();
        parts.push(clipped);
    }
    let summary: String = parts.join(" — ").chars().take(480).collect();
    json!({
        "taskId": snap.task_id,
        "projectId": snap.project_id,
        "agentKey": snap.agent_key,
        "title": snap.title,
        "status": snap.status,
        "createdAt": snap.created_at,
        "updatedAt": snap.updated_at,
        "evictedAt": chrono::Utc::now().to_rfc3339(),
        "reclaimedBytes": reclaimed_bytes,
        "summary": summary,
    })
}

fn append_jsonl_line(path: &std::path::Path, val: &Value) -> std::io::Result<()> {
    use std::io::Write;
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    writeln!(f, "{}", val)?;
    f.flush()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ha_config::{resolve_kernel_config, ConfigOverrides};

    #[test]
    fn retention_sweep_auto_archives_and_summarizes_before_eviction_protecting_live_tasks() {
        let dir = std::env::temp_dir().join(format!("ha-retention-test-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            headless: Some(true),
            max_sessions_mb: Some(1),
            auto_archive_after_days: Some(7),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);

        let old_ts = (chrono::Utc::now() - chrono::Duration::days(10)).to_rfc3339();
        let fresh_ts = chrono::Utc::now().to_rfc3339();

        // Create 2 terminal tasks (1 old, 1 recent) and 1 live running task
        for (tid, st, ts, blob_size) in [
            ("task-old-done", ha_types::TaskStatus::Succeeded, old_ts.clone(), 40_000usize),
            ("task-new-done", ha_types::TaskStatus::Succeeded, fresh_ts.clone(), 40_000usize),
            ("task-live", ha_types::TaskStatus::Running, old_ts.clone(), 40_000usize),
        ] {
            let tdir = rt.store.task_dir(tid);
            std::fs::create_dir_all(&tdir).unwrap();
            let mut cm = BTreeMap::new();
            cm.insert("title".into(), Value::String(format!("Title {tid}")));
            cm.insert("directive".into(), Value::String("directive".into()));
            cm.insert("projectId".into(), Value::String("proj-ret".into()));
            let _ = rt.store.append(&rt.store.journal_path(tid), "task.created", cm);
            if st == ha_types::TaskStatus::Succeeded {
                let mut sm = BTreeMap::new();
                sm.insert("outcome".into(), Value::String("succeeded".into()));
                sm.insert("summary".into(), Value::String(format!("Final output for {tid}")));
                let _ = rt.store.append(&rt.store.journal_path(tid), "task.closed", sm);
            }
            std::fs::write(tdir.join("trace.log"), vec![b'x'; blob_size]).unwrap();
            let mut snap: ha_types::TaskSnapshot = serde_json::from_value(json!({
                "taskId": tid,
                "title": format!("Title {tid}"),
                "directive": "directive",
                "projectId": "proj-ret",
                "status": st,
                "ownerEpoch": 0,
                "createdAt": ts,
                "updatedAt": ts,
                "output": format!("Final output for {tid}"),
            }))
            .unwrap();
            snap.status = st;
            rt.write_state().tasks.insert(tid.to_string(), snap);
        }

        // Headless mode without backup dir with 60KB cap:
        // - old done task is auto-archived -> heavy `trace.log` pruned with warning
        // - lightweight `journal.jsonl` & task record MUST NEVER be deleted!
        // - live task stays completely untouched!
        let res = rt.run_storage_retention_sweep_with_limits(60_000, 7);
        assert_eq!(res["ok"], true);
        assert_eq!(res["backupRequiredWarning"], true);
        assert!(res["archivedCount"].as_u64().unwrap() >= 1);
        assert!(res["evictedCount"].as_u64().unwrap() >= 1);

        assert!(rt.get_task("task-old-done").is_some(), "lightweight task record must NEVER be deleted");
        assert!(rt.store.journal_path("task-old-done").exists(), "journal.jsonl must NEVER be deleted");
        assert!(!rt.store.task_dir("task-old-done").join("trace.log").exists(), "heavy trace.log should be pruned in headless mode");
        assert!(rt.get_task("task-live").is_some(), "live running task must NEVER be evicted");
        assert!(rt.store.task_dir("task-live").join("trace.log").exists(), "live task trace must stay untouched");

        let stream_mem_path = dir.join("memory").join("stream").join("proj-ret.jsonl");
        let stream_mem_raw = std::fs::read_to_string(&stream_mem_path).expect("auto-archive must write summary to memory stream");
        assert!(stream_mem_raw.contains("task-old-done"));
        assert!(stream_mem_raw.contains("Final output for task-old-done"));

        let summaries = rt.list_evicted_task_summaries(10);
        assert!(!summaries.is_empty(), "evicted task summary must be persisted before deletion");
        let old_sum = summaries
            .iter()
            .find(|s| s["taskId"] == "task-old-done")
            .expect("evicted summary for task-old-done must exist");
        assert!(!old_sum["summary"].as_str().unwrap_or("").is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn retention_and_remove_never_evict_parent_while_child_task_exists() {
        let dir = std::env::temp_dir().join(format!("ha-orphan-guard-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            headless: Some(false),
            low_power: Some(false),
            max_sessions_mb: Some(1),
            auto_archive_after_days: Some(7),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);
        let old_ts = (chrono::Utc::now() - chrono::Duration::days(10)).to_rfc3339();

        for (tid, parent_id, st, blob_size) in [
            ("task-parent-done", None, ha_types::TaskStatus::Succeeded, 80_000usize),
            ("task-child-live", Some("task-parent-done"), ha_types::TaskStatus::Running, 40_000usize),
            ("task-leaf-done", None, ha_types::TaskStatus::Succeeded, 40_000usize),
        ] {
            let tdir = rt.store.task_dir(tid);
            std::fs::create_dir_all(&tdir).unwrap();
            let mut cm = BTreeMap::new();
            cm.insert("title".into(), Value::String(format!("Title {tid}")));
            cm.insert("directive".into(), Value::String("directive".into()));
            cm.insert("projectId".into(), Value::String("proj-guard".into()));
            if let Some(pid) = parent_id {
                cm.insert("parentTaskId".into(), Value::String(pid.into()));
            }
            let _ = rt.store.append(&rt.store.journal_path(tid), "task.created", cm);
            if st == ha_types::TaskStatus::Succeeded {
                let mut sm = BTreeMap::new();
                sm.insert("outcome".into(), Value::String("succeeded".into()));
                let _ = rt.store.append(&rt.store.journal_path(tid), "task.closed", sm);
            }
            std::fs::write(tdir.join("trace.log"), vec![b'x'; blob_size]).unwrap();
            let mut snap: ha_types::TaskSnapshot = serde_json::from_value(json!({
                "taskId": tid,
                "parentTaskId": parent_id,
                "title": format!("Title {tid}"),
                "directive": "directive",
                "projectId": "proj-guard",
                "status": st,
                "ownerEpoch": 0,
                "createdAt": old_ts,
                "updatedAt": old_ts,
                "output": format!("Done {tid}"),
            }))
            .unwrap();
            snap.status = st;
            rt.write_state().tasks.insert(tid.to_string(), snap);
        }

        // Direct removal of parent while child exists MUST be rejected
        assert!(!rt.remove_task_entry("task-parent-done"));
        assert!(rt.get_task("task-parent-done").is_some());

        // Primary node without backup_dir MUST refuse silent deletion and raise backupRequiredWarning
        let res = rt.run_storage_retention_sweep_with_limits(50_000, 7);
        assert_eq!(res["ok"], true);
        assert_eq!(res["backupRequiredWarning"], true);
        assert_eq!(res["evictedCount"], 0, "primary node without backup dir must NEVER silently delete");
        assert!(rt.get_task("task-leaf-done").is_some(), "task record must be preserved");
        assert!(rt.store.task_dir("task-leaf-done").join("trace.log").exists(), "heavy log kept until backup configured");
        assert!(rt.get_task("task-child-live").is_some(), "live child must be preserved");
        assert!(rt.get_task("task-parent-done").is_some(), "parent with live child must NEVER be evicted");
        assert!(rt.store.task_dir("task-parent-done").exists());

        let _ = std::fs::remove_dir_all(&dir);
    }

    fn write_persisted_terminal_task_fixture(
        rt: &KernelRuntime,
        tid: &str,
        created_ts: &str,
        closed_ts: &str,
        trace_bytes: &[u8],
    ) {
        let tdir = rt.store.task_dir(tid);
        std::fs::create_dir_all(&tdir).unwrap();
        let jpath = rt.store.journal_path(tid);
        let created_entry = ha_types::JournalEntry {
            seq: 1,
            ts: created_ts.to_string(),
            kind: "task.created".into(),
            data: BTreeMap::from([
                ("title".into(), Value::String(format!("Backup target {tid}"))),
                ("directive".into(), Value::String("verify move-by-day backup".into())),
                ("projectId".into(), Value::String("proj-backup".into())),
            ]),
        };
        let ckpt_entry = ha_types::JournalEntry {
            seq: 2,
            ts: closed_ts.to_string(),
            kind: "checkpoint.committed".into(),
            data: BTreeMap::from([(
                "checkpoint".into(),
                json!({
                    "checkpointId": format!("ckpt-{tid}"),
                    "turn": 1,
                    "title": format!("Completed {tid}"),
                    "summary": format!("Verified terminal summary for {tid}"),
                    "outcome": "succeeded",
                    "createdAt": closed_ts,
                }),
            )]),
        };
        let closed_entry = ha_types::JournalEntry {
            seq: 3,
            ts: closed_ts.to_string(),
            kind: "task.closed".into(),
            data: BTreeMap::from([
                ("outcome".into(), Value::String("succeeded".into())),
                ("closedBy".into(), Value::String("admin".into())),
                ("summary".into(), Value::String(format!("Closed {tid}"))),
            ]),
        };
        for entry in [&created_entry, &ckpt_entry, &closed_entry] {
            ha_types::atomic_fs::append_jsonl_line(&jpath, entry).unwrap();
        }
        std::fs::write(tdir.join("trace.log"), trace_bytes).unwrap();
        let rebuilt = rt
            .store
            .rebuild_task_snapshot(tid)
            .expect("journal must rebuild authentic terminal TaskSnapshot");
        assert_eq!(rebuilt.status, ha_types::TaskStatus::Succeeded);
        assert_eq!(rebuilt.closed_at.as_deref(), Some(closed_ts));
        rt.write_state().tasks.insert(tid.to_string(), rebuilt);
    }

    #[test]
    fn retention_sweep_moves_tasks_by_day_to_backup_dir_without_loss() {
        let dir = std::env::temp_dir().join(format!(
            "ha-backup-move-test-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let backup_dir = dir.join("nas-backup");
        let cfg = ha_config::resolve_kernel_config(Some(ha_config::ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            max_sessions_mb: Some(1),
            auto_archive_after_days: Some(7),
            sessions_backup_dir: Some(backup_dir.clone()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);

        let parse_utc = |iso: &str| {
            chrono::DateTime::parse_from_rfc3339(iso)
                .unwrap()
                .with_timezone(&chrono::Utc)
        };

        // 1) Counter-example: RAM-only `Succeeded` WITHOUT persisted terminal journal facts.
        //    Once the 7-day auto-archive window elapses (`now = 2026-12-13`), Tier 1 appends
        //    `task.archived` and rebuilds from `journal.jsonl`, exposing that the task only ever
        //    had `task.created` (`TaskStatus::Created`, non-terminal), so Tier 2 refuses to treat
        //    unpersisted RAM state as terminal (`backedUpCount == 0`) and preserves local files.
        let unpersisted_tid = "task-unpersisted-ram-only";
        let unpersisted_dir = rt.store.task_dir(unpersisted_tid);
        std::fs::create_dir_all(&unpersisted_dir).unwrap();
        let _ = rt.store.append(
            &rt.store.journal_path(unpersisted_tid),
            "task.created",
            BTreeMap::from([
                ("title".into(), Value::String("RAM-only status drift".into())),
                ("directive".into(), Value::String("counter-example".into())),
            ]),
        );
        std::fs::write(unpersisted_dir.join("trace.log"), vec![b'r'; 90_000]).unwrap();
        let mut ram_only_snap = rt.store.rebuild_task_snapshot(unpersisted_tid).unwrap();
        ram_only_snap.status = ha_types::TaskStatus::Succeeded;
        ram_only_snap.updated_at = "2026-12-05T12:00:00Z".to_string();
        rt.write_state()
            .tasks
            .insert(unpersisted_tid.to_string(), ram_only_snap);

        let counter_res =
            rt.run_storage_retention_sweep_at(parse_utc("2026-12-13T12:00:00Z"), 50_000, 7);
        assert_eq!(
            counter_res["backedUpCount"], 0,
            "unpersisted RAM-only terminal status must revert to non-terminal on journal rebuild and never fake a terminal backup"
        );
        assert_eq!(
            rt.get_task(unpersisted_tid).unwrap().snapshot.status,
            ha_types::TaskStatus::Created
        );
        assert!(rt.remove_task_entry(unpersisted_tid));

        // 2) Positive Proof A (within 7-day window: completed 2026-12-07, swept 2026-12-08):
        //    Authentic persisted `task.closed` moves heavy logs losslessly into `2026-12-07/<tid>`,
        //    and remains unarchived (`< 7d`) even when the subsequent 2026-12-13 sweep runs.
        let tid_recent = "task-backup-day-within-7d";
        let payload_recent = vec![b'z'; 90_000];
        write_persisted_terminal_task_fixture(
            &rt,
            tid_recent,
            "2026-12-07T11:30:00Z",
            "2026-12-07T12:00:00Z",
            &payload_recent,
        );
        let res_within =
            rt.run_storage_retention_sweep_at(parse_utc("2026-12-08T12:00:00Z"), 50_000, 7);
        assert_eq!(res_within["ok"], true);
        assert_eq!(res_within["archivedCount"], 0);
        assert_eq!(res_within["backedUpCount"], 1);
        assert_eq!(res_within["backupRequiredWarning"], false);
        assert!(
            rt.get_task(tid_recent).is_some(),
            "lightweight task record MUST remain available locally after heavy-log backup"
        );
        assert!(rt.store.journal_path(tid_recent).exists(), "local journal.jsonl MUST remain intact");
        assert!(
            !rt.store.task_dir(tid_recent).join("trace.log").exists(),
            "local heavy trace.log released after verified backup"
        );
        let backup_recent_dir = backup_dir.join("2026-12-07").join(tid_recent);
        assert_eq!(
            std::fs::read(backup_recent_dir.join("trace.log")).unwrap(),
            payload_recent,
            "heavy logs must be moved byte-for-byte intact into YYYY-MM-DD/<taskId> backup directory"
        );
        assert_eq!(
            std::fs::read_to_string(backup_recent_dir.join("journal.jsonl")).unwrap(),
            std::fs::read_to_string(rt.store.journal_path(tid_recent)).unwrap(),
            "backup journal.jsonl snapshot must match local authoritative journal byte-for-byte"
        );

        // 3) Positive Proof B (past 7-day auto-archive window: completed 2026-12-05, swept 2026-12-13):
        //    Tier 1 auto-archives (`task.archived` appended at sweep time) AND Tier 2 still buckets
        //    the lossless backup under its true completion day `2026-12-05/<tid>` (not the archive day)
        //    while preserving `TaskStatus::Succeeded` across journal rebuild!
        let tid = "task-backup-day-1";
        let payload_aged = vec![b'a'; 90_000];
        write_persisted_terminal_task_fixture(
            &rt,
            tid,
            "2026-12-05T11:00:00Z",
            "2026-12-05T12:00:00Z",
            &payload_aged,
        );
        let res = rt.run_storage_retention_sweep_at(parse_utc("2026-12-13T12:00:00Z"), 50_000, 7);
        assert_eq!(res["ok"], true);
        assert_eq!(res["archivedCount"], 1);
        assert_eq!(res["backedUpCount"], 1);
        assert_eq!(res["backupRequiredWarning"], false);
        let after_snap = rt.get_task(tid).expect("lightweight task record MUST remain available locally after auto-archive + backup").snapshot;
        assert!(after_snap.archived, "task older than 7 days must be auto-archived");
        assert_eq!(
            after_snap.status,
            ha_types::TaskStatus::Succeeded,
            "persisted terminal status MUST survive set_task_archived journal rebuild"
        );
        assert!(rt.store.journal_path(tid).exists(), "local journal.jsonl MUST remain intact");
        assert!(!rt.store.task_dir(tid).join("trace.log").exists(), "local heavy trace.log released after verified backup");
        let backup_aged_dir = backup_dir.join("2026-12-05").join(tid);
        assert_eq!(
            std::fs::read(backup_aged_dir.join("trace.log")).unwrap(),
            payload_aged,
            "auto-archived task must still bucket heavy logs under its true completion date 2026-12-05/<taskId>"
        );
        let backed_up_journal = std::fs::read_to_string(backup_aged_dir.join("journal.jsonl")).unwrap();
        assert!(
            backed_up_journal.contains("task.closed") && backed_up_journal.contains("task.archived"),
            "backed-up journal.jsonl must preserve complete causal chain including task.closed and task.archived"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn copy_file_bytes_streams_content_and_overwrites_zero_byte_target() {
        let dir = std::env::temp_dir().join(format!("ha-copy-bytes-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("src.jsonl");
        let dst = dir.join("dst.jsonl");
        let payload = b"{\"seq\":1,\"kind\":\"task.created\"}\n";
        std::fs::write(&src, payload).unwrap();
        // Simulate stale 0-byte file left on smbfs from an interrupted copy
        std::fs::write(&dst, b"").unwrap();

        let copied = copy_file_bytes(&src, &dst).unwrap();
        assert_eq!(copied, payload.len() as u64);
        assert_eq!(std::fs::read(&dst).unwrap(), payload);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn mount_root_detection_and_dev_guard_rejects_unmounted_same_device() {
        let home = std::path::Path::new("/Users/tester");
        assert_eq!(
            resolve_mount_root_for_path(
                std::path::Path::new("/Volumes/T2S/Mac Studio/HumanAgent/sessions-backup"),
                Some(home)
            ),
            Some((
                std::path::PathBuf::from("/Volumes"),
                std::path::PathBuf::from("/Volumes/T2S")
            ))
        );
        assert_eq!(
            resolve_mount_root_for_path(
                std::path::Path::new("/mnt/t2s/backups"),
                Some(home)
            ),
            Some((
                std::path::PathBuf::from("/mnt"),
                std::path::PathBuf::from("/mnt/t2s")
            ))
        );
        assert_eq!(
            resolve_mount_root_for_path(
                std::path::Path::new("/Users/tester/Mounts/T2S/Mac Studio/HumanAgent/sessions-backup"),
                Some(home)
            ),
            Some((
                std::path::PathBuf::from("/Users/tester/Mounts"),
                std::path::PathBuf::from("/Users/tester/Mounts/T2S")
            ))
        );
        assert_eq!(
            resolve_mount_root_for_path(
                std::path::Path::new("/tmp/plain-backup-dir"),
                Some(home)
            ),
            None
        );

        #[cfg(unix)]
        {
            let dir = std::env::temp_dir().join(format!("ha-mount-guard-{}", uuid::Uuid::new_v4().simple()));
            let container = dir.join("Mounts");
            let unmounted = container.join("T2S");
            std::fs::create_dir_all(&unmounted).unwrap();
            let err = check_distinct_mount_devices(&container, &unmounted).unwrap_err();
            assert!(err.contains("同一设备"), "unexpected error: {err}");
            let _ = std::fs::remove_dir_all(&dir);
        }
    }
}
