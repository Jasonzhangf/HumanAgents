//! Read-only projection of task state. Handed out by [`KernelRuntime::read_state`]; every method
//! borrows, so no caller can mutate task state through it.

use super::TaskStateFields;
use ha_types::TaskSnapshot;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{RwLockReadGuard, RwLockWriteGuard};

/// Read-only view of a [`RuntimeState`](crate::RuntimeState).
pub(crate) struct TaskState<'a> {
    guard: RwLockReadGuard<'a, TaskStateFields>,
}

impl<'a> TaskState<'a> {
    pub(super) fn new(guard: RwLockReadGuard<'a, TaskStateFields>) -> Self {
        Self { guard }
    }

    pub(crate) fn tasks(&self) -> &HashMap<String, TaskSnapshot> {
        &self.guard.tasks
    }

    pub(crate) fn active(&self) -> &HashSet<String> {
        &self.guard.active
    }

    pub(crate) fn queue(&self) -> &VecDeque<String> {
        &self.guard.queue
    }

    pub(crate) fn pending_requeue(&self) -> &HashSet<String> {
        &self.guard.pending_requeue
    }

    pub(crate) fn snapshot(&self, task_id: &str) -> Option<&TaskSnapshot> {
        self.guard.tasks.get(task_id)
    }

    pub(crate) fn contains(&self, task_id: &str) -> bool {
        self.guard.tasks.contains_key(task_id)
    }

    pub(crate) fn is_active(&self, task_id: &str) -> bool {
        self.guard.active.contains(task_id)
    }

    pub(crate) fn is_queued(&self, task_id: &str) -> bool {
        self.guard.queue.iter().any(|id| id == task_id)
    }

    pub(crate) fn has_pending_requeue(&self, task_id: &str) -> bool {
        self.guard.pending_requeue.contains(task_id)
    }

    pub(crate) fn done_notify(&self, task_id: &str) -> Option<std::sync::Arc<tokio::sync::Notify>> {
        self.guard.done_notifies.get(task_id).cloned()
    }
}

/// Write access to the non-task domains of [`RuntimeState`](crate::RuntimeState).
///
/// Task-state fields are deliberately absent: configuration, cluster, patrol and timer writers keep
/// their existing `&mut` access, while `tasks` / `active` / `queue` / `pending_requeue` /
/// `abort_txs` / `done_notifies` can only change through the commit funnel.
pub(crate) struct RuntimeSettings<'a> {
    pub(crate) guard: RwLockWriteGuard<'a, crate::RuntimeState>,
}
