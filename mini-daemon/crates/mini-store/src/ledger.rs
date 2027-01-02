//! Unified generic entity ledger, Single-Owner Lease CAS, COW `RuntimeSnapshot`,
//! and state-file persistence (`runtime-settings.json`, `upgrade_inbox.json`,
//! `plugins/state.json`, `config.toml`).

pub use crate::ledger_snapshot::{EntityRecord, LeaseState, RuntimeSnapshot};
use crate::ledger_snapshot::{fold_wal_entity_map, normalize_bug_map, normalize_ticket_map};
use crate::atomic::{
    atomic_write_bytes, atomic_write_json, read_json_optional, validate_safe_segment,
};
use crate::error::{StoreError, StoreResult};
use crate::wal::JsonlStore;
use chrono::Utc;
use mini_config::entities::{
    BoardEntry, BugRecord, DesignSession, EntityKind, MemoryEntry, SessionRecord, TaskSnapshot,
    TicketRecord, WorkspaceRecord,
};
use mini_config::sidecar_proto::{PluginRegistryState, UpgradeInboxState};
use serde::Serialize;
use serde_json::Value;
use std::collections::BTreeMap;
use std::fs;
use std::io::ErrorKind;
use std::sync::Arc;

impl JsonlStore {
    /// O(1) clone of the current immutable COW `RuntimeSnapshot`.
    pub fn snapshot(&self) -> Arc<RuntimeSnapshot> {
        self.snapshot
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub(crate) fn update_snapshot(&self, mutate: impl FnOnce(&mut RuntimeSnapshot)) {
        let mut guard = self.snapshot.write().unwrap_or_else(|e| e.into_inner());
        let mut next = (**guard).clone();
        mutate(&mut next);
        *guard = Arc::new(next);
    }

    /// Atomically replace the in-memory immutable COW `RuntimeSnapshot` (without disk writes).
    pub fn replace_snapshot(&self, next: RuntimeSnapshot) -> Arc<RuntimeSnapshot> {
        let arc = Arc::new(next);
        *self.snapshot.write().unwrap_or_else(|e| e.into_inner()) = arc.clone();
        arc
    }

    /// Update only the in-memory snapshot for one task (no `snapshot.json` written on disk).
    pub fn update_task_in_memory(&self, task: TaskSnapshot) {
        self.update_snapshot(|s| {
            s.tasks.insert(task.task_id.clone(), task);
        });
    }

    /// Set the in-memory `workspaces_registry` JSON so `/api/workspaces` works before boot finishes.
    pub fn set_workspaces_registry_in_memory(&self, reg: Value) {
        self.update_snapshot(|s| {
            s.workspaces_registry = reg;
        });
    }

    /// Replay all WAL ledgers and task snapshots from disk to rebuild `RuntimeSnapshot`.
    pub fn rebuild_snapshot(&self) -> StoreResult<Arc<RuntimeSnapshot>> {
        self.rebuild_snapshot_with_folder(|_, _| {})
    }

    /// List task IDs under `tasks/` sorted by `journal.jsonl` (fallback dir) mtime descending
    /// so lazy boot loads the newest active tasks first.
    pub fn list_task_ids_by_mtime_desc(&self) -> StoreResult<Vec<String>> {
        let ids = self.list_task_ids()?;
        let tasks_dir = self.root_dir.join("tasks");
        let mut keyed: Vec<(std::time::SystemTime, String)> = ids
            .into_iter()
            .map(|id| {
                let tdir = tasks_dir.join(&id);
                let mt = std::fs::metadata(tdir.join("journal.jsonl"))
                    .or_else(|_| std::fs::metadata(&tdir))
                    .and_then(|m| m.modified())
                    .unwrap_or(std::time::UNIX_EPOCH);
                (mt, id)
            })
            .collect();
        keyed.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        Ok(keyed.into_iter().map(|(_, id)| id).collect())
    }

    /// Fold a slice of task IDs in parallel across up to `max_workers` threads.
    pub fn fold_task_ids_parallel<F>(
        &self,
        task_ids: &[String],
        max_workers: usize,
        folder: &F,
    ) -> StoreResult<Vec<TaskSnapshot>>
    where
        F: Fn(&mut TaskSnapshot, &mini_config::entities::JournalEntry) + Sync,
    {
        if task_ids.is_empty() {
            return Ok(Vec::new());
        }
        let workers = std::thread::available_parallelism()
            .map(|n| n.get().min(max_workers.max(1)))
            .unwrap_or(4)
            .max(1)
            .min(task_ids.len());
        let chunk_size = task_ids.len().div_ceil(workers);
        let partial_results: Vec<StoreResult<Vec<TaskSnapshot>>> = std::thread::scope(|s| {
            let handles: Vec<_> = task_ids
                .chunks(chunk_size)
                .map(|chunk| {
                    s.spawn(move || {
                        let mut local = Vec::with_capacity(chunk.len());
                        for task_id in chunk {
                            if let Some(task) =
                                self.rebuild_task_snapshot_from_journal(task_id, folder)?
                            {
                                local.push(task);
                            }
                        }
                        Ok(local)
                    })
                })
                .collect();
            handles
                .into_iter()
                .map(|h| {
                    h.join().unwrap_or_else(|_| {
                        Err(StoreError::InvalidPath {
                            path: self.root_dir.join("tasks"),
                            reason: "parallel task fold worker panicked".to_string(),
                        })
                    })
                })
                .collect()
        });
        let mut out = Vec::with_capacity(task_ids.len());
        for batch in partial_results {
            out.extend(batch?);
        }
        Ok(out)
    }

    /// Load auxiliary append-only ledgers (`sessions`, `bugs`, `tickets`, `workspaces_registry`,
    /// `board`, `designs`, `memory`, `workspaces`) into `next`.
    pub fn load_aux_ledgers_into(&self, next: &mut RuntimeSnapshot) -> StoreResult<()> {
        let sessions = self.read_jsonl_records::<SessionRecord>(&self.sessions_path())?;
        next.skipped_truncated_tails += usize::from(sessions.skipped_truncated_tail);
        next.corrupt_lines_count += sessions.corrupt_lines.len();
        for rec in sessions.records {
            next.sessions.insert(rec.session_id.clone(), rec);
        }

        let (bugs_map, bug_tails, bug_corrupt) =
            fold_wal_entity_map::<BugRecord, _>(self, &self.bugs_path(), "bugId", normalize_bug_map)?;
        next.skipped_truncated_tails += bug_tails;
        next.corrupt_lines_count += bug_corrupt;
        next.bugs = bugs_map;

        let (tickets_map, tkt_tails, tkt_corrupt) =
            fold_wal_entity_map::<TicketRecord, _>(self, &self.tickets_path(), "ticketId", normalize_ticket_map)?;
        next.skipped_truncated_tails += tkt_tails;
        next.corrupt_lines_count += tkt_corrupt;
        next.tickets = tickets_map;

        next.workspaces_registry = self.load_workspaces_registry_json()?;

        let board = self.read_jsonl_records::<BoardEntry>(&self.board_path())?;
        next.skipped_truncated_tails += usize::from(board.skipped_truncated_tail);
        next.corrupt_lines_count += board.corrupt_lines.len();
        next.board = board.records;

        let designs = self.read_jsonl_records::<DesignSession>(&self.designs_path())?;
        next.skipped_truncated_tails += usize::from(designs.skipped_truncated_tail);
        next.corrupt_lines_count += designs.corrupt_lines.len();
        for rec in designs.records {
            next.designs.insert(rec.design_id.clone(), rec);
        }

        let memory = self.read_jsonl_records::<MemoryEntry>(&self.memory_path())?;
        next.skipped_truncated_tails += usize::from(memory.skipped_truncated_tail);
        next.corrupt_lines_count += memory.corrupt_lines.len();
        for rec in memory.records {
            next.memory.insert(rec.id.clone(), rec);
        }

        let workspaces_has_json = next
            .workspaces_registry
            .get("workspaces")
            .and_then(Value::as_array)
            .is_some_and(|a| !a.is_empty());
        if workspaces_has_json {
            for rec in self.load_workspaces_json()? {
                next.workspaces.insert(rec.project_id.clone(), rec);
            }
        } else {
            let workspaces = self.read_jsonl_records::<WorkspaceRecord>(&self.workspaces_path())?;
            next.skipped_truncated_tails += usize::from(workspaces.skipped_truncated_tail);
            next.corrupt_lines_count += workspaces.corrupt_lines.len();
            for rec in workspaces.records {
                next.workspaces.insert(rec.project_id.clone(), rec);
            }
        }
        Ok(())
    }

}

impl JsonlStore {
    pub fn put_entity(&self, record: EntityRecord) -> StoreResult<()> {
        match record {
            EntityRecord::Task(t) => self.save_task(&t),
            EntityRecord::Session(s) => self.upsert_session(&s),
            EntityRecord::Bug(b) => self.upsert_bug(&b),
            EntityRecord::Ticket(t) => self.upsert_ticket(&t),
            EntityRecord::Board(b) => self.append_board(&b),
            EntityRecord::Design(d) => self.upsert_design(&d),
            EntityRecord::Memory(m) => self.upsert_memory(&m),
        }
    }

    pub fn get_entity(&self, kind: EntityKind, id: &str) -> StoreResult<Option<EntityRecord>> {
        let snap = self.snapshot();
        let out = match kind {
            EntityKind::Task => match snap.tasks.get(id).cloned() {
                Some(t) => Some(EntityRecord::Task(t)),
                None => self.load_task(id)?.map(EntityRecord::Task),
            },
            EntityKind::Session => snap.sessions.get(id).cloned().map(EntityRecord::Session),
            EntityKind::Bug => snap.bugs.get(id).cloned().map(EntityRecord::Bug),
            EntityKind::Ticket => snap.tickets.get(id).cloned().map(EntityRecord::Ticket),
            EntityKind::Board => snap
                .board
                .iter()
                .find(|e| e.entry_id == id)
                .cloned()
                .map(EntityRecord::Board),
            EntityKind::Design => snap.designs.get(id).cloned().map(EntityRecord::Design),
            EntityKind::Memory => snap.memory.get(id).cloned().map(EntityRecord::Memory),
        };
        Ok(out)
    }

    pub fn list_entities(&self, kind: EntityKind) -> Vec<EntityRecord> {
        let snap = self.snapshot();
        match kind {
            EntityKind::Task => snap.tasks.values().cloned().map(EntityRecord::Task).collect(),
            EntityKind::Session => snap
                .sessions
                .values()
                .cloned()
                .map(EntityRecord::Session)
                .collect(),
            EntityKind::Bug => snap.bugs.values().cloned().map(EntityRecord::Bug).collect(),
            EntityKind::Ticket => snap
                .tickets
                .values()
                .cloned()
                .map(EntityRecord::Ticket)
                .collect(),
            EntityKind::Board => snap.board.iter().cloned().map(EntityRecord::Board).collect(),
            EntityKind::Design => snap
                .designs
                .values()
                .cloned()
                .map(EntityRecord::Design)
                .collect(),
            EntityKind::Memory => snap
                .memory
                .values()
                .cloned()
                .map(EntityRecord::Memory)
                .collect(),
        }
    }

    // ---- Typed entity persistence & Single-Owner Lease CAS ----

    pub fn save_task(&self, task: &TaskSnapshot) -> StoreResult<()> {
        validate_safe_segment("task_id", &task.task_id)?;
        let path = self.task_snapshot_path(&task.task_id);
        self.with_path_lock(&path, || atomic_write_json(&path, task))?;
        self.update_snapshot(|s| {
            s.tasks.insert(task.task_id.clone(), task.clone());
        });
        Ok(())
    }

    pub fn load_task(&self, task_id: &str) -> StoreResult<Option<TaskSnapshot>> {
        validate_safe_segment("task_id", task_id)?;
        read_json_optional(&self.resolve_task_dir(task_id).join("snapshot.json"))
    }

    /// Atomic read-check-modify-write under the per-task path lock with epoch CAS.
    pub fn cas_update_task<F>(
        &self,
        task_id: &str,
        expected_epoch: u64,
        mutate: F,
    ) -> StoreResult<TaskSnapshot>
    where
        F: FnOnce(&mut TaskSnapshot),
    {
        validate_safe_segment("task_id", task_id)?;
        let path = self.task_snapshot_path(task_id);
        let updated = self.with_path_lock(&path, || {
            let in_mem = self.snapshot.read().ok().and_then(|s| s.tasks.get(task_id).cloned());
            let mut task = match in_mem {
                Some(t) => t,
                None => read_json_optional::<TaskSnapshot>(&path)?.ok_or_else(|| {
                    StoreError::NotFound {
                        kind: "task".to_string(),
                        id: task_id.to_string(),
                    }
                })?,
            };
            if task.owner_epoch != expected_epoch {
                return Err(StoreError::LeaseConflict {
                    entity_id: task_id.to_string(),
                    expected_epoch,
                    actual_epoch: task.owner_epoch,
                });
            }
            mutate(&mut task);
            task.owner_epoch = expected_epoch.saturating_add(1);
            task.updated_at = Utc::now().to_rfc3339();
            atomic_write_json(&path, &task)?;
            Ok(task)
        })?;
        self.update_snapshot(|s| {
            s.tasks.insert(updated.task_id.clone(), updated.clone());
        });
        Ok(updated)
    }

    /// Transfer single-owner lease using optimistic `expected_epoch -> expected_epoch + 1` CAS.
    pub fn cas_transfer_task_lease(
        &self,
        task_id: &str,
        expected_epoch: u64,
        new_owner: &str,
    ) -> StoreResult<LeaseState> {
        let updated = self.cas_update_task(task_id, expected_epoch, |task| {
            task.current_owner = new_owner.to_string();
        })?;
        let mut data = BTreeMap::new();
        data.insert("newOwner".to_string(), Value::String(new_owner.to_string()));
        data.insert("ownerEpoch".to_string(), Value::from(updated.owner_epoch));
        self.append_journal_entry(task_id, "task.lease_transferred", data)?;
        Ok(LeaseState {
            entity_id: updated.task_id,
            owner: updated.current_owner,
            owner_epoch: updated.owner_epoch,
        })
    }

    fn append_and_index<T: Serialize>(
        &self,
        path: std::path::PathBuf,
        record: &T,
        mutate: impl FnOnce(&mut RuntimeSnapshot),
    ) -> StoreResult<()> {
        self.append_jsonl_record(&path, record)?;
        self.update_snapshot(mutate);
        Ok(())
    }

    pub fn upsert_session(&self, session: &SessionRecord) -> StoreResult<()> {
        self.append_and_index(self.sessions_path(), session, |s| {
            s.sessions.insert(session.session_id.clone(), session.clone());
        })
    }

    pub fn upsert_bug(&self, bug: &BugRecord) -> StoreResult<()> {
        self.append_and_index(self.bugs_path(), bug, |s| {
            s.bugs.insert(bug.bug_id.clone(), bug.clone());
        })
    }

    pub(crate) fn update_snapshot_board_push(&self, entry: BoardEntry) {
        self.update_snapshot(|s| {
            s.board.push(entry);
        });
    }

    pub fn upsert_ticket(&self, ticket: &TicketRecord) -> StoreResult<()> {
        self.append_and_index(self.tickets_path(), ticket, |s| {
            s.tickets.insert(ticket.ticket_id.clone(), ticket.clone());
        })
    }

    /// List all tickets from append-only `tickets.jsonl` (supports both WAL envelopes and flat rows).
    pub fn list_tickets(&self) -> StoreResult<Vec<TicketRecord>> {
        let (map, _, _) = fold_wal_entity_map::<TicketRecord, _>(
            self,
            &self.tickets_path(),
            "ticketId",
            normalize_ticket_map,
        )?;
        Ok(map.into_values().collect())
    }

    /// Fetch a single ticket by ID (checks COW snapshot first, falls back to `tickets.jsonl`).
    pub fn get_ticket(&self, ticket_id: &str) -> StoreResult<Option<TicketRecord>> {
        if let Some(cached) = self.snapshot().tickets.get(ticket_id).cloned() {
            return Ok(Some(cached));
        }
        Ok(self
            .list_tickets()?
            .into_iter()
            .find(|t| t.ticket_id == ticket_id))
    }

    pub fn append_board(&self, entry: &BoardEntry) -> StoreResult<()> {
        self.append_and_index(self.board_path(), entry, |s| {
            s.board.push(entry.clone());
        })
    }

    pub fn upsert_design(&self, design: &DesignSession) -> StoreResult<()> {
        self.append_and_index(self.designs_path(), design, |s| {
            s.designs.insert(design.design_id.clone(), design.clone());
        })
    }

    pub fn upsert_memory(&self, entry: &MemoryEntry) -> StoreResult<()> {
        self.append_and_index(self.memory_path(), entry, |s| {
            s.memory.insert(entry.id.clone(), entry.clone());
        })
    }

    pub fn upsert_workspace(&self, ws: &WorkspaceRecord) -> StoreResult<()> {
        self.append_and_index(self.workspaces_path(), ws, |s| {
            s.workspaces.insert(ws.project_id.clone(), ws.clone());
        })
    }

    // ---- Atomic JSON & TOML state files ----

    pub fn load_runtime_settings(&self) -> StoreResult<Option<Value>> {
        read_json_optional(&self.runtime_settings_path())
    }

    pub fn save_runtime_settings(&self, settings: &Value) -> StoreResult<()> {
        let path = self.runtime_settings_path();
        self.with_path_lock(&path, || atomic_write_json(&path, settings))
    }

    pub fn ui_state_path(&self) -> std::path::PathBuf {
        self.root_dir.join("ui-state.json")
    }

    pub fn load_ui_state(&self) -> StoreResult<Value> {
        Ok(read_json_optional(&self.ui_state_path())?
            .unwrap_or_else(|| Value::Object(serde_json::Map::new())))
    }

    pub fn save_ui_state(&self, state: &Value) -> StoreResult<()> {
        let path = self.ui_state_path();
        self.with_path_lock(&path, || atomic_write_json(&path, state))
    }

    pub fn load_upgrade_inbox(&self) -> StoreResult<UpgradeInboxState> {
        Ok(read_json_optional(&self.upgrade_inbox_path())?.unwrap_or_default())
    }

    pub fn save_upgrade_inbox(&self, state: &UpgradeInboxState) -> StoreResult<()> {
        let path = self.upgrade_inbox_path();
        self.with_path_lock(&path, || atomic_write_json(&path, state))
    }

    pub fn load_plugin_state(&self) -> StoreResult<PluginRegistryState> {
        Ok(read_json_optional(&self.plugin_state_path())?.unwrap_or_default())
    }

    pub fn save_plugin_state(&self, state: &PluginRegistryState) -> StoreResult<()> {
        let path = self.plugin_state_path();
        self.with_path_lock(&path, || atomic_write_json(&path, state))
    }

    pub fn read_config_toml(&self) -> StoreResult<Option<String>> {
        let path = self.config_toml_path();
        match fs::read_to_string(&path) {
            Ok(s) => Ok(Some(s)),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
            Err(e) => Err(StoreError::io(path, e)),
        }
    }

    pub fn save_config_toml(&self, content: &str) -> StoreResult<()> {
        let path = self.config_toml_path();
        self.with_path_lock(&path, || atomic_write_bytes(&path, content.as_bytes()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn hot_cold_split_loads_newest_and_merge_preserves_hot_entries() {
        let root = PathBuf::from("/Volumes/extension/tmp/humanagent").join(format!(
            "hot-cold-test-{}-{}",
            std::process::id(),
            uuid::Uuid::new_v4().simple()
        ));
        fs::create_dir_all(&root).expect("mkdir");
        let store = JsonlStore::new(&root);

        for (i, id) in ["task-active-old", "task-arch", "task-mid", "task-new"]
            .iter()
            .enumerate()
        {
            let tdir = root.join("tasks").join(id);
            fs::create_dir_all(&tdir).expect("mkdir task");
            let kind = if *id == "task-arch" {
                "task.archived"
            } else {
                "task.created"
            };
            let j = serde_json::json!({
                "seq": 1,
                "ts": format!("2026-12-0{}T00:00:00Z", i + 1),
                "kind": kind,
                "data": { "title": id }
            });
            fs::write(tdir.join("journal.jsonl"), format!("{j}\n")).expect("write journal");
            // Ensure distinct filesystem mtimes across the journals.
            std::thread::sleep(std::time::Duration::from_millis(25));
        }

        // Persist older active task in active-tasks-index.json so it loads even outside hot_limit=2.
        store
            .save_active_task_ids(&["task-active-old".to_string()])
            .expect("save active index");

        let hot = store
            .build_hot_snapshot_from_disk(2, |snap, entry| {
                if let Some(t) = entry.data.get("title").and_then(Value::as_str) {
                    snap.title = t.to_string();
                }
                if entry.kind == "task.archived" {
                    snap.extra.insert("archived".to_string(), Value::Bool(true));
                }
            })
            .expect("build hot");
        assert!(hot.tasks.contains_key("task-new"));
        assert!(hot.tasks.contains_key("task-mid"));
        assert!(hot.tasks.contains_key("task-active-old"));
        assert!(!hot.tasks.contains_key("task-arch"));

        store.replace_snapshot(hot);
        let mut stale_mid = store.snapshot().tasks["task-mid"].clone();
        stale_mid.title = "STALE_OVERWRITE".to_string();
        let cold_arch = store
            .rebuild_task_snapshot_from_journal("task-arch", |snap, entry| {
                if let Some(t) = entry.data.get("title").and_then(Value::as_str) {
                    snap.title = t.to_string();
                }
                if entry.kind == "task.archived" {
                    snap.extra.insert("archived".to_string(), Value::Bool(true));
                }
            })
            .expect("fold cold")
            .expect("some cold");
        store.merge_cold_tasks_in_memory(vec![stale_mid, cold_arch]);

        let merged = store.snapshot();
        assert_eq!(merged.tasks.len(), 4);
        assert_eq!(merged.tasks["task-mid"].title, "task-mid");
        assert_eq!(merged.tasks["task-arch"].extra.get("archived"), Some(&Value::Bool(true)));
        fs::remove_dir_all(&root).expect("cleanup");
    }

    #[test]
    fn ui_state_json_load_save_roundtrip() {
        let root = PathBuf::from("/Volumes/extension/tmp/humanagent").join(format!(
            "ui-state-test-{}-{}",
            std::process::id(),
            uuid::Uuid::new_v4().simple()
        ));
        fs::create_dir_all(&root).expect("mkdir");
        let store = JsonlStore::new(&root);

        assert_eq!(
            store.load_ui_state().expect("default load"),
            serde_json::json!({})
        );
        let state = serde_json::json!({
            "selectedProject": "humanagent",
            "sidebarCollapsed": true,
            "extraNested": { "tab": "tasks" }
        });
        store.save_ui_state(&state).expect("save ui state");
        assert_eq!(store.load_ui_state().expect("reload ui state"), state);
        fs::remove_dir_all(&root).expect("cleanup");
    }
}
