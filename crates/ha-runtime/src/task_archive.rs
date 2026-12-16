use crate::{KernelRuntime, ProjectedTask};
use ha_operators::subjects::s4_archive_dag_settlement::{
    build_evicted_task_summary_record, classify_heavy_task_blob_priority,
    matches_archived_task_query, merge_task_plan_steps_chronological, parse_close_outcome_code,
    plan_tier1_auto_archive_candidates, precheck_task_close_authority,
    reconcile_terminal_plan_steps, s2_storage_retention_sweep_plan,
    s4_task_close_settlement_plan, should_emit_storage_ceo_alert,
    trim_archived_snapshot_in_memory, CloseOutcomeCode, StorageRetentionContext,
    StorageRetentionSweepRequest, TaskCloseRejection, TaskCloseSettlementContext,
    TaskCloseSettlementOutput, TaskCloseSettlementRequest, DEFAULT_STORAGE_RETENTION_POLICY_TABLE,
};
use ha_types::KernelError;
use pipeline_runtime::ontology::CompositeChip;
use serde_json::{json, Value};
use std::collections::BTreeMap;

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
            if st
                .tasks
                .values()
                .any(|t| t.task_id != task_id && t.parent_task_id.as_deref() == Some(task_id))
            {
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
        let _ = self.store.append(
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
        self.broadcast_update("task.updated", json!({ "taskId": task_id, "archived": archived }));
        Ok(self.get_task(task_id).unwrap())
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
        let prev_steps = {
            let st = self.read_state();
            st.tasks
                .get(task_id)
                .ok_or_else(|| ha_types::KernelError::UnknownTask(task_id.to_string()))?
                .plan_steps
                .clone()
        };
        let (merged, any_done) = merge_task_plan_steps_chronological(prev_steps, incoming);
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
        self.broadcast_update("task.updated", json!({ "taskId": task_id, "planUpdated": true }));
        if any_done {
            self.notify_dag_reevaluation(task_id, "checklist_checked");
        }
        Ok(self.get_task(task_id).unwrap())
    }

    pub(crate) fn reconcile_plan_steps_on_terminal(&self, task_id: &str, outcome: &str) {
        let reconciled = {
            let st = self.state.read().unwrap_or_else(|e| e.into_inner());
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
        let outcome_code = parse_close_outcome_code(outcome_str).map_err(KernelError::Invalid)?;
        let snap = self
            .read_state()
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

        let existing_delivery = precheck_task_close_authority(&snap, actor).map_err(&map_rejection)?;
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
            let st = self.read_state();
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

        let abort_tx = {
            let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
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
        let Ok(raw) = std::fs::read_to_string(self.evicted_summaries_path()) else {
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
            let st = self.read_state();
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

        let total_bytes_before = self.managed_sessions_bytes();
        let mut current_bytes = total_bytes_before;
        let mut evicted_count = 0usize;
        let mut backed_up_count = 0usize;
        let mut reclaimed_bytes = 0u64;

        let sweep_plan = {
            let st = self.read_state();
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
                let _ = std::fs::create_dir_all(parent);
            }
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

            if backup_mount_ok {
                let evicted_at_iso = chrono::Utc::now().to_rfc3339();
                for cand in sweep_plan.tier2_blob_candidates {
                    if current_bytes <= sweep_plan.target_bytes {
                        break;
                    }
                    let Some(snap) = self.read_state().tasks.get(&cand.task_id).cloned() else {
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

        json!({
            "ok": true,
            "archivedCount": archived_count,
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
    let home = std::env::var_os("HOME").map(std::path::PathBuf::from);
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
        let _ = (container, mount_root);
        Ok(())
    }
}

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
