use crate::{KernelRuntime, ProjectedTask};
use ha_types::KernelError;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};

impl KernelRuntime {
    pub fn has_remaining_children(&self, task_id: &str) -> bool {
        let st = self.read_state();
        st.tasks
            .values()
            .any(|t| t.task_id != task_id && t.parent_task_id.as_deref() == Some(task_id))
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
            st.active.remove(task_id);
            let abort_tx = st.abort_txs.remove(task_id);
            let existed = st.tasks.remove(task_id).is_some();
            (existed, abort_tx)
        };
        if let Some(tx) = abort_tx {
            let _ = tx.send(true);
        }
        if existed {
            let _ = std::fs::remove_dir_all(self.store.task_dir(task_id));
        }
        existed
    }

    /// Persist archive/unarchive state into the task's Organ Journal.
    pub fn set_task_archived(
        &self,
        task_id: &str,
        archived: bool,
    ) -> Result<crate::ProjectedTask, ha_types::KernelError> {
        if !self.read_state().tasks.contains_key(task_id) {
            return Err(ha_types::KernelError::UnknownTask(task_id.to_string()));
        }
        let kind = if archived {
            "task.archived"
        } else {
            "task.unarchived"
        };
        let _ = self
            .store
            .append(&self.store.journal_path(task_id), kind, BTreeMap::new())?;
        if let Some(mut rebuilt) = self.store.rebuild_task_snapshot(task_id) {
            if archived {
                rebuilt.images.clear();
                if rebuilt.output.chars().count() > 512 {
                    rebuilt.output = rebuilt.output.chars().take(512).collect();
                }
            }
            self.write_state().tasks.insert(task_id.to_string(), rebuilt);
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
                    if step.status == ha_types::PlanStepStatus::Pending {
                        step.status = ha_types::PlanStepStatus::Edited;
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
                merged.push(ha_types::PlanStep {
                    id: old.id,
                    title: old.title,
                    status: ha_types::PlanStepStatus::Removed,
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
        let terminal_status = if outcome == "succeeded" {
            ha_types::PlanStepStatus::Done
        } else {
            ha_types::PlanStepStatus::Skipped
        };
        for step in &mut steps {
            if matches!(
                step.status,
                ha_types::PlanStepStatus::Pending
                    | ha_types::PlanStepStatus::InProgress
                    | ha_types::PlanStepStatus::Edited
            ) {
                step.status = terminal_status.clone();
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
        self.reconcile_plan_steps_on_terminal(task_id, "succeeded");
        self.ensure_terminal_checkpoint_and_summary(
            task_id,
            "succeeded",
            note,
            "完成验收并关闭任务",
            &[],
        );
        let closed = ha_operators::task_ops::task_close_op(
            &self.store,
            task_id,
            actor,
            &[],
            "succeeded",
            note,
        )?;
        let abort_tx = {
            let mut st = self.state.write().unwrap_or_else(|e| e.into_inner());
            st.tasks.insert(task_id.to_string(), closed);
            st.queue.retain(|id| id != task_id);
            st.active.remove(task_id);
            st.abort_txs.remove(task_id)
        };
        if let Some(tx) = abort_tx {
            let _ = tx.send(true);
        }
        self.cascade_close_reviewed_children(task_id, "succeeded");
        self.broadcast_update("task.updated", json!({ "taskId": task_id, "closed": true }));
        self.notify_dag_reevaluation(task_id, "task_closed");
        let _ = self.inspect_task_anomalies();
        self.drain_queue();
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

    pub fn get_storage_retention_status(&self) -> Value {
        let total_bytes = self.managed_sessions_bytes();
        let limit_bytes = self.config.max_sessions_mb.saturating_mul(1024 * 1024);
        let backup_dir = self
            .config
            .sessions_backup_dir
            .as_ref()
            .map(|p| p.display().to_string());
        let backup_required_warning = limit_bytes > 0
            && total_bytes >= limit_bytes
            && self.config.sessions_backup_dir.is_none();
        let warning_message = if backup_required_warning {
            Some(format!(
                "本地 sessions 占用已达到 {} MB（上限 {} MB / {:.1} GB），且尚未配置独立备份目录（[storage].sessions_backup_dir）。请立即配置备份目录以按天无损搬移备份，否则系统将按天移除最旧的 sessions。",
                total_bytes / (1024 * 1024),
                self.config.max_sessions_mb,
                self.config.max_sessions_mb as f64 / 1024.0
            ))
        } else {
            None
        };
        json!({
            "ok": true,
            "sessionRoot": self.config.session_root.display().to_string(),
            "tasksRoot": self.config.data_root.join("tasks").display().to_string(),
            "sessionsBackupDir": backup_dir,
            "backupDirConfigured": self.config.sessions_backup_dir.is_some(),
            "backupRequiredWarning": backup_required_warning,
            "warningMessage": warning_message,
            "totalBytes": total_bytes,
            "totalMb": (total_bytes as f64 / (1024.0 * 1024.0) * 100.0).round() / 100.0,
            "maxSessionsMb": self.config.max_sessions_mb,
            "limitBytes": limit_bytes,
            "autoArchiveAfterDays": self.config.auto_archive_after_days,
            "summariesPath": self.evicted_summaries_path().display().to_string(),
            "recentEvictedSummaries": self.list_evicted_task_summaries(20),
        })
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
        let now = chrono::Utc::now();
        let mut archived_count = 0usize;

        // Tier 1: Auto-archive old terminal tasks to release in-memory images & long outputs
        if auto_archive_after_days > 0 {
            let cutoff = now - chrono::Duration::days(auto_archive_after_days as i64);
            let archive_candidates: Vec<String> = {
                let st = self.read_state();
                st.tasks
                    .values()
                    .filter(|t| !t.archived && t.status.is_terminal())
                    .filter(|t| {
                        chrono::DateTime::parse_from_rfc3339(&t.updated_at)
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

        // Tier 2: Size-capped archival (move by day to `sessions_backup_dir` when configured;
        // otherwise broadcast mandatory backup-dir warning and evict oldest terminal tasks by day)
        let total_bytes_before = self.managed_sessions_bytes();
        let mut current_bytes = total_bytes_before;
        let mut evicted_count = 0usize;
        let mut backed_up_count = 0usize;
        let mut reclaimed_bytes = 0u64;
        let mut backup_required_warning = false;

        if max_sessions_bytes > 0 && current_bytes > max_sessions_bytes {
            if self.config.sessions_backup_dir.is_none() {
                backup_required_warning = true;
                self.broadcast_update(
                    "runtime.storage_backup_required",
                    json!({
                        "totalBytes": current_bytes,
                        "limitBytes": max_sessions_bytes,
                        "maxSessionsMb": self.config.max_sessions_mb,
                        "message": "本地 sessions 已超过上限且未配置备份目录，请立即配置 [storage].sessions_backup_dir，否则将按天移除最旧的 sessions。"
                    }),
                );
            }
            let target_bytes = (max_sessions_bytes.saturating_mul(80)) / 100;
            let summaries_path = self.evicted_summaries_path();
            if let Some(parent) = summaries_path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }

            // Leaf-first multi-pass eviction: never evict a parent while ANY child task still exists,
            // and in production (>= 10 MiB cap) protect terminal tasks finished within the last 24 hours
            // so freshly completed tasks & reports remain available for independent Review.
            let protect_recent_cutoff = if max_sessions_bytes >= 10 * 1024 * 1024 {
                Some(now - chrono::Duration::hours(24))
            } else {
                None
            };
            loop {
                if current_bytes <= target_bytes {
                    break;
                }
                let mut candidates: Vec<(bool, String, String)> = {
                    let st = self.read_state();
                    let parents_with_children: HashSet<&str> = st
                        .tasks
                        .values()
                        .filter_map(|t| t.parent_task_id.as_deref())
                        .collect();
                    st.tasks
                        .values()
                        .filter(|t| t.status.is_terminal())
                        .filter(|t| !parents_with_children.contains(t.task_id.as_str()))
                        .filter(|t| {
                            let Some(cutoff) = protect_recent_cutoff else {
                                return true;
                            };
                            chrono::DateTime::parse_from_rfc3339(&t.updated_at)
                                .map(|dt| dt.with_timezone(&chrono::Utc) <= cutoff)
                                .unwrap_or(true)
                        })
                        .map(|t| (!t.archived, t.updated_at.clone(), t.task_id.clone()))
                        .collect()
                };
                if candidates.is_empty() {
                    break;
                }
                // Archived leaf tasks first (`false < true`), then oldest `updated_at` first
                candidates.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));

                let mut evicted_in_pass = 0usize;
                for (_, _, tid) in candidates {
                    if current_bytes <= target_bytes {
                        break;
                    }
                    let snap_opt = {
                        let st = self.read_state();
                        let still_has_child = st
                            .tasks
                            .values()
                            .any(|t| t.task_id != tid && t.parent_task_id.as_deref() == Some(tid.as_str()));
                        if still_has_child {
                            None
                        } else {
                            st.tasks.get(&tid).cloned()
                        }
                    };
                    let Some(snap) = snap_opt else {
                        continue;
                    };
                    if !snap.status.is_terminal() {
                        continue;
                    }
                    let task_dir = self.store.task_dir(&tid);
                    let task_bytes = dir_size_bytes(&task_dir);
                    let mut backup_dest_str: Option<String> = None;
                    if let Some(backup_root) = self.config.sessions_backup_dir.as_ref() {
                        let day_bucket = snap
                            .updated_at
                            .get(..10)
                            .filter(|d| d.len() == 10 && d.as_bytes()[4] == b'-' && d.as_bytes()[7] == b'-')
                            .map(|s| s.to_string())
                            .unwrap_or_else(|| now.format("%Y-%m-%d").to_string());
                        let dest_dir = backup_root.join(&day_bucket).join(&tid);
                        if let Err(e) = copy_dir_recursive(&task_dir, &dest_dir) {
                            eprintln!(
                                "[ha-runtime] backup task {} to {} failed (fail-closed, keeping local copy): {}",
                                tid,
                                dest_dir.display(),
                                e
                            );
                            // Fail closed: NEVER delete local task if backup copy failed!
                            evicted_in_pass = 0;
                            break;
                        }
                        backup_dest_str = Some(dest_dir.display().to_string());
                        backed_up_count += 1;
                    }
                    let mut summary_rec = distill_evicted_task_summary(&snap, task_bytes);
                    if let (Some(obj), Some(bp)) = (summary_rec.as_object_mut(), backup_dest_str.as_ref()) {
                        obj.insert("backupPath".into(), Value::String(bp.clone()));
                        obj.insert("action".into(), Value::String("moved_to_backup".into()));
                    }
                    if append_jsonl_line(&summaries_path, &summary_rec).is_err() {
                        // Fail closed: never delete history if summary persistence fails
                        evicted_in_pass = 0;
                        break;
                    }
                    if !snap.archived {
                        let pid = snap
                            .project_id
                            .as_deref()
                            .filter(|s| !s.trim().is_empty())
                            .unwrap_or(ha_types::DEFAULT_GLOBAL_PROJECT_ID);
                        let summary_text = summary_rec
                            .get("summary")
                            .and_then(|v| v.as_str())
                            .unwrap_or(&snap.title);
                        self.record_checkpoint_to_stream_memory(
                            pid,
                            &tid,
                            "auto-evict",
                            &snap.title,
                            summary_text,
                        );
                    }
                    if self.remove_task_entry(&tid) {
                        evicted_count += 1;
                        evicted_in_pass += 1;
                        reclaimed_bytes = reclaimed_bytes.saturating_add(task_bytes);
                        current_bytes = current_bytes.saturating_sub(task_bytes);
                    }
                }
                if evicted_in_pass == 0 {
                    break;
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

    pub(crate) fn spawn_storage_retention_loop(self: &std::sync::Arc<Self>) {
        if tokio::runtime::Handle::try_current().is_err() {
            return;
        }
        let rt = std::sync::Arc::clone(self);
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_secs(60)).await;
            loop {
                let _ = rt.run_storage_retention_sweep();
                tokio::time::sleep(std::time::Duration::from_secs(3600)).await;
            }
        });
    }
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
            std::fs::copy(entry.path(), target)?;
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

        // Run sweep with 60KB cap: old done task is auto-archived -> written to memory -> evicted with summary; live task stays untouched!
        let res = rt.run_storage_retention_sweep_with_limits(60_000, 7);
        assert_eq!(res["ok"], true);
        assert!(res["archivedCount"].as_u64().unwrap() >= 1);
        assert!(res["evictedCount"].as_u64().unwrap() >= 1);

        assert!(rt.get_task("task-old-done").is_none(), "oldest terminal task must be evicted");
        assert!(!rt.store.task_dir("task-old-done").exists(), "evicted task dir must be removed");
        assert!(rt.get_task("task-live").is_some(), "live running task must NEVER be evicted");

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

        // Retention sweep even with tight 50KB cap MUST evict leaf-done, but MUST preserve parent-done and child-live
        let res = rt.run_storage_retention_sweep_with_limits(50_000, 7);
        assert_eq!(res["ok"], true);
        assert!(rt.get_task("task-leaf-done").is_none(), "unparented terminal leaf should be evicted");
        assert!(rt.get_task("task-child-live").is_some(), "live child must be preserved");
        assert!(rt.get_task("task-parent-done").is_some(), "parent with live child must NEVER be evicted");
        assert!(rt.store.task_dir("task-parent-done").exists());

        let _ = std::fs::remove_dir_all(&dir);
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

        let tid = "task-backup-day-1";
        let tdir = rt.store.task_dir(tid);
        std::fs::create_dir_all(&tdir).unwrap();
        let mut cm = BTreeMap::new();
        cm.insert("title".into(), Value::String("Backup target task".into()));
        cm.insert("directive".into(), Value::String("verify move-by-day backup".into()));
        let _ = rt.store.append(&rt.store.journal_path(tid), "task.created", cm);
        std::fs::write(tdir.join("trace.log"), vec![b'z'; 90_000]).unwrap();
        let mut snap = rt.store.rebuild_task_snapshot(tid).unwrap();
        snap.status = ha_types::TaskStatus::Succeeded;
        snap.updated_at = "2026-12-05T12:00:00Z".to_string();
        rt.write_state().tasks.insert(tid.to_string(), snap);

        let res = rt.run_storage_retention_sweep_with_limits(50_000, 7);
        assert_eq!(res["ok"], true);
        assert_eq!(res["backedUpCount"], 1);
        assert_eq!(res["backupRequiredWarning"], false);
        assert!(rt.get_task(tid).is_none(), "local entry released after backup");
        assert!(
            backup_dir.join("2026-12-05").join(tid).join("trace.log").exists(),
            "task files must be moved intact into YYYY-MM-DD/<taskId> backup directory"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
