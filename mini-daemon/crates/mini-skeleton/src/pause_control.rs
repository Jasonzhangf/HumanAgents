//! Single authoritative pause, emergency-brake, and startup-inference-gate control plane.
//! Persists legacy-compatible `<data_root>/inference-pause.json` and
//! `<data_root>/startup-inference-gate.json`, delegates reconciliation decisions to
//! `mini_operators` pure tables, and wakes `queue_pump` on every resume path.

use crate::projection::is_task_archived;
use crate::runtime::MiniRuntime;
use crate::util::{log_warn, now_rfc3339};
use mini_config::{TaskEvent, TaskSnapshot, TaskStage, TaskStatus};
use mini_operators::{
    evaluate_pause_entry_disposition, evaluate_pause_scope_reconcile, PauseEntryDisposition,
    PauseEntryFacts, PauseOp, PauseScope,
};
use mini_store::JsonlStore;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::Ordering;

/// Legacy-compatible `<data_root>/inference-pause.json` ledger.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InferencePauseState {
    #[serde(default)]
    pub global_paused: bool,
    #[serde(default)]
    pub global_frozen_task_ids: Vec<String>,
    #[serde(default)]
    pub paused_projects: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    pub paused_agents: BTreeMap<String, Vec<String>>,
}

/// Legacy-compatible `<data_root>/startup-inference-gate.json` state.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StartupInferenceGateState {
    #[serde(default)]
    pub paused: bool,
    #[serde(default)]
    pub deferred: bool,
    #[serde(default)]
    pub recent_restarts: usize,
    #[serde(default)]
    pub window_minutes: u64,
    #[serde(default)]
    pub pending_task_ids: Vec<String>,
    #[serde(default)]
    pub pending_wake_holders: Vec<Value>,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub triggered_at: Option<String>,
}

fn parse_scope_map(val: Option<&Value>) -> BTreeMap<String, Vec<String>> {
    let mut out = BTreeMap::new();
    let Some(obj) = val.and_then(Value::as_object) else {
        return out;
    };
    for (key, entry) in obj {
        let trimmed = key.trim();
        if trimmed.is_empty() {
            continue;
        }
        match entry {
            Value::Bool(false) | Value::Null => continue,
            Value::Bool(true) => {
                out.insert(trimmed.to_string(), Vec::new());
            }
            Value::Array(arr) => {
                let ids: Vec<String> = arr
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned)
                    .collect();
                out.insert(trimmed.to_string(), ids);
            }
            Value::String(s) => {
                let id = s.trim();
                let ids = if id.is_empty() {
                    Vec::new()
                } else {
                    vec![id.to_string()]
                };
                out.insert(trimmed.to_string(), ids);
            }
            _ => {
                out.insert(trimmed.to_string(), Vec::new());
            }
        }
    }
    out
}

impl InferencePauseState {
    /// Lenient loader accepting both legacy `{ "proj": ["t1"] }` and `{ "proj": true }`
    /// as well as `"paused"` alias for `"globalPaused"`.
    pub fn from_value(v: &Value) -> Self {
        let global_paused = v.get("globalPaused").and_then(Value::as_bool).unwrap_or(false)
            || v.get("paused").and_then(Value::as_bool).unwrap_or(false);
        let global_frozen_task_ids = v
            .get("globalFrozenTaskIds")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        Self {
            global_paused,
            global_frozen_task_ids,
            paused_projects: parse_scope_map(v.get("pausedProjects")),
            paused_agents: parse_scope_map(v.get("pausedAgents")),
        }
    }

    pub fn load_from_store(store: &JsonlStore) -> Self {
        store
            .load_inference_pause()
            .ok()
            .flatten()
            .map(|v| Self::from_value(&v))
            .unwrap_or_default()
    }

    pub fn to_value(&self) -> Value {
        serde_json::to_value(self).unwrap_or_else(|_| {
            json!({
                "globalPaused": self.global_paused,
                "globalFrozenTaskIds": self.global_frozen_task_ids,
                "pausedProjects": self.paused_projects,
                "pausedAgents": self.paused_agents,
            })
        })
    }

    pub fn has_any_entries(&self) -> bool {
        self.global_paused
            || !self.global_frozen_task_ids.is_empty()
            || !self.paused_projects.is_empty()
            || !self.paused_agents.is_empty()
    }

    pub fn all_frozen_task_ids(&self) -> BTreeSet<String> {
        let mut ids = BTreeSet::new();
        for tid in &self.global_frozen_task_ids {
            ids.insert(tid.clone());
        }
        for list in self.paused_projects.values() {
            for tid in list {
                ids.insert(tid.clone());
            }
        }
        for list in self.paused_agents.values() {
            for tid in list {
                ids.insert(tid.clone());
            }
        }
        ids
    }

    pub fn is_task_paused(&self, task: &TaskSnapshot, agent_key: &str) -> bool {
        if self.global_paused
            || self
                .global_frozen_task_ids
                .iter()
                .any(|id| id == &task.task_id)
        {
            return true;
        }
        if let Some(pid) = task.project_id.as_deref().filter(|s| !s.is_empty()) {
            if self.paused_projects.contains_key(pid) {
                return true;
            }
        }
        if !agent_key.is_empty() {
            if self.paused_agents.contains_key(agent_key) {
                return true;
            }
            if let Some((proj, _)) = agent_key.split_once(':') {
                if !proj.is_empty() && self.paused_projects.contains_key(proj) {
                    return true;
                }
            }
        }
        if !task.current_owner.is_empty() && self.paused_agents.contains_key(&task.current_owner) {
            return true;
        }
        false
    }

    /// Remove `task_id` from every frozen list; returns true if anything changed.
    pub fn remove_task_id(&mut self, task_id: &str) -> bool {
        let mut changed = false;
        let before = self.global_frozen_task_ids.len();
        self.global_frozen_task_ids.retain(|id| id != task_id);
        if self.global_frozen_task_ids.len() != before {
            changed = true;
        }
        for list in self.paused_projects.values_mut() {
            let b = list.len();
            list.retain(|id| id != task_id);
            if list.len() != b {
                changed = true;
            }
        }
        for list in self.paused_agents.values_mut() {
            let b = list.len();
            list.retain(|id| id != task_id);
            if list.len() != b {
                changed = true;
            }
        }
        changed
    }
}

impl StartupInferenceGateState {
    pub fn load_from_store(store: &JsonlStore) -> Self {
        store
            .load_startup_gate()
            .ok()
            .flatten()
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default()
    }

    pub fn is_blocking(&self) -> bool {
        self.paused || self.deferred || !self.pending_task_ids.is_empty()
    }

    pub fn is_task_gated(&self, task_id: &str) -> bool {
        self.paused || self.pending_task_ids.iter().any(|id| id == task_id)
    }
}

pub fn is_task_gated(gate: &StartupInferenceGateState, task_id: &str) -> bool {
    gate.is_task_gated(task_id)
}

pub fn infer_task_agent_key(task: &TaskSnapshot) -> String {
    if let Some(k) = task
        .extra
        .get("agentKey")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        return k.to_string();
    }
    if !task.current_owner.is_empty() {
        return task.current_owner.clone();
    }
    if let Some(proj) = task.project_id.as_deref().filter(|s| !s.is_empty()) {
        return format!("{proj}:explicit");
    }
    "global:ceo".to_string()
}

fn task_belongs_to_project(task: &TaskSnapshot, project_id: &str) -> bool {
    if task.project_id.as_deref() == Some(project_id) {
        return true;
    }
    let ak = infer_task_agent_key(task);
    ak.split(':').next() == Some(project_id)
}

fn task_belongs_to_agent(task: &TaskSnapshot, agent_key: &str) -> bool {
    task.current_owner == agent_key || infer_task_agent_key(task) == agent_key
}

fn is_internal_subrole_agent(agent_key: &str) -> bool {
    !matches!(agent_key.rsplit(':').next(), Some("explicit") | Some("ceo"))
}

fn agent_key_project(agent_key: &str) -> &str {
    agent_key.split(':').next().unwrap_or("")
}

fn push_unique(list: &mut Vec<String>, id: &str) {
    if !list.iter().any(|existing| existing == id) {
        list.push(id.to_string());
    }
}

fn collect_live_descendants(
    tasks: &BTreeMap<String, TaskSnapshot>,
    roots: &[String],
) -> Vec<String> {
    let mut visited: BTreeSet<String> = roots.iter().cloned().collect();
    let mut frontier: Vec<String> = roots.to_vec();
    let mut descendants = Vec::new();
    while let Some(parent_id) = frontier.pop() {
        for task in tasks.values() {
            if is_task_archived(task) || task.stage == TaskStage::Closed {
                continue;
            }
            if task.parent_task_id.as_deref() == Some(parent_id.as_str())
                && visited.insert(task.task_id.clone())
            {
                descendants.push(task.task_id.clone());
                frontier.push(task.task_id.clone());
            }
        }
    }
    descendants
}

fn pause_entry_facts(
    task: Option<&TaskSnapshot>,
    has_unread_input: bool,
    is_explicitly_frozen: bool,
) -> PauseEntryFacts {
    match task {
        None => PauseEntryFacts {
            task_exists: false,
            archived: false,
            is_terminal_non_stopped: false,
            status_is_waiting: false,
            has_unread_input: false,
            is_explicitly_frozen,
            stage_is_closed: false,
        },
        Some(t) => PauseEntryFacts {
            task_exists: true,
            archived: is_task_archived(t),
            is_terminal_non_stopped: matches!(t.status, TaskStatus::Succeeded | TaskStatus::Failed),
            status_is_waiting: t.status == TaskStatus::Waiting,
            has_unread_input,
            is_explicitly_frozen,
            stage_is_closed: t.stage == TaskStage::Closed,
        },
    }
}

fn has_unread_inbound_input(store: &JsonlStore, task_id: &str) -> bool {
    let Ok((entries, _, _)) = store.read_journal_tail(task_id, 24, 32 * 1024) else {
        return false;
    };
    let mut unread = false;
    for e in entries {
        match e.kind.as_str() {
            "task.input" | "task.steered" | "steer" => unread = true,
            "turn.end" | "turn.completed" | "task.stopped" | "task.closed" | "task.waiting" => {
                unread = false
            }
            _ => {}
        }
    }
    unread
}

/// Reconcile `inference-pause.json` against live task snapshots and persist if dirty.
/// Shared by boot recovery and runtime reconciliation (single source of truth).
pub(crate) fn reconcile_pause_state_in_store(
    store: &JsonlStore,
    tasks: &BTreeMap<String, TaskSnapshot>,
) -> InferencePauseState {
    let mut state = InferencePauseState::load_from_store(store);
    let mut dirty = false;

    if !state.global_paused && !state.global_frozen_task_ids.is_empty() {
        state.global_frozen_task_ids.clear();
        dirty = true;
    }

    let is_live_frozen = |tid: &str| {
        let facts = pause_entry_facts(tasks.get(tid), false, true);
        evaluate_pause_entry_disposition(facts)
            .map(|d| d != PauseEntryDisposition::PruneStale)
            .unwrap_or(false)
    };

    let before_g = state.global_frozen_task_ids.len();
    state.global_frozen_task_ids.retain(|tid| is_live_frozen(tid));
    if state.global_frozen_task_ids.len() != before_g {
        dirty = true;
    }
    for list in state.paused_projects.values_mut() {
        let b = list.len();
        list.retain(|tid| is_live_frozen(tid));
        if list.len() != b {
            dirty = true;
        }
    }
    for list in state.paused_agents.values_mut() {
        let b = list.len();
        list.retain(|tid| is_live_frozen(tid));
        if list.len() != b {
            dirty = true;
        }
    }
    let before_a = state.paused_agents.len();
    let projects_ref = &state.paused_projects;
    state.paused_agents.retain(|ak, tids| {
        if !is_internal_subrole_agent(ak) || !tids.is_empty() {
            return true;
        }
        let pid = agent_key_project(ak);
        !pid.is_empty() && projects_ref.contains_key(pid)
    });
    if state.paused_agents.len() != before_a {
        dirty = true;
    }
    if dirty {
        if let Err(err) = store.save_inference_pause(&state.to_value()) {
            log_warn("save reconciled inference-pause.json", err);
        }
    }
    state
}

impl MiniRuntime {
    pub fn load_inference_pause_state(&self) -> InferencePauseState {
        InferencePauseState::load_from_store(&self.store)
    }

    pub fn save_inference_pause_state(&self, state: &InferencePauseState) {
        if let Err(err) = self.store.save_inference_pause(&state.to_value()) {
            log_warn("save inference-pause.json", err);
        }
    }

    pub fn load_startup_gate_state(&self) -> StartupInferenceGateState {
        StartupInferenceGateState::load_from_store(&self.store)
    }

    pub fn save_startup_gate_state(&self, gate: &StartupInferenceGateState) {
        if gate.is_blocking() {
            let val = serde_json::to_value(gate).unwrap_or_else(|_| json!(gate));
            if let Err(err) = self.store.save_startup_gate(&val) {
                log_warn("save startup-inference-gate.json", err);
            }
        } else if let Err(err) = self.store.remove_startup_gate() {
            log_warn("remove startup-inference-gate.json", err);
        }
    }

    /// Remove `task_id` from any pause frozen list when a human explicitly resumes that task.
    pub fn clear_task_from_pause_entries(&self, task_id: &str) {
        let mut state = self.load_inference_pause_state();
        if state.remove_task_id(task_id) {
            self.save_inference_pause_state(&state);
        }
    }

    /// Reconcile `inference-pause.json` against live task snapshots during boot recovery.
    /// Returns all surviving frozen task IDs.
    pub fn reconcile_pause_state_on_boot(
        &self,
        tasks: &BTreeMap<String, TaskSnapshot>,
    ) -> BTreeSet<String> {
        reconcile_pause_state_in_store(&self.store, tasks).all_frozen_task_ids()
    }

    fn broadcast_pause_event(&self, event: &'static str, payload: &Value) {
        if let Err(err) = self
            .sse
            .publish(event, mini_config::EventScope::default(), payload)
        {
            log_warn(&format!("publish {event} sse"), err);
        }
    }

    fn stop_task_ids_for_pause(&self, task_ids: &[String], reason: &str) -> Vec<String> {
        let mut stopped = Vec::new();
        let mut seen = BTreeSet::new();
        for tid in task_ids {
            if !seen.insert(tid.clone()) {
                continue;
            }
            let _signaled = self.scheduler.stop(tid, reason);
            let Ok(Some(existing)) = self.ensure_task_loaded(tid) else {
                continue;
            };
            if is_task_archived(&existing)
                || matches!(existing.status, TaskStatus::Succeeded | TaskStatus::Failed)
            {
                continue;
            }
            let stamp = now_rfc3339();
            let updated = match self.cas_update_task_with_retry(tid, existing.owner_epoch, |t| {
                mini_operators::apply_task_event(&mut t.status, TaskEvent::Stop);
                t.stage = TaskStage::Dispatching;
                t.updated_at = stamp.clone();
                t.extra.insert("pausedFreeze".to_string(), Value::Bool(true));
            }) {
                Ok(u) => u,
                Err(err) => {
                    log_warn(&format!("stop_task_ids_for_pause cas {tid}"), err);
                    continue;
                }
            };
            if let Err(err) = self.store.append_journal_entry(
                tid,
                "task.stopped",
                BTreeMap::from([
                    ("reason".to_string(), json!(reason)),
                    ("paused".to_string(), json!(true)),
                    ("stage".to_string(), json!("dispatching")),
                ]),
            ) {
                log_warn(&format!("append task.stopped for {tid}"), err);
            }
            self.publish_task_updated_inline(&updated);
            stopped.push(tid.clone());
        }
        if !stopped.is_empty() {
            self.sync_active_tasks_index();
        }
        stopped
    }

    /// Resume eligible candidate task IDs using `PAUSE_ENTRY_DISPOSITION_TABLE`,
    /// preserving any still-paused or startup-gated tasks and waking `queue_pump`.
    pub fn resume_candidate_tasks(
        &self,
        candidate_ids: Vec<String>,
        explicit_frozen: &BTreeSet<String>,
        reason: &str,
    ) -> Vec<String> {
        let pause = self.load_inference_pause_state();
        let gate = self.load_startup_gate_state();
        let mut resumed = Vec::new();
        let mut seen = BTreeSet::new();
        for tid in candidate_ids {
            if !seen.insert(tid.clone()) {
                continue;
            }
            if gate.is_task_gated(&tid) {
                continue;
            }
            let task_opt = match self.ensure_task_loaded(&tid) {
                Ok(opt) => opt,
                Err(err) => {
                    log_warn(&format!("resume load task {tid}"), err);
                    continue;
                }
            };
            if let Some(ref task) = task_opt {
                let ak = infer_task_agent_key(task);
                if pause.is_task_paused(task, &ak) {
                    continue;
                }
                if self.scheduler.is_active(&tid) {
                    continue;
                }
            }
            let unread = has_unread_inbound_input(&self.store, &tid);
            let facts = pause_entry_facts(
                task_opt.as_ref(),
                unread,
                explicit_frozen.contains(&tid),
            );
            let disposition = match evaluate_pause_entry_disposition(facts) {
                Ok(d) => d,
                Err(err) => {
                    log_warn(&format!("pause disposition error for {tid}"), err);
                    PauseEntryDisposition::PruneStale
                }
            };
            if !matches!(
                disposition,
                PauseEntryDisposition::EnqueueResume | PauseEntryDisposition::WakeWaitingUnread
            ) {
                continue;
            }
            let Some(existing) = task_opt else { continue };
            let was_stopped = matches!(
                existing.status,
                TaskStatus::Stopped | TaskStatus::Succeeded | TaskStatus::Failed
            );
            let stamp = now_rfc3339();
            let updated = match self.cas_update_task_with_retry(&tid, existing.owner_epoch, |t| {
                mini_operators::apply_task_event(&mut t.status, TaskEvent::Resume);
                t.stage = TaskStage::Dispatching;
                t.updated_at = stamp.clone();
                t.extra.remove("pausedFreeze");
            }) {
                Ok(u) => u,
                Err(err) => {
                    log_warn(&format!("resume cas update {tid}"), err);
                    continue;
                }
            };
            let (ev_kind, ev_data) = if was_stopped {
                (
                    "task.reopened",
                    BTreeMap::from([
                        ("reason".to_string(), json!(reason)),
                        ("fromStatus".to_string(), json!("stopped")),
                    ]),
                )
            } else {
                (
                    "task.queued",
                    BTreeMap::from([("reason".to_string(), json!(reason))]),
                )
            };
            if let Err(err) = self.store.append_journal_entry(&tid, ev_kind, ev_data) {
                log_warn(&format!("append {ev_kind} for {tid}"), err);
            }
            if let Ok(mut guard) = self.resumed_task_ids.lock() {
                guard.insert(tid.clone());
            }
            self.publish_task_updated_inline(&updated);
            resumed.push(tid);
        }
        if !resumed.is_empty() {
            self.sync_active_tasks_index();
            self.queue_notify.notify_one();
        }
        resumed
    }

    /// Global emergency pause: stop all live tasks, persist `inference-pause.json`, and broadcast SSE.
    pub fn stop_all_reasoning(&self, reason: &str) -> Value {
        let mut live_ids: BTreeSet<String> = self
            .scheduler
            .active_tasks()
            .into_iter()
            .map(|a| a.task_id)
            .collect();
        let snap = self.store.snapshot();
        for t in snap.tasks.values() {
            if !is_task_archived(t)
                && t.stage != TaskStage::Closed
                && matches!(
                    t.status,
                    TaskStatus::Running | TaskStatus::Queued | TaskStatus::Created
                )
            {
                live_ids.insert(t.task_id.clone());
            }
        }
        let ids_vec: Vec<String> = live_ids.into_iter().collect();
        let stopped = self.stop_task_ids_for_pause(&ids_vec, reason);
        let plan = match evaluate_pause_scope_reconcile(PauseScope::Global, PauseOp::Pause) {
            Ok(p) => p,
            Err(err) => return json!({ "ok": false, "error": err }),
        };
        let mut state = self.load_inference_pause_state();
        if let Some(flag) = plan.set_global_paused {
            state.global_paused = flag;
        }
        for tid in &stopped {
            push_unique(&mut state.global_frozen_task_ids, tid);
        }
        self.save_inference_pause_state(&state);
        self.sync_active_tasks_index();
        let pause_json = state.to_value();
        self.broadcast_pause_event(
            "runtime.pause_updated",
            &json!({ "scope": "all", "paused": true, "pauseState": pause_json }),
        );
        self.broadcast_pause_event(
            "runtime.emergency_stop",
            &json!({ "stoppedTaskIds": stopped, "reason": reason }),
        );
        json!({
            "ok": true,
            "stoppedTaskIds": stopped,
            "count": stopped.len(),
            "pauseState": state,
        })
    }

    /// Global resume: clear `inference-pause.json`, re-enqueue frozen + non-closed `Stopped`
    /// tasks, and wake `queue_pump`.
    pub fn resume_all_reasoning(&self) -> Value {
        self.restarting_freeze.store(false, Ordering::SeqCst);
        let plan = match evaluate_pause_scope_reconcile(PauseScope::Global, PauseOp::Resume) {
            Ok(p) => p,
            Err(err) => return json!({ "ok": false, "error": err }),
        };
        let mut state = self.load_inference_pause_state();
        let had_entries = state.has_any_entries();
        let mut explicit_frozen = BTreeSet::new();
        let mut candidates = Vec::new();
        if plan.clear_global_frozen_all {
            for tid in std::mem::take(&mut state.global_frozen_task_ids) {
                explicit_frozen.insert(tid.clone());
                candidates.push(tid);
            }
        }
        if plan.clear_all_projects {
            for (_, tids) in std::mem::take(&mut state.paused_projects) {
                for tid in tids {
                    explicit_frozen.insert(tid.clone());
                    candidates.push(tid);
                }
            }
        }
        if plan.clear_all_agents {
            for (_, tids) in std::mem::take(&mut state.paused_agents) {
                for tid in tids {
                    explicit_frozen.insert(tid.clone());
                    candidates.push(tid);
                }
            }
        }
        if let Some(flag) = plan.set_global_paused {
            state.global_paused = flag;
        }
        self.save_inference_pause_state(&state);

        let snap = self.store.snapshot();
        for t in snap.tasks.values() {
            if is_task_archived(t) || t.stage == TaskStage::Closed {
                continue;
            }
            let is_resumable = t.status == TaskStatus::Stopped
                || (had_entries
                    && matches!(t.status, TaskStatus::Created | TaskStatus::Queued)
                    && !self.scheduler.is_active(&t.task_id));
            if is_resumable {
                candidates.push(t.task_id.clone());
            }
        }

        let pause_json = state.to_value();
        self.broadcast_pause_event(
            "runtime.pause_updated",
            &json!({ "scope": "all", "paused": false, "pauseState": pause_json }),
        );
        let resumed = self.resume_candidate_tasks(candidates, &explicit_frozen, "resume_all");
        self.queue_notify.notify_one();
        self.broadcast_pause_event(
            "runtime.resumed_all",
            &json!({ "resumedTaskIds": resumed }),
        );
        json!({
            "ok": true,
            "resumedTaskIds": resumed,
            "count": resumed.len(),
            "pauseState": state,
        })
    }

    fn pause_scoped(
        &self,
        is_project: bool,
        scope_key: &str,
        stop_reason: &str,
    ) -> Value {
        let key = scope_key.trim().to_string();
        let (scope_name, id_field) = if is_project {
            ("project", "projectId")
        } else {
            ("agent", "agentKey")
        };
        let mut state = self.load_inference_pause_state();
        let already = if is_project {
            state.paused_projects.contains_key(&key)
        } else {
            state.paused_agents.contains_key(&key)
        };
        if already {
            return json!({
                "ok": true,
                id_field: key,
                "paused": true,
                "alreadyPaused": true,
                "frozenTaskIds": [],
                "pauseState": state,
            });
        }
        let snap = self.store.snapshot();
        let live_ids: Vec<String> = snap
            .tasks
            .values()
            .filter(|t| {
                let matches_scope = if is_project {
                    task_belongs_to_project(t, &key)
                } else {
                    task_belongs_to_agent(t, &key)
                };
                !is_task_archived(t)
                    && t.stage != TaskStage::Closed
                    && matches_scope
                    && matches!(
                        t.status,
                        TaskStatus::Running | TaskStatus::Queued | TaskStatus::Created
                    )
            })
            .map(|t| t.task_id.clone())
            .collect();
        let entry = if is_project {
            state.paused_projects.entry(key.clone()).or_default()
        } else {
            state.paused_agents.entry(key.clone()).or_default()
        };
        for tid in &live_ids {
            push_unique(entry, tid);
        }
        self.save_inference_pause_state(&state);
        let stopped = self.stop_task_ids_for_pause(&live_ids, stop_reason);
        let pause_json = state.to_value();
        self.broadcast_pause_event(
            "runtime.pause_updated",
            &json!({ "scope": scope_name, id_field: key, "paused": true, "pauseState": pause_json }),
        );
        json!({
            "ok": true,
            id_field: key,
            "paused": true,
            "frozenTaskIds": stopped,
            "pauseState": state,
        })
    }

    fn resume_scoped(&self, is_project: bool, scope_key: &str, reason: &str) -> Value {
        let key = scope_key.trim().to_string();
        let (scope_enum, scope_name, id_field) = if is_project {
            (PauseScope::Project, "project", "projectId")
        } else {
            (PauseScope::Agent, "agent", "agentKey")
        };
        let plan = match evaluate_pause_scope_reconcile(scope_enum, PauseOp::Resume) {
            Ok(p) => p,
            Err(err) => return json!({ "ok": false, "error": err }),
        };
        let mut state = self.load_inference_pause_state();
        let snap = self.store.snapshot();
        let mut explicit_frozen = BTreeSet::new();
        let mut candidates = Vec::new();
        let mut take_ids = |ids: Vec<String>| {
            for tid in ids {
                explicit_frozen.insert(tid.clone());
                candidates.push(tid);
            }
        };
        if plan.clear_scoped_project {
            if let Some(ids) = state.paused_projects.remove(&key) {
                take_ids(ids);
            }
        }
        if plan.clear_scoped_project_agents {
            let sub_keys: Vec<String> = state
                .paused_agents
                .keys()
                .filter(|ak| agent_key_project(ak) == key)
                .cloned()
                .collect();
            for sk in sub_keys {
                if let Some(ids) = state.paused_agents.remove(&sk) {
                    take_ids(ids);
                }
            }
        }
        if plan.clear_scoped_agent {
            if let Some(ids) = state.paused_agents.remove(&key) {
                take_ids(ids);
            }
        }
        if plan.prune_global_frozen_for_scope {
            let mut kept = Vec::new();
            for tid in std::mem::take(&mut state.global_frozen_task_ids) {
                let belongs = snap.tasks.get(&tid).is_some_and(|t| {
                    if is_project {
                        task_belongs_to_project(t, &key)
                    } else {
                        task_belongs_to_agent(t, &key)
                    }
                });
                if belongs {
                    explicit_frozen.insert(tid.clone());
                    candidates.push(tid);
                } else {
                    kept.push(tid);
                }
            }
            state.global_frozen_task_ids = kept;
        }
        self.save_inference_pause_state(&state);
        for t in snap.tasks.values() {
            let matches_scope = if is_project {
                task_belongs_to_project(t, &key)
            } else {
                task_belongs_to_agent(t, &key)
            };
            if !is_task_archived(t)
                && t.stage != TaskStage::Closed
                && matches_scope
                && matches!(t.status, TaskStatus::Created | TaskStatus::Queued)
                && !self.scheduler.is_active(&t.task_id)
            {
                candidates.push(t.task_id.clone());
            }
        }
        let resumed = self.resume_candidate_tasks(candidates, &explicit_frozen, reason);
        let pause_json = state.to_value();
        self.broadcast_pause_event(
            "runtime.pause_updated",
            &json!({ "scope": scope_name, id_field: key, "paused": false, "pauseState": pause_json }),
        );
        json!({
            "ok": true,
            id_field: key,
            "paused": false,
            "resumedTaskIds": resumed,
            "pauseState": state,
        })
    }

    pub fn pause_project(&self, project_id: &str) -> Value {
        self.pause_scoped(true, project_id, "user_paused_project")
    }

    pub fn resume_project(&self, project_id: &str) -> Value {
        self.resume_scoped(true, project_id, "resume_project")
    }

    pub fn pause_agent(&self, agent_key: &str) -> Value {
        self.pause_scoped(false, agent_key, "user_paused_agent")
    }

    pub fn resume_agent(&self, agent_key: &str) -> Value {
        self.resume_scoped(false, agent_key, "resume_agent")
    }

    /// Stop all live tasks owned by `agent_key` and their live descendants.
    pub fn stop_agent_cascade(&self, agent_key: &str, reason: &str) -> Value {
        let ak = agent_key.trim();
        let snap = self.store.snapshot();
        let roots: Vec<String> = snap
            .tasks
            .values()
            .filter(|t| {
                !is_task_archived(t)
                    && t.stage != TaskStage::Closed
                    && task_belongs_to_agent(t, ak)
                    && !matches!(t.status, TaskStatus::Succeeded | TaskStatus::Stopped | TaskStatus::Failed)
            })
            .map(|t| t.task_id.clone())
            .collect();
        let mut all_ids = roots.clone();
        all_ids.extend(collect_live_descendants(&snap.tasks, &roots));
        let stopped = self.stop_task_ids_for_pause(&all_ids, reason);
        self.broadcast_pause_event(
            "runtime.agent_stopped",
            &json!({ "agentKey": ak, "stoppedTaskIds": stopped, "reason": reason }),
        );
        json!({
            "ok": true,
            "agentKey": ak,
            "stoppedTaskIds": stopped,
            "count": stopped.len(),
        })
    }

    /// Resolve persisted `startup-inference-gate.json` (`allowInference = true|false`).
    pub fn resolve_startup_inference_gate(&self, allow_inference: bool) -> Value {
        let mut gate = self.load_startup_gate_state();
        if !allow_inference {
            gate.deferred = true;
            gate.paused = false;
            if gate.reason.is_none() {
                gate.reason = Some("startup inference deferred by human decision".to_string());
            }
            self.save_startup_gate_state(&gate);
            self.broadcast_pause_event("runtime.startup_gate_updated", &json!(gate));
            return json!({
                "ok": true,
                "allowInference": false,
                "gate": gate,
            });
        }
        let pending_ids = std::mem::take(&mut gate.pending_task_ids);
        gate.pending_wake_holders.clear();
        gate.paused = false;
        gate.deferred = false;
        gate.reason = None;
        gate.triggered_at = None;
        self.save_startup_gate_state(&gate);
        let explicit_frozen: BTreeSet<String> = pending_ids.iter().cloned().collect();
        let resumed =
            self.resume_candidate_tasks(pending_ids, &explicit_frozen, "startup_gate_resolved");
        self.queue_notify.notify_one();
        self.broadcast_pause_event("runtime.startup_gate_updated", &json!(gate));
        json!({
            "ok": true,
            "allowInference": true,
            "gate": gate,
            "resumedTaskIds": resumed,
        })
    }
}
