use ha_types::{
    project_id_from_agent_key, AgentRuntimeStatus, SubagentRole, TaskSnapshot, TaskStatus,
    DEFAULT_CEO_AGENT_KEY, DEFAULT_GLOBAL_PROJECT_ID,
};
use serde::Serialize;
use std::collections::{BTreeMap, HashMap, HashSet};

#[derive(Debug, Clone, Default)]
pub struct RegistryStatusSummary {
    pub global_live_count: usize,
    pub global_waiting_count: usize,
    pub project_live_counts: HashMap<String, usize>,
    pub project_waiting_counts: HashMap<String, usize>,
    pub agent_live_counts: HashMap<String, usize>,
    pub agent_waiting_counts: HashMap<String, usize>,
}

pub fn is_live_task_status(status: TaskStatus) -> bool {
    matches!(status, TaskStatus::Running | TaskStatus::Queued)
}

pub fn is_attention_task_status(status: TaskStatus) -> bool {
    matches!(status, TaskStatus::Waiting | TaskStatus::Blocked)
}

/// Deterministically attribute a task to exactly ONE registered `(project_id, agent_key)` pair
/// so global counts, project counts, and agent counts obey strict conservation:
///   global_live_count == sum(project_live_counts) == sum(agent_live_counts).
pub fn attribute_task_scope(
    task: &TaskSnapshot,
    known_project_ids: &HashSet<String>,
    known_agent_keys: &HashSet<String>,
) -> (String, String) {
    let candidate_agents = [
        task.agent_key.as_deref(),
        task.current_owner.as_deref(),
        task.creator_id.as_deref(),
    ];
    let effective_agent = candidate_agents
        .into_iter()
        .flatten()
        .map(str::trim)
        .find(|k| !k.is_empty() && *k != "user" && known_agent_keys.contains(*k))
        .unwrap_or(DEFAULT_CEO_AGENT_KEY)
        .to_string();

    let agent_proj = project_id_from_agent_key(&effective_agent);
    let effective_project = [task.project_id.as_deref(), Some(agent_proj)]
        .into_iter()
        .flatten()
        .map(str::trim)
        .find(|pid| !pid.is_empty() && known_project_ids.contains(*pid))
        .unwrap_or(DEFAULT_GLOBAL_PROJECT_ID)
        .to_string();

    // Ensure the attributed agent belongs to the attributed project when possible so
    // project_live_counts and agent_live_counts never drift across project boundaries.
    let final_agent = if project_id_from_agent_key(&effective_agent) == effective_project {
        effective_agent
    } else {
        let same_proj_explicit = ha_types::agent_key_for_project(
            &effective_project,
            ha_types::ConsoleAgentRole::Explicit,
        );
        let same_proj_ceo = ha_types::agent_key_for_project(
            &effective_project,
            ha_types::ConsoleAgentRole::Ceo,
        );
        if known_agent_keys.contains(&same_proj_explicit) {
            same_proj_explicit
        } else if known_agent_keys.contains(&same_proj_ceo) {
            same_proj_ceo
        } else {
            effective_agent
        }
    };

    (effective_project, final_agent)
}

/// Single authoritative status projection operator shared by all runtime status endpoints.
///
/// Busy/Idle Distinction:
/// 1. When an Explicit / CEO parent task has already delegated execution to an open (non-terminal)
///    child task and is NOT currently reasoning (`active_lease.is_none()`), it must display `Idle`.
///    If it IS actively reasoning (`active_lease.is_some()`), it displays `Busy`.
/// 2. An Implicit Agent typically holds only one ticket and must NEVER display `Idle` while it
///    holds any open (non-archived, non-terminal) ticket — even when waiting/blocked or delegating
///    subagents.
pub fn project_registry_status(
    tasks: &[TaskSnapshot],
    known_project_ids: &HashSet<String>,
    known_agent_keys: &HashSet<String>,
) -> RegistryStatusSummary {
    let parents_with_open_child: HashSet<&str> = tasks
        .iter()
        .filter(|t| !t.archived && !t.status.is_terminal())
        .filter_map(|t| t.parent_task_id.as_deref())
        .collect();

    let mut out = RegistryStatusSummary::default();
    for t in tasks {
        if t.archived || t.status.is_terminal() {
            continue;
        }
        if t.agent_key
            .as_deref()
            .map(|k| k.starts_with("design:"))
            .unwrap_or(false)
        {
            continue;
        }
        let is_live = is_live_task_status(t.status);
        let is_wait = is_attention_task_status(t.status);
        let (proj_id, agent_key) = attribute_task_scope(t, known_project_ids, known_agent_keys);
        let role = ha_types::ConsoleAgentRole::from_agent_key(&agent_key);
        let is_explicit_or_ceo = matches!(
            role,
            ha_types::ConsoleAgentRole::Explicit | ha_types::ConsoleAgentRole::Ceo
        );
        let is_implicit = role == ha_types::ConsoleAgentRole::Implicit;

        let delegated_explicit_not_reasoning = is_explicit_or_ceo
            && parents_with_open_child.contains(t.task_id.as_str())
            && t.active_lease.is_none();

        // Implicit agent holding ANY open ticket is always Busy (never Idle).
        // Explicit/CEO agent is Busy only when live and not merely holding a delegated ticket without reasoning.
        let counts_as_live = if is_implicit {
            true
        } else {
            is_live && !delegated_explicit_not_reasoning
        };

        if counts_as_live {
            out.global_live_count += 1;
            *out.project_live_counts.entry(proj_id.clone()).or_insert(0) += 1;
            *out.agent_live_counts.entry(agent_key.clone()).or_insert(0) += 1;
        }
        let is_human_wait = is_wait
            && t.pending_approval
                .as_ref()
                .map(|a| a.requires_human)
                .unwrap_or(false);
        if is_human_wait {
            out.global_waiting_count += 1;
            *out.project_waiting_counts.entry(proj_id).or_insert(0) += 1;
            *out.agent_waiting_counts.entry(agent_key).or_insert(0) += 1;
        }
    }
    out
}

pub fn derive_agent_runtime_status(agent_live: bool, live_task_count: usize) -> AgentRuntimeStatus {
    if !agent_live {
        AgentRuntimeStatus::Offline
    } else if live_task_count > 0 {
        AgentRuntimeStatus::Busy
    } else {
        AgentRuntimeStatus::Idle
    }
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GlobalStatusProjection {
    pub live_count: usize,
    pub waiting_count: usize,
    pub active_project_count: usize,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectStatusProjection {
    pub live_count: usize,
    pub waiting_count: usize,
    pub is_busy: bool,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentStatusProjection {
    pub live_count: usize,
    pub waiting_count: usize,
    pub runtime_status: String,
    pub active_task_ids: Vec<String>,
}

/// Single-exit authoritative status projection emitted by the backend (`GET /api/state/snapshot`
/// and embedded in `GET /api/liveness`). Sidebar, Header, Board, and Global Dashboard all consume
/// this exact projection without client-side re-aggregation or secondary overrides.
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthoritativeStatusProjection {
    pub tasks_version: u64,
    pub global: GlobalStatusProjection,
    pub projects: BTreeMap<String, ProjectStatusProjection>,
    pub agents: BTreeMap<String, AgentStatusProjection>,
}

/// Pure zero-IO SESE operator: computes the complete authoritative UI status projection from
/// live task snapshots + registered project/agent sets in one pass.
pub fn project_authoritative_status_snapshot(
    tasks: &[TaskSnapshot],
    known_project_ids: &HashSet<String>,
    known_agent_keys: &HashSet<String>,
    tasks_version: u64,
) -> AuthoritativeStatusProjection {
    let parents_with_open_child: HashSet<&str> = tasks
        .iter()
        .filter(|t| !t.archived && !t.status.is_terminal())
        .filter_map(|t| t.parent_task_id.as_deref())
        .collect();

    let mut proj_map: BTreeMap<String, ProjectStatusProjection> = BTreeMap::new();
    let mut agent_map: BTreeMap<String, AgentStatusProjection> = BTreeMap::new();
    for pid in known_project_ids {
        proj_map.insert(pid.clone(), ProjectStatusProjection::default());
    }
    for akey in known_agent_keys {
        agent_map.insert(
            akey.clone(),
            AgentStatusProjection {
                runtime_status: "idle".to_string(),
                ..Default::default()
            },
        );
    }

    let mut global_live = 0usize;
    let mut global_waiting = 0usize;

    for t in tasks {
        if t.archived || t.status.is_terminal() {
            continue;
        }
        if t.agent_key
            .as_deref()
            .map(|k| k.starts_with("design:"))
            .unwrap_or(false)
        {
            continue;
        }
        let is_live = is_live_task_status(t.status);
        let is_wait = is_attention_task_status(t.status);
        let (proj_id, agent_key) = attribute_task_scope(t, known_project_ids, known_agent_keys);
        let role = ha_types::ConsoleAgentRole::from_agent_key(&agent_key);
        let is_explicit_or_ceo = matches!(
            role,
            ha_types::ConsoleAgentRole::Explicit | ha_types::ConsoleAgentRole::Ceo
        );
        let is_independent_audit = matches!(
            t.subagent_role,
            Some(SubagentRole::Auditor) | Some(SubagentRole::Reviewer)
        );
        let delegated_explicit_not_reasoning = is_explicit_or_ceo
            && parents_with_open_child.contains(t.task_id.as_str())
            && t.active_lease.is_none();

        let counts_as_live = if role == ha_types::ConsoleAgentRole::Implicit && is_independent_audit
        {
            false
        } else {
            is_live && !delegated_explicit_not_reasoning
        };

        if counts_as_live {
            global_live += 1;
            let p = proj_map.entry(proj_id.clone()).or_default();
            p.live_count += 1;
            p.is_busy = true;
            let a = agent_map.entry(agent_key.clone()).or_default();
            a.live_count += 1;
            a.runtime_status = "busy".to_string();
            if !a.active_task_ids.contains(&t.task_id) {
                a.active_task_ids.push(t.task_id.clone());
            }
        }

        let is_human_wait = is_wait
            && t.pending_approval
                .as_ref()
                .map(|a| a.requires_human)
                .unwrap_or(false);
        if is_human_wait {
            global_waiting += 1;
            let p = proj_map.entry(proj_id.clone()).or_default();
            p.waiting_count += 1;
            p.is_busy = true;
            let a = agent_map.entry(agent_key.clone()).or_default();
            a.waiting_count += 1;
            if !a.active_task_ids.contains(&t.task_id) {
                a.active_task_ids.push(t.task_id.clone());
            }
        }
    }

    let active_project_count = proj_map.values().filter(|p| p.live_count > 0).count();
    AuthoritativeStatusProjection {
        tasks_version,
        global: GlobalStatusProjection {
            live_count: global_live,
            waiting_count: global_waiting,
            active_project_count,
        },
        projects: proj_map,
        agents: agent_map,
    }
}
