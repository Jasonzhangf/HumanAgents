//! Single owner for Project-level & Agent-level Inference Pause / Resume
//! (`<data_root>/inference-pause.json`).
//! Pausing a project or agent immediately halts live model inference while preserving the exact
//! scene (journal, checkpoints, Tickets, Bugs, and frozen task IDs) so Resume continues cleanly
//! in-place — works whether the project/agent is currently busy OR idle.

use crate::{KernelRuntime, RuntimeState};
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

pub(crate) fn write_planned_restart_marker(data_root: &Path, reason: &str) {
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
    let _ = std::fs::remove_file(&path);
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
    /// Paused project IDs (`projectId` -> frozen task IDs captured at pause time).
    #[serde(default)]
    pub paused_projects: BTreeMap<String, Vec<String>>,
    /// Paused agent keys (`agentKey` -> frozen task IDs captured at pause time).
    #[serde(default)]
    pub paused_agents: BTreeMap<String, Vec<String>>,
}

pub(crate) fn load_inference_pause_state(data_root: &Path) -> InferencePauseState {
    let path = data_root.join(INFERENCE_PAUSE_FILE);
    match ha_store::read_json_document::<InferencePauseState>(&path) {
        Ok(Some(st)) => st,
        Ok(None) => InferencePauseState::default(),
        Err(err) => {
            eprintln!("[ha-runtime] failed to load inference pause state {}: {err}", path.display());
            InferencePauseState::default()
        }
    }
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
            let mut st = self.write_state();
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
            let _ = dtx.send(true);
        }
        for tx in txs {
            let _ = tx.send(true);
        }
        let deadline = tokio::time::Instant::now()
            + std::time::Duration::from_millis(max_wait_ms.clamp(100, 15_000));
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
        self.read_state().inference_pause.clone()
    }

    pub fn is_project_paused(&self, project_id: &str) -> bool {
        let pid = ha_types::canonical_project_id(project_id);
        self.read_state()
            .inference_pause
            .paused_projects
            .contains_key(pid)
    }

    pub(crate) fn is_agent_paused_in_state(st: &RuntimeState, agent_key: &str) -> bool {
        let ak = agent_key.trim();
        if st.inference_pause.paused_agents.contains_key(ak) {
            return true;
        }
        let pid = ha_types::project_id_from_agent_key(ak);
        !pid.is_empty() && st.inference_pause.paused_projects.contains_key(pid)
    }

    pub fn is_agent_paused(&self, agent_key: &str) -> bool {
        Self::is_agent_paused_in_state(&self.read_state(), agent_key)
    }

    pub(crate) fn is_task_inference_paused_in_state(
        st: &RuntimeState,
        snap: &ha_types::TaskSnapshot,
    ) -> bool {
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

    /// Returns all task IDs currently frozen under a paused project or paused agent so
    /// `compute_in_flight_ticket_ids`, `reconcile_global_ticket_and_bug_states`, and `list_bugs`
    /// preserve their `InProgress` Tickets & Bugs untouched while inference is paused.
    pub(crate) fn collect_paused_task_ids_in_state(st: &RuntimeState) -> HashSet<String> {
        let mut out = HashSet::new();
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
            let mut st = self.write_state();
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
                let mut st = self.write_state();
                running_design_ids
                    .iter()
                    .filter_map(|did| st.design_abort_txs.remove(did))
                    .collect()
            };
            for dtx in design_txs {
                let _ = dtx.send(true);
            }
        }
        if !live_ids.is_empty() {
            let _ = self
                .stop_task_set_internal(&live_ids, "user_paused_project", false, false)
                .await;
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
        let mut resumed_ids = Vec::new();
        for tid in frozen_ids {
            let can_resume = {
                let st = self.read_state();
                st.tasks.get(&tid).map_or(false, |t| {
                    !t.archived
                        && t.stage != Some(TaskStage::Closed)
                        && !Self::is_task_inference_paused_in_state(&st, t)
                        && (!t.status.is_terminal() || t.status == TaskStatus::Stopped)
                })
            };
            if can_resume && self.enqueue_without_drain(&tid).unwrap_or(false) {
                resumed_ids.push(tid);
            }
        }
        self.drain_queue();
        resumed_ids
    }

    /// Resumes inference for a paused project and re-enqueues all frozen tasks in-place.
    pub fn resume_project(self: &Arc<Self>, project_id: &str) -> Value {
        let pid = ha_types::canonical_project_id(project_id).to_string();
        let current_status = if self.is_project_paused(&pid) {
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
        let frozen_ids: Vec<String> = {
            let mut st = self.write_state();
            let mut ids = st
                .inference_pause
                .paused_projects
                .remove(&pid)
                .unwrap_or_default();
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
            .read_state()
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
            let mut st = self.write_state();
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
            let _ = self
                .stop_task_set_internal(&live_ids, "user_paused_agent", false, false)
                .await;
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
        let current_status = if self
            .read_state()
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
        let frozen_ids: Vec<String> = {
            let mut st = self.write_state();
            let mut ids = st
                .inference_pause
                .paused_agents
                .remove(&ak)
                .unwrap_or_default();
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

#[cfg(test)]
mod tests {
    use super::*;
    use ha_config::{resolve_kernel_config, ConfigOverrides};

    #[tokio::test]
    async fn project_and_agent_pause_freeze_scene_and_resume_in_place() {
        let dir = std::env::temp_dir().join(format!(
            "ha-pause-ctrl-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let proj_dir = dir.join("demo");
        std::fs::create_dir_all(&proj_dir).unwrap();
        let make_cfg = || {
            resolve_kernel_config(Some(ConfigOverrides {
                data_root: Some(dir.clone()),
                provider: Some("fake".into()),
                ..Default::default()
            }))
        };
        let rt = KernelRuntime::new(make_cfg(), true);
        let ws = rt.create_workspace("demo", &proj_dir.display().to_string());
        let proj_id = ws.projects[0].id.clone();

        // 1) Pause while idle works cleanly and blocks new queued tasks from starting
        let p_idle = rt.pause_project(&proj_id).await;
        assert_eq!(p_idle["paused"], true);
        assert!(rt.is_project_paused(&proj_id));
        assert!(rt.is_agent_paused(&format!("{proj_id}:explicit")));

        let bug = rt
            .create_bug(
                Some(&proj_id),
                ha_types::BugKind::Bug,
                "Paused project bug",
                "desc",
                Some("p1"),
                Some("test"),
                vec![],
                vec![],
                "tester",
            )
            .unwrap();
        let disp = rt
            .dispatch_bugs_to_implicit(&[bug.bug_id.clone()], "auto-dispatch")
            .unwrap();
        let tid = disp["dispatched"][0]["taskId"].as_str().unwrap().to_string();
        assert!(rt.list_structured_tickets(Some(&proj_id)).is_empty());
        assert_eq!(rt.get_task(&tid).unwrap().snapshot.bug_ids, vec![bug.bug_id.clone()]);
        // Because project is paused, `drain_queue` must NOT move `tid` into `st.active`!
        assert!(
            !rt.read_state().active.contains(&tid),
            "paused project must NOT start inference for queued task"
        );

        // 2) Pause persists across daemon restart
        let rt_restarted = KernelRuntime::new(make_cfg(), true);
        assert!(rt_restarted.is_project_paused(&proj_id));

        // 3) Pause while busy freezes an actively running task & preserves Bug/Ticket InProgress
        rt.resume_project(&proj_id);
        assert!(!rt.is_project_paused(&proj_id));
        let bug2 = rt
            .create_bug(
                Some(&proj_id),
                ha_types::BugKind::Bug,
                "Active running bug to freeze",
                "desc 2",
                Some("p1"),
                Some("test"),
                vec![],
                vec![],
                "tester",
            )
            .unwrap();
        let tkt2 = rt
            .create_structured_ticket_with_wakeup_opt(
                &proj_id,
                "bug",
                "Active ticket",
                "desc 2",
                Some(&format!("{proj_id}:explicit")),
                ha_types::DEFAULT_CEO_AGENT_KEY,
                None,
                &[bug2.bug_id.clone()],
                None,
                true,
            )
            .unwrap();
        let running_task = rt
            .create_task(
                crate::TaskCreateInput {
                    title: "Running implicit task".into(),
                    directive: "work in progress".into(),
                    project_id: Some(proj_id.clone()),
                    ticket_id: Some(tkt2.ticket_id.clone()),
                    initial_owner: Some(format!("{proj_id}:implicit")),
                    agent_key: Some(format!("{proj_id}:implicit")),
                    ..Default::default()
                },
                false,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap();
        let tid2 = running_task.snapshot.task_id.clone();
        let _ = rt.update_structured_ticket(
            &tkt2.ticket_id,
            &format!("{proj_id}:explicit"),
            Some(ha_types::TicketStatus::InProgress),
            Some(&tid2),
            None,
        );
        {
            let mut st = rt.write_state();
            st.active.insert(tid2.clone());
            if let Some(s) = st.tasks.get_mut(&tid2) {
                s.status = TaskStatus::Running;
            }
        }
        let p_busy = rt.pause_project(&proj_id).await;
        assert!(
            p_busy["frozenTaskIds"]
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v.as_str() == Some(tid2.as_str())),
            "frozenTaskIds must include active task {tid2}: {p_busy}"
        );
        let rec = rt.reconcile_global_ticket_and_bug_states();
        assert_eq!(rec["reconciledTickets"], 0, "paused project tickets must stay InProgress: {rec}");
        assert_eq!(rec["reconciledBugs"], 0, "paused project bugs must stay InProgress: {rec}");
        assert_eq!(
            rt.get_bug(&bug2.bug_id).unwrap().status,
            ha_types::BugStatus::InProgress
        );

        // 4) Resume restores the exact frozen task in-place
        let res = rt.resume_project(&proj_id);
        assert_eq!(res["paused"], false);
        assert!(
            res["resumedTaskIds"]
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v.as_str() == Some(tid2.as_str())),
            "resumedTaskIds must restore frozen task {tid2}: {res}"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn graceful_restart_freeze_blocks_new_dequeues_flushes_active_turns_and_preserves_recovery() {
        let dir = std::env::temp_dir().join(format!(
            "ha-graceful-freeze-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let proj_dir = dir.join("demo");
        std::fs::create_dir_all(&proj_dir).unwrap();
        let make_cfg = || {
            resolve_kernel_config(Some(ConfigOverrides {
                data_root: Some(dir.clone()),
                provider: Some("fake".into()),
                ..Default::default()
            }))
        };

        let task_id = {
            let rt = KernelRuntime::new(make_cfg(), true);
            let ws = rt.create_workspace("demo", &proj_dir.display().to_string());
            let proj_id = ws.projects[0].id.clone();
            let created = rt
                .create_task(
                    crate::TaskCreateInput {
                        title: "Active turn before restart".into(),
                        directive: "keep going after restart".into(),
                        project_id: Some(proj_id.clone()),
                        initial_owner: Some(format!("{proj_id}:implicit")),
                        agent_key: Some(format!("{proj_id}:implicit")),
                        ..Default::default()
                    },
                    false,
                    crate::CreateTrustLevel::Internal,
                )
                .unwrap();
            let tid = created.snapshot.task_id.clone();
            // Simulate an in-flight turn (`task.started` persisted, live abort_tx + done_notify)
            let mut m = BTreeMap::new();
            m.insert("status".into(), Value::String("running".into()));
            let _ = rt.store.append(&rt.store.journal_path(&tid), "task.started", m);
            let (tx, mut rx) = tokio::sync::watch::channel(false);
            let done = Arc::new(tokio::sync::Notify::new());
            let done_clone = Arc::clone(&done);
            let (design_tx, design_rx) = tokio::sync::watch::channel(false);
            let design_id = "design-freeze-test".to_string();
            {
                let mut st = rt.write_state();
                st.active.insert(tid.clone());
                st.abort_txs.insert(tid.clone(), tx);
                st.done_notifies.insert(tid.clone(), done);
                st.design_abort_txs.insert(design_id.clone(), design_tx);
            }
            // Spawn mock turn that observes abort_rx and signals done_notify cleanly
            tokio::spawn(async move {
                if rx.changed().await.is_ok() && *rx.borrow() {
                    done_clone.notify_waiters();
                }
            });

            let freeze_res = rt
                .freeze_for_graceful_restart("ota_apply_restart", 2000)
                .await;
            assert!(rt.is_restarting_freeze());
            assert_eq!(freeze_res["settledCount"], 1);
            assert_eq!(freeze_res["frozenActiveTaskIds"][0], tid);
            assert_eq!(freeze_res["frozenDesignIds"][0], design_id);
            assert!(
                *design_rx.borrow(),
                "graceful restart freeze must also signal active design session loops"
            );
            tid
        };

        // New daemon boots un-frozen and automatically resumes the task in-place!
        let rt_next = KernelRuntime::new(make_cfg(), false);
        assert!(
            !rt_next.is_restarting_freeze(),
            "fresh runtime must boot un-frozen"
        );
        let recovered = rt_next.get_task(&task_id).expect("task exists after boot");
        assert_ne!(
            recovered.snapshot.status,
            TaskStatus::Stopped,
            "gracefully frozen task must resume automatically on new runtime boot"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn resume_project_and_agent_also_enqueue_tasks_created_while_paused() {
        let dir = std::env::temp_dir().join(format!(
            "ha-pause-created-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let cfg = resolve_kernel_config(Some(ConfigOverrides {
            data_root: Some(dir.clone()),
            provider: Some("fake".into()),
            ..Default::default()
        }));
        let rt = KernelRuntime::new(cfg, true);
        let ws = rt.create_workspace("pause-proj", dir.to_str().unwrap());
        let proj_id = ws.projects[0].id.clone();

        let _ = rt.pause_project(&proj_id).await;
        // Task created WHILE project is paused stays in `Created` (auto_dispatch skips enqueue).
        let created_while_paused = rt
            .create_task(
                ha_operators::task_ops::TaskCreateInput {
                    title: "Created while paused".into(),
                    directive: "run after resume".into(),
                    project_id: Some(proj_id.clone()),
                    creator_id: Some("user".into()),
                    initial_owner: Some(format!("{proj_id}:implicit")),
                    agent_key: Some(format!("{proj_id}:implicit")),
                    ..Default::default()
                },
                true,
                crate::CreateTrustLevel::Internal,
            )
            .unwrap()
            .snapshot;
        assert_eq!(created_while_paused.status, TaskStatus::Created);

        let resume_res = rt.resume_project(&proj_id);
        let resumed_ids = resume_res["resumedTaskIds"].as_array().unwrap();
        assert!(
            resumed_ids.iter().any(|v| v.as_str() == Some(created_while_paused.task_id.as_str())),
            "resume_project must enqueue tasks created while paused: {resume_res}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
