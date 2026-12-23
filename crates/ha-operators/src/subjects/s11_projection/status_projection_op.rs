use ha_types::{
    project_id_from_agent_key, AgentRuntimeStatus, TaskSnapshot, TaskStage,
    TaskStatus, TicketStatus, DEFAULT_CEO_AGENT_KEY, DEFAULT_GLOBAL_PROJECT_ID,
};
pub use ha_types::{
    AgentStatusProjection, AuthoritativeStatusProjection, GlobalStatusProjection,
    ProjectStatusProjection, ReasoningTarget,
};
pub use crate::stats_op::is_user_facing_role;
use crate::shared_chips::{shared_actor_role_identity, shared_task_lifecycle_flags};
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
struct ImplicitSubagentSlotRule {
    is_auditor: Option<bool>,
    is_reviewer: Option<bool>,
    excluded_from_implicit_slot: bool,
}

// @table:decisions object=ImplicitSubagentSlot module=status-projection
const IMPLICIT_SUBAGENT_SLOT_TABLE: &[ImplicitSubagentSlotRule] = &[
    ImplicitSubagentSlotRule {
        is_auditor: Some(true),
        is_reviewer: None,
        excluded_from_implicit_slot: true,
    },
    ImplicitSubagentSlotRule {
        is_auditor: Some(false),
        is_reviewer: Some(true),
        excluded_from_implicit_slot: false,
    },
    ImplicitSubagentSlotRule {
        is_auditor: Some(false),
        is_reviewer: Some(false),
        excluded_from_implicit_slot: false,
    },
];

fn is_excluded_from_implicit_slot(is_auditor: bool, is_reviewer: bool) -> bool {
    appsdk_table_engine::find_rule(IMPLICIT_SUBAGENT_SLOT_TABLE, |r| {
        r.is_auditor.is_none_or(|v| v == is_auditor)
            && r.is_reviewer.is_none_or(|v| v == is_reviewer)
    })
    .ok()
    .flatten()
    .map(|r| r.excluded_from_implicit_slot)
    .unwrap_or(false)
}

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
    /// Narrow execution-active predicate (Queued/Running only); lifecycle `is_live` is owned by `SharedTaskLifecycleChip`.
    pub is_execution_active: bool,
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
        is_execution_active: false,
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
        is_execution_active: true,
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
        is_execution_active: true,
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
        semantic_stage_zh: "等待中",
        is_execution_active: false,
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
        is_execution_active: false,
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
        is_execution_active: false,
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
        is_execution_active: false,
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
        is_execution_active: false,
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
        is_execution_active: false,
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
    appsdk_table_engine::find_rule(TICKET_STATUS_CLASSIFICATION_TABLE, |row| row.status == status).expect("unique table rule")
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

pub fn classify_task_status(status: TaskStatus) -> &'static TaskStatusClassificationRow {
    appsdk_table_engine::find_rule(TASK_STATUS_CLASSIFICATION_TABLE, |row| row.status == status).expect("unique table rule")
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

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WaitingSemanticFacts {
    pub status: Option<TaskStatus>,
    pub has_live_reviewer: bool,
    pub has_live_child: bool,
    pub has_user_question: bool,
    pub has_human_permission_request: bool,
    pub awaits_manager_acceptance: bool,
    pub awaits_review: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WaitingSemanticRule {
    pub status: TaskStatus,
    pub has_live_reviewer: Option<bool>,
    pub has_live_child: Option<bool>,
    pub has_user_question: Option<bool>,
    pub has_human_permission_request: Option<bool>,
    pub awaits_manager_acceptance: Option<bool>,
    pub awaits_review: Option<bool>,
    pub semantic_stage_zh: &'static str,
}

// @table:decisions object=WaitingSemanticStage module=status-projection
// Ordered by the most specific current persisted wait fact; the first matching row wins.
pub const WAITING_SEMANTIC_STAGE_TABLE: &[WaitingSemanticRule] = &[
    WaitingSemanticRule {
        status: TaskStatus::Waiting,
        has_live_reviewer: Some(true),
        has_live_child: None,
        has_user_question: None,
        has_human_permission_request: None,
        awaits_manager_acceptance: None,
        awaits_review: None,
        semantic_stage_zh: "等待审查",
    },
    WaitingSemanticRule {
        status: TaskStatus::Waiting,
        has_live_reviewer: None,
        has_live_child: Some(true),
        has_user_question: None,
        has_human_permission_request: None,
        awaits_manager_acceptance: None,
        awaits_review: None,
        semantic_stage_zh: "等待内部交付",
    },
    WaitingSemanticRule {
        status: TaskStatus::Waiting,
        has_live_reviewer: None,
        has_live_child: None,
        has_user_question: None,
        has_human_permission_request: None,
        awaits_manager_acceptance: Some(true),
        awaits_review: None,
        semantic_stage_zh: "等待交付验收",
    },
    WaitingSemanticRule {
        status: TaskStatus::Waiting,
        has_live_reviewer: None,
        has_live_child: None,
        has_user_question: None,
        has_human_permission_request: None,
        awaits_manager_acceptance: None,
        awaits_review: Some(true),
        semantic_stage_zh: "等待审查",
    },
    WaitingSemanticRule {
        status: TaskStatus::Waiting,
        has_live_reviewer: None,
        has_live_child: None,
        has_user_question: Some(true),
        has_human_permission_request: None,
        awaits_manager_acceptance: None,
        awaits_review: None,
        semantic_stage_zh: "等待你回复",
    },
    WaitingSemanticRule {
        status: TaskStatus::Blocked,
        has_live_reviewer: None,
        has_live_child: None,
        has_user_question: None,
        has_human_permission_request: Some(true),
        awaits_manager_acceptance: None,
        awaits_review: None,
        semantic_stage_zh: "等待权限授权",
    },
];

pub fn resolve_waiting_semantic_stage(facts: WaitingSemanticFacts) -> Option<&'static str> {
    appsdk_table_engine::decide(&(WAITING_SEMANTIC_STAGE_TABLE).iter().collect::<Vec<_>>(), appsdk_table_engine::Mode::Ordered, |__r| { let rule = *__r; {
        Some(rule.status) == facts.status
            && rule
                .has_live_reviewer
                .is_none_or(|value| value == facts.has_live_reviewer)
            && rule
                .has_live_child
                .is_none_or(|value| value == facts.has_live_child)
            && rule
                .has_user_question
                .is_none_or(|value| value == facts.has_user_question)
            && rule
                .has_human_permission_request
                .is_none_or(|value| value == facts.has_human_permission_request)
            && rule
                .awaits_manager_acceptance
                .is_none_or(|value| value == facts.awaits_manager_acceptance)
            && rule
                .awaits_review
                .is_none_or(|value| value == facts.awaits_review)
    } }, |__r| Ok(*__r)).ok().and_then(|__v| __v.into_iter().next())
    .map(|rule| rule.semantic_stage_zh)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EffectiveTaskStatusRule {
    pub in_active: Option<bool>,
    pub in_queue: Option<bool>,
    pub persisted_is_waiting: Option<bool>,
    pub persisted_is_execution_active: Option<bool>,
    pub resolved: Option<TaskStatus>,
}

// @table:decisions object=EffectiveTaskStatus module=status-projection
pub const EFFECTIVE_TASK_STATUS_TABLE: &[EffectiveTaskStatusRule] = &[
    EffectiveTaskStatusRule {
        in_active: Some(true),
        in_queue: None,
        persisted_is_waiting: Some(false),
        persisted_is_execution_active: None,
        resolved: Some(TaskStatus::Running),
    },
    EffectiveTaskStatusRule {
        in_active: None,
        in_queue: Some(true),
        persisted_is_waiting: None,
        persisted_is_execution_active: None,
        resolved: Some(TaskStatus::Queued),
    },
    EffectiveTaskStatusRule {
        in_active: Some(false),
        in_queue: Some(false),
        persisted_is_waiting: None,
        persisted_is_execution_active: Some(true),
        resolved: Some(TaskStatus::Stopped),
    },
    EffectiveTaskStatusRule {
        in_active: None,
        in_queue: None,
        persisted_is_waiting: None,
        persisted_is_execution_active: None,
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
    let persisted_is_execution_active = classify_task_status(persisted).is_execution_active;
    appsdk_table_engine::decide(&(EFFECTIVE_TASK_STATUS_TABLE).iter().collect::<Vec<_>>(), appsdk_table_engine::Mode::Ordered, |__r| { let rule = *__r; {
            rule.in_active.is_none_or(|v| v == in_active)
                && rule.in_queue.is_none_or(|v| v == in_queue)
                && rule
                    .persisted_is_waiting
                    .is_none_or(|v| v == persisted_is_waiting)
                && rule
                    .persisted_is_execution_active
                    .is_none_or(|v| v == persisted_is_execution_active)
        } }, |__r| Ok(*__r)).ok().and_then(|__v| __v.into_iter().next())
        .and_then(|rule| rule.resolved)
        .unwrap_or(persisted)
}

pub fn is_execution_active_task_status(status: TaskStatus) -> bool {
    classify_task_status(status).is_execution_active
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
/// Strict Inference-Only Busy Law:
/// An agent displays `Busy` IF AND ONLY IF it has at least one task currently executing an
/// active inference loop (`active_task_ids.contains(task_id)`). Delegating a task to another
/// agent or holding open tickets/waiting tasks NEVER makes an agent display `Busy`.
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
    appsdk_table_engine::find_rule(AGENT_RUNTIME_STATUS_TABLE, |r| r.agent_live == agent_live && r.has_active_inference == has_active_inference).expect("unique table rule")
        .expect("complete inference status table").status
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
        .filter(|t| !t.archived && !shared_task_lifecycle_flags(t.status).is_terminal)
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
        if t.archived || shared_task_lifecycle_flags(t.status).is_terminal {
            continue;
        }
        if t.is_design_member() {
            continue;
        }
        let is_execution_active = is_execution_active_task_status(t.status);
        let is_wait = is_attention_task_status(t.status);
        let (proj_id, agent_key) = attribute_task_scope(t, known_project_ids, known_agent_keys);
        let agent_role = shared_actor_role_identity(&agent_key, None, t.is_design_member());
        let task_role =
            shared_actor_role_identity(&agent_key, t.subagent_role, t.is_design_member());
        let is_explicit_or_ceo = agent_role.is_explicit || agent_role.is_ceo;
        let excluded_from_implicit =
            is_excluded_from_implicit_slot(task_role.is_auditor, task_role.is_reviewer);
        let is_actively_reasoning = active_task_ids.contains(&t.task_id);
        let delegated_explicit_not_reasoning = is_explicit_or_ceo
            && parents_with_open_child.contains(t.task_id.as_str())
            && !is_actively_reasoning;

        let counts_as_live = if agent_role.is_implicit && excluded_from_implicit
        {
            false
        } else {
            is_execution_active && !delegated_explicit_not_reasoning
        };

        if is_actively_reasoning {
            proj_map.entry(proj_id.clone()).or_default().reasoning_tasks.push(ReasoningTarget {
                agent_key: agent_key.clone(),
                task_id: Some(t.task_id.clone()),
                title: Some(t.title.clone()),
                subagent_role: t.subagent_role,
            });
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

        let is_non_terminal_implicit_runtime = agent_role.is_implicit
            && !excluded_from_implicit
            && !t.status.is_terminal();
        if is_non_terminal_implicit_runtime {
            let a = agent_map.entry(agent_key.clone()).or_default();
            if !a.active_task_ids.contains(&t.task_id) {
                a.active_task_ids.push(t.task_id.clone());
            }
        }
    }

    let task_by_id: HashMap<&str, &TaskSnapshot> = tasks
        .iter()
        .map(|t| (t.task_id.as_str(), t))
        .collect();
    let status_rank = |st: TaskStatus| -> u8 {
        if st == TaskStatus::Running {
            0
        } else if st == TaskStatus::Queued {
            1
        } else {
            2
        }
    };
    for (agent_key, proj) in agent_map.iter_mut() {
        let is_implicit_agent =
            shared_actor_role_identity(agent_key, None, false).is_implicit;
        proj.active_task_ids.sort_by(|a_id, b_id| {
            let ta = task_by_id.get(a_id.as_str()).copied();
            let tb = task_by_id.get(b_id.as_str()).copied();
            let role_cmp = if is_implicit_agent {
                let ra = ta.map_or(1u8, |t| if t.subagent_role.is_none() { 0 } else { 1 });
                let rb = tb.map_or(1u8, |t| if t.subagent_role.is_none() { 0 } else { 1 });
                ra.cmp(&rb)
            } else {
                std::cmp::Ordering::Equal
            };
            role_cmp
                .then_with(|| {
                    let sa = ta.map_or(2u8, |t| status_rank(t.status));
                    let sb = tb.map_or(2u8, |t| status_rank(t.status));
                    sa.cmp(&sb)
                })
                .then_with(|| {
                    let ua = ta.map(|t| t.updated_at.as_str()).unwrap_or("");
                    let ub = tb.map(|t| t.updated_at.as_str()).unwrap_or("");
                    ub.cmp(ua)
                })
        });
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TaskUiStatusMetaRow {
    pub key: &'static str,
    pub dot: &'static str,
    pub border_class: &'static str,
    pub terminal_label: &'static str,
    pub card_cls: &'static str,
    pub debug_cls: &'static str,
    pub short_label: &'static str,
    pub sidebar_label: &'static str,
    pub sidebar_internal_label: Option<&'static str>,
    pub track_cls: &'static str,
    pub track_text: &'static str,
    pub internal_track_cls: Option<&'static str>,
    pub internal_track_text: Option<&'static str>,
    pub header_text: &'static str,
    pub header_cls: &'static str,
    pub priority_hint: Option<&'static str>,
    pub active_run: bool,
    pub queued: bool,
    pub live: bool,
    pub live_or_review: bool,
    pub waiting_or_blocked: bool,
    pub reopenable: bool,
    pub terminal: bool,
    pub model_switchable: bool,
    pub cli_active: bool,
}

// @table:ui object=Task kind=task_ui_status_meta module=status-projection
pub const TASK_UI_STATUS_META_TABLE: &[TaskUiStatusMetaRow] = &[
    TaskUiStatusMetaRow {
        key: "running",
        dot: "<span class=\"pulse-dot\"></span>",
        border_class: "active-run",
        terminal_label: "运行中",
        card_cls: "live",
        debug_cls: "running",
        short_label: "运行",
        sidebar_label: "忙碌",
        sidebar_internal_label: None,
        track_cls: "track-running",
        track_text: "运行中",
        internal_track_cls: None,
        internal_track_text: None,
        header_text: "运行中",
        header_cls: "is-running",
        priority_hint: None,
        active_run: true,
        queued: false,
        live: true,
        live_or_review: true,
        waiting_or_blocked: false,
        reopenable: false,
        terminal: false,
        model_switchable: false,
        cli_active: true,
    },
    TaskUiStatusMetaRow {
        key: "queued",
        dot: "<span class=\"step-dot\"></span>",
        border_class: "",
        terminal_label: "排队中",
        card_cls: "live",
        debug_cls: "queued",
        short_label: "排队",
        sidebar_label: "排队中",
        sidebar_internal_label: None,
        track_cls: "track-muted",
        track_text: "○ 排队中",
        internal_track_cls: None,
        internal_track_text: None,
        header_text: "排队中",
        header_cls: "is-queued",
        priority_hint: None,
        active_run: true,
        queued: true,
        live: true,
        live_or_review: true,
        waiting_or_blocked: false,
        reopenable: false,
        terminal: false,
        model_switchable: false,
        cli_active: true,
    },
    TaskUiStatusMetaRow {
        key: "created",
        dot: "<span class=\"step-dot\"></span>",
        border_class: "",
        terminal_label: "已创建",
        card_cls: "live",
        debug_cls: "queued",
        short_label: "待跑",
        sidebar_label: "待启动",
        sidebar_internal_label: None,
        track_cls: "track-muted",
        track_text: "○ 待执行",
        internal_track_cls: None,
        internal_track_text: None,
        header_text: "待执行",
        header_cls: "is-queued",
        priority_hint: None,
        active_run: true,
        queued: false,
        live: true,
        live_or_review: true,
        waiting_or_blocked: false,
        reopenable: false,
        terminal: false,
        model_switchable: true,
        cli_active: false,
    },
    TaskUiStatusMetaRow {
        key: "waiting",
        dot: "<span class=\"step-dot\"></span>",
        border_class: "",
        terminal_label: "等待确认",
        card_cls: "idle",
        debug_cls: "waiting",
        short_label: "待审",
        sidebar_label: "待审批",
        sidebar_internal_label: Some("待命中"),
        track_cls: "track-waiting",
        track_text: "⏳ 等待输入",
        internal_track_cls: Some("track-muted"),
        internal_track_text: Some("⇄ 内部协调中"),
        header_text: "等待输入",
        header_cls: "is-waiting",
        priority_hint: None,
        active_run: false,
        queued: false,
        live: true,
        live_or_review: true,
        waiting_or_blocked: true,
        reopenable: false,
        terminal: false,
        model_switchable: true,
        cli_active: true,
    },
    TaskUiStatusMetaRow {
        key: "blocked",
        dot: "<span class=\"step-dot fail\"></span>",
        border_class: "failed",
        terminal_label: "已阻塞",
        card_cls: "fail",
        debug_cls: "waiting",
        short_label: "待审",
        sidebar_label: "受阻待审",
        sidebar_internal_label: None,
        track_cls: "track-blocked",
        track_text: "⚠ 受阻 (Blocked)",
        internal_track_cls: Some("track-muted"),
        internal_track_text: Some("⇄ 内部协调中"),
        header_text: "受阻",
        header_cls: "is-blocked",
        priority_hint: Some("P0"),
        active_run: false,
        queued: false,
        live: true,
        live_or_review: true,
        waiting_or_blocked: true,
        reopenable: false,
        terminal: false,
        model_switchable: true,
        cli_active: true,
    },
    TaskUiStatusMetaRow {
        key: "ready_for_review",
        dot: "<span class=\"step-dot ok\"></span>",
        border_class: "",
        terminal_label: "✓ 已交回待验收",
        card_cls: "idle",
        debug_cls: "waiting",
        short_label: "待验",
        sidebar_label: "待验收",
        sidebar_internal_label: None,
        track_cls: "track-waiting",
        track_text: "◎ 待 Agent 验收",
        internal_track_cls: None,
        internal_track_text: None,
        header_text: "待验收",
        header_cls: "is-waiting",
        priority_hint: None,
        active_run: false,
        queued: false,
        live: false,
        live_or_review: true,
        waiting_or_blocked: false,
        reopenable: false,
        terminal: false,
        model_switchable: false,
        cli_active: true,
    },
    TaskUiStatusMetaRow {
        key: "succeeded",
        dot: "<span class=\"step-dot ok\"></span>",
        border_class: "succeeded",
        terminal_label: "✓ 已完成",
        card_cls: "done",
        debug_cls: "ok",
        short_label: "完成",
        sidebar_label: "已完成",
        sidebar_internal_label: None,
        track_cls: "track-done",
        track_text: "✓ 已完成",
        internal_track_cls: None,
        internal_track_text: None,
        header_text: "已完成",
        header_cls: "is-done",
        priority_hint: None,
        active_run: false,
        queued: false,
        live: false,
        live_or_review: false,
        waiting_or_blocked: false,
        reopenable: false,
        terminal: true,
        model_switchable: true,
        cli_active: false,
    },
    TaskUiStatusMetaRow {
        key: "failed",
        dot: "<span class=\"step-dot fail\"></span>",
        border_class: "failed",
        terminal_label: "✕ 已失败",
        card_cls: "fail",
        debug_cls: "fail",
        short_label: "失败",
        sidebar_label: "已失败",
        sidebar_internal_label: None,
        track_cls: "track-failed",
        track_text: "✕ 已失败",
        internal_track_cls: None,
        internal_track_text: None,
        header_text: "已失败",
        header_cls: "is-failed",
        priority_hint: Some("P1"),
        active_run: false,
        queued: false,
        live: false,
        live_or_review: false,
        waiting_or_blocked: false,
        reopenable: true,
        terminal: true,
        model_switchable: true,
        cli_active: false,
    },
    TaskUiStatusMetaRow {
        key: "stopped",
        dot: "<span class=\"step-dot\"></span>",
        border_class: "",
        terminal_label: "■ 已停止",
        card_cls: "idle",
        debug_cls: "muted",
        short_label: "已停",
        sidebar_label: "已停止",
        sidebar_internal_label: None,
        track_cls: "track-muted",
        track_text: "■ 已停止",
        internal_track_cls: None,
        internal_track_text: None,
        header_text: "已停止",
        header_cls: "is-stopped",
        priority_hint: None,
        active_run: false,
        queued: false,
        live: false,
        live_or_review: false,
        waiting_or_blocked: false,
        reopenable: true,
        terminal: true,
        model_switchable: true,
        cli_active: false,
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BugUiStatusMetaRow {
    pub key: &'static str,
    pub pending: bool,
    pub closed: bool,
    pub label: &'static str,
}

// @table:ui object=Bug kind=bug_ui_status_meta module=status-projection
pub const BUG_UI_STATUS_META_TABLE: &[BugUiStatusMetaRow] = &[
    BugUiStatusMetaRow { key: "open", pending: true, closed: false, label: "待处理" },
    BugUiStatusMetaRow { key: "reopened", pending: true, closed: false, label: "已重开" },
    BugUiStatusMetaRow { key: "in_progress", pending: false, closed: false, label: "处理中" },
    BugUiStatusMetaRow { key: "resolved", pending: false, closed: true, label: "已解决" },
    BugUiStatusMetaRow { key: "closed", pending: false, closed: true, label: "已关闭" },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TicketUiStatusMetaRow {
    pub key: &'static str,
    pub done: bool,
    pub failed: bool,
    pub card_cls: &'static str,
    pub label: &'static str,
    pub badge_cls: &'static str,
}

// @table:ui object=Ticket kind=ticket_ui_status_meta module=status-projection
pub const TICKET_UI_STATUS_META_TABLE: &[TicketUiStatusMetaRow] = &[
    TicketUiStatusMetaRow { key: "open", done: false, failed: false, card_cls: "live", label: "待处理", badge_cls: "track-waiting" },
    TicketUiStatusMetaRow { key: "triaged", done: false, failed: false, card_cls: "idle", label: "已分诊", badge_cls: "track-muted" },
    TicketUiStatusMetaRow { key: "in_progress", done: false, failed: false, card_cls: "live", label: "进行中", badge_cls: "track-running" },
    TicketUiStatusMetaRow { key: "blocked", done: false, failed: true, card_cls: "fail", label: "受阻", badge_cls: "track-blocked" },
    TicketUiStatusMetaRow { key: "failed", done: false, failed: true, card_cls: "fail", label: "失败", badge_cls: "track-failed" },
    TicketUiStatusMetaRow { key: "rejected", done: true, failed: true, card_cls: "fail", label: "已驳回", badge_cls: "track-failed" },
    TicketUiStatusMetaRow { key: "resolved", done: true, failed: false, card_cls: "done", label: "已解决", badge_cls: "track-done" },
    TicketUiStatusMetaRow { key: "closed", done: true, failed: false, card_cls: "done", label: "已关闭", badge_cls: "track-muted" },
    TicketUiStatusMetaRow { key: "succeeded", done: true, failed: false, card_cls: "done", label: "已完成", badge_cls: "track-done" },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DesignUiStatusMetaRow {
    pub key: &'static str,
    pub running: bool,
    pub waiting_human: bool,
    pub active: bool,
    pub cls: &'static str,
    pub dot: &'static str,
    pub label: &'static str,
    pub btn_text: &'static str,
}

// @table:ui object=DesignStatus kind=design_ui_status_meta module=status-projection
pub const DESIGN_UI_STATUS_META_TABLE: &[DesignUiStatusMetaRow] = &[
    DesignUiStatusMetaRow { key: "running", running: true, waiting_human: false, active: true, cls: "is-running", dot: "<span class=\"pulse-dot\"></span>", label: "Design 运行中", btn_text: "查看进度 →" },
    DesignUiStatusMetaRow { key: "paused_for_human", running: false, waiting_human: true, active: true, cls: "is-waiting", dot: "<span class=\"step-dot\"></span>", label: "等待人类介入", btn_text: "介入讨论 →" },
    DesignUiStatusMetaRow { key: "ready", running: false, waiting_human: true, active: true, cls: "is-ready", dot: "<span class=\"step-dot\"></span>", label: "已建群 · 待启动", btn_text: "进入 Design →" },
    DesignUiStatusMetaRow { key: "approved", running: false, waiting_human: false, active: false, cls: "is-done", dot: "<span class=\"step-dot ok\"></span>", label: "已完成 · 已定稿", btn_text: "查看方案 →" },
    DesignUiStatusMetaRow { key: "completed", running: false, waiting_human: false, active: false, cls: "is-done", dot: "<span class=\"step-dot\"></span>", label: "已结束", btn_text: "查看方案 →" },
    DesignUiStatusMetaRow { key: "failed", running: false, waiting_human: false, active: false, cls: "is-failed", dot: "<span class=\"step-dot fail\"></span>", label: "已失败停机", btn_text: "查看详情 →" },
    DesignUiStatusMetaRow { key: "stopped", running: false, waiting_human: false, active: false, cls: "is-done", dot: "<span class=\"step-dot\"></span>", label: "已停止", btn_text: "查看方案 →" },
    DesignUiStatusMetaRow { key: "rejected", running: false, waiting_human: false, active: false, cls: "is-failed", dot: "<span class=\"step-dot fail\"></span>", label: "已驳回", btn_text: "查看详情 →" },
    DesignUiStatusMetaRow { key: "cancelled", running: false, waiting_human: false, active: false, cls: "is-done", dot: "<span class=\"step-dot\"></span>", label: "已取消", btn_text: "查看方案 →" },
    DesignUiStatusMetaRow { key: "closed", running: false, waiting_human: false, active: false, cls: "is-done", dot: "<span class=\"step-dot\"></span>", label: "已关闭", btn_text: "查看方案 →" },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemoryUiStatusMetaRow {
    pub key: &'static str,
    pub pending: bool,
    pub approved: bool,
    pub rejected: bool,
    pub label: &'static str,
    pub badge_cls: &'static str,
}

// @table:ui object=Memory kind=memory_ui_status_meta module=status-projection
pub const MEMORY_UI_STATUS_META_TABLE: &[MemoryUiStatusMetaRow] = &[
    MemoryUiStatusMetaRow { key: "pending", pending: true, approved: false, rejected: false, label: "待审批", badge_cls: "is-waiting" },
    MemoryUiStatusMetaRow { key: "revising", pending: true, approved: false, rejected: false, label: "修订中", badge_cls: "is-waiting" },
    MemoryUiStatusMetaRow { key: "approved", pending: false, approved: true, rejected: false, label: "已通过", badge_cls: "is-done" },
    MemoryUiStatusMetaRow { key: "rejected", pending: false, approved: false, rejected: true, label: "已驳回", badge_cls: "is-failed" },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UiSliceContractRow {
    pub key: &'static str,
    pub endpoint: &'static str,
    pub default_status_group: Option<&'static str>,
    pub default_limit: Option<usize>,
    pub compact_single: Option<&'static str>,
}

// @table:protocols object=UiSliceContract module=status-projection dir=ui
pub const UI_SLICE_CONTRACTS_TABLE: &[UiSliceContractRow] = &[
    UiSliceContractRow {
        key: "tasks",
        endpoint: "/api/tasks",
        default_status_group: Some("active"),
        default_limit: Some(150),
        compact_single: Some("/api/tasks/{id}?view=compact"),
    },
    UiSliceContractRow {
        key: "bugs",
        endpoint: "/api/bugs",
        default_status_group: Some("all"),
        default_limit: Some(40),
        compact_single: None,
    },
    UiSliceContractRow {
        key: "dashboard",
        endpoint: "/api/runtime/status",
        default_status_group: Some("active"),
        default_limit: Some(150),
        compact_single: None,
    },
    UiSliceContractRow {
        key: "runtimeStatus",
        endpoint: "/api/runtime/status?includeTasks=false",
        default_status_group: None,
        default_limit: None,
        compact_single: None,
    },
];

/// Single-source compiler exporting canonical UI status metadata and slice contracts
/// for `GET /api/system/ui-schema`, eliminating duplicate hand-coded JSON in `ha-server`.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClusterRoleUiMetaRow {
    pub key: &'static str,
    pub is_active_ceo: bool,
    pub label: &'static str,
    pub short_label: &'static str,
}

// @table:ui object=ClusterRole kind=cluster_role_meta module=status-projection
pub const CLUSTER_ROLE_UI_META_TABLE: &[ClusterRoleUiMetaRow] = &[
    ClusterRoleUiMetaRow { key: "active_ceo", is_active_ceo: true, label: "全局主节点", short_label: "主节点" },
    ClusterRoleUiMetaRow { key: "local_president", is_active_ceo: false, label: "本地节点", short_label: "本地节点" },
];

/// CLI active task statuses derived from `TASK_UI_STATUS_META_TABLE` (`cli_active` column).
pub fn cli_active_task_status_keys() -> Vec<&'static str> {
    TASK_UI_STATUS_META_TABLE
        .iter()
        .filter(|row| row.cli_active)
        .map(|row| row.key)
        .collect()
}

/// Single-source predicate for CLI active task statuses.
pub fn is_cli_active_task_status(status: &str) -> bool {
    appsdk_table_engine::find_rule(TASK_UI_STATUS_META_TABLE, |row| row.key == status)
        .ok()
        .flatten()
        .is_some_and(|row| row.cli_active)
}

pub fn export_ui_status_schema_json() -> serde_json::Value {
    use serde_json::{json, Map, Value};

    let mut task_statuses = Map::new();
    for row in TASK_UI_STATUS_META_TABLE {
        let mut obj = Map::new();
        obj.insert("dot".into(), Value::String(row.dot.into()));
        obj.insert("borderClass".into(), Value::String(row.border_class.into()));
        obj.insert("label".into(), Value::String(row.terminal_label.into()));
        obj.insert("terminalLabel".into(), Value::String(row.terminal_label.into()));
        obj.insert("cardCls".into(), Value::String(row.card_cls.into()));
        obj.insert("debugCls".into(), Value::String(row.debug_cls.into()));
        obj.insert("shortLabel".into(), Value::String(row.short_label.into()));
        obj.insert("sidebarLabel".into(), Value::String(row.sidebar_label.into()));
        if let Some(lbl) = row.sidebar_internal_label {
            obj.insert("sidebarInternalLabel".into(), Value::String(lbl.into()));
        }
        obj.insert("trackCls".into(), Value::String(row.track_cls.into()));
        obj.insert("trackText".into(), Value::String(row.track_text.into()));
        if let Some(cls) = row.internal_track_cls {
            obj.insert("internalTrackCls".into(), Value::String(cls.into()));
        }
        if let Some(txt) = row.internal_track_text {
            obj.insert("internalTrackText".into(), Value::String(txt.into()));
        }
        obj.insert("headerText".into(), Value::String(row.header_text.into()));
        obj.insert("headerCls".into(), Value::String(row.header_cls.into()));
        obj.insert(
            "priorityHint".into(),
            row.priority_hint.map(|s| Value::String(s.into())).unwrap_or(Value::Null),
        );
        obj.insert("activeRun".into(), Value::Bool(row.active_run));
        obj.insert("queued".into(), Value::Bool(row.queued));
        obj.insert("live".into(), Value::Bool(row.live));
        obj.insert("liveOrReview".into(), Value::Bool(row.live_or_review));
        obj.insert("waitingOrBlocked".into(), Value::Bool(row.waiting_or_blocked));
        obj.insert("reopenable".into(), Value::Bool(row.reopenable));
        obj.insert("terminal".into(), Value::Bool(row.terminal));
        obj.insert("modelSwitchable".into(), Value::Bool(row.model_switchable));
        task_statuses.insert(row.key.to_string(), Value::Object(obj));
    }

    let mut bug_statuses = Map::new();
    for row in BUG_UI_STATUS_META_TABLE {
        bug_statuses.insert(
            row.key.to_string(),
            json!({
                "pending": row.pending,
                "closed": row.closed,
                "label": row.label,
            }),
        );
    }

    let mut ticket_statuses = Map::new();
    for row in TICKET_UI_STATUS_META_TABLE {
        ticket_statuses.insert(
            row.key.to_string(),
            json!({
                "done": row.done,
                "failed": row.failed,
                "cardCls": row.card_cls,
                "label": row.label,
                "badgeCls": row.badge_cls,
            }),
        );
    }

    let mut design_statuses = Map::new();
    for row in DESIGN_UI_STATUS_META_TABLE {
        design_statuses.insert(
            row.key.to_string(),
            json!({
                "running": row.running,
                "waitingHuman": row.waiting_human,
                "active": row.active,
                "cls": row.cls,
                "dot": row.dot,
                "label": row.label,
                "btnText": row.btn_text,
            }),
        );
    }

    let mut memory_statuses = Map::new();
    for row in MEMORY_UI_STATUS_META_TABLE {
        memory_statuses.insert(
            row.key.to_string(),
            json!({
                "pending": row.pending,
                "approved": row.approved,
                "rejected": row.rejected,
                "label": row.label,
                "badgeCls": row.badge_cls,
            }),
        );
    }

    let mut slice_contracts = Map::new();
    for row in UI_SLICE_CONTRACTS_TABLE {
        let mut entry = Map::new();
        entry.insert("endpoint".to_string(), Value::String(row.endpoint.to_string()));
        if let Some(group) = row.default_status_group {
            entry.insert("defaultStatusGroup".to_string(), Value::String(group.to_string()));
        }
        if let Some(limit) = row.default_limit {
            entry.insert("defaultLimit".to_string(), json!(limit));
        }
        if let Some(compact) = row.compact_single {
            entry.insert("compactSingle".to_string(), Value::String(compact.to_string()));
        }
        slice_contracts.insert(row.key.to_string(), Value::Object(entry));
    }

    let mut agent_roles = Map::new();
    let mut role_segment_aliases = Map::new();
    for row in ha_types::AGENT_ROLE_IDENTITY_TABLE {
        if row.segment != row.canonical_segment {
            role_segment_aliases.insert(
                row.segment.to_string(),
                Value::String(row.canonical_segment.to_string()),
            );
            continue;
        }
        agent_roles.insert(
            row.canonical_segment.to_string(),
            json!({
                "canonicalSegment": row.canonical_segment,
                "shortLabel": row.short_label,
                "displayName": row.display_name,
                "isUserFacing": row.is_user_facing,
                "isUserFacingSession": row.is_user_facing_session,
                "isSingleSession": row.is_single_session,
                "isControlPlane": row.is_control_plane,
                "isProjectHub": row.is_project_hub,
                "isInternalBg": row.is_internal_bg,
                "isGlobalBgSingleton": row.is_global_bg_singleton,
                "isMultiInstanceGroup": row.is_multi_instance_group,
                "interactiveComposer": row.interactive_composer,
                "pinnedModel": row.pinned_model,
                "sessionTaskScope": row.session_task_scope,
                "sessionSurfaceKey": row.session_surface_key,
                "virtualPeerEligible": row.virtual_peer_eligible,
            }),
        );
    }

    let mut cluster_roles = Map::new();
    for row in CLUSTER_ROLE_UI_META_TABLE {
        cluster_roles.insert(
            row.key.to_string(),
            json!({
                "isActiveCeo": row.is_active_ceo,
                "label": row.label,
                "shortLabel": row.short_label,
            }),
        );
    }

    json!({
        "taskStatuses": task_statuses,
        "bugStatuses": bug_statuses,
        "ticketStatuses": ticket_statuses,
        "designStatuses": design_statuses,
        "memoryStatuses": memory_statuses,
        "agentRoles": agent_roles,
        "roleSegmentAliases": role_segment_aliases,
        "globalProjectAliases": ha_types::global_project_aliases(),
        "clusterRoles": cluster_roles,
        "cliActiveTaskStatuses": cli_active_task_status_keys(),
        "sliceContracts": slice_contracts,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExplicitHubRouteSource {
    ProjectExplicit,
    OriginUserFacing,
    DefaultCeo,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExplicitHubRoutingRule {
    pub is_global_project_scope: Option<bool>,
    pub has_registered_non_global_project_explicit: Option<bool>,
    pub origin_is_registered_user_facing: Option<bool>,
    pub origin_is_same_project_registered_user_facing: Option<bool>,
    pub route: ExplicitHubRouteSource,
}

// @table:decisions object=ExplicitHubRouting module=status-projection
pub const EXPLICIT_HUB_ROUTING_TABLE: &[ExplicitHubRoutingRule] = &[
    ExplicitHubRoutingRule {
        is_global_project_scope: Some(true),
        has_registered_non_global_project_explicit: None,
        origin_is_registered_user_facing: None,
        origin_is_same_project_registered_user_facing: None,
        route: ExplicitHubRouteSource::DefaultCeo,
    },
    ExplicitHubRoutingRule {
        is_global_project_scope: Some(false),
        has_registered_non_global_project_explicit: None,
        origin_is_registered_user_facing: None,
        origin_is_same_project_registered_user_facing: Some(true),
        route: ExplicitHubRouteSource::OriginUserFacing,
    },
    ExplicitHubRoutingRule {
        is_global_project_scope: Some(false),
        has_registered_non_global_project_explicit: Some(true),
        origin_is_registered_user_facing: None,
        origin_is_same_project_registered_user_facing: None,
        route: ExplicitHubRouteSource::ProjectExplicit,
    },
    ExplicitHubRoutingRule {
        is_global_project_scope: Some(false),
        has_registered_non_global_project_explicit: Some(false),
        origin_is_registered_user_facing: Some(true),
        origin_is_same_project_registered_user_facing: None,
        route: ExplicitHubRouteSource::OriginUserFacing,
    },
    ExplicitHubRoutingRule {
        is_global_project_scope: None,
        has_registered_non_global_project_explicit: None,
        origin_is_registered_user_facing: None,
        origin_is_same_project_registered_user_facing: None,
        route: ExplicitHubRouteSource::DefaultCeo,
    },
];

/// Single authoritative table-driven resolver for a task's user-facing Explicit/CEO hub.
/// Strict Cross-Project Isolation Law: a non-global project's task ALWAYS stays within its own
/// registered `<projectId>:explicit` hub (or its own same-project registered user-facing role such
/// as `<projectId>:tech_master`), and a `global` task ALWAYS stays within `global:ceo`
/// — neither may ever be hijacked by another project's `:explicit` origin from a cross-project Ticket.
pub fn resolve_project_scoped_explicit_hub(
    project_id: Option<&str>,
    origin: &str,
    registered_agents: &HashSet<String>,
) -> String {
    let is_global_project_scope = project_id
        .map(str::trim)
        .is_some_and(|pid| !pid.is_empty() && ha_types::is_global_project(pid));
    let proj_explicit = project_id
        .map(str::trim)
        .filter(|pid| !pid.is_empty() && !ha_types::is_global_project(pid))
        .map(ha_types::default_explicit_agent_for_project);
    let has_registered_non_global_project_explicit = proj_explicit.as_ref().is_some_and(|exp| {
        registered_agents.is_empty() || registered_agents.contains(exp)
    });
    let origin_is_registered_user_facing =
        ha_types::is_user_facing_agent_key(origin)
            && (registered_agents.is_empty() || registered_agents.contains(origin));
    let origin_is_same_project_registered_user_facing = origin_is_registered_user_facing
        && project_id.map(str::trim).is_some_and(|pid| {
            !pid.is_empty()
                && ha_types::canonical_project_id(project_id_from_agent_key(origin))
                    == ha_types::canonical_project_id(pid)
        });

    let route = appsdk_table_engine::decide(&(EXPLICIT_HUB_ROUTING_TABLE).iter().collect::<Vec<_>>(), appsdk_table_engine::Mode::Ordered, |__r| { let rule = *__r; {
            rule.is_global_project_scope
                .is_none_or(|v| v == is_global_project_scope)
                && rule.has_registered_non_global_project_explicit
                    .is_none_or(|v| v == has_registered_non_global_project_explicit)
                && rule
                    .origin_is_registered_user_facing
                    .is_none_or(|v| v == origin_is_registered_user_facing)
                && rule
                    .origin_is_same_project_registered_user_facing
                    .is_none_or(|v| v == origin_is_same_project_registered_user_facing)
        } }, |__r| Ok(*__r)).ok().and_then(|__v| __v.into_iter().next())
        .map(|rule| rule.route)
        .unwrap_or(ExplicitHubRouteSource::DefaultCeo);

    match route {
        ExplicitHubRouteSource::ProjectExplicit => proj_explicit.unwrap_or_else(|| DEFAULT_CEO_AGENT_KEY.to_string()),
        ExplicitHubRouteSource::OriginUserFacing => origin.to_string(),
        ExplicitHubRouteSource::DefaultCeo => DEFAULT_CEO_AGENT_KEY.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reasoning_targets_include_active_review_but_not_queued_work_on_the_same_agent() {
        let task = |id: &str, role: &str, status: &str| -> TaskSnapshot {
            serde_json::from_value(serde_json::json!({
                "taskId": id, "title": id, "directive": "private",
                "projectId": "demo", "agentKey": "demo:implicit",
                "ownerEpoch": 1, "subagentRole": role, "status": status,
                "createdAt": "2026-12-14T00:00:00Z", "updatedAt": "2026-12-14T00:00:00Z"
            })).unwrap()
        };
        let projection = project_authoritative_status_snapshot_with_active(
            &[task("review", "reviewer", "running"), task("queued", "worker", "queued")],
            &HashSet::from(["demo".into()]),
            &HashSet::from(["demo:implicit".into()]),
            &HashSet::from(["review".into()]),
            1,
        );
        let json = serde_json::to_value(projection).unwrap();
        assert_eq!(
            json["projects"]["demo"]["reasoningTasks"],
            serde_json::json!([{
                "agentKey": "demo:implicit", "taskId": "review", "title": "review",
                "subagentRole": "reviewer"
            }])
        );
    }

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
    fn waiting_projection_uses_persisted_child_and_user_wait_facts() {
        let review = resolve_waiting_semantic_stage(WaitingSemanticFacts {
            status: Some(TaskStatus::Waiting),
            has_live_reviewer: true,
            has_live_child: true,
            ..Default::default()
        });
        assert_eq!(review, Some("等待审查"));

        let pending_review = resolve_waiting_semantic_stage(WaitingSemanticFacts {
            status: Some(TaskStatus::Waiting),
            awaits_review: true,
            ..Default::default()
        });
        assert_eq!(pending_review, Some("等待审查"));

        let pending_acceptance = resolve_waiting_semantic_stage(WaitingSemanticFacts {
            status: Some(TaskStatus::Waiting),
            awaits_manager_acceptance: true,
            ..Default::default()
        });
        assert_eq!(pending_acceptance, Some("等待交付验收"));

        let internal_delivery = resolve_waiting_semantic_stage(WaitingSemanticFacts {
            status: Some(TaskStatus::Waiting),
            has_live_child: true,
            ..Default::default()
        });
        assert_eq!(internal_delivery, Some("等待内部交付"));

        let user_question = resolve_waiting_semantic_stage(WaitingSemanticFacts {
            status: Some(TaskStatus::Waiting),
            has_user_question: true,
            ..Default::default()
        });
        assert_eq!(user_question, Some("等待你回复"));

        let permission = resolve_waiting_semantic_stage(WaitingSemanticFacts {
            status: Some(TaskStatus::Blocked),
            has_human_permission_request: true,
            ..Default::default()
        });
        assert_eq!(permission, Some("等待权限授权"));

        let no_evidence = resolve_waiting_semantic_stage(WaitingSemanticFacts::default());
        assert_eq!(no_evidence, None);

        let blocked_without_human_permission = resolve_waiting_semantic_stage(WaitingSemanticFacts {
            status: Some(TaskStatus::Blocked),
            ..Default::default()
        });
        assert_eq!(blocked_without_human_permission, None);

        let permission_without_blocked_status = resolve_waiting_semantic_stage(WaitingSemanticFacts {
            status: Some(TaskStatus::Waiting),
            has_human_permission_request: true,
            ..Default::default()
        });
        assert_eq!(permission_without_blocked_status, None);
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
    fn exported_ui_status_schema_preserves_created_not_queued_invariant() {
        let schema = export_ui_status_schema_json();
        assert_eq!(schema["taskStatuses"]["queued"]["queued"], true);
        assert_eq!(schema["taskStatuses"]["created"]["queued"], false);
        assert_eq!(schema["taskStatuses"]["running"]["activeRun"], true);
        assert!(schema["bugStatuses"]["open"].get("dispatchable").is_none());
        assert_eq!(schema["ticketStatuses"]["resolved"]["done"], true);
        assert_eq!(schema["designStatuses"]["running"]["running"], true);
        assert_eq!(schema["memoryStatuses"]["pending"]["badgeCls"], "is-waiting");
        assert_eq!(
            schema["sliceContracts"]["tasks"]["endpoint"],
            "/api/tasks"
        );
    }

    #[test]
    fn explicit_hub_routing_table_blocks_cross_project_hijack() {
        let mut reg = HashSet::new();
        reg.insert("global:ceo".to_string());
        reg.insert("proj-787818a8:explicit".to_string());
        reg.insert("proj-8fc7dfb8:explicit".to_string());

        assert_eq!(
            resolve_project_scoped_explicit_hub(
                Some("proj-8fc7dfb8"),
                "proj-787818a8:explicit",
                &reg,
            ),
            "proj-8fc7dfb8:explicit"
        );
        assert_eq!(
            resolve_project_scoped_explicit_hub(Some("global"), "global:ceo", &reg),
            "global:ceo"
        );
        assert_eq!(
            resolve_project_scoped_explicit_hub(Some("global"), "proj-787818a8:explicit", &reg),
            "global:ceo"
        );
        assert_eq!(
            resolve_project_scoped_explicit_hub(Some("unknown-proj"), "unknown-proj:implicit", &reg),
            DEFAULT_CEO_AGENT_KEY
        );
    }

    #[test]
    fn standby_implicit_lead_is_listed_first_without_inflating_busy_counts() {
        let lead: TaskSnapshot = serde_json::from_value(serde_json::json!({
            "taskId": "t-lead-standby",
            "title": "Standby Lead",
            "directive": "orchestrate",
            "projectId": "proj-demo",
            "agentKey": "proj-demo:implicit",
            "ownerEpoch": 1,
            "status": "waiting",
            "createdAt": "2026-12-15T10:00:00Z",
            "updatedAt": "2026-12-15T10:00:00Z"
        }))
        .unwrap();
        let worker: TaskSnapshot = serde_json::from_value(serde_json::json!({
            "taskId": "t-worker-run",
            "title": "Worker slice",
            "directive": "scan",
            "projectId": "proj-demo",
            "agentKey": "proj-demo:implicit",
            "parentTaskId": "t-lead-standby",
            "subagentRole": "worker",
            "ownerEpoch": 1,
            "status": "running",
            "createdAt": "2026-12-15T10:00:30Z",
            "updatedAt": "2026-12-15T10:01:00Z"
        }))
        .unwrap();

        let worker_paused: TaskSnapshot = serde_json::from_value(serde_json::json!({
            "taskId": "t-worker-created",
            "title": "Paused Worker slice",
            "directive": "scan later",
            "projectId": "proj-demo",
            "agentKey": "proj-demo:implicit",
            "parentTaskId": "t-lead-standby",
            "subagentRole": "worker",
            "ownerEpoch": 1,
            "status": "created",
            "createdAt": "2026-12-15T10:00:45Z",
            "updatedAt": "2026-12-15T10:00:45Z"
        }))
        .unwrap();

        let projects: HashSet<String> = ["proj-demo".to_string()].into_iter().collect();
        let agents: HashSet<String> = ["proj-demo:implicit".to_string()].into_iter().collect();
        let active: HashSet<String> = ["t-worker-run".to_string()].into_iter().collect();
        let snap = project_authoritative_status_snapshot_with_active(
            &[lead, worker, worker_paused],
            &projects,
            &agents,
            &active,
            1,
        );
        let imp = &snap.agents["proj-demo:implicit"];
        assert_eq!(
            imp.active_task_ids,
            vec!["t-lead-standby", "t-worker-run", "t-worker-created"]
        );
        assert_eq!(imp.live_count, 1);
        assert_eq!(imp.reasoning_count, 1);
        assert_eq!(imp.waiting_count, 0);
        assert_eq!(imp.runtime_status, "busy");
        assert_eq!(snap.global.live_count, 1);
    }

    #[test]
    fn implicit_reviewer_subagent_is_included_in_active_and_live_counts_while_auditor_stays_separate() {
        let mk = |id: &str, role: Option<&str>, status: &str, parent: Option<&str>| -> TaskSnapshot {
            let mut val = serde_json::json!({
                "taskId": id,
                "title": id,
                "directive": "test",
                "projectId": "demo",
                "agentKey": "demo:implicit",
                "ownerEpoch": 1,
                "status": status,
                "createdAt": "2026-12-23T03:00:00Z",
                "updatedAt": "2026-12-23T03:01:00Z"
            });
            if let Some(r) = role {
                val["subagentRole"] = serde_json::json!(r);
            }
            if let Some(p) = parent {
                val["parentTaskId"] = serde_json::json!(p);
            }
            serde_json::from_value(val).unwrap()
        };
        let lead = mk("t-lead", None, "waiting", None);
        let rev_run = mk("t-rev-run", Some("reviewer"), "running", Some("t-lead"));
        let rev_blk = mk("t-rev-blk", Some("reviewer"), "blocked", Some("t-lead"));
        let aud_run = mk("t-aud-run", Some("auditor"), "running", Some("t-lead"));
        let snap = project_authoritative_status_snapshot_with_active(
            &[lead, rev_run, rev_blk, aud_run],
            &HashSet::from(["demo".into()]),
            &HashSet::from(["demo:implicit".into()]),
            &HashSet::from(["t-rev-run".into(), "t-aud-run".into()]),
            1,
        );
        let imp = &snap.agents["demo:implicit"];
        assert!(
            imp.active_task_ids.contains(&"t-rev-run".to_string()),
            "running reviewer subagent must appear in :implicit active_task_ids, got {:?}",
            imp.active_task_ids
        );
        assert!(
            imp.active_task_ids.contains(&"t-rev-blk".to_string()),
            "blocked reviewer subagent must appear in :implicit active_task_ids, got {:?}",
            imp.active_task_ids
        );
        assert!(
            !imp.active_task_ids.contains(&"t-aud-run".to_string()) || imp.live_count == 1,
            "auditor subagent must stay excluded from :implicit live count (expected live_count=1, got {})",
            imp.live_count
        );
        assert_eq!(imp.live_count, 1, "only running reviewer should count as live on :implicit (auditor excluded)");
    }

    #[test]
    fn tech_master_is_user_facing_and_keeps_same_project_hub_without_cross_project_hijack() {
        assert!(is_user_facing_role(ha_types::ConsoleAgentRole::TechMaster));
        let registered: HashSet<String> = [
            "proj-a:explicit".to_string(),
            "proj-a:tech_master".to_string(),
            "proj-b:explicit".to_string(),
            "proj-b:tech_master".to_string(),
        ]
        .into_iter()
        .collect();
        // Same-project TechMaster conclusion routes to its own chat hub.
        assert_eq!(
            resolve_project_scoped_explicit_hub(Some("proj-a"), "proj-a:tech_master", &registered),
            "proj-a:tech_master"
        );
        // Cross-project origins must never hijack proj-a's hub.
        assert_eq!(
            resolve_project_scoped_explicit_hub(Some("proj-a"), "proj-b:explicit", &registered),
            "proj-a:explicit"
        );
        assert_eq!(
            resolve_project_scoped_explicit_hub(Some("proj-a"), "proj-b:tech_master", &registered),
            "proj-a:explicit"
        );
    }
}
