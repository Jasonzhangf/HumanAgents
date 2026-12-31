// @evolution:slow-bedrock
//! Single owner for Project-level & Agent-level Inference Pause / Resume
//! (`<data_root>/inference-pause.json`).
//! Pausing a project or agent immediately halts live model inference while preserving the exact
//! scene (journal, checkpoints, Tickets, Bugs, and frozen task IDs) so Resume continues cleanly
//! in-place — works whether the project/agent is currently busy OR idle.

use crate::{KernelRuntime, TaskSchedulerState};
use ha_types::{TaskStage, TaskStatus};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};
use std::path::Path;
use std::sync::Arc;

const INFERENCE_PAUSE_FILE: &str = "inference-pause.json";
const PLANNED_RESTART_MARKER_FILE: &str = "planned-restart.marker";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PlannedRestartMarker {
    reason: String,
    created_at_epoch: i64,
}

pub fn write_planned_restart_marker(data_root: &Path, reason: &str) {
    let path = data_root.join(PLANNED_RESTART_MARKER_FILE);
    let marker = PlannedRestartMarker {
        reason: reason.to_string(),
        created_at_epoch: chrono::Utc::now().timestamp(),
    };
    if let Err(err) = ha_store::write_json_document(&path, &marker) {
        eprintln!(
            "[ha-runtime] failed to write planned restart marker {}: {err}",
            path.display()
        );
    }
}

/// Reads and atomically consumes `<data_root>/planned-restart.marker`.
/// Returns `true` iff a valid planned-restart marker existed and was written within `max_age_secs`.
pub(crate) fn consume_planned_restart_marker(data_root: &Path, max_age_secs: i64) -> bool {
    let path = data_root.join(PLANNED_RESTART_MARKER_FILE);
    let parsed = match ha_store::read_json_document::<PlannedRestartMarker>(&path) {
        Ok(Some(m)) => Some(m),
        Ok(None) => return false,
        Err(err) => {
            eprintln!(
                "[ha-runtime] failed to read planned restart marker {}: {err}",
                path.display()
            );
            None
        }
    };
    if let Err(err) = ha_store::remove_file_if_exists(&path) {
        eprintln!("[ha-runtime][pause_control] remove_file failed: {err}");
    }
    match parsed {
        Some(m) => {
            let age = chrono::Utc::now().timestamp() - m.created_at_epoch;
            (-30..=max_age_secs).contains(&age)
        }
        None => false,
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InferencePauseState {
    /// Global emergency pause flag stored in the single authoritative pause ledger.
    #[serde(default)]
    pub global_paused: bool,
    /// Task IDs frozen under global pause (pruned on boot and on scoped/global resume).
    #[serde(default)]
    pub global_frozen_task_ids: Vec<String>,
    /// Paused project IDs (`projectId` -> frozen task IDs captured at pause time).
    #[serde(default)]
    pub paused_projects: BTreeMap<String, Vec<String>>,
    /// Paused agent keys (`agentKey` -> frozen task IDs captured at pause time).
    #[serde(default)]
    pub paused_agents: BTreeMap<String, Vec<String>>,
}

fn is_internal_background_agent_key(agent_key: &str) -> bool {
    !matches!(
        ha_types::ConsoleAgentRole::from_agent_key(agent_key),
        ha_types::ConsoleAgentRole::Explicit | ha_types::ConsoleAgentRole::Ceo
    )
}

pub(crate) fn load_inference_pause_state(data_root: &Path) -> InferencePauseState {
    let path = data_root.join(INFERENCE_PAUSE_FILE);
    let mut st = match ha_store::read_json_document::<InferencePauseState>(&path) {
        Ok(Some(s)) => s,
        Ok(None) => InferencePauseState::default(),
        Err(err) => {
            eprintln!("[ha-runtime] failed to load inference pause state {}: {err}", path.display());
            InferencePauseState::default()
        }
    };
    let mut dirty = false;

    // One-time migration from legacy `paused-tasks.json` into the single SSOT ledger.
    // Never flip `global_paused = true` from a stale legacy file.
    let legacy_path = data_root.join("paused-tasks.json");
    if legacy_path.exists() {
        if let Ok(Some(legacy_ids)) = ha_store::read_json_document::<Vec<String>>(&legacy_path) {
            for raw_id in legacy_ids {
                let tid = raw_id.trim();
                if !tid.is_empty() && !st.global_frozen_task_ids.iter().any(|x| x == tid) {
                    st.global_frozen_task_ids.push(tid.to_string());
                }
            }
        }
        if let Err(err) = ha_store::remove_file_if_exists(&legacy_path) {
            eprintln!(
                "[ha-runtime][pause_control] remove legacy {} failed: {err}",
                legacy_path.display()
            );
        }
        dirty = true;
    }

    let before_len = st.paused_agents.len();
    st.paused_agents.retain(|ak, frozen_tids| {
        if !is_internal_background_agent_key(ak) || !frozen_tids.is_empty() {
            return true;
        }
        let pid = ha_types::project_id_from_agent_key(ak);
        !pid.is_empty() && st.paused_projects.contains_key(pid)
    });
    if st.paused_agents.len() != before_len {
        dirty = true;
    }
    if dirty {
        save_inference_pause_state(data_root, &st);
    }
    st
}

pub(crate) fn save_inference_pause_state(data_root: &Path, state: &InferencePauseState) {
    let path = data_root.join(INFERENCE_PAUSE_FILE);
    if let Err(err) = ha_store::write_json_document(&path, state) {
        eprintln!("[ha-runtime] failed to persist inference pause state {}: {err}", path.display());
    }
}

impl KernelRuntime {
    pub fn is_restarting_freeze(&self) -> bool {
        self.restarting_freeze
            .load(std::sync::atomic::Ordering::Acquire)
    }

    /// Step 1 of Graceful Restart: freeze all new scheduling, signal all active model/tool turns
    /// to exit cleanly at their nearest safe boundary (flushing `live-turn-context.json` and
    /// `journal.jsonl` to disk), and wait up to `max_wait_ms` for them to settle.
    /// Does NOT write `task.stopped` or persist a pause flag, so the new daemon process boots
    /// un-frozen and seamlessly resumes every active task in-place from its freshly flushed snapshot.
    pub async fn freeze_for_graceful_restart(
        self: &Arc<Self>,
        reason: &str,
        max_wait_ms: u64,
    ) -> Value {
        let started = std::time::Instant::now();
        self.restarting_freeze
            .store(true, std::sync::atomic::Ordering::Release);
        write_planned_restart_marker(&self.config.data_root, reason);
        let (active_ids, txs, notifies, design_ids, design_txs) = {
            let mut st = self.write_scheduler();
            let active_ids: Vec<String> = st.active.iter().cloned().collect();
            let mut txs = Vec::new();
            let mut notifies = Vec::new();
            for id in &active_ids {
                if let Some(tx) = st.abort_txs.remove(id) {
                    txs.push(tx);
                }
                if let Some(n) = st.done_notifies.get(id).cloned() {
                    notifies.push(n);
                }
            }
            let design_ids: Vec<String> = st.design_abort_txs.keys().cloned().collect();
            let mut design_txs = Vec::new();
            for did in &design_ids {
                if let Some(tx) = st.design_abort_txs.remove(did) {
                    design_txs.push(tx);
                }
            }
            (active_ids, txs, notifies, design_ids, design_txs)
        };
        // Signal design session orchestrators FIRST so they exit cleanly via `abort_rx`
        // without treating the inner task freeze as a member failure or overwriting `Running`.
        for dtx in design_txs {
            if let Err(_err) = dtx.send(true) {
                // channel closed, ignore
            }
        }
        for tx in txs {
            if let Err(_err) = tx.send(true) {
                // channel closed, ignore
            }
        }
        let max_wait_ceiling = self
            .bedrock_tunables()
            .storage_and_boot
            .graceful_restart_max_wait_ms
            .max(100);
        let deadline = tokio::time::Instant::now()
            + std::time::Duration::from_millis(max_wait_ms.clamp(100, max_wait_ceiling));
        let mut settled = 0usize;
        for done in notifies {
            let rem = deadline.saturating_duration_since(tokio::time::Instant::now());
            if rem.is_zero() {
                break;
            }
            if tokio::time::timeout(rem, done.notified()).await.is_ok() {
                settled += 1;
            }
        }
        let waited_ms = started.elapsed().as_millis() as u64;
        let flush_now_ms = chrono::Utc::now().timestamp_millis().max(0) as u64;
        self.cache_slot_pool
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .flush_now(flush_now_ms);
        self.broadcast_update(
            "daemon.freeze_complete",
            json!({
                "reason": reason,
                "frozenActiveTaskIds": active_ids,
                "frozenDesignIds": design_ids,
                "settledCount": settled,
                "waitedMs": waited_ms,
            }),
        );
        json!({
            "ok": true,
            "reason": reason,
            "frozenActiveTaskIds": active_ids,
            "frozenDesignIds": design_ids,
            "settledCount": settled,
            "waitedMs": waited_ms,
        })
    }

    pub fn get_inference_pause_state(&self) -> InferencePauseState {
        self.read_scheduler().inference_pause.clone()
    }

    pub fn is_project_paused(&self, project_id: &str) -> bool {
        let pid = ha_types::canonical_project_id(project_id);
        self.read_scheduler()
            .inference_pause
            .paused_projects
            .contains_key(pid)
    }

    pub(crate) fn is_agent_paused_in_state(st: &TaskSchedulerState, agent_key: &str) -> bool {
        if st.inference_pause.global_paused {
            return true;
        }
        let ak = agent_key.trim();
        if st.inference_pause.paused_agents.contains_key(ak) {
            return true;
        }
        let pid = ha_types::project_id_from_agent_key(ak);
        !pid.is_empty() && st.inference_pause.paused_projects.contains_key(pid)
    }

    pub fn is_agent_paused(&self, agent_key: &str) -> bool {
        Self::is_agent_paused_in_state(&self.read_scheduler(), agent_key)
    }

    pub(crate) fn is_task_inference_paused_in_state(
        st: &TaskSchedulerState,
        snap: &ha_types::TaskSnapshot,
    ) -> bool {
        if st.inference_pause.global_paused
            || st
                .inference_pause
                .global_frozen_task_ids
                .iter()
                .any(|id| id == &snap.task_id)
        {
            return true;
        }
        if let Some(ref pid) = snap.project_id {
            let norm = ha_types::canonical_project_id(pid);
            if st.inference_pause.paused_projects.contains_key(norm) {
                return true;
            }
        }
        if let Some(ref ak) = snap.agent_key {
            if st.inference_pause.paused_agents.contains_key(ak.as_str()) {
                return true;
            }
            let norm = ha_types::project_id_from_agent_key(ak);
            if !norm.is_empty() && st.inference_pause.paused_projects.contains_key(norm) {
                return true;
            }
        }
        if let Some(ref owner) = snap.current_owner {
            if st.inference_pause.paused_agents.contains_key(owner.as_str()) {
                return true;
            }
        }
        false
    }

    /// Returns all task IDs currently frozen under global, project, or agent pause so
    /// `compute_in_flight_ticket_ids`, `reconcile_global_ticket_and_bug_states`, and `list_bugs`
    /// preserve their `InProgress` Tickets & Bugs untouched while inference is paused.
    pub(crate) fn collect_paused_task_ids_in_state(st: &TaskSchedulerState) -> HashSet<String> {
        let mut out = HashSet::new();
        for tid in &st.inference_pause.global_frozen_task_ids {
            out.insert(tid.clone());
        }
        for tids in st.inference_pause.paused_projects.values() {
            for tid in tids {
                out.insert(tid.clone());
            }
        }
        for tids in st.inference_pause.paused_agents.values() {
            for tid in tids {
                out.insert(tid.clone());
            }
        }
        out
    }

    fn pause_entry_facts_for_task(
        st: &TaskSchedulerState,
        task_id: &str,
        has_unread_input: bool,
    ) -> ha_operators::fsm::PauseEntryFacts {
        match st.tasks.get(task_id) {
            None => ha_operators::fsm::PauseEntryFacts {
                task_exists: false,
                archived_or_closed: false,
                is_terminal_non_stopped: false,
                status_is_waiting: false,
                has_unread_input: false,
            },
            Some(t) => ha_operators::fsm::PauseEntryFacts {
                task_exists: true,
                archived_or_closed: t.archived || t.stage == Some(TaskStage::Closed),
                is_terminal_non_stopped: t.status.is_terminal() && t.status != TaskStatus::Stopped,
                status_is_waiting: t.status == TaskStatus::Waiting,
                has_unread_input,
            },
        }
    }

    /// Reconciles `inference-pause.json` against live task snapshots during boot recovery.
    /// Clears stale `global_frozen_task_ids` when `global_paused == false`, and prunes missing,
    /// archived, closed, or terminal-non-stopped task IDs via `PAUSE_ENTRY_DISPOSITION_TABLE`.
    pub(crate) fn reconcile_pause_state_against_tasks(&self) -> HashSet<String> {
        let mut st_guard = self.write_scheduler();
        let st = &mut *st_guard;
        let mut dirty = false;

        if !st.inference_pause.global_paused && !st.inference_pause.global_frozen_task_ids.is_empty()
        {
            st.inference_pause.global_frozen_task_ids.clear();
            dirty = true;
        }

        let is_live_frozen = |tasks: &std::collections::HashMap<String, Arc<ha_types::TaskSnapshot>>, tid: &str| {
            let facts = match tasks.get(tid) {
                None => ha_operators::fsm::PauseEntryFacts {
                    task_exists: false,
                    archived_or_closed: false,
                    is_terminal_non_stopped: false,
                    status_is_waiting: false,
                    has_unread_input: false,
                },
                Some(t) => ha_operators::fsm::PauseEntryFacts {
                    task_exists: true,
                    archived_or_closed: t.archived || t.stage == Some(TaskStage::Closed),
                    is_terminal_non_stopped: t.status.is_terminal()
                        && t.status != TaskStatus::Stopped,
                    status_is_waiting: t.status == TaskStatus::Waiting,
                    has_unread_input: false,
                },
            };
            ha_operators::fsm::evaluate_pause_entry_disposition(facts)
                .map(|d| d != ha_operators::fsm::PauseEntryDisposition::PruneStale)
                .unwrap_or(false)
        };

        let tasks_ref = &st.tasks;
        let before_global = st.inference_pause.global_frozen_task_ids.len();
        st.inference_pause
            .global_frozen_task_ids
            .retain(|tid| is_live_frozen(tasks_ref, tid));
        if st.inference_pause.global_frozen_task_ids.len() != before_global {
            dirty = true;
        }
        for tids in st.inference_pause.paused_projects.values_mut() {
            let before = tids.len();
            tids.retain(|tid| is_live_frozen(tasks_ref, tid));
            if tids.len() != before {
                dirty = true;
            }
        }
        for tids in st.inference_pause.paused_agents.values_mut() {
            let before = tids.len();
            tids.retain(|tid| is_live_frozen(tasks_ref, tid));
            if tids.len() != before {
                dirty = true;
            }
        }
        if dirty {
            let snap = st.inference_pause.clone();
            save_inference_pause_state(&self.config.data_root, &snap);
        }
        Self::collect_paused_task_ids_in_state(&st)
    }

    pub(crate) fn resume_candidate_tasks_via_pause_table(
        self: &Arc<Self>,
        candidate_ids: Vec<String>,
    ) -> Vec<String> {
        let mut resumed_ids = Vec::new();
        let mut seen = HashSet::new();
        for tid in candidate_ids {
            if !seen.insert(tid.clone()) {
                continue;
            }
            let has_unread = self.has_unconsumed_midturn_input(&tid);
            let disposition = {
                let st = self.read_scheduler();
                if st
                    .tasks
                    .get(&tid)
                    .is_some_and(|t| Self::is_task_inference_paused_in_state(&st, t))
                {
                    ha_operators::fsm::PauseEntryDisposition::KeepWaitingCleared
                } else {
                    let facts = Self::pause_entry_facts_for_task(&st, &tid, has_unread);
                    ha_operators::fsm::evaluate_pause_entry_disposition(facts)
                        .unwrap_or(ha_operators::fsm::PauseEntryDisposition::PruneStale)
                }
            };
            match disposition {
                ha_operators::fsm::PauseEntryDisposition::EnqueueResume
                | ha_operators::fsm::PauseEntryDisposition::WakeWaitingUnread => {
                    if self.enqueue_without_drain(&tid).unwrap_or(false) {
                        resumed_ids.push(tid);
                    }
                }
                ha_operators::fsm::PauseEntryDisposition::PruneStale
                | ha_operators::fsm::PauseEntryDisposition::KeepWaitingCleared => {}
            }
        }
        self.drain_queue();
        resumed_ids
    }

    /// Pauses inference for an entire project (works whether busy or idle).
    /// Stops active model streams while keeping all Tickets, Bugs, and task contexts intact
    /// so `resume_project` continues directly from the exact frozen state.
    pub async fn pause_project(self: &Arc<Self>, project_id: &str) -> Value {
        let pid = ha_types::canonical_project_id(project_id).to_string();
        let current_status = if self.is_project_paused(&pid) {
            ha_operators::fsm::PauseStatus::Paused
        } else {
            ha_operators::fsm::PauseStatus::Active
        };
        if ha_operators::fsm::evaluate_pause_transition(
            current_status,
            ha_operators::fsm::PauseOp::Pause,
        )
        .is_err()
        {
            let updated = self.get_inference_pause_state();
            return json!({
                "ok": true,
                "projectId": pid,
                "paused": true,
                "alreadyPaused": true,
                "frozenTaskIds": [],
                "frozenDesignIds": [],
                "pauseState": updated,
            });
        }
        let live_ids: Vec<String> = {
            let mut st = self.write_scheduler();
            let ids: Vec<String> = st
                .tasks
                .values()
                .filter(|t| {
                    !t.archived
                        && t.stage != Some(TaskStage::Closed)
                        && !t.is_design_member()
                        && t.project_id
                            .as_deref()
                            .map(|p| ha_types::canonical_project_id(p) == pid)
                            .unwrap_or(false)
                        && matches!(
                            Self::effective_task_status_in_state(&st, t),
                            TaskStatus::Running | TaskStatus::Queued
                        )
                })
                .map(|t| t.task_id.clone())
                .collect();
            let entry = st
                .inference_pause
                .paused_projects
                .entry(pid.clone())
                .or_default();
            for id in &ids {
                if !entry.contains(id) {
                    entry.push(id.clone());
                }
            }
            let snap = st.inference_pause.clone();
            save_inference_pause_state(&self.config.data_root, &snap);
            ids
        };
        let running_design_ids: Vec<String> = self
            .list_design_sessions(Some(&pid))
            .into_iter()
            .filter(|s| s.status == ha_types::DesignSessionStatus::Running)
            .map(|s| s.design_id)
            .collect();
        if !running_design_ids.is_empty() {
            let design_txs: Vec<_> = {
                let mut st = self.write_scheduler();
                running_design_ids
                    .iter()
                    .filter_map(|did| st.design_abort_txs.remove(did))
                    .collect()
            };
            for dtx in design_txs {
                if let Err(_err) = dtx.send(true) {
                    // channel closed, ignore
                }
            }
        }
        if !live_ids.is_empty() {
            if let Err(err) = self
                .stop_task_set_internal(&live_ids, "user_paused_project", false, false)
                .await
            {
                eprintln!("[ha-runtime][pause_control] stop_task_set_internal failed: {err}");
            }
        }
        let updated = self.get_inference_pause_state();
        self.broadcast_update(
            "runtime.pause_updated",
            json!({ "scope": "project", "projectId": pid, "paused": true, "pauseState": updated }),
        );
        json!({
            "ok": true,
            "projectId": pid,
            "paused": true,
            "frozenTaskIds": live_ids,
            "frozenDesignIds": running_design_ids,
            "pauseState": updated,
        })
    }

    fn resume_frozen_tasks_after_unpause(self: &Arc<Self>, frozen_ids: Vec<String>) -> Vec<String> {
        self.resume_candidate_tasks_via_pause_table(frozen_ids)
    }

    /// Resumes inference for a paused project and re-enqueues all frozen tasks in-place.
    /// Clears any stale internal sub-role pause entries (`<pid>:implicit`, `<pid>:auditor`, etc.)
    /// when the project itself is NOT paused (and, when `require_active_interaction_dispatcher` is
    /// set, the project's Interaction Agent is also active/unpaused).
    pub(crate) fn clear_project_internal_subrole_pauses(
        &self,
        project_id: &str,
        require_active_interaction_dispatcher: bool,
    ) -> Vec<String> {
        let pid = ha_types::canonical_project_id(project_id);
        if pid.is_empty() {
            return Vec::new();
        }
        let explicit_key = ha_types::default_explicit_agent_for_project(pid);
        let (cleared_agents, snap_opt) = {
            let mut st = self.write_scheduler();
            if st.inference_pause.paused_projects.contains_key(pid) {
                return Vec::new();
            }
            if require_active_interaction_dispatcher
                && st.inference_pause.paused_agents.contains_key(&explicit_key)
            {
                return Vec::new();
            }
            let matching_keys: Vec<String> = st
                .inference_pause
                .paused_agents
                .keys()
                .filter(|ak| {
                    is_internal_background_agent_key(ak)
                        && ha_types::project_id_from_agent_key(ak) == pid
                })
                .cloned()
                .collect();
            if matching_keys.is_empty() {
                return Vec::new();
            }
            for k in &matching_keys {
                st.inference_pause.paused_agents.remove(k);
            }
            let snap = st.inference_pause.clone();
            save_inference_pause_state(&self.config.data_root, &snap);
            (matching_keys, Some(snap))
        };
        if let Some(updated) = snap_opt {
            for ak in &cleared_agents {
                self.broadcast_update(
                    "runtime.pause_updated",
                    json!({ "scope": "agent", "agentKey": ak, "paused": false, "pauseState": updated }),
                );
            }
        }
        cleared_agents
    }

    pub fn resume_project(self: &Arc<Self>, project_id: &str) -> Value {
        let pid = ha_types::canonical_project_id(project_id).to_string();
        let (has_paused_subagents, has_global_frozen_for_project) = {
            let st = self.read_scheduler();
            let sub = st
                .inference_pause
                .paused_agents
                .keys()
                .any(|ak| ha_types::project_id_from_agent_key(ak) == pid);
            let global_proj = st
                .inference_pause
                .global_frozen_task_ids
                .iter()
                .any(|tid| {
                    st.tasks
                        .get(tid)
                        .is_some_and(|t| self.task_belongs_to_project(t, &pid))
                });
            (sub, global_proj)
        };
        let current_status = if self.is_project_paused(&pid)
            || has_paused_subagents
            || has_global_frozen_for_project
        {
            ha_operators::fsm::PauseStatus::Paused
        } else {
            ha_operators::fsm::PauseStatus::Active
        };
        if ha_operators::fsm::evaluate_pause_transition(
            current_status,
            ha_operators::fsm::PauseOp::Resume,
        )
        .is_err()
        {
            let updated = self.get_inference_pause_state();
            return json!({
                "ok": true,
                "projectId": pid,
                "paused": false,
                "alreadyActive": true,
                "resumedTaskIds": [],
                "resumedDesignIds": [],
                "pauseState": updated,
            });
        }
        let plan = ha_operators::fsm::evaluate_pause_scope_reconcile(
            ha_operators::fsm::PauseScope::Project,
            ha_operators::fsm::PauseOp::Resume,
        )
        .expect("PAUSE_SCOPE_RECONCILE_TABLE covers Project/Resume");
        let frozen_ids: Vec<String> = {
            let mut st = self.write_scheduler();
            let mut ids = if plan.clear_scoped_project {
                st.inference_pause
                    .paused_projects
                    .remove(&pid)
                    .unwrap_or_default()
            } else {
                Vec::new()
            };
            if plan.clear_scoped_project_agents {
                let sub_keys: Vec<String> = st
                    .inference_pause
                    .paused_agents
                    .keys()
                    .filter(|ak| ha_types::project_id_from_agent_key(ak) == pid)
                    .cloned()
                    .collect();
                for sk in sub_keys {
                    if let Some(sub_ids) = st.inference_pause.paused_agents.remove(&sk) {
                        for tid in sub_ids {
                            if !ids.contains(&tid) {
                                ids.push(tid);
                            }
                        }
                    }
                }
            }
            if plan.prune_global_frozen_for_scope {
                let mut kept = Vec::new();
                let current_global =
                    std::mem::take(&mut st.inference_pause.global_frozen_task_ids);
                for tid in current_global {
                    let belongs = st
                        .tasks
                        .get(&tid)
                        .is_some_and(|t| self.task_belongs_to_project(t, &pid));
                    if belongs {
                        if !ids.contains(&tid) {
                            ids.push(tid);
                        }
                    } else {
                        kept.push(tid);
                    }
                }
                st.inference_pause.global_frozen_task_ids = kept;
            }
            let snap = st.inference_pause.clone();
            save_inference_pause_state(&self.config.data_root, &snap);
            for t in st.tasks.values() {
                if !t.archived
                    && t.stage != Some(TaskStage::Closed)
                    && matches!(t.status, TaskStatus::Created | TaskStatus::Queued)
                    && !st.active.contains(&t.task_id)
                    && !st.queue.iter().any(|q| q == &t.task_id)
                    && self.task_belongs_to_project(t, &pid)
                    && !Self::is_task_inference_paused_in_state(&st, t)
                    && !ids.contains(&t.task_id)
                {
                    ids.push(t.task_id.clone());
                }
            }
            ids
        };
        let resumed_ids = self.resume_frozen_tasks_after_unpause(frozen_ids);
        let resumed_design_ids = self.resume_running_design_sessions_for_project(&pid);
        let updated = self.get_inference_pause_state();
        self.broadcast_update(
            "runtime.pause_updated",
            json!({ "scope": "project", "projectId": pid, "paused": false, "pauseState": updated }),
        );
        json!({
            "ok": true,
            "projectId": pid,
            "paused": false,
            "resumedTaskIds": resumed_ids,
            "resumedDesignIds": resumed_design_ids,
            "pauseState": updated,
        })
    }

    /// Pauses inference for a single agent (works whether busy or idle).
    pub async fn pause_agent(self: &Arc<Self>, agent_key: &str) -> Value {
        let ak = agent_key.trim().to_string();
        let current_status = if self
            .read_scheduler()
            .inference_pause
            .paused_agents
            .contains_key(&ak)
        {
            ha_operators::fsm::PauseStatus::Paused
        } else {
            ha_operators::fsm::PauseStatus::Active
        };
        if ha_operators::fsm::evaluate_pause_transition(
            current_status,
            ha_operators::fsm::PauseOp::Pause,
        )
        .is_err()
        {
            let updated = self.get_inference_pause_state();
            return json!({
                "ok": true,
                "agentKey": ak,
                "paused": true,
                "alreadyPaused": true,
                "frozenTaskIds": [],
                "pauseState": updated,
            });
        }
        let live_ids: Vec<String> = {
            let mut st = self.write_scheduler();
            let ids: Vec<String> = st
                .tasks
                .values()
                .filter(|t| {
                    !t.archived
                        && t.stage != Some(TaskStage::Closed)
                        && (t.agent_key.as_deref() == Some(ak.as_str())
                            || t.current_owner.as_deref() == Some(ak.as_str()))
                        && matches!(
                            Self::effective_task_status_in_state(&st, t),
                            TaskStatus::Running | TaskStatus::Queued
                        )
                })
                .map(|t| t.task_id.clone())
                .collect();
            let entry = st
                .inference_pause
                .paused_agents
                .entry(ak.clone())
                .or_default();
            for id in &ids {
                if !entry.contains(id) {
                    entry.push(id.clone());
                }
            }
            let snap = st.inference_pause.clone();
            save_inference_pause_state(&self.config.data_root, &snap);
            ids
        };
        if !live_ids.is_empty() {
            if let Err(err) = self
                .stop_task_set_internal(&live_ids, "user_paused_agent", false, false)
                .await
            {
                eprintln!("[ha-runtime][pause_control] stop_task_set_internal failed: {err}");
            }
        }
        let updated = self.get_inference_pause_state();
        self.broadcast_update(
            "runtime.pause_updated",
            json!({ "scope": "agent", "agentKey": ak, "paused": true, "pauseState": updated }),
        );
        json!({
            "ok": true,
            "agentKey": ak,
            "paused": true,
            "frozenTaskIds": live_ids,
            "pauseState": updated,
        })
    }

    /// Resumes inference for a paused agent and re-enqueues all frozen tasks in-place.
    pub fn resume_agent(self: &Arc<Self>, agent_key: &str) -> Value {
        let ak = agent_key.trim().to_string();
        let (in_paused_agents, has_global_frozen_for_agent) = {
            let st = self.read_scheduler();
            let direct = st.inference_pause.paused_agents.contains_key(&ak);
            let global_ag = st
                .inference_pause
                .global_frozen_task_ids
                .iter()
                .any(|tid| {
                    st.tasks.get(tid).is_some_and(|t| {
                        t.agent_key.as_deref() == Some(ak.as_str())
                            || t.current_owner.as_deref() == Some(ak.as_str())
                    })
                });
            (direct, global_ag)
        };
        let current_status = if in_paused_agents || has_global_frozen_for_agent {
            ha_operators::fsm::PauseStatus::Paused
        } else {
            ha_operators::fsm::PauseStatus::Active
        };
        if ha_operators::fsm::evaluate_pause_transition(
            current_status,
            ha_operators::fsm::PauseOp::Resume,
        )
        .is_err()
        {
            let updated = self.get_inference_pause_state();
            return json!({
                "ok": true,
                "agentKey": ak,
                "paused": false,
                "alreadyActive": true,
                "resumedTaskIds": [],
                "pauseState": updated,
            });
        }
        let plan = ha_operators::fsm::evaluate_pause_scope_reconcile(
            ha_operators::fsm::PauseScope::Agent,
            ha_operators::fsm::PauseOp::Resume,
        )
        .expect("PAUSE_SCOPE_RECONCILE_TABLE covers Agent/Resume");
        let frozen_ids: Vec<String> = {
            let mut st = self.write_scheduler();
            let mut ids = if plan.clear_scoped_agent {
                st.inference_pause
                    .paused_agents
                    .remove(&ak)
                    .unwrap_or_default()
            } else {
                Vec::new()
            };
            if plan.prune_global_frozen_for_scope {
                let mut kept = Vec::new();
                let current_global =
                    std::mem::take(&mut st.inference_pause.global_frozen_task_ids);
                for tid in current_global {
                    let belongs = st.tasks.get(&tid).is_some_and(|t| {
                        t.agent_key.as_deref() == Some(ak.as_str())
                            || t.current_owner.as_deref() == Some(ak.as_str())
                    });
                    if belongs {
                        if !ids.contains(&tid) {
                            ids.push(tid);
                        }
                    } else {
                        kept.push(tid);
                    }
                }
                st.inference_pause.global_frozen_task_ids = kept;
            }
            let snap = st.inference_pause.clone();
            save_inference_pause_state(&self.config.data_root, &snap);
            for t in st.tasks.values() {
                if !t.archived
                    && t.stage != Some(TaskStage::Closed)
                    && matches!(t.status, TaskStatus::Created | TaskStatus::Queued)
                    && !st.active.contains(&t.task_id)
                    && !st.queue.iter().any(|q| q == &t.task_id)
                    && (t.agent_key.as_deref() == Some(ak.as_str())
                        || t.current_owner.as_deref() == Some(ak.as_str()))
                    && !Self::is_task_inference_paused_in_state(&st, t)
                    && !ids.contains(&t.task_id)
                {
                    ids.push(t.task_id.clone());
                }
            }
            ids
        };
        let resumed_ids = self.resume_frozen_tasks_after_unpause(frozen_ids);
        let updated = self.get_inference_pause_state();
        self.broadcast_update(
            "runtime.pause_updated",
            json!({ "scope": "agent", "agentKey": ak, "paused": false, "pauseState": updated }),
        );
        json!({
            "ok": true,
            "agentKey": ak,
            "paused": false,
            "resumedTaskIds": resumed_ids,
            "pauseState": updated,
        })
    }
}

