//! The single task-state write entry.
//!
//! Every mutation of a task snapshot or of the derived run indexes (`active`, `queue`,
//! `pending_requeue`, `abort_txs`, `done_notifies`) goes through
//! [`KernelRuntime::commit_task_state_and_broadcast`].
//!
//! # Ordering that makes the commit atomic in effect
//!
//! 1. **Journal first.** The event is appended under the task's commit mutex. If the append fails,
//!    memory is untouched and the error is returned — no in-memory state may claim a fact the
//!    Journal does not hold.
//! 2. **Project from the Journal.** The snapshot is rebuilt by `ha-store`, never taken from the
//!    caller, so the projection cannot drift from the truth source.
//! 3. **Reconcile under the state lock.** Snapshot install and derived-index清算 happen in one
//!    critical section.
//! 4. **One SSE exit.** The notification is broadcast after the state lock drops, so a slow
//!    subscriber cannot block state readers. Losing a receiver is not a commit failure.
//! 5. **Channels after the lock.** Detached abort channels and completion notifies are fired last.
//!
//! The state lock is never held across Journal I/O: the append happens before the lock is taken,
//! so a slow disk blocks only commits of the same task, never readers of any task.

use super::fields::CommitEffect;
use super::CommitReport;
use crate::KernelRuntime;
use ha_types::{KernelError, TaskSnapshot};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::Arc;
use tokio::sync::{watch, Notify};

impl KernelRuntime {
    /// THE single task-state write entry.
    ///
    /// `event` describes the Journal record, `effect` the derived-index reconciliation that record
    /// implies, and `sse` the notification broadcast once the commit holds. Returns the snapshot
    /// exactly as the Journal now projects it.
    pub(crate) fn commit_task_state_and_broadcast(
        &self,
        task_id: &str,
        event: TaskEvent,
        effect: CommitEffect,
    ) -> Result<TaskSnapshot, KernelError> {
        let lock = self.task_commits.for_task(task_id);
        let _serial = lock.lock().unwrap_or_else(|e| e.into_inner());

        // 1. Journal is the truth source: persist first, fail closed.
        self.store
            .append(&self.store.journal_path(task_id), event.kind, event.data)?;

        // 2. Project exactly what the Journal now holds; never trust a caller-supplied snapshot.
        let rebuilt = self
            .store
            .rebuild_task_snapshot(task_id)
            .ok_or_else(|| KernelError::UnknownTask(task_id.to_string()))?;

        // 3. Install the snapshot and reconcile the derived run indexes in one critical section.
        let report = {
            let mut st = self.write_task_state();
            let fields = &mut st.task_state;
            fields.apply(task_id, rebuilt.clone(), effect)
        };

        // 4. One notification exit; a dropped receiver is not a commit failure.
        self.broadcast_update(event.sse_kind, event.sse_payload);

        // 5. Detached channels fire outside the state lock.
        report.signal();
        Ok(rebuilt)
    }

    /// Report a task-state commit failure that a background path cannot return to a caller.
    ///
    /// Such a failure means the Journal holds a fact the in-memory projection does not: the creator
    /// may never learn the turn finished, or a closed task may still sit in the run queue. The error
    /// is published on the existing anomaly channel (`task.state_anomaly`, consumed by the watchdog
    /// repair loop and fanned out to holder and creator) with the real cause, instead of being
    /// folded into a success result.
    pub(crate) fn report_task_state_commit_failure(
        &self,
        task_id: &str,
        reason: &str,
        err: &KernelError,
    ) {
        eprintln!("[task_state] {reason} for {task_id}: {err}");
        self.broadcast_update(
            "task.state_anomaly",
            json!({
                "taskId": task_id,
                "reason": reason,
                "error": err.to_string(),
            }),
        );
    }

    /// Install an already-persisted snapshot at startup. Hydration, not a transition: it touches no
    /// run index and broadcasts nothing.
    pub(crate) fn hydrate_task_state(&self, task_id: &str, snapshot: TaskSnapshot) {
        let mut st = self.write_task_state();
        let fields = &mut st.task_state;
        fields.hydrate(task_id, snapshot);
    }

    /// Evict a task from memory together with every run-index artefact. Returns the detached
    /// channels and the removed snapshot; callers reclaim storage after `signal()`.
    pub(crate) fn evict_task_state(&self, task_id: &str) -> CommitReport {
        let mut st = self.write_task_state();
        let fields = &mut st.task_state;
        fields.evict(task_id)
    }

    /// Detach a task from its run slot without touching its snapshot. Used when a stop, rejection or
    /// finish must release the executor while the Journal state comes from its own commit.
    pub(crate) fn release_run_slot(&self, task_id: &str) -> CommitReport {
        let mut st = self.write_task_state();
        let fields = &mut st.task_state;
        let report = fields.release(task_id);
        drop(st);
        report
    }

    /// The committed snapshot of one task, read under the state lock.
    pub(crate) fn committed_snapshot(&self, task_id: &str) -> Option<TaskSnapshot> {
        self.read_state().snapshot(task_id).cloned()
    }

    /// Detach a task's abort channel so the caller can fire it outside the state lock. The run slot
    /// itself stays: a watchdog abort must not silently free the executor before its stop lands.
    pub(crate) fn detach_abort_channel(&self, task_id: &str) -> Option<watch::Sender<bool>> {
        let mut st = self.write_task_state();
        let fields = &mut st.task_state;
        fields.detach_abort(task_id)
    }

    /// Record a deferred requeue intent for a task that still owns its run slot, so its completion
    /// re-arms the follow-up scheduling instead of dropping it.
    pub(crate) fn defer_requeue(&self, task_id: &str) {
        let mut st = self.write_task_state();
        let fields = &mut st.task_state;
        fields.defer_requeue(task_id);
    }

    /// Drop every queued and deferred-requeue entry (global emergency brake).
    pub(crate) fn clear_run_queue(&self) {
        let mut st = self.write_task_state();
        let fields = &mut st.task_state;
        fields.clear_queue();
    }

    /// Select and claim from one consistent state while holding the sole task-state write lock.
    /// `select` only reads its arguments; it must not re-enter the runtime or perform I/O.
    pub(crate) fn claim_next_queued<T>(
        &self,
        select: impl FnOnce(
            &HashMap<String, TaskSnapshot>,
            &HashSet<String>,
            &VecDeque<String>,
        ) -> (Option<usize>, T),
    ) -> (Option<(String, watch::Receiver<bool>, Arc<Notify>)>, T) {
        let mut st = self.write_task_state();
        let fields = &mut st.task_state;
        let (index, result) = select(fields.tasks(), fields.active(), fields.queue());
        let claim = index.and_then(|index| {
            let (abort_tx, abort_rx) = watch::channel(false);
            let done = Arc::new(Notify::new());
            fields.reserve(index, abort_tx, Arc::clone(&done))
                .map(|tid| (tid, abort_rx, done))
        });
        (claim, result)
    }

    /// Request cancellation without advertising a free run slot before the executor exits.
    pub(crate) fn begin_stop_task(
        &self,
        task_id: &str,
    ) -> (Option<watch::Sender<bool>>, Option<tokio::sync::futures::OwnedNotified>) {
        self.write_task_state().task_state.begin_stop(task_id)
    }

    /// Release only the matching executor claim; a stale guard cannot release a newer run.
    pub(crate) fn release_task_claim(&self, task_id: &str, done: &Arc<Notify>) -> CommitReport {
        self.write_task_state().task_state.release_claim(task_id, done)
    }
}

/// A prepared Journal record plus the notification it implies.
pub(crate) struct TaskEvent {
    kind: &'static str,
    data: BTreeMap<String, Value>,
    sse_kind: &'static str,
    sse_payload: Value,
}

impl TaskEvent {
    pub(crate) fn new(kind: &'static str) -> Self {
        Self {
            kind,
            data: BTreeMap::new(),
            sse_kind: kind,
            sse_payload: Value::Null,
        }
    }

    pub(crate) fn data(mut self, data: BTreeMap<String, Value>) -> Self {
        self.data = data;
        self
    }

    pub(crate) fn sse(mut self, kind: &'static str, payload: Value) -> Self {
        self.sse_kind = kind;
        self.sse_payload = payload;
        self
    }
}

#[cfg(test)]
impl KernelRuntime {
    /// Test-only: mark a task as holding its run slot, as if a turn were executing.
    /// Goes through the same private field owner as the scheduler claim path.
    pub(crate) fn claim_active_for_test(&self, task_id: &str) {
        let mut st = self.write_task_state();
        let fields = &mut st.task_state;
        fields.claim_active(task_id);
    }

    /// Test-only: release a task's run slot, as if its turn finished.
    pub(crate) fn release_active_for_test(&self, task_id: &str) {
        let mut st = self.write_task_state();
        let fields = &mut st.task_state;
        fields.release(task_id);
    }
}
