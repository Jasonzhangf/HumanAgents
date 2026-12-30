//! Tier-0 Operator `O04 sse_delta_sync_op`: Monotonic Sequence & Epoch Task Snapshot Store.

use ha_types::TaskSnapshot;
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SseMergeOutcome {
    Applied,
    DuplicateOrStaleSeq,
    StaleTaskEpoch,
    StaleTasksVersion,
}

/// Client-side optimistic overlay for a task. It never mutates the authoritative
/// `owner_epoch` / `turn_count` watermarks of the cached `TaskSnapshot`; the overlay is
/// dissolved automatically once an authoritative snapshot with `tasksVersion >= base_version`
/// (or an SSE frame carrying the task) arrives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OptimisticTaskOverlay {
    pub status: Option<ha_types::TaskStatus>,
    pub cleared_pending_decision: bool,
    pub base_tasks_version: u64,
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
    optimistic_overlays: BTreeMap<String, OptimisticTaskOverlay>,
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

    pub fn last_tasks_version(&self) -> u64 {
        self.last_tasks_version
    }

    /// Resets the SSE stream sequence watermark (e.g. after a server restart or resync snapshot).
    pub fn reset_stream_cursor(&mut self) {
        self.last_applied_seq = 0;
    }

    /// Resets both SSE sequence and HTTP `tasksVersion` watermarks after a daemon restart
    /// or full live-state reconnect so lower post-restart `tasksVersion` snapshots are accepted.
    pub fn reset_for_reconnect(&mut self) {
        self.last_applied_seq = 0;
        self.last_tasks_version = 0;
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

    /// Applies an authoritative `TaskSnapshot` update guarded by stream `seq`, `tasksVersion`
    /// and `(owner_epoch, turn_count)`.
    pub fn upsert_task_snapshot(
        &mut self,
        seq: Option<u64>,
        mut incoming: TaskSnapshot,
    ) -> SseMergeOutcome {
        if !self.admit_seq(seq) {
            return SseMergeOutcome::DuplicateOrStaleSeq;
        }
        self.upsert_authoritative_task(None, &mut incoming)
    }

    /// Applies an authoritative snapshot carried inline by an SSE frame, guarded by both the
    /// stream `seq` and the frame's `tasksVersion` watermark.
    pub fn upsert_task_snapshot_versioned(
        &mut self,
        seq: Option<u64>,
        tasks_version: Option<u64>,
        mut incoming: TaskSnapshot,
    ) -> SseMergeOutcome {
        if !self.admit_seq(seq) {
            return SseMergeOutcome::DuplicateOrStaleSeq;
        }
        self.upsert_authoritative_task(tasks_version, &mut incoming)
    }

    fn upsert_authoritative_task(
        &mut self,
        tasks_version: Option<u64>,
        incoming: &mut TaskSnapshot,
    ) -> SseMergeOutcome {
        if let Some(v) = tasks_version {
            if v < self.last_tasks_version {
                return SseMergeOutcome::StaleTasksVersion;
            }
        }
        if let Some(existing) = self.tasks.get(&incoming.task_id) {
            if is_stale_task_snapshot(existing, incoming) {
                return SseMergeOutcome::StaleTaskEpoch;
            }
            preserve_non_empty_plan_steps(existing, incoming);
        }
        if let Some(v) = tasks_version {
            if v > self.last_tasks_version {
                self.last_tasks_version = v;
            }
        }
        let id = incoming.task_id.clone();
        self.tasks.insert(id.clone(), incoming.clone());
        self.reconcile_optimistic_overlay(&id, tasks_version);
        SseMergeOutcome::Applied
    }

    /// Records a local optimistic overlay without touching the authoritative `owner_epoch` / `turn_count`.
    fn record_optimistic_overlay(&mut self, task_id: &str, update: impl FnOnce(&mut OptimisticTaskOverlay)) {
        let base_tasks_version = self.last_tasks_version;
        let overlay = self
            .optimistic_overlays
            .entry(task_id.to_string())
            .or_insert(OptimisticTaskOverlay {
                status: None,
                cleared_pending_decision: false,
                base_tasks_version,
            });
        overlay.base_tasks_version = overlay.base_tasks_version.max(base_tasks_version);
        update(overlay);
    }

    fn overlay_is_dissolved(&self, task_id: &str, incoming_version: Option<u64>) -> bool {
        let Some(overlay) = self.optimistic_overlays.get(task_id) else {
            return false;
        };
        match incoming_version {
            Some(v) => v >= overlay.base_tasks_version,
            // An authoritative SSE frame carrying the task (no version field) always wins.
            None => true,
        }
    }

    fn reconcile_optimistic_overlay(&mut self, task_id: &str, incoming_version: Option<u64>) {
        if self.overlay_is_dissolved(task_id, incoming_version) {
            self.optimistic_overlays.remove(task_id);
            return;
        }
        let Some(overlay) = self.optimistic_overlays.get(task_id).cloned() else {
            return;
        };
        if let Some(task) = self.tasks.get_mut(task_id) {
            apply_optimistic_overlay(task, &overlay);
        }
    }

    pub fn optimistic_overlay(&self, task_id: &str) -> Option<&OptimisticTaskOverlay> {
        self.optimistic_overlays.get(task_id)
    }

    /// Mutates a task's optimistic status in-place without mutating authoritative
    /// `owner_epoch` / `turn_count` (those only advance on real ownership/turn transitions).
    /// The optimistic status lives in a separate overlay dissolved by the next authoritative snapshot.
    pub fn set_task_status_in_place(
        &mut self,
        task_id: &str,
        next_status: ha_types::TaskStatus,
    ) -> bool {
        let Some(task) = self.tasks.get_mut(task_id) else {
            return false;
        };
        task.status = next_status;
        self.record_optimistic_overlay(task_id, |o| o.status = Some(next_status));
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
    /// Like the status path, this only records an optimistic overlay and never bumps `owner_epoch`.
    pub fn clear_task_pending_decision_in_place(
        &mut self,
        task_id: &str,
        next_status: Option<ha_types::TaskStatus>,
    ) -> bool {
        let Some(task) = self.tasks.get_mut(task_id) else {
            return false;
        };
        task.pending_approval = None;
        task.pending_ask = None;
        task.waiting_question = None;
        if let Some(st) = next_status {
            task.status = st;
        }
        self.record_optimistic_overlay(task_id, |o| {
            o.cleared_pending_decision = true;
            if next_status.is_some() {
                o.status = next_status;
            }
        });
        true
    }

    fn admit_tasks_version(&mut self, tasks_version: Option<u64>) -> bool {
        match tasks_version {
            Some(v) if v < self.last_tasks_version => false,
            Some(v) => {
                if v > self.last_tasks_version {
                    self.last_tasks_version = v;
                }
                true
            }
            None => true,
        }
    }

    /// Replaces the entire task table from an authoritative backend snapshot.
    /// A snapshot carrying an older `tasksVersion` than the watermark is rejected as stale.
    pub fn replace_all_tasks<I>(&mut self, tasks_version: Option<u64>, snapshots: I) -> SseMergeOutcome
    where
        I: IntoIterator<Item = TaskSnapshot>,
    {
        if !self.admit_tasks_version(tasks_version) {
            return SseMergeOutcome::StaleTasksVersion;
        }
        let prev_tasks = std::mem::take(&mut self.tasks);
        for mut snap in snapshots {
            if let Some(existing) = prev_tasks.get(&snap.task_id) {
                if is_stale_task_snapshot(existing, &snap) {
                    snap = existing.clone();
                } else {
                    preserve_non_empty_plan_steps(existing, &mut snap);
                }
            }
            let id = snap.task_id.clone();
            self.reconcile_optimistic_overlay(&id, tasks_version);
            if let Some(overlay) = self.optimistic_overlays.get(&id) {
                apply_optimistic_overlay(&mut snap, overlay);
            }
            self.tasks.insert(id, snap);
        }
        SseMergeOutcome::Applied
    }

    /// Merges a possibly truncated task page (e.g. `/api/runtime/status?limit=150` when
    /// `tasksHasMore=true`) without wiping tasks absent from the page. Older waiting/approval
    /// tasks may fall outside the latest-N window and must stay visible until authoritative
    /// state or a terminal event updates them.
    pub fn merge_tasks<I>(&mut self, tasks_version: Option<u64>, snapshots: I) -> SseMergeOutcome
    where
        I: IntoIterator<Item = TaskSnapshot>,
    {
        if !self.admit_tasks_version(tasks_version) {
            return SseMergeOutcome::StaleTasksVersion;
        }
        for mut snap in snapshots {
            if let Some(existing) = self.tasks.get(&snap.task_id) {
                if is_stale_task_snapshot(existing, &snap) {
                    continue;
                }
                preserve_non_empty_plan_steps(existing, &mut snap);
            }
            let id = snap.task_id.clone();
            self.reconcile_optimistic_overlay(&id, tasks_version);
            if let Some(overlay) = self.optimistic_overlays.get(&id) {
                apply_optimistic_overlay(&mut snap, overlay);
            }
            self.tasks.insert(id, snap);
        }
        SseMergeOutcome::Applied
    }

    /// Reconciles the active task slice from `/api/state/snapshot` without wiping terminal history.
    /// Upserts all incoming active snapshots and evicts only stale non-terminal entries absent from the slice.
    pub fn reconcile_active_tasks<I>(&mut self, tasks_version: Option<u64>, active_snapshots: I) -> SseMergeOutcome
    where
        I: IntoIterator<Item = TaskSnapshot>,
    {
        if !self.admit_tasks_version(tasks_version) {
            return SseMergeOutcome::StaleTasksVersion;
        }
        let incoming: Vec<TaskSnapshot> = active_snapshots.into_iter().collect();
        let fresh_ids: std::collections::BTreeSet<String> =
            incoming.iter().map(|s| s.task_id.clone()).collect();
        for mut snap in incoming {
            if let Some(existing) = self.tasks.get(&snap.task_id) {
                if is_stale_task_snapshot(existing, &snap) {
                    continue;
                }
                preserve_non_empty_plan_steps(existing, &mut snap);
            }
            let id = snap.task_id.clone();
            self.reconcile_optimistic_overlay(&id, tasks_version);
            if let Some(overlay) = self.optimistic_overlays.get(&id) {
                apply_optimistic_overlay(&mut snap, overlay);
            }
            self.tasks.insert(id, snap);
        }
        self.tasks
            .retain(|id, t| fresh_ids.contains(id) || t.archived || t.status.is_terminal());
        SseMergeOutcome::Applied
    }
}

fn apply_optimistic_overlay(task: &mut TaskSnapshot, overlay: &OptimisticTaskOverlay) {
    if overlay.cleared_pending_decision {
        task.pending_approval = None;
        task.pending_ask = None;
        task.waiting_question = None;
    }
    if let Some(st) = overlay.status {
        task.status = st;
    }
}

fn active_plan_step_count(steps: &[ha_types::PlanStep]) -> usize {
    steps
        .iter()
        .filter(|s| s.status != ha_types::PlanStepStatus::Removed)
        .count()
}

fn is_stale_task_snapshot(existing: &TaskSnapshot, incoming: &TaskSnapshot) -> bool {
    incoming.owner_epoch < existing.owner_epoch
        || (incoming.owner_epoch == existing.owner_epoch
            && (incoming.turn_count < existing.turn_count
                || (incoming.turn_count == existing.turn_count
                    && !incoming.updated_at.is_empty()
                    && !existing.updated_at.is_empty()
                    && incoming.updated_at < existing.updated_at)))
}

fn preserve_non_empty_plan_steps(existing: &TaskSnapshot, incoming: &mut TaskSnapshot) {
    let existing_active = active_plan_step_count(&existing.plan_steps);
    let incoming_active = active_plan_step_count(&incoming.plan_steps);
    let not_newer = incoming.owner_epoch <= existing.owner_epoch
        && incoming.turn_count <= existing.turn_count
        && (incoming.updated_at.is_empty()
            || existing.updated_at.is_empty()
            || incoming.updated_at <= existing.updated_at);
    if existing_active > 0 && incoming_active < existing_active && not_newer {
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

    #[test]
    fn optimistic_status_update_never_bumps_owner_epoch_or_self_locks_authoritative_snapshot() {
        let mut store = SseDeltaStore::new();
        let mk = |status: &str| -> TaskSnapshot {
            serde_json::from_value(json!({
                "taskId": "t-opt",
                "title": "t",
                "directive": "test",
                "ownerEpoch": 1,
                "turnCount": 2,
                "status": status,
                "createdAt": "2026-12-25T00:00:00Z",
                "updatedAt": "2026-12-25T00:01:00Z"
            }))
            .unwrap()
        };
        store.replace_all_tasks(Some(10), [mk("waiting")]);
        assert!(store.set_task_status_in_place("t-opt", ha_types::TaskStatus::Running));
        assert_eq!(store.get_task("t-opt").unwrap().owner_epoch, 1, "optimistic write must not forge owner_epoch");
        assert_eq!(store.get_task("t-opt").unwrap().turn_count, 2, "optimistic write must not forge turn_count");
        assert_eq!(store.get_task("t-opt").unwrap().status, ha_types::TaskStatus::Running, "optimistic status stays visible via overlay");

        // Authoritative background snapshot with the real epoch must still be admitted.
        let real_running = mk("running");
        assert_eq!(
            store.upsert_task_snapshot_versioned(Some(1), Some(11), real_running),
            SseMergeOutcome::Applied
        );
        assert_eq!(store.get_task("t-opt").unwrap().status, ha_types::TaskStatus::Running);
        assert!(store.optimistic_overlay("t-opt").is_none(), "overlay dissolves on newer authoritative snapshot");
    }

    #[test]
    fn stale_http_snapshot_version_is_rejected_instead_of_rolling_back_newer_state() {
        let mut store = SseDeltaStore::new();
        let mk = |status: &str| -> TaskSnapshot {
            serde_json::from_value(json!({
                "taskId": "t-ver",
                "title": "t",
                "directive": "test",
                "ownerEpoch": 1,
                "status": status,
                "createdAt": "2026-12-25T00:00:00Z",
                "updatedAt": "2026-12-25T00:01:00Z"
            }))
            .unwrap()
        };
        store.merge_tasks(Some(100), [mk("running")]);
        assert_eq!(
            store.replace_all_tasks(Some(99), [mk("queued")]),
            SseMergeOutcome::StaleTasksVersion
        );
        assert_eq!(store.get_task("t-ver").unwrap().status, ha_types::TaskStatus::Running);
        assert_eq!(
            store.merge_tasks(Some(99), [mk("queued")]),
            SseMergeOutcome::StaleTasksVersion
        );
        assert_eq!(
            store.reconcile_active_tasks(Some(98), [mk("queued")]),
            SseMergeOutcome::StaleTasksVersion
        );
        assert_eq!(store.get_task("t-ver").unwrap().status, ha_types::TaskStatus::Running);
    }

    #[test]
    fn mid_turn_stale_and_truncated_plan_snapshots_do_not_oscillate_rows() {
        let mut store = SseDeltaStore::new();
        let mk_plan = |updated_at: &str, count: usize| -> TaskSnapshot {
            let steps: Vec<_> = (1..=count)
                .map(|i| json!({ "id": format!("s{i}"), "title": format!("步骤{i}"), "status": "pending" }))
                .collect();
            serde_json::from_value(json!({
                "taskId": "t-jitter",
                "title": "Jitter",
                "directive": "run",
                "ownerEpoch": 3,
                "status": "running",
                "turnCount": 7,
                "createdAt": "2026-12-29T00:00:00Z",
                "updatedAt": updated_at,
                "planSteps": steps
            }))
            .unwrap()
        };

        let fresh_3 = mk_plan("2026-12-29T01:00:05Z", 3);
        assert_eq!(
            store.upsert_task_snapshot(Some(10), fresh_3),
            SseMergeOutcome::Applied
        );

        let stale_2 = mk_plan("2026-12-29T01:00:02Z", 2);
        assert_eq!(
            store.upsert_task_snapshot(Some(11), stale_2.clone()),
            SseMergeOutcome::StaleTaskEpoch
        );
        assert_eq!(active_plan_step_count(&store.get_task("t-jitter").unwrap().plan_steps), 3);

        store.merge_tasks(Some(50), [stale_2.clone()]);
        assert_eq!(active_plan_step_count(&store.get_task("t-jitter").unwrap().plan_steps), 3);

        store.reconcile_active_tasks(Some(51), [stale_2.clone()]);
        assert_eq!(active_plan_step_count(&store.get_task("t-jitter").unwrap().plan_steps), 3);

        store.replace_all_tasks(Some(52), [stale_2]);
        assert_eq!(active_plan_step_count(&store.get_task("t-jitter").unwrap().plan_steps), 3);

        let same_ts_truncated_2 = mk_plan("2026-12-29T01:00:05Z", 2);
        store.merge_tasks(Some(53), [same_ts_truncated_2.clone()]);
        assert_eq!(active_plan_step_count(&store.get_task("t-jitter").unwrap().plan_steps), 3);

        store.replace_all_tasks(Some(54), [same_ts_truncated_2]);
        assert_eq!(active_plan_step_count(&store.get_task("t-jitter").unwrap().plan_steps), 3);
    }
}
