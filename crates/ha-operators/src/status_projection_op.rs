use ha_types::{
    project_id_from_agent_key, AgentRuntimeStatus, SubagentRole, TaskSnapshot, TaskStage,
    TaskStatus, TicketStatus, DEFAULT_CEO_AGENT_KEY, DEFAULT_GLOBAL_PROJECT_ID,
};
pub use crate::stats_op::is_user_facing_role;
use serde::Serialize;
use std::collections::{BTreeMap, HashMap, HashSet};

#[derive(Debug, Clone, Default)]
pub struct RegistryStatusSummary {
    pub global_live_count: usize,
    pub global_waiting_count: usize,
    pub project_live_counts: HashMap<String, usize>,
    pub project_waiting_counts: HashMap<String, usize>,
    pub agent_live_counts: HashMap<String, usize>,
    pub agent_reasoning_counts: HashMap<String, usize>,
    pub agent_waiting_counts: HashMap<String, usize>,
}

/// Static decision table for Agent runtime status (`offline` / `busy` / `idle`).
/// Strict Inference-Only Busy Law: an agent is `Busy` IF AND ONLY IF it is currently
/// executing an active inference turn (`actively_reasoning_count > 0`). Delegating a task
/// or holding open tickets/waiting tasks NEVER makes an agent `Busy`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AgentRuntimeStatusRule {
    pub agent_live: bool,
    pub has_active_inference: bool,
    pub status: AgentRuntimeStatus,
}

pub const AGENT_RUNTIME_STATUS_TABLE: &[AgentRuntimeStatusRule] = &[
    AgentRuntimeStatusRule {
        agent_live: false,
        has_active_inference: false,
        status: AgentRuntimeStatus::Offline,
    },
    AgentRuntimeStatusRule {
        agent_live: false,
        has_active_inference: true,
        status: AgentRuntimeStatus::Offline,
    },
    AgentRuntimeStatusRule {
        agent_live: true,
        has_active_inference: true,
        status: AgentRuntimeStatus::Busy,
    },
    AgentRuntimeStatusRule {
        agent_live: true,
        has_active_inference: false,
        status: AgentRuntimeStatus::Idle,
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TaskStatusClassificationRow {
    pub status: TaskStatus,
    pub semantic_stage_zh: &'static str,
    pub is_live: bool,
    pub is_attention: bool,
    pub is_non_terminal_live_child: bool,
    pub ended_terminally_by_status: bool,
    pub terminal_outcome_str: Option<&'static str>,
    pub is_orphan_live_candidate: bool,
    pub is_abnormal_child_alert: bool,
    pub abnormal_child_label_zh: Option<&'static str>,
    pub is_child_wave_success: bool,
    pub child_wave_outcome_str: &'static str,
    pub is_parent_terminal_for_review: bool,
    pub is_orphan_review_candidate: bool,
    pub is_provider_error_candidate: bool,
}

// @table:decisions object=TaskStatusClassification module=status-projection
pub const TASK_STATUS_CLASSIFICATION_TABLE: &[TaskStatusClassificationRow] = &[
    TaskStatusClassificationRow {
        status: TaskStatus::Created,
        semantic_stage_zh: "已派发待执行",
        is_live: false,
        is_attention: false,
        is_non_terminal_live_child: true,
        ended_terminally_by_status: false,
        terminal_outcome_str: None,
        is_orphan_live_candidate: false,
        is_abnormal_child_alert: false,
        abnormal_child_label_zh: None,
        is_child_wave_success: false,
        child_wave_outcome_str: "failed",
        is_parent_terminal_for_review: false,
        is_orphan_review_candidate: false,
        is_provider_error_candidate: false,
    },
    TaskStatusClassificationRow {
        status: TaskStatus::Queued,
        semantic_stage_zh: "已派发待执行",
        is_live: true,
        is_attention: false,
        is_non_terminal_live_child: true,
        ended_terminally_by_status: false,
        terminal_outcome_str: None,
        is_orphan_live_candidate: true,
        is_abnormal_child_alert: false,
        abnormal_child_label_zh: None,
        is_child_wave_success: false,
        child_wave_outcome_str: "failed",
        is_parent_terminal_for_review: false,
        is_orphan_review_candidate: false,
        is_provider_error_candidate: false,
    },
    TaskStatusClassificationRow {
        status: TaskStatus::Running,
        semantic_stage_zh: "执行中",
        is_live: true,
        is_attention: false,
        is_non_terminal_live_child: true,
        ended_terminally_by_status: false,
        terminal_outcome_str: None,
        is_orphan_live_candidate: true,
        is_abnormal_child_alert: false,
        abnormal_child_label_zh: None,
        is_child_wave_success: false,
        child_wave_outcome_str: "failed",
        is_parent_terminal_for_review: false,
        is_orphan_review_candidate: false,
        is_provider_error_candidate: false,
    },
    TaskStatusClassificationRow {
        status: TaskStatus::Waiting,
        semantic_stage_zh: "等待补充信息",
        is_live: false,
        is_attention: true,
        is_non_terminal_live_child: true,
        ended_terminally_by_status: false,
        terminal_outcome_str: None,
        is_orphan_live_candidate: false,
        is_abnormal_child_alert: false,
        abnormal_child_label_zh: None,
        is_child_wave_success: false,
        child_wave_outcome_str: "failed",
        is_parent_terminal_for_review: false,
        is_orphan_review_candidate: false,
        is_provider_error_candidate: false,
    },
    TaskStatusClassificationRow {
        status: TaskStatus::Blocked,
        semantic_stage_zh: "受阻待协调",
        is_live: false,
        is_attention: true,
        is_non_terminal_live_child: true,
        ended_terminally_by_status: false,
        terminal_outcome_str: None,
        is_orphan_live_candidate: false,
        is_abnormal_child_alert: false,
        abnormal_child_label_zh: None,
        is_child_wave_success: false,
        child_wave_outcome_str: "failed",
        is_parent_terminal_for_review: false,
        is_orphan_review_candidate: false,
        is_provider_error_candidate: false,
    },
    TaskStatusClassificationRow {
        status: TaskStatus::Stopped,
        semantic_stage_zh: "已收拢停止",
        is_live: false,
        is_attention: false,
        is_non_terminal_live_child: false,
        ended_terminally_by_status: false,
        terminal_outcome_str: Some("stopped"),
        is_orphan_live_candidate: false,
        is_abnormal_child_alert: true,
        abnormal_child_label_zh: Some("已停止"),
        is_child_wave_success: false,
        child_wave_outcome_str: "failed",
        is_parent_terminal_for_review: true,
        is_orphan_review_candidate: false,
        is_provider_error_candidate: false,
    },
    TaskStatusClassificationRow {
        status: TaskStatus::Succeeded,
        semantic_stage_zh: "已完成",
        is_live: false,
        is_attention: false,
        is_non_terminal_live_child: false,
        ended_terminally_by_status: true,
        terminal_outcome_str: Some("succeeded"),
        is_orphan_live_candidate: false,
        is_abnormal_child_alert: false,
        abnormal_child_label_zh: None,
        is_child_wave_success: true,
        child_wave_outcome_str: "succeeded",
        is_parent_terminal_for_review: true,
        is_orphan_review_candidate: false,
        is_provider_error_candidate: false,
    },
    TaskStatusClassificationRow {
        status: TaskStatus::Failed,
        semantic_stage_zh: "执行失败",
        is_live: false,
        is_attention: false,
        is_non_terminal_live_child: false,
        ended_terminally_by_status: true,
        terminal_outcome_str: Some("failed"),
        is_orphan_live_candidate: false,
        is_abnormal_child_alert: true,
        abnormal_child_label_zh: Some("已失败"),
        is_child_wave_success: false,
        child_wave_outcome_str: "failed",
        is_parent_terminal_for_review: true,
        is_orphan_review_candidate: false,
        is_provider_error_candidate: true,
    },
    TaskStatusClassificationRow {
        status: TaskStatus::ReadyForReview,
        semantic_stage_zh: "待创建者验收",
        is_live: false,
        is_attention: false,
        is_non_terminal_live_child: false,
        ended_terminally_by_status: false,
        terminal_outcome_str: None,
        is_orphan_live_candidate: false,
        is_abnormal_child_alert: false,
        abnormal_child_label_zh: None,
        is_child_wave_success: true,
        child_wave_outcome_str: "succeeded",
        is_parent_terminal_for_review: false,
        is_orphan_review_candidate: true,
        is_provider_error_candidate: false,
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TicketStatusClassificationRow {
    pub status: TicketStatus,
    pub is_terminal: bool,
    pub is_live_outgoing: bool,
    pub is_reconcilable_active: bool,
}

// @table:decisions object=TicketStatusClassification module=status-projection
pub const TICKET_STATUS_CLASSIFICATION_TABLE: &[TicketStatusClassificationRow] = &[
    TicketStatusClassificationRow {
        status: TicketStatus::Open,
        is_terminal: false,
        is_live_outgoing: true,
        is_reconcilable_active: false,
    },
    TicketStatusClassificationRow {
        status: TicketStatus::Triaged,
        is_terminal: false,
        is_live_outgoing: false,
        is_reconcilable_active: true,
    },
    TicketStatusClassificationRow {
        status: TicketStatus::InProgress,
        is_terminal: false,
        is_live_outgoing: true,
        is_reconcilable_active: true,
    },
    TicketStatusClassificationRow {
        status: TicketStatus::Resolved,
        is_terminal: true,
        is_live_outgoing: false,
        is_reconcilable_active: false,
    },
    TicketStatusClassificationRow {
        status: TicketStatus::Rejected,
        is_terminal: true,
        is_live_outgoing: false,
        is_reconcilable_active: false,
    },
];

pub fn classify_ticket_status(status: TicketStatus) -> &'static TicketStatusClassificationRow {
    TICKET_STATUS_CLASSIFICATION_TABLE
        .iter()
        .find(|row| row.status == status)
        .expect("TICKET_STATUS_CLASSIFICATION_TABLE must cover every TicketStatus")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TaskOutcomeClassificationRow {
    pub outcome: &'static str,
    pub is_rejected: bool,
}

// @table:protocols object=TaskOutcome module=status-projection
pub const TASK_OUTCOME_CLASSIFICATION_TABLE: &[TaskOutcomeClassificationRow] = &[
    TaskOutcomeClassificationRow {
        outcome: "succeeded",
        is_rejected: false,
    },
    TaskOutcomeClassificationRow {
        outcome: "failed",
        is_rejected: true,
    },
    TaskOutcomeClassificationRow {
        outcome: "stopped",
        is_rejected: true,
    },
];

pub fn is_rejected_outcome(outcome: &str) -> bool {
    TASK_OUTCOME_CLASSIFICATION_TABLE
        .iter()
        .find(|row| row.outcome == outcome)
        .map(|row| row.is_rejected)
        .unwrap_or(false)
}

pub fn classify_task_status(status: TaskStatus) -> &'static TaskStatusClassificationRow {
    TASK_STATUS_CLASSIFICATION_TABLE
        .iter()
        .find(|row| row.status == status)
        .expect("TASK_STATUS_CLASSIFICATION_TABLE must cover every TaskStatus")
}

pub fn resolve_task_semantic_stage(status: TaskStatus, stage: Option<TaskStage>) -> &'static str {
    let effective = if stage == Some(TaskStage::ReadyForReview) {
        TaskStatus::ReadyForReview
    } else {
        status
    };
    classify_task_status(effective).semantic_stage_zh
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EffectiveTaskStatusRule {
    pub in_active: Option<bool>,
    pub in_queue: Option<bool>,
    pub persisted_is_waiting: Option<bool>,
    pub persisted_is_live: Option<bool>,
    pub resolved: Option<TaskStatus>,
}

// @table:decisions object=EffectiveTaskStatus module=status-projection
pub const EFFECTIVE_TASK_STATUS_TABLE: &[EffectiveTaskStatusRule] = &[
    EffectiveTaskStatusRule {
        in_active: Some(true),
        in_queue: None,
        persisted_is_waiting: Some(false),
        persisted_is_live: None,
        resolved: Some(TaskStatus::Running),
    },
    EffectiveTaskStatusRule {
        in_active: None,
        in_queue: Some(true),
        persisted_is_waiting: None,
        persisted_is_live: None,
        resolved: Some(TaskStatus::Queued),
    },
    EffectiveTaskStatusRule {
        in_active: Some(false),
        in_queue: Some(false),
        persisted_is_waiting: None,
        persisted_is_live: Some(true),
        resolved: Some(TaskStatus::Stopped),
    },
    EffectiveTaskStatusRule {
        in_active: None,
        in_queue: None,
        persisted_is_waiting: None,
        persisted_is_live: None,
        resolved: None,
    },
];

/// Single authoritative table-driven resolver for in-memory effective task status.
pub fn resolve_effective_task_status(
    persisted: TaskStatus,
    in_active: bool,
    in_queue: bool,
) -> TaskStatus {
    let persisted_is_waiting = persisted == TaskStatus::Waiting;
    let persisted_is_live = classify_task_status(persisted).is_live;
    EFFECTIVE_TASK_STATUS_TABLE
        .iter()
        .find(|rule| {
            rule.in_active.map_or(true, |v| v == in_active)
                && rule.in_queue.map_or(true, |v| v == in_queue)
                && rule
                    .persisted_is_waiting
                    .map_or(true, |v| v == persisted_is_waiting)
                && rule
                    .persisted_is_live
                    .map_or(true, |v| v == persisted_is_live)
        })
        .and_then(|rule| rule.resolved)
        .unwrap_or(persisted)
}

pub fn is_live_task_status(status: TaskStatus) -> bool {
    classify_task_status(status).is_live
}

pub fn is_attention_task_status(status: TaskStatus) -> bool {
    classify_task_status(status).is_attention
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
/// Strict Inference-Only Busy Law:
/// An agent displays `Busy` IF AND ONLY IF it has at least one task currently executing an
/// active inference loop (`active_task_ids.contains(task_id)`). Delegating a task to another
/// agent or holding open tickets/waiting tasks NEVER makes an agent display `Busy`.
pub fn project_registry_status(
    tasks: &[TaskSnapshot],
    known_project_ids: &HashSet<String>,
    known_agent_keys: &HashSet<String>,
) -> RegistryStatusSummary {
    let active_from_leases: HashSet<String> = tasks
        .iter()
        .filter(|t| !t.archived && !t.status.is_terminal() && t.active_lease.is_some())
        .map(|t| t.task_id.clone())
        .collect();
    project_registry_status_with_active(
        tasks,
        known_project_ids,
        known_agent_keys,
        &active_from_leases,
    )
}

pub fn project_registry_status_with_active(
    tasks: &[TaskSnapshot],
    known_project_ids: &HashSet<String>,
    known_agent_keys: &HashSet<String>,
    active_task_ids: &HashSet<String>,
) -> RegistryStatusSummary {
    let snap = project_authoritative_status_snapshot_with_active(
        tasks,
        known_project_ids,
        known_agent_keys,
        active_task_ids,
        0,
    );
    let mut out = RegistryStatusSummary {
        global_live_count: snap.global.live_count,
        global_waiting_count: snap.global.waiting_count,
        ..Default::default()
    };
    for (pid, p) in snap.projects {
        if p.live_count > 0 {
            out.project_live_counts.insert(pid.clone(), p.live_count);
        }
        if p.waiting_count > 0 {
            out.project_waiting_counts.insert(pid, p.waiting_count);
        }
    }
    for (akey, a) in snap.agents {
        if a.live_count > 0 {
            out.agent_live_counts.insert(akey.clone(), a.live_count);
        }
        if a.reasoning_count > 0 {
            out.agent_reasoning_counts
                .insert(akey.clone(), a.reasoning_count);
        }
        if a.waiting_count > 0 {
            out.agent_waiting_counts.insert(akey, a.waiting_count);
        }
    }
    out
}

pub fn derive_agent_runtime_status(
    agent_live: bool,
    actively_reasoning_count: usize,
) -> AgentRuntimeStatus {
    let has_active_inference = actively_reasoning_count > 0;
    AGENT_RUNTIME_STATUS_TABLE
        .iter()
        .find(|r| r.agent_live == agent_live && r.has_active_inference == has_active_inference)
        .map(|r| r.status)
        .unwrap_or(AgentRuntimeStatus::Idle)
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
    pub reasoning_count: usize,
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
    let active_from_leases: HashSet<String> = tasks
        .iter()
        .filter(|t| !t.archived && !t.status.is_terminal() && t.active_lease.is_some())
        .map(|t| t.task_id.clone())
        .collect();
    project_authoritative_status_snapshot_with_active(
        tasks,
        known_project_ids,
        known_agent_keys,
        &active_from_leases,
        tasks_version,
    )
}

pub fn project_authoritative_status_snapshot_with_active(
    tasks: &[TaskSnapshot],
    known_project_ids: &HashSet<String>,
    known_agent_keys: &HashSet<String>,
    active_task_ids: &HashSet<String>,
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
        if t.is_design_member() {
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
        let is_actively_reasoning = active_task_ids.contains(&t.task_id);
        let delegated_explicit_not_reasoning = is_explicit_or_ceo
            && parents_with_open_child.contains(t.task_id.as_str())
            && !is_actively_reasoning;

        let counts_as_live = if role == ha_types::ConsoleAgentRole::Implicit && is_independent_audit
        {
            false
        } else {
            is_live && !delegated_explicit_not_reasoning
        };

        if is_actively_reasoning {
            let a = agent_map.entry(agent_key.clone()).or_default();
            a.reasoning_count += 1;
            a.runtime_status = "busy".to_string();
            if !a.active_task_ids.contains(&t.task_id) {
                a.active_task_ids.push(t.task_id.clone());
            }
        }

        if counts_as_live {
            global_live += 1;
            let p = proj_map.entry(proj_id.clone()).or_default();
            p.live_count += 1;
            p.is_busy = true;
            let a = agent_map.entry(agent_key.clone()).or_default();
            a.live_count += 1;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn task_status_classification_table_covers_all_statuses() {
        let all = [
            TaskStatus::Created,
            TaskStatus::Queued,
            TaskStatus::Running,
            TaskStatus::Waiting,
            TaskStatus::Blocked,
            TaskStatus::Stopped,
            TaskStatus::Succeeded,
            TaskStatus::Failed,
            TaskStatus::ReadyForReview,
        ];
        assert_eq!(TASK_STATUS_CLASSIFICATION_TABLE.len(), all.len());
        for st in all {
            let row = classify_task_status(st);
            assert_eq!(row.status, st);
            assert!(!row.semantic_stage_zh.is_empty());
        }
        assert_eq!(
            resolve_task_semantic_stage(TaskStatus::Running, Some(TaskStage::ReadyForReview)),
            "待创建者验收"
        );
        assert_eq!(
            resolve_task_semantic_stage(TaskStatus::Running, None),
            "执行中"
        );
    }

    #[test]
    fn effective_task_status_table_enforces_in_memory_truth() {
        assert_eq!(
            resolve_effective_task_status(TaskStatus::Running, false, false),
            TaskStatus::Stopped
        );
        assert_eq!(
            resolve_effective_task_status(TaskStatus::Queued, false, false),
            TaskStatus::Stopped
        );
        assert_eq!(
            resolve_effective_task_status(TaskStatus::Created, true, false),
            TaskStatus::Running
        );
        assert_eq!(
            resolve_effective_task_status(TaskStatus::Waiting, true, false),
            TaskStatus::Waiting
        );
        assert_eq!(
            resolve_effective_task_status(TaskStatus::Created, false, true),
            TaskStatus::Queued
        );
        assert_eq!(
            resolve_effective_task_status(TaskStatus::Succeeded, false, false),
            TaskStatus::Succeeded
        );
    }

    #[test]
    fn explicit_hub_routing_table_blocks_cross_project_hijack() {
        let mut reg = HashSet::new();
        reg.insert("global:ceo".to_string());
        reg.insert("proj-787818a8:explicit".to_string());
        reg.insert("proj-8fc7dfb8:explicit".to_string());

        // Cross-project ticket origin (proj-787818a8:explicit) MUST NOT hijack proj-8fc7dfb8's task!
        assert_eq!(
            resolve_project_scoped_explicit_hub(
                Some("proj-8fc7dfb8"),
                "proj-787818a8:explicit",
                &reg,
            ),
            "proj-8fc7dfb8:explicit"
        );
        // Global project task may route to CEO or registered origin.
        assert_eq!(
            resolve_project_scoped_explicit_hub(Some("global"), "global:ceo", &reg),
            "global:ceo"
        );
        // Unregistered/phantom project falls back cleanly without hijacking another project.
        assert_eq!(
            resolve_project_scoped_explicit_hub(Some("unknown-proj"), "unknown-proj:implicit", &reg),
            DEFAULT_CEO_AGENT_KEY
        );
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExplicitHubRouteSource {
    ProjectExplicit,
    OriginUserFacing,
    DefaultCeo,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExplicitHubRoutingRule {
    pub has_registered_non_global_project_explicit: Option<bool>,
    pub origin_is_registered_user_facing: Option<bool>,
    pub route: ExplicitHubRouteSource,
}

// @table:decisions object=ExplicitHubRouting module=status-projection
pub const EXPLICIT_HUB_ROUTING_TABLE: &[ExplicitHubRoutingRule] = &[
    ExplicitHubRoutingRule {
        has_registered_non_global_project_explicit: Some(true),
        origin_is_registered_user_facing: None,
        route: ExplicitHubRouteSource::ProjectExplicit,
    },
    ExplicitHubRoutingRule {
        has_registered_non_global_project_explicit: Some(false),
        origin_is_registered_user_facing: Some(true),
        route: ExplicitHubRouteSource::OriginUserFacing,
    },
    ExplicitHubRoutingRule {
        has_registered_non_global_project_explicit: None,
        origin_is_registered_user_facing: None,
        route: ExplicitHubRouteSource::DefaultCeo,
    },
];

/// Single authoritative table-driven resolver for a task's user-facing Explicit/CEO hub.
/// Strict Cross-Project Isolation Law: a non-global project's task ALWAYS stays within its own
/// registered `<projectId>:explicit` hub and is NEVER hijacked by another project's `:explicit`
/// origin from a cross-project Ticket.
pub fn resolve_project_scoped_explicit_hub(
    project_id: Option<&str>,
    origin: &str,
    registered_agents: &HashSet<String>,
) -> String {
    let proj_explicit = project_id
        .map(str::trim)
        .filter(|pid| !pid.is_empty() && !ha_types::is_global_project(pid))
        .map(ha_types::default_explicit_agent_for_project);
    let has_registered_non_global_project_explicit = proj_explicit.as_ref().is_some_and(|exp| {
        registered_agents.is_empty() || registered_agents.contains(exp)
    });
    let origin_is_registered_user_facing =
        is_user_facing_role(ha_types::ConsoleAgentRole::from_agent_key(origin))
            && (registered_agents.is_empty() || registered_agents.contains(origin));

    let route = EXPLICIT_HUB_ROUTING_TABLE
        .iter()
        .find(|rule| {
            rule.has_registered_non_global_project_explicit
                .map_or(true, |v| v == has_registered_non_global_project_explicit)
                && rule
                    .origin_is_registered_user_facing
                    .map_or(true, |v| v == origin_is_registered_user_facing)
        })
        .map(|rule| rule.route)
        .unwrap_or(ExplicitHubRouteSource::DefaultCeo);

    match route {
        ExplicitHubRouteSource::ProjectExplicit => proj_explicit.unwrap_or_else(|| DEFAULT_CEO_AGENT_KEY.to_string()),
        ExplicitHubRouteSource::OriginUserFacing => origin.to_string(),
        ExplicitHubRouteSource::DefaultCeo => DEFAULT_CEO_AGENT_KEY.to_string(),
    }
}
