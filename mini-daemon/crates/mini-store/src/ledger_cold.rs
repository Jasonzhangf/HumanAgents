//! Hot/cold snapshot hydration and active-task index persistence extracted from `ledger.rs`.

use crate::atomic::{atomic_write_json, read_json_optional};
use crate::error::StoreResult;
use crate::ledger_snapshot::RuntimeSnapshot;
use crate::wal::JsonlStore;
use chrono::Utc;
use mini_config::entities::TaskSnapshot;
use serde_json::Value;
use std::sync::Arc;

impl JsonlStore {
    pub fn active_tasks_index_path(&self) -> std::path::PathBuf {
        self.root_dir.join("active-tasks-index.json")
    }

    pub fn load_active_task_ids(&self) -> Vec<String> {
        read_json_optional::<Vec<String>>(&self.active_tasks_index_path())
            .ok()
            .flatten()
            .unwrap_or_default()
    }

    pub fn save_active_task_ids(&self, ids: &[String]) -> StoreResult<()> {
        let path = self.active_tasks_index_path();
        self.with_path_lock(&path, || atomic_write_json(&path, &ids))
    }

    /// Build ONLY active tasks (from `active-tasks-index.json`) plus the newest `hot_limit`
    /// tasks (capped to `hot_limit + 200`), retaining live non-archived tasks and at most 30
    /// newest completed tasks. NEVER scans ancient/dead tasks into RAM.
    pub fn build_hot_snapshot_from_disk<F>(
        &self,
        hot_limit: usize,
        folder: F,
    ) -> StoreResult<RuntimeSnapshot>
    where
        F: Fn(&mut TaskSnapshot, &mini_config::entities::JournalEntry) + Sync,
    {
        use mini_config::entities::TaskStatus;
        let mut next = RuntimeSnapshot::empty();
        let protected_ids = self.collect_protected_pause_and_gate_task_ids();
        let mut seen = std::collections::BTreeSet::new();
        let mut candidates = Vec::new();
        for id in &protected_ids {
            if seen.insert(id.clone()) {
                candidates.push(id.clone());
            }
        }
        for id in self.load_active_task_ids() {
            if seen.insert(id.clone()) {
                candidates.push(id);
            }
        }
        match self.list_task_ids_by_mtime_desc() {
            Ok(newest) => {
                for id in newest.into_iter().take(hot_limit) {
                    if seen.insert(id.clone()) {
                        candidates.push(id);
                    }
                }
            }
            Err(err) if !candidates.is_empty() => {
                eprintln!(
                    "[mini-store][warn] list_task_ids_by_mtime_desc failed ({err}); booting with {} indexed active/protected task(s)",
                    candidates.len()
                );
            }
            Err(err) => return Err(err),
        }
        candidates.truncate(hot_limit.saturating_add(200).max(protected_ids.len()));

        let mut completed: Vec<TaskSnapshot> = Vec::new();
        for task in self.fold_task_ids_parallel(&candidates, 8, &folder)? {
            let archived = task
                .extra
                .get("archived")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if archived {
                continue;
            }
            let is_terminal = matches!(
                task.status,
                TaskStatus::Succeeded | TaskStatus::Stopped | TaskStatus::Failed
            );
            if is_terminal && !protected_ids.contains(&task.task_id) {
                completed.push(task);
            } else {
                next.tasks.insert(task.task_id.clone(), task);
            }
        }
        completed.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
        if completed.len() < 30 {
            let need = 30 - completed.len();
            completed.extend(crate::retention::load_cold_recent_closed_tasks(self, need, &folder));
            completed.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
        }
        for task in completed.into_iter().take(30) {
            next.tasks.insert(task.task_id.clone(), task);
        }
        next.workspaces_registry = self.load_workspaces_registry_json()?;
        next.rebuilt_at = Utc::now().to_rfc3339();
        Ok(next)
    }

    /// Background full cold scan: folds every task not in `already_loaded` using fast
    /// parallel tail-only reads, returning `(non_terminal, project_recent_terminal)`.
    /// NEVER drops any non-archived non-terminal or protected paused/gated task.
    pub fn build_cold_recovery_and_project_tail_snapshot<F>(
        &self,
        already_loaded: &std::collections::BTreeSet<String>,
        per_project_terminal_limit: usize,
        max_total_terminal: usize,
        folder: F,
    ) -> StoreResult<(Vec<TaskSnapshot>, Vec<TaskSnapshot>)>
    where
        F: Fn(&mut TaskSnapshot, &mini_config::entities::JournalEntry) + Sync,
    {
        use mini_config::entities::TaskStatus;
        let protected_ids = self.collect_protected_pause_and_gate_task_ids();
        let mut seen_ids = already_loaded.clone();
        let all_ids: Vec<String> = self
            .list_task_ids_by_mtime_desc()?
            .into_iter()
            .filter(|id| seen_ids.insert(id.clone()))
            .collect();

        let mut non_terminal: Vec<TaskSnapshot> = Vec::new();
        let mut by_project_terminal: std::collections::BTreeMap<String, Vec<TaskSnapshot>> =
            std::collections::BTreeMap::new();
        if !all_ids.is_empty() {
            for task in self.fold_task_ids_parallel(&all_ids, 8, &folder)? {
                let archived = task
                    .extra
                    .get("archived")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                if archived {
                    continue;
                }
                let is_terminal = matches!(
                    task.status,
                    TaskStatus::Succeeded | TaskStatus::Stopped | TaskStatus::Failed
                );
                if is_terminal && !protected_ids.contains(&task.task_id) {
                    let pkey = task
                        .project_id
                        .clone()
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or_else(|| "global".to_string());
                    by_project_terminal.entry(pkey).or_default().push(task);
                } else {
                    non_terminal.push(task);
                }
            }
        }
        crate::retention::append_cold_project_history_tasks(
            self,
            &seen_ids,
            &folder,
            &mut by_project_terminal,
        );
        let project_recent_terminal = crate::retention::select_project_tail_tasks(
            by_project_terminal,
            per_project_terminal_limit,
            max_total_terminal,
        );
        Ok((non_terminal, project_recent_terminal))
    }

    /// Merge lazily hydrated cold tasks without overwriting any hot or live-mutated entry.
    pub fn merge_cold_tasks_in_memory(&self, tasks: Vec<TaskSnapshot>) {
        if tasks.is_empty() {
            return;
        }
        self.update_snapshot(|s| {
            for task in tasks {
                s.tasks.entry(task.task_id.clone()).or_insert(task);
            }
        });
    }

    /// Merge lazily hydrated auxiliary ledgers into the live snapshot without clobbering newer writes.
    pub fn merge_aux_ledgers_in_memory(&self, aux: RuntimeSnapshot) {
        self.update_snapshot(|s| {
            for (k, v) in aux.sessions {
                s.sessions.entry(k).or_insert(v);
            }
            for (k, v) in aux.bugs {
                s.bugs.entry(k).or_insert(v);
            }
            for (k, v) in aux.tickets {
                s.tickets.entry(k).or_insert(v);
            }
            if s.board.is_empty() && !aux.board.is_empty() {
                s.board = aux.board;
            }
            for (k, v) in aux.designs {
                s.designs.entry(k).or_insert(v);
            }
            for (k, v) in aux.memory {
                s.memory.entry(k).or_insert(v);
            }
            for (k, v) in aux.workspaces {
                s.workspaces.entry(k).or_insert(v);
            }
            s.skipped_truncated_tails += aux.skipped_truncated_tails;
            s.corrupt_lines_count += aux.corrupt_lines_count;
        });
    }

    /// Build a fresh `RuntimeSnapshot` from disk (parallel line-filtered `journal.jsonl` fold)
    /// without mutating `self.snapshot` yet so callers can run in-memory boot recovery before publishing.
    pub fn build_snapshot_from_disk<F>(&self, folder: F) -> StoreResult<RuntimeSnapshot>
    where
        F: Fn(&mut TaskSnapshot, &mini_config::entities::JournalEntry) + Sync,
    {
        let mut next = RuntimeSnapshot::empty();
        let task_ids = self.list_task_ids()?;
        for task in self.fold_task_ids_parallel(&task_ids, 8, &folder)? {
            next.tasks.insert(task.task_id.clone(), task);
        }
        self.load_aux_ledgers_into(&mut next)?;
        next.rebuilt_at = Utc::now().to_rfc3339();
        Ok(next)
    }

    /// Replay all WAL ledgers and fold `tasks/<id>/journal.jsonl` using a caller-supplied
    /// pure fold closure, then atomically publish the rebuilt snapshot into memory.
    pub fn rebuild_snapshot_with_folder<F>(&self, folder: F) -> StoreResult<Arc<RuntimeSnapshot>>
    where
        F: Fn(&mut TaskSnapshot, &mini_config::entities::JournalEntry) + Sync,
    {
        let next = self.build_snapshot_from_disk(folder)?;
        Ok(self.replace_snapshot(next))
    }

    // ---- Generic EntityLedger API keyed by EntityKind ----

}
