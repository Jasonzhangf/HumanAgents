//! The private task-state fields. This module has no descendants, so the fields below are not
//! reachable from any other module in `ha-runtime`.

use ha_types::TaskSnapshot;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use tokio::sync::{watch, Notify};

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
pub(crate) enum QueueEffect {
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
    pub(crate) queue: QueueEffect,
    /// The task left its run slot for good (closed / stopped / released / evicted).
    pub(crate) release_run_slot: bool,
    /// The task parked while still owning its run slot (approval wait, blocked, deferred).
    pub(crate) defer_requeue: bool,
}

impl CommitEffect {
    pub(crate) const fn keep() -> Self {
        Self {
            queue: QueueEffect::Keep,
            release_run_slot: false,
            defer_requeue: false,
        }
    }

    pub(crate) const fn enqueue() -> Self {
        Self {
            queue: QueueEffect::Enqueue,
            release_run_slot: false,
            defer_requeue: false,
        }
    }

    pub(crate) const fn dequeue() -> Self {
        Self {
            queue: QueueEffect::Dequeue,
            release_run_slot: false,
            defer_requeue: false,
        }
    }

    pub(crate) const fn terminate() -> Self {
        Self {
            queue: QueueEffect::Dequeue,
            release_run_slot: true,
            defer_requeue: false,
        }
    }

    pub(crate) const fn defer() -> Self {
        Self {
            queue: QueueEffect::Dequeue,
            release_run_slot: false,
            defer_requeue: true,
        }
    }
}

impl TaskStateFields {
    pub(super) fn new() -> Self {
        Self {
            tasks: HashMap::new(),
            active: HashSet::new(),
            queue: VecDeque::new(),
            pending_requeue: HashSet::new(),
            abort_txs: HashMap::new(),
            done_notifies: HashMap::new(),
        }
    }

    /// Install a snapshot rebuilt from the Journal and reconcile the run indexes.
    pub(super) fn apply(&mut self, task_id: &str, snapshot: TaskSnapshot, effect: CommitEffect) -> CommitReport {
        let mut report = CommitReport::default();
        self.tasks.insert(task_id.to_string(), snapshot);
        match effect.queue {
            QueueEffect::Keep => {}
            QueueEffect::Enqueue => {
                if !self.active.contains(task_id) && !self.queue.iter().any(|id| id == task_id) {
                    self.queue.push_back(task_id.to_string());
                }
            }
            QueueEffect::Dequeue => self.queue.retain(|id| id != task_id),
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

    /// Evict a task: drop the snapshot and every run-index artefact.
    pub(super) fn evict(&mut self, task_id: &str) -> CommitReport {
        let report = CommitReport {
            was_active: self.active.remove(task_id),
            abort_tx: self.abort_txs.remove(task_id),
            done_notify: self.done_notifies.remove(task_id),
            deferred: self.pending_requeue.remove(task_id),
            snapshot: self.tasks.remove(task_id),
        };
        self.queue.retain(|id| id != task_id);
        report
    }

    /// Remove the chosen queue entry and reserve its run slot in one atomic step.
    pub(super) fn reserve(&mut self, index: usize) -> Option<String> {
        let tid = self.queue.remove(index)?;
        self.active.insert(tid.clone());
        Some(tid)
    }

    /// Attach an execution handle for a claimed task. Called only by the claim path.
    pub(super) fn claim(
        &mut self,
        task_id: &str,
        abort_tx: watch::Sender<bool>,
        done_notify: Arc<Notify>,
    ) {
        self.active.insert(task_id.to_string());
        self.abort_txs.insert(task_id.to_string(), abort_tx);
        self.done_notifies.insert(task_id.to_string(), done_notify);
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
    /// The evicted snapshot, if this commit removed the task.
    pub(crate) snapshot: Option<TaskSnapshot>,
}

impl CommitReport {
    /// Fire every detached channel. Must be called after the state lock is released.
    pub(crate) fn signal(self) {
        if let Some(tx) = self.abort_tx {
            let _ = tx.send(true);
        }
        if let Some(done) = self.done_notify {
            done.notify_waiters();
        }
    }
}
