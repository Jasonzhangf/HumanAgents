//! Tier-0 Operator `O04 sse_delta_sync_op`: Monotonic Sequence & Epoch Task Snapshot Store.

use ha_types::TaskSnapshot;
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SseMergeOutcome {
    Applied,
    DuplicateOrStaleSeq,
    StaleTaskEpoch,
}

/// Monotonic sequence & task snapshot store preventing out-of-order SSE replays from regressing UI state.
///
/// `last_applied_seq` tracks the SSE event stream cursor exclusively, while `last_tasks_version`
/// tracks HTTP snapshot/status `tasksVersion` watermarks so the two monotonic counters never collide.
#[derive(Debug, Default, Clone)]
pub struct SseDeltaStore {
    last_applied_seq: u64,
    last_tasks_version: u64,
    tasks: BTreeMap<String, TaskSnapshot>,
}

impl SseDeltaStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn tasks(&self) -> &BTreeMap<String, TaskSnapshot> {
        &self.tasks
    }

    pub fn get_task(&self, task_id: &str) -> Option<&TaskSnapshot> {
        self.tasks.get(task_id)
    }

    /// Resets the SSE stream sequence watermark (e.g. after a server restart or resync snapshot).
    pub fn reset_stream_cursor(&mut self) {
        self.last_applied_seq = 0;
    }

    /// Checks and advances the stream sequence watermark; rejects duplicate/replayed frames (`seq <= watermark`).
    pub fn admit_seq(&mut self, seq: Option<u64>) -> bool {
        if let Some(s) = seq {
            if s <= self.last_applied_seq {
                return false;
            }
            self.last_applied_seq = s;
        }
        true
    }

    /// Applies an authoritative `TaskSnapshot` update guarded by both stream `seq` and `(owner_epoch, turn_count)`.
    pub fn upsert_task_snapshot(
        &mut self,
        seq: Option<u64>,
        mut incoming: TaskSnapshot,
    ) -> SseMergeOutcome {
        if !self.admit_seq(seq) {
            return SseMergeOutcome::DuplicateOrStaleSeq;
        }
        if let Some(existing) = self.tasks.get(&incoming.task_id) {
            if incoming.owner_epoch < existing.owner_epoch
                || (incoming.owner_epoch == existing.owner_epoch
                    && incoming.turn_count < existing.turn_count)
            {
                return SseMergeOutcome::StaleTaskEpoch;
            }
            preserve_non_empty_plan_steps(existing, &mut incoming);
        }
        self.tasks.insert(incoming.task_id.clone(), incoming);
        SseMergeOutcome::Applied
    }

    /// Mutates a task's status and epoch/turn watermarks in-place without cloning `TaskSnapshot`.
    pub fn set_task_status_in_place(
        &mut self,
        task_id: &str,
        next_status: ha_types::TaskStatus,
    ) -> bool {
        let Some(task) = self.tasks.get_mut(task_id) else {
            return false;
        };
        task.owner_epoch = task.owner_epoch.saturating_add(1);
        task.turn_count = task.turn_count.saturating_add(1);
        task.status = next_status;
        true
    }

    /// Mutates a task's `archived` flag in-place so archived tasks vanish immediately from normal UI lists.
    pub fn set_task_archived_in_place(&mut self, task_id: &str, archived: bool) -> bool {
        let Some(task) = self.tasks.get_mut(task_id) else {
            return false;
        };
        task.owner_epoch = task.owner_epoch.saturating_add(1);
        task.turn_count = task.turn_count.saturating_add(1);
        task.archived = archived;
        if archived {
            task.pending_approval = None;
            task.pending_ask = None;
            task.waiting_question = None;
            if !task.status.is_terminal() {
                task.status = ha_types::TaskStatus::Succeeded;
            }
        }
        true
    }

    /// Updates a task's live execution plan checklist in-place from an SSE `task.updated` patch.
    pub fn update_task_plan_steps(
        &mut self,
        task_id: &str,
        steps: Vec<ha_types::PlanStep>,
    ) -> bool {
        let Some(task) = self.tasks.get_mut(task_id) else {
            return false;
        };
        task.plan_steps = steps;
        true
    }

    /// Clears pending human approval / ask / waiting question fields in-place once resolved by user action.
    pub fn clear_task_pending_decision_in_place(
        &mut self,
        task_id: &str,
        next_status: Option<ha_types::TaskStatus>,
    ) -> bool {
        let Some(task) = self.tasks.get_mut(task_id) else {
            return false;
        };
        task.owner_epoch = task.owner_epoch.saturating_add(1);
        task.turn_count = task.turn_count.saturating_add(1);
        task.pending_approval = None;
        task.pending_ask = None;
        task.waiting_question = None;
        if let Some(st) = next_status {
            task.status = st;
        }
        true
    }

    /// Replaces the entire task table from an authoritative backend snapshot.
    pub fn replace_all_tasks<I>(&mut self, tasks_version: Option<u64>, snapshots: I)
    where
        I: IntoIterator<Item = TaskSnapshot>,
    {
        if let Some(v) = tasks_version {
            if v > self.last_tasks_version {
                self.last_tasks_version = v;
            }
        }
        self.tasks.clear();
        for snap in snapshots {
            self.tasks.insert(snap.task_id.clone(), snap);
        }
    }

    /// Merges a possibly truncated task page (e.g. `/api/runtime/status?limit=150` when
    /// `tasksHasMore=true`) without wiping tasks absent from the page. Older waiting/approval
    /// tasks may fall outside the latest-N window and must stay visible until authoritative
    /// state or a terminal event updates them.
    pub fn merge_tasks<I>(&mut self, tasks_version: Option<u64>, snapshots: I)
    where
        I: IntoIterator<Item = TaskSnapshot>,
    {
        if let Some(v) = tasks_version {
            if v > self.last_tasks_version {
                self.last_tasks_version = v;
            }
        }
        for mut snap in snapshots {
            if let Some(existing) = self.tasks.get(&snap.task_id) {
                preserve_non_empty_plan_steps(existing, &mut snap);
            }
            self.tasks.insert(snap.task_id.clone(), snap);
        }
    }

    /// Reconciles the active task slice from `/api/state/snapshot` without wiping terminal history.
    /// Upserts all incoming active snapshots and evicts only stale non-terminal entries absent from the slice.
    pub fn reconcile_active_tasks<I>(&mut self, tasks_version: Option<u64>, active_snapshots: I)
    where
        I: IntoIterator<Item = TaskSnapshot>,
    {
        if let Some(v) = tasks_version {
            if v > self.last_tasks_version {
                self.last_tasks_version = v;
            }
        }
        let incoming: Vec<TaskSnapshot> = active_snapshots.into_iter().collect();
        let fresh_ids: std::collections::BTreeSet<String> =
            incoming.iter().map(|s| s.task_id.clone()).collect();
        for mut snap in incoming {
            if let Some(existing) = self.tasks.get(&snap.task_id) {
                preserve_non_empty_plan_steps(existing, &mut snap);
            }
            self.tasks.insert(snap.task_id.clone(), snap);
        }
        self.tasks
            .retain(|id, t| fresh_ids.contains(id) || t.archived || t.status.is_terminal());
    }
}

fn preserve_non_empty_plan_steps(existing: &TaskSnapshot, incoming: &mut TaskSnapshot) {
    if incoming.plan_steps.is_empty()
        && !existing.plan_steps.is_empty()
        && incoming.turn_count <= existing.turn_count
        && incoming.updated_at <= existing.updated_at
    {
        incoming.plan_steps = existing.plan_steps.clone();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reconcile_active_tasks_adds_subagents_evicts_stale_active_and_preserves_history() {
        let mut store = SseDeltaStore::new();
        let mk = |id: &str, status: &str| -> TaskSnapshot {
            serde_json::from_value(json!({
                "taskId": id,
                "title": id,
                "directive": "test",
                "ownerEpoch": 1,
                "status": status,
                "createdAt": "2026-12-23T00:00:00Z",
                "updatedAt": "2026-12-23T00:01:00Z"
            }))
            .unwrap()
        };
        store.replace_all_tasks(
            Some(10),
            [mk("hist-1", "succeeded"), mk("old-run", "running"), mk("lead-1", "running")],
        );
        store.reconcile_active_tasks(
            Some(11),
            [mk("lead-1", "waiting"), mk("worker-1", "running")],
        );
        assert!(store.get_task("hist-1").is_some(), "history task must be preserved");
        assert!(store.get_task("old-run").is_none(), "stale active task must be evicted");
        assert_eq!(store.get_task("lead-1").unwrap().status, ha_types::TaskStatus::Waiting);
        assert!(store.get_task("worker-1").is_some(), "new subagent must be inserted");
    }

    #[test]
    fn merge_tasks_keeps_waiting_approval_task_absent_from_truncated_page() {
        let mut store = SseDeltaStore::new();
        let mk = |id: &str, status: &str| -> TaskSnapshot {
            serde_json::from_value(json!({
                "taskId": id,
                "title": id,
                "directive": "test",
                "ownerEpoch": 1,
                "status": status,
                "createdAt": "2026-12-23T00:00:00Z",
                "updatedAt": "2026-12-23T00:01:00Z"
            }))
            .unwrap()
        };
        store.replace_all_tasks(Some(10), [mk("waiting-approval", "waiting"), mk("run-1", "running")]);
        store.merge_tasks(Some(11), [mk("run-1", "succeeded"), mk("run-2", "running")]);
        assert!(store.get_task("waiting-approval").is_some(), "older waiting task must survive a truncated runtime page");
        assert_eq!(store.get_task("run-1").unwrap().status, ha_types::TaskStatus::Succeeded);
        assert!(store.get_task("run-2").is_some());
    }

    #[test]
    fn sse_delta_store_rejects_duplicate_seq_and_stale_owner_epoch() {
        let mut store = SseDeltaStore::new();
        let snap_v2: TaskSnapshot = serde_json::from_value(json!({
            "taskId": "t-1",
            "title": "Wave UI-1",
            "directive": "build base ops",
            "ownerEpoch": 2,
            "status": "running",
            "turnCount": 3,
            "createdAt": "2026-12-19T00:00:00Z",
            "updatedAt": "2026-12-19T00:01:00Z"
        }))
        .unwrap();

        assert_eq!(
            store.upsert_task_snapshot(Some(10), snap_v2.clone()),
            SseMergeOutcome::Applied
        );
        assert_eq!(
            store.upsert_task_snapshot(Some(10), snap_v2),
            SseMergeOutcome::DuplicateOrStaleSeq
        );

        let stale_epoch: TaskSnapshot = serde_json::from_value(json!({
            "taskId": "t-1",
            "title": "Wave UI-1 old",
            "directive": "build base ops",
            "ownerEpoch": 1,
            "status": "queued",
            "turnCount": 1,
            "createdAt": "2026-12-19T00:00:00Z",
            "updatedAt": "2026-12-19T00:00:30Z"
        }))
        .unwrap();
        assert_eq!(
            store.upsert_task_snapshot(Some(11), stale_epoch),
            SseMergeOutcome::StaleTaskEpoch
        );
        assert_eq!(store.get_task("t-1").unwrap().owner_epoch, 2);
    }

    #[test]
    fn preserve_non_empty_plan_steps_prevents_stale_empty_poll_flicker() {
        let mut store = SseDeltaStore::new();
        let mut with_plan: TaskSnapshot = serde_json::from_value(json!({
            "taskId": "t-plan",
            "title": "Plan",
            "directive": "run",
            "ownerEpoch": 2,
            "status": "running",
            "turnCount": 5,
            "createdAt": "2026-12-27T00:00:00Z",
            "updatedAt": "2026-12-27T00:02:00Z"
        }))
        .unwrap();
        with_plan.plan_steps = vec![ha_types::PlanStep {
            id: "s1".into(),
            title: "步骤一".into(),
            status: ha_types::PlanStepStatus::InProgress,
            previous_title: None,
        }];
        assert_eq!(
            store.upsert_task_snapshot(Some(1), with_plan),
            SseMergeOutcome::Applied
        );

        let stale_empty: TaskSnapshot = serde_json::from_value(json!({
            "taskId": "t-plan",
            "title": "Plan",
            "directive": "run",
            "ownerEpoch": 2,
            "status": "running",
            "turnCount": 5,
            "createdAt": "2026-12-27T00:00:00Z",
            "updatedAt": "2026-12-27T00:01:00Z"
        }))
        .unwrap();
        store.merge_tasks(Some(2), [stale_empty.clone()]);
        assert_eq!(store.get_task("t-plan").unwrap().plan_steps.len(), 1);
        store.reconcile_active_tasks(Some(3), [stale_empty]);
        assert_eq!(store.get_task("t-plan").unwrap().plan_steps.len(), 1);
    }

    #[test]
    fn tasks_version_and_reset_stream_cursor_do_not_block_sse_seq() {
        let mut store = SseDeltaStore::new();
        let mk = |id: &str| -> TaskSnapshot {
            serde_json::from_value(json!({
                "taskId": id,
                "title": id,
                "directive": "test",
                "ownerEpoch": 1,
                "status": "running",
                "createdAt": "2026-12-25T00:00:00Z",
                "updatedAt": "2026-12-25T00:01:00Z"
            }))
            .unwrap()
        };
        store.reconcile_active_tasks(Some(5000), [mk("t-active")]);
        store.merge_tasks(Some(5001), [mk("t-page")]);
        assert!(store.admit_seq(Some(10)), "HTTP tasksVersion must not poison SSE seq watermark");

        assert!(store.admit_seq(Some(10_000)));
        assert!(!store.admit_seq(Some(1)), "stale seq rejected before reset");
        store.reset_stream_cursor();
        assert!(store.admit_seq(Some(1)), "low seq admitted after reset_stream_cursor");
        assert!(store.admit_seq(Some(2)));
    }
}
