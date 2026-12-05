use crate::KernelRuntime;
use serde_json::json;
use std::collections::{BTreeMap, HashSet};

impl KernelRuntime {
    pub fn remove_task_entry(&self, task_id: &str) -> bool {
        let (existed, abort_tx) = {
            let mut st = self.write_state();
            if st.queued_set.remove(task_id) {
                st.queue.retain(|id| id != task_id);
            }
            let abort_tx = st.active_runs.get(task_id).map(|r| r.abort_tx.clone());
            let existed = st.tasks.remove(task_id).is_some();
            (existed, abort_tx)
        };
        if let Some(tx) = abort_tx {
            let _ = tx.send(true);
        }
        self.store.invalidate_file_cache(&self.store.journal_path(task_id));
        self.store.invalidate_file_cache(&self.store.trace_path(task_id));
        let _ = std::fs::remove_dir_all(self.store.task_dir(task_id));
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
        let _ = self.append_and_apply(task_id, kind, BTreeMap::new())?;
        if archived {
            // Slim archived task snapshot in RAM; full data remains persisted in journal.jsonl.
            if let Some(snap) = self.write_state().tasks.get_mut(task_id) {
                snap.images.clear();
                if snap.output.chars().count() > 512 {
                    snap.output = snap.output.chars().take(512).collect();
                }
            }
        } else if let Some(rebuilt) = self.store.rebuild_task_snapshot(task_id) {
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

        let mut merged: Vec<ha_types::PlanStep> =
            Vec::with_capacity(incoming.len() + prev_steps.len());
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
            merged.push(step);
        }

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

        let mut data = BTreeMap::new();
        if let Ok(v) = serde_json::to_value(&merged) {
            data.insert("steps".into(), v);
        }
        let _ = self.append_and_apply(task_id, "task.plan_updated", data)?;
        self.broadcast_update(
            "task.updated",
            json!({ "taskId": task_id, "planUpdated": true }),
        );
        Ok(self.get_task(task_id).unwrap())
    }
}
