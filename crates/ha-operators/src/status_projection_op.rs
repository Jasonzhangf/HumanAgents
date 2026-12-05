use ha_types::{
    project_id_from_agent_key, AgentRuntimeStatus, TaskSnapshot, TaskStatus,
    DEFAULT_CEO_AGENT_KEY, DEFAULT_GLOBAL_PROJECT_ID,
};
use std::collections::{HashMap, HashSet};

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
        task.current_owner.as_deref(),
        task.agent_key.as_deref(),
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
/// When an Explicit / CEO parent task has already delegated execution to a live child task
/// (e.g., an Implicit Agent running a Ticket), the Explicit / CEO agent is NOT reasoning —
/// it must display `Idle` while the delegated Implicit Agent displays `Busy`.
pub fn project_registry_status(
    tasks: &[TaskSnapshot],
    known_project_ids: &HashSet<String>,
    known_agent_keys: &HashSet<String>,
) -> RegistryStatusSummary {
    let parents_with_live_child: HashSet<&str> = tasks
        .iter()
        .filter(|t| !t.archived && is_live_task_status(t.status))
        .filter_map(|t| t.parent_task_id.as_deref())
        .collect();

    let mut out = RegistryStatusSummary::default();
    for t in tasks {
        if t.archived {
            continue;
        }
        let is_live = is_live_task_status(t.status);
        let is_wait = is_attention_task_status(t.status);
        if !is_live && !is_wait {
            continue;
        }
        let (proj_id, agent_key) = attribute_task_scope(t, known_project_ids, known_agent_keys);
        if is_live {
            let role = ha_types::ConsoleAgentRole::from_agent_key(&agent_key);
            let delegated_explicit_parent = matches!(
                role,
                ha_types::ConsoleAgentRole::Explicit | ha_types::ConsoleAgentRole::Ceo
            ) && parents_with_live_child.contains(t.task_id.as_str());
            if delegated_explicit_parent {
                continue;
            }
            out.global_live_count += 1;
            *out.project_live_counts.entry(proj_id).or_insert(0) += 1;
            *out.agent_live_counts.entry(agent_key).or_insert(0) += 1;
        } else if is_wait {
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
