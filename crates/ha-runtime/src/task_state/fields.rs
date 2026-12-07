//! The private task-state fields. This module has no descendants, so the fields below are not
//! reachable from any other module in `ha-runtime`.

use ha_types::TaskSnapshot;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use tokio::sync::{watch, Notify};

#[derive(Default)]
pub(crate) struct TaskStateFields {
    pub(super) tasks: HashMap<String, TaskSnapshot>,
    pub(super) active: HashSet<String>,
    pub(super) queue: VecDeque<String>,
    pub(super) pending_requeue: HashSet<String>,
    pub(super) abort_txs: HashMap<String, watch::Sender<bool>>,
    pub(super) done_notifies: HashMap<String, Arc<Notify>>,
}

/// The projection change that a committed task event implies for the run indexes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum QueuePolicy {
    /// Leave the run queue untouched.
    Keep,
    /// Ensure the task is queued exactly once.
    Enqueue,
    /// Ensure the task is not queued.
    Dequeue,
}

/// The full in-memory consequence of one committed Journal event.
#[derive(Clone, Copy, Debug)]
pub(crate) struct CommitEffect {
    pub(crate) queue: QueuePolicy,
    /// The task left its run slot for good (closed / stopped / released / evicted).
    pub(crate) release_run_slot: bool,
    /// The task parked while still owning its run slot (approval wait, blocked, deferred).
    pub(crate) defer_requeue: bool,
}

impl CommitEffect {
    pub(crate) const fn keep() -> Self {
        Self {
            queue: QueuePolicy::Keep,
            release_run_slot: false,
            defer_requeue: false,
        }
    }

    pub(crate) const fn enqueue() -> Self {
        Self {
            queue: QueuePolicy::Enqueue,
            release_run_slot: false,
            defer_requeue: false,
        }
    }

    pub(crate) const fn dequeue() -> Self {
        Self {
            queue: QueuePolicy::Dequeue,
            release_run_slot: false,
            defer_requeue: false,
        }
    }

    pub(crate) const fn terminate() -> Self {
        Self {
            queue: QueuePolicy::Dequeue,
            release_run_slot: true,
            defer_requeue: false,
        }
    }

    pub(crate) const fn defer() -> Self {
        Self {
            queue: QueuePolicy::Dequeue,
            release_run_slot: false,
            defer_requeue: true,
        }
    }
}

impl TaskStateFields {
    /// Install a snapshot rebuilt from the Journal and reconcile the run indexes.
    pub(super) fn apply(&mut self, task_id: &str, snapshot: TaskSnapshot, effect: CommitEffect) -> CommitReport {
        let mut report = CommitReport::default();
        self.tasks.insert(task_id.to_string(), snapshot);
        match effect.queue {
            QueuePolicy::Keep => {}
            QueuePolicy::Enqueue => {
                if !self.active.contains(task_id) && !self.queue.iter().any(|id| id == task_id) {
                    self.queue.push_back(task_id.to_string());
                }
            }
            QueuePolicy::Dequeue => self.queue.retain(|id| id != task_id),
        }
        if effect.defer_requeue {
            if self.active.contains(task_id) {
                self.pending_requeue.insert(task_id.to_string());
                report.deferred = true;
            }
        }
        if effect.release_run_slot {
            report.was_active = self.active.remove(task_id);
            report.abort_tx = self.abort_txs.remove(task_id);
            report.done_notify = self.done_notifies.remove(task_id);
            self.pending_requeue.remove(task_id);
        }
        report
    }

    /// Install a snapshot without touching the run indexes (startup hydration).
    pub(super) fn hydrate(&mut self, task_id: &str, snapshot: TaskSnapshot) {
        self.tasks.insert(task_id.to_string(), snapshot);
    }

    /// Detach every run-slot artefact for a task, keeping its snapshot. A previously deferred
    /// requeue intent is consumed and, when the task may still run, re-armed as a queue entry in the
    /// same critical section — so a completion never loses its follow-up scheduling.
    pub(super) fn release(&mut self, task_id: &str) -> CommitReport {
        let abort_tx = self.abort_txs.remove(task_id);
        let done_notify = self.done_notifies.remove(task_id);
        let was_active = self.active.remove(task_id);
        let had_deferred = self.pending_requeue.remove(task_id);
        let mut report = CommitReport {
            was_active,
            abort_tx,
            done_notify,
            deferred: had_deferred,
            requeued: false,
            snapshot: None,
        };
        if had_deferred {
            // A parked task (approval wait / blocked) keeps its intent but must not be re-armed:
            // only the resolver re-queues it. Re-arming here resurrected parked work as a duplicate
            // run the moment its executor unwound.
            let rearmed = self
                .tasks
                .get(task_id)
                .map(|snap| {
                    !snap.archived
                        && snap.stage != Some(ha_types::TaskStage::Closed)
                        && !snap.status.is_terminal()
                        && snap.pending_approval.is_none()
                        && !matches!(
                            snap.status,
                            ha_types::TaskStatus::Blocked | ha_types::TaskStatus::Waiting
                        )
                })
                .unwrap_or(false);
            if rearmed && !self.queue.iter().any(|id| id == task_id) {
                self.queue.push_back(task_id.to_string());
            }
            report.requeued = rearmed;
        }
        report
    }

    /// Evict a task: drop the snapshot and every run-index artefact.
    pub(super) fn evict(&mut self, task_id: &str) -> CommitReport {
        let report = CommitReport {
            was_active: self.active.remove(task_id),
            abort_tx: self.abort_txs.remove(task_id),
            done_notify: self.done_notifies.remove(task_id),
            deferred: self.pending_requeue.remove(task_id),
            requeued: false,
            snapshot: self.tasks.remove(task_id),
        };
        self.queue.retain(|id| id != task_id);
        report
    }

    pub(crate) fn tasks(&self) -> &HashMap<String, TaskSnapshot> {
        &self.tasks
    }

    pub(crate) fn active(&self) -> &HashSet<String> {
        &self.active
    }

    pub(crate) fn queue(&self) -> &VecDeque<String> {
        &self.queue
    }

    /// The committed snapshot of one task, as the Journal last projected it.
    pub(crate) fn snapshot(&self, task_id: &str) -> Option<&TaskSnapshot> {
        self.tasks.get(task_id)
    }

    /// Detach the abort channel only, keeping the run slot and the snapshot.
    pub(super) fn detach_abort(&mut self, task_id: &str) -> Option<watch::Sender<bool>> {
        self.abort_txs.remove(task_id)
    }

    /// Record a deferred requeue intent; a task without a run slot has nothing to defer.
    pub(super) fn defer_requeue(&mut self, task_id: &str) {
        if self.active.contains(task_id) {
            self.pending_requeue.insert(task_id.to_string());
        }
    }

    /// Mark a task as holding its run slot without attaching execution handles. Used by test setup
    /// that simulates an in-flight turn; production claims go through [`Self::claim`].
    #[cfg(test)]
    pub(super) fn claim_active(&mut self, task_id: &str) {
        self.active.insert(task_id.to_string());
    }

    /// Emergency brake: drop every queued and deferred-requeue entry.
    pub(super) fn clear_queue(&mut self) {
        self.queue.clear();
        self.pending_requeue.clear();
    }

    /// Remove the selected entry and attach the executor handles in the same critical section.
    pub(super) fn reserve(
        &mut self,
        index: usize,
        abort_tx: watch::Sender<bool>,
        done_notify: Arc<Notify>,
    ) -> Option<String> {
        let tid = self.queue.remove(index)?;
        self.active.insert(tid.clone());
        self.abort_txs.insert(tid.clone(), abort_tx);
        self.done_notifies.insert(tid.clone(), done_notify);
        Some(tid)
    }

    /// Cancel queued work and take the abort sender, retaining the claim until its executor exits.
    pub(super) fn begin_stop(
        &mut self,
        task_id: &str,
    ) -> (Option<watch::Sender<bool>>, Option<tokio::sync::futures::OwnedNotified>) {
        self.queue.retain(|id| id != task_id);
        self.pending_requeue.remove(task_id);
        let abort_tx = self.abort_txs.remove(task_id);
        let done = self.done_notifies.get(task_id).cloned().map(|done| done.notified_owned());
        (abort_tx, done)
    }

    /// An executor may release only the claim whose completion handle it owns.
    pub(super) fn release_claim(&mut self, task_id: &str, done: &Arc<Notify>) -> CommitReport {
        if self.done_notifies.get(task_id).is_some_and(|current| Arc::ptr_eq(current, done)) {
            self.release(task_id)
        } else {
            CommitReport::default()
        }
    }
}

/// What the in-memory phase of a commit did, so the caller can fire channels and reschedule after
/// the locks are released.
#[derive(Debug, Default)]
pub(crate) struct CommitReport {
    /// The abort channel detached by this commit; fire it after the lock drops.
    pub(crate) abort_tx: Option<watch::Sender<bool>>,
    /// The completion notify detached by this commit; notify it after the lock drops.
    pub(crate) done_notify: Option<Arc<Notify>>,
    pub(crate) was_active: bool,
    /// A deferred requeue intent was recorded for a task that still owns its run slot.
    pub(crate) deferred: bool,
    /// A consumed deferred intent was re-armed as a queue entry.
    pub(crate) requeued: bool,
    /// The evicted snapshot, if this commit removed the task.
    pub(crate) snapshot: Option<TaskSnapshot>,
}

impl CommitReport {
    /// Fire every detached channel. Must be called after the state lock is released.
    pub(crate) fn signal(self) {
        if let Some(tx) = self.abort_tx {
            tx.send_replace(true);
        }
        if let Some(done) = self.done_notify {
            done.notify_waiters();
        }
    }
}
