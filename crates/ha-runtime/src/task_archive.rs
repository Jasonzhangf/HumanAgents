use crate::{KernelRuntime, ProjectedTask};
use ha_types::KernelError;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};

impl KernelRuntime {
    pub fn remove_task_entry(&self, task_id: &str) -> bool {
        let (existed, abort_tx) = {
            let mut st = self.write_state();
            st.queue.retain(|id| id != task_id);
            st.active.remove(task_id);
            let abort_tx = st.abort_txs.remove(task_id);
            let existed = st.tasks.remove(task_id).is_some();
            (existed, abort_tx)
        };
        if let Some(tx) = abort_tx {
            let _ = tx.send(true);
        }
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
        let trace = self.store.replay(&self.store.trace_path(task_id));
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
}
