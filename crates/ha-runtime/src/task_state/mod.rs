//! Unique owner of task-state mutation for `KernelRuntime` (`BUG-0017` State-SESE).
//!
//! # Why this module is a sibling, not a field block inside `lib.rs`
//!
//! Rust privacy is relative to the *module tree*, not to the file. A `private` field declared in
//! `src/lib.rs` (the crate root) is still visible to **every** descendant module, so
//! `task_archive.rs` could keep writing `st.tasks.insert(..)` no matter how the field was declared.
//! The only way to make a bypass unrepresentable is to put the mutable fields in a module that has
//! no descendants and to hand the rest of the crate a view that cannot produce `&mut`.
//!
//! That is what this module is:
//!
//! * [`TaskStateFields`] declares `tasks` / `active` / `queue` / `pending_requeue` / `abort_txs` /
//!   `done_notifies` as plain (non-`pub`) fields. Nothing outside this module can name them.
//! * [`TaskState`] is the only projection handed out by [`KernelRuntime::read_state`]. It exposes
//!   `&`-only accessors, so reads stay zero-copy and a write is not expressible.
//! * [`KernelRuntime::commit_task_state_and_broadcast`] is the single write entry: Journal append,
//!   Journal-projected snapshot, derived-index reconciliation and SSE on one serialized path, with
//!   errors returned rather than swallowed.

mod fields;
mod projection;
mod submit;

pub(crate) use fields::{CommitEffect, CommitReport, QueueEffect, TaskStateFields};
pub(crate) use projection::TaskState;
pub(crate) use submit::TaskEvent;

/// Per-task commit serialization. Two commits of the same task cannot interleave Journal append and
/// index reconciliation; commits of different tasks never queue behind each other's disk I/O.
pub(crate) struct TaskCommitLocks {
    locks: std::sync::Mutex<std::collections::HashMap<String, std::sync::Arc<std::sync::Mutex<()>>>>,
}

impl TaskCommitLocks {
    pub(crate) fn new() -> Self {
        Self {
            locks: std::sync::Mutex::new(std::collections::HashMap::new()),
        }
    }

    /// Returns the per-task commit mutex, creating it on first use. The returned `Arc` stays valid
    /// even if the registry entry is pruned later.
    pub(crate) fn for_task(&self, task_id: &str) -> std::sync::Arc<std::sync::Mutex<()>> {
        let mut guard = self.locks.lock().unwrap_or_else(|e| e.into_inner());
        std::sync::Arc::clone(
            guard
                .entry(task_id.to_string())
                .or_insert_with(|| std::sync::Arc::new(std::sync::Mutex::new(()))),
        )
    }
}
