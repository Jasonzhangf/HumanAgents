//! Persisted inference-pause and startup-gate state types and pure scoping helpers
//! extracted from `pause_control.rs`.

use crate::projection::is_task_archived;
use crate::util::log_warn;
use mini_config::{TaskSnapshot, TaskStage, TaskStatus};
use mini_operators::PauseEntryFacts;
use mini_store::JsonlStore;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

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

pub(crate) fn task_belongs_to_project(task: &TaskSnapshot, project_id: &str) -> bool {
    if task.project_id.as_deref() == Some(project_id) {
        return true;
    }
    let ak = infer_task_agent_key(task);
    ak.split(':').next() == Some(project_id)
}

pub(crate) fn task_belongs_to_agent(task: &TaskSnapshot, agent_key: &str) -> bool {
    task.current_owner == agent_key || infer_task_agent_key(task) == agent_key
}

pub(crate) fn is_internal_subrole_agent(agent_key: &str) -> bool {
    let Some(role) = agent_key.rsplit(':').next() else {
        return true;
    };
    appsdk_table_engine::find_rule(crate::g15_tables::TOP_LEVEL_EXTERNAL_ROLES, |r| *r == role)
        .ok()
        .flatten()
        .is_none()
}

pub(crate) fn agent_key_project(agent_key: &str) -> &str {
    agent_key.split(':').next().unwrap_or("")
}

pub(crate) fn push_unique(list: &mut Vec<String>, id: &str) {
    if !list.iter().any(|existing| existing == id) {
        list.push(id.to_string());
    }
}

pub(crate) fn collect_live_descendants(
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

pub(crate) fn pause_entry_facts(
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

pub(crate) fn has_unread_inbound_input(store: &JsonlStore, task_id: &str) -> bool {
    let Ok((entries, _, _)) = store.read_journal_tail(task_id, 24, 32 * 1024) else {
        return false;
    };
    let mut unread = false;
    for e in entries {
        let effect = appsdk_table_engine::find_rule(
            crate::g15_tables::UNREAD_INPUT_EVENT_TABLE,
            |r| r.kind == e.kind.as_str(),
        )
        .ok()
        .flatten()
        .map(|r| r.effect);
        match effect {
            Some(crate::g15_tables::UnreadInputEffect::MarkUnread) => unread = true,
            Some(crate::g15_tables::UnreadInputEffect::MarkRead) => unread = false,
            None => {}
        }
    }
    unread
}

