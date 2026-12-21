//! Shared pure task projection kernel (zero IO, zero UI/backend split).
//!
//! Single source for backend shared chips and `ha-ui` projections:
//! lifecycle predicates, actor role identity, main-session classification,
//! board lanes, timeline buckets, role display table, task tree construction,
//! semantic dot and action chips.

use crate::{
    is_global_project, ConsoleAgentRole, SubagentRole, TaskSnapshot, TaskStage, TaskStatus,
    DEFAULT_CEO_AGENT_KEY,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

// ============================================================================
// Lifecycle predicate kernel (backs SharedTaskLifecycleChip)
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TaskLifecyclePredicateRow {
    pub status: TaskStatus,
    pub flags: TaskLifecycleFlags,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TaskLifecycleFlags {
    pub is_terminal: bool,
    pub is_live: bool,
    pub is_waiting_or_paused: bool,
    pub is_closed_success: bool,
    pub is_failed_or_cancelled: bool,
}

const fn lifecycle_row(
    status: TaskStatus,
    is_terminal: bool,
    is_live: bool,
    is_waiting_or_paused: bool,
    is_closed_success: bool,
    is_failed_or_cancelled: bool,
) -> TaskLifecyclePredicateRow {
    TaskLifecyclePredicateRow {
        status,
        flags: TaskLifecycleFlags {
            is_terminal,
            is_live,
            is_waiting_or_paused,
            is_closed_success,
            is_failed_or_cancelled,
        },
    }
}

pub const TASK_LIFECYCLE_PREDICATE_TABLE: &[TaskLifecyclePredicateRow] = &[
    lifecycle_row(TaskStatus::Created, false, true, false, false, false),
    lifecycle_row(TaskStatus::Queued, false, true, false, false, false),
    lifecycle_row(TaskStatus::Running, false, true, false, false, false),
    lifecycle_row(TaskStatus::Waiting, false, true, true, false, false),
    lifecycle_row(TaskStatus::Blocked, false, true, true, false, false),
    lifecycle_row(TaskStatus::ReadyForReview, false, true, false, false, false),
    lifecycle_row(TaskStatus::Succeeded, true, false, false, true, false),
    lifecycle_row(TaskStatus::Stopped, true, false, false, false, true),
    lifecycle_row(TaskStatus::Failed, true, false, false, false, true),
];

#[derive(Debug, Clone, Copy)]
pub struct TaskLifecyclePredicatePolicy {
    pub table: &'static [TaskLifecyclePredicateRow],
}

pub const TASK_LIFECYCLE_PREDICATE_POLICY: TaskLifecyclePredicatePolicy =
    TaskLifecyclePredicatePolicy {
        table: TASK_LIFECYCLE_PREDICATE_TABLE,
    };

pub fn task_lifecycle_flags_with_table(
    table: &'static [TaskLifecyclePredicateRow],
    status: TaskStatus,
) -> Result<TaskLifecycleFlags, String> {
    appsdk_table_engine::find_rule(table, |row| row.status == status)
        .map_err(|e| format!("TASK_LIFECYCLE_PREDICATE_TABLE conflict: {e}"))?
        .map(|row| row.flags)
        .ok_or_else(|| format!("TASK_LIFECYCLE_PREDICATE_TABLE missing status {status:?}"))
}

pub fn task_lifecycle_flags(status: TaskStatus) -> TaskLifecycleFlags {
    task_lifecycle_flags_with_table(TASK_LIFECYCLE_PREDICATE_TABLE, status)
        .expect("TASK_LIFECYCLE_PREDICATE_TABLE covers every TaskStatus variant")
}

// ============================================================================
// Actor role identity / main session / project attribution kernel
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ActorRoleIdentity {
    pub is_ceo: bool,
    pub is_explicit: bool,
    pub is_implicit: bool,
    pub is_reviewer: bool,
    pub is_worker: bool,
    pub is_auditor: bool,
    pub is_tech_master: bool,
    pub is_control_plane: bool,
}

pub fn actor_role_identity(
    actor_key: &str,
    subagent_role: Option<SubagentRole>,
    is_design_member: bool,
) -> ActorRoleIdentity {
    let trimmed = actor_key.trim();
    let slot = trimmed.rsplit(':').next().unwrap_or("").trim();
    let is_ceo = slot.eq_ignore_ascii_case("ceo");
    let is_explicit = slot.eq_ignore_ascii_case("explicit");
    let is_implicit = slot.eq_ignore_ascii_case("implicit") && subagent_role.is_none();
    let is_reviewer = matches!(subagent_role, Some(SubagentRole::Reviewer));
    let is_worker = matches!(subagent_role, Some(SubagentRole::Worker));
    let is_auditor = matches!(subagent_role, Some(SubagentRole::Auditor));
    let is_tech_master = matches!(subagent_role, Some(SubagentRole::TechMaster));
    let console_role = ConsoleAgentRole::from_agent_key(trimmed);
    let is_control_plane = !is_design_member
        && matches!(
            console_role,
            ConsoleAgentRole::Ceo | ConsoleAgentRole::Explicit | ConsoleAgentRole::TechMaster
        );
    ActorRoleIdentity {
        is_ceo,
        is_explicit,
        is_implicit,
        is_reviewer,
        is_worker,
        is_auditor,
        is_tech_master,
        is_control_plane,
    }
}

pub fn effective_runtime_slot(snap: &TaskSnapshot) -> &str {
    let candidate = [
        snap.agent_key.as_deref(),
        snap.current_owner.as_deref(),
        Some(DEFAULT_CEO_AGENT_KEY),
    ]
    .into_iter()
    .flatten()
    .map(str::trim)
    .find(|slot| !slot.is_empty() && *slot != "user");
    candidate
        .expect("DEFAULT_CEO_AGENT_KEY always provides a non-empty runtime slot")
        .trim()
}

pub fn is_main_session_task(snap: &TaskSnapshot) -> bool {
    snap.parent_task_id.is_none()
        && actor_role_identity(
            effective_runtime_slot(snap),
            snap.subagent_role,
            snap.is_design_member(),
        )
        .is_control_plane
}

pub fn actor_project_attribution<'a>(
    keys: impl IntoIterator<Item = Option<&'a str>>,
    is_global: impl Fn(&str) -> bool,
) -> Option<&'a str> {
    keys.into_iter().flatten().find_map(|key| {
        let trimmed = key.trim();
        let (proj, _) = trimmed.split_once(':')?;
        (!proj.is_empty() && !is_global(proj)).then_some(proj)
    })
}

pub fn actor_project_attribution_default<'a>(
    keys: impl IntoIterator<Item = Option<&'a str>>,
) -> Option<&'a str> {
    actor_project_attribution(keys, is_global_project)
}

// ============================================================================
// Shared board lanes & timeline buckets (backend + ha-ui single source)
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BoardLane {
    Running,
    ReadyForReview,
    Waiting,
    Completed,
    Archived,
}

impl BoardLane {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Running => "执行中",
            Self::ReadyForReview => "待验收",
            Self::Waiting => "等待 / 阻塞",
            Self::Completed => "已完成",
            Self::Archived => "已归档",
        }
    }
}

pub fn classify_board_lane_snapshot(snap: &TaskSnapshot) -> BoardLane {
    if snap.archived {
        return BoardLane::Archived;
    }
    if snap.stage == Some(TaskStage::Closed) {
        return BoardLane::Completed;
    }
    let flags = task_lifecycle_flags(snap.status);
    if flags.is_closed_success || flags.is_failed_or_cancelled || snap.status == TaskStatus::Succeeded {
        BoardLane::Completed
    } else if snap.status == TaskStatus::ReadyForReview {
        BoardLane::ReadyForReview
    } else if snap.status == TaskStatus::Running {
        BoardLane::Running
    } else if flags.is_live {
        BoardLane::Waiting
    } else {
        BoardLane::Completed
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskTimelineBucket {
    Attention,
    Active,
    History,
    Archived,
}

impl TaskTimelineBucket {
    pub const fn sort_rank(self) -> u8 {
        match self {
            Self::Attention => 0,
            Self::Active => 1,
            Self::History => 2,
            Self::Archived => 3,
        }
    }
}

pub fn task_has_attention_flag(snap: &TaskSnapshot) -> bool {
    snap.pending_approval.is_some()
        || snap.pending_ask.is_some()
        || (snap.status == TaskStatus::Waiting && snap.waiting_question.is_some())
        || matches!(
            snap.status,
            TaskStatus::ReadyForReview | TaskStatus::Blocked | TaskStatus::Failed
        )
}

pub fn classify_task_timeline_bucket(snap: &TaskSnapshot) -> TaskTimelineBucket {
    if snap.archived {
        return TaskTimelineBucket::Archived;
    }
    if task_has_attention_flag(snap) {
        return TaskTimelineBucket::Attention;
    }
    if task_lifecycle_flags(snap.status).is_live {
        TaskTimelineBucket::Active
    } else {
        TaskTimelineBucket::History
    }
}

pub fn is_task_currently_active(snap: &TaskSnapshot) -> bool {
    matches!(
        classify_task_timeline_bucket(snap),
        TaskTimelineBucket::Attention | TaskTimelineBucket::Active
    )
}

// ============================================================================
// Role display table & task role badges
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AgentRoleDisplayRow {
    pub role_key: &'static str,
    pub display_label: &'static str,
    pub short_badge: &'static str,
    pub always_visible_in_tree: bool,
    pub sort_rank: u8,
    pub icon_key: &'static str,
}

pub const AGENT_ROLE_DISPLAY_TABLE: &[AgentRoleDisplayRow] = &[
    AgentRoleDisplayRow {
        role_key: "ceo",
        display_label: "CEO 全局总控",
        short_badge: "CEO",
        always_visible_in_tree: true,
        sort_rank: 0,
        icon_key: "ceo_home",
    },
    AgentRoleDisplayRow {
        role_key: "explicit",
        display_label: "交互 Agent",
        short_badge: "交互",
        always_visible_in_tree: true,
        sort_rank: 1,
        icon_key: "tool_subagent",
    },
    AgentRoleDisplayRow {
        role_key: "tech_master",
        display_label: "技术大师",
        short_badge: "技术大师",
        always_visible_in_tree: true,
        sort_rank: 2,
        icon_key: "tool_bash",
    },
    AgentRoleDisplayRow {
        role_key: "implicit",
        display_label: "隐式编排",
        short_badge: "编排",
        always_visible_in_tree: false,
        sort_rank: 3,
        icon_key: "tool_subagent",
    },
    AgentRoleDisplayRow {
        role_key: "worker",
        display_label: "执行 Worker",
        short_badge: "Worker",
        always_visible_in_tree: false,
        sort_rank: 4,
        icon_key: "tool_bash",
    },
    AgentRoleDisplayRow {
        role_key: "reviewer",
        display_label: "独立 Reviewer",
        short_badge: "审阅",
        always_visible_in_tree: false,
        sort_rank: 5,
        icon_key: "tool_audit",
    },
    AgentRoleDisplayRow {
        role_key: "auditor",
        display_label: "深度审计",
        short_badge: "审计",
        always_visible_in_tree: false,
        sort_rank: 6,
        icon_key: "tool_audit",
    },
    AgentRoleDisplayRow {
        role_key: "design",
        display_label: "协同设计",
        short_badge: "设计",
        always_visible_in_tree: false,
        sort_rank: 7,
        icon_key: "panel_design",
    },
];

pub fn resolve_role_display_row(raw_role_or_key: &str) -> Option<&'static AgentRoleDisplayRow> {
    let trimmed = raw_role_or_key.trim();
    if trimmed.is_empty() {
        return None;
    }
    let suffix = match trimmed.rsplit_once(':') {
        Some((_, role_part)) => role_part.trim(),
        None => trimmed,
    };
    let normalized = suffix.to_ascii_lowercase();
    appsdk_table_engine::find_rule(AGENT_ROLE_DISPLAY_TABLE, |r| r.role_key == normalized)
        .ok()
        .flatten()
}

pub fn resolve_role_display_label(raw_role_or_key: &str) -> &'static str {
    resolve_role_display_row(raw_role_or_key)
        .map(|r| r.display_label)
        .unwrap_or("协作成员")
}

pub fn is_role_always_visible(role: &str) -> bool {
    resolve_role_display_row(role).is_some_and(|r| r.always_visible_in_tree)
}

pub fn resolve_task_role_badge(snap: &TaskSnapshot) -> (&'static str, &'static str) {
    let role_key = match snap.subagent_role {
        Some(SubagentRole::Reviewer) => Some("reviewer"),
        Some(SubagentRole::Auditor) => Some("auditor"),
        Some(SubagentRole::Worker) => Some("worker"),
        Some(SubagentRole::TechMaster) => Some("tech_master"),
        None if snap.is_design_member() => Some("design"),
        None => None,
    };
    if let Some(rk) = role_key {
        if let Some(row) = resolve_role_display_row(rk) {
            return (row.icon_key, row.short_badge);
        }
    }
    if let Some(ak) = snap.agent_key.as_deref() {
        if let Some(row) = resolve_role_display_row(ak) {
            return (row.icon_key, row.short_badge);
        }
    }
    ("tool_subagent", "任务")
}

// ============================================================================
// Deterministic cycle-safe task forest
// ============================================================================

#[derive(Debug, Clone)]
pub struct TaskTreeNode<'a> {
    pub task: &'a TaskSnapshot,
    pub children: Vec<TaskTreeNode<'a>>,
}

fn task_sort_timestamp(snap: &TaskSnapshot) -> &str {
    let upd = snap.updated_at.trim();
    if !upd.is_empty() {
        upd
    } else {
        snap.created_at.trim()
    }
}

fn cmp_task_priority(a: &TaskSnapshot, b: &TaskSnapshot) -> std::cmp::Ordering {
    let rank_cmp = classify_task_timeline_bucket(a)
        .sort_rank()
        .cmp(&classify_task_timeline_bucket(b).sort_rank());
    if rank_cmp != std::cmp::Ordering::Equal {
        return rank_cmp;
    }
    let ts_cmp = task_sort_timestamp(b).cmp(task_sort_timestamp(a));
    if ts_cmp != std::cmp::Ordering::Equal {
        return ts_cmp;
    }
    a.task_id.cmp(&b.task_id)
}

fn build_tree_node<'a>(
    task: &'a TaskSnapshot,
    children_map: &BTreeMap<&'a str, Vec<&'a TaskSnapshot>>,
    visited: &mut BTreeSet<&'a str>,
) -> TaskTreeNode<'a> {
    visited.insert(task.task_id.as_str());
    let mut children = Vec::new();
    if let Some(child_list) = children_map.get(task.task_id.as_str()) {
        for &child in child_list {
            if !visited.contains(child.task_id.as_str()) {
                children.push(build_tree_node(child, children_map, visited));
            }
        }
    }
    TaskTreeNode { task, children }
}

pub fn build_task_tree_nodes<'a>(tasks: &[&'a TaskSnapshot]) -> Vec<TaskTreeNode<'a>> {
    let mut present: BTreeMap<&'a str, &'a TaskSnapshot> = BTreeMap::new();
    for &t in tasks {
        let tid = t.task_id.as_str();
        if !tid.trim().is_empty() {
            present.insert(tid, t);
        }
    }

    let mut children_map: BTreeMap<&'a str, Vec<&'a TaskSnapshot>> = BTreeMap::new();
    let mut roots: Vec<&'a TaskSnapshot> = Vec::new();
    for (&tid, &t) in &present {
        let parent_in_set = t
            .parent_task_id
            .as_deref()
            .map(str::trim)
            .filter(|pid| !pid.is_empty() && *pid != tid)
            .and_then(|pid| present.get_key_value(pid).map(|(&k, _)| k));
        if let Some(pid_key) = parent_in_set {
            children_map.entry(pid_key).or_default().push(t);
        } else {
            roots.push(t);
        }
    }

    roots.sort_by(|a, b| cmp_task_priority(a, b));
    for list in children_map.values_mut() {
        list.sort_by(|a, b| cmp_task_priority(a, b));
    }

    let mut visited: BTreeSet<&'a str> = BTreeSet::new();
    let mut forest = Vec::with_capacity(roots.len());
    for root in roots {
        if !visited.contains(root.task_id.as_str()) {
            forest.push(build_tree_node(root, &children_map, &mut visited));
        }
    }

    if visited.len() < present.len() {
        let mut remaining: Vec<&'a TaskSnapshot> = present
            .iter()
            .filter(|(&tid, _)| !visited.contains(tid))
            .map(|(_, &t)| t)
            .collect();
        remaining.sort_by(|a, b| cmp_task_priority(a, b));
        for task in remaining {
            if !visited.contains(task.task_id.as_str()) {
                forest.push(build_tree_node(task, &children_map, &mut visited));
            }
        }
        forest.sort_by(|a, b| cmp_task_priority(a.task, b.task));
    }

    forest
}

// ============================================================================
// UI projection semantic dot / actions / CEO pulse
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskSemanticDot {
    #[default]
    None,
    Normal,
    Abnormal,
}

pub fn derive_task_semantic_dot(snap: &TaskSnapshot) -> TaskSemanticDot {
    let flags = task_lifecycle_flags(snap.status);
    if snap.pending_approval.is_some()
        || snap.pending_ask.is_some()
        || matches!(
            snap.status,
            TaskStatus::Failed | TaskStatus::Blocked | TaskStatus::ReadyForReview
        )
    {
        return TaskSemanticDot::Abnormal;
    }
    if snap.archived {
        return TaskSemanticDot::None;
    }
    if snap.status == TaskStatus::Running || flags.is_closed_success {
        return TaskSemanticDot::Normal;
    }
    if snap.status == TaskStatus::Waiting && snap.waiting_question.is_some() {
        return TaskSemanticDot::Abnormal;
    }
    TaskSemanticDot::None
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UiTaskAction {
    AskInteract,
    InstructSteer,
    InspectSession,
    JumpOwnerSession,
    OpenGraph,
    StopTask,
    ResumeTask,
    AcceptClose,
    ResolveApproval,
    AnswerPendingAsk,
    ViewReviewReceipt,
}

impl UiTaskAction {
    pub const fn label(self) -> &'static str {
        match self {
            Self::AskInteract => "询问交互",
            Self::InstructSteer => "指示处理",
            Self::InspectSession => "任务详情",
            Self::JumpOwnerSession => "进入会话",
            Self::OpenGraph => "拓扑图",
            Self::StopTask => "停止",
            Self::ResumeTask => "恢复执行",
            Self::AcceptClose => "验收关闭",
            Self::ResolveApproval => "审批裁决",
            Self::AnswerPendingAsk => "回答提问",
            Self::ViewReviewReceipt => "查看 Review 留痕",
        }
    }
}

pub fn derive_task_actions(snap: &TaskSnapshot) -> Vec<UiTaskAction> {
    let flags = task_lifecycle_flags(snap.status);
    let mut actions = Vec::with_capacity(8);
    if snap.pending_approval.is_some() {
        actions.push(UiTaskAction::ResolveApproval);
    }
    if snap.pending_ask.is_some() {
        actions.push(UiTaskAction::AnswerPendingAsk);
    }
    if flags.is_live {
        actions.push(UiTaskAction::AskInteract);
        actions.push(UiTaskAction::InstructSteer);
    }
    actions.push(UiTaskAction::InspectSession);
    if snap
        .agent_key
        .as_deref()
        .is_some_and(|k| !k.trim().is_empty())
    {
        actions.push(UiTaskAction::JumpOwnerSession);
    }
    actions.push(UiTaskAction::OpenGraph);
    if !snap.review_receipts.is_empty() {
        actions.push(UiTaskAction::ViewReviewReceipt);
    }
    if snap.status == TaskStatus::ReadyForReview
        || (snap.requires_manager_acceptance
            && snap.status == TaskStatus::Succeeded
            && snap.closed_at.is_none())
    {
        actions.push(UiTaskAction::AcceptClose);
    }
    if flags.is_live && snap.status != TaskStatus::ReadyForReview {
        actions.push(UiTaskAction::StopTask);
    } else if !snap.archived && matches!(snap.status, TaskStatus::Stopped | TaskStatus::Failed) {
        actions.push(UiTaskAction::ResumeTask);
    }
    actions
}

pub fn aggregate_ceo_pulse<'a, I>(tasks: I, global_paused: bool) -> (TaskSemanticDot, u32)
where
    I: IntoIterator<Item = &'a TaskSnapshot>,
{
    let mut attention_count: u32 = 0;
    for t in tasks {
        if t.archived {
            continue;
        }
        if t.pending_approval.is_some()
            || t.pending_ask.is_some()
            || matches!(
                t.status,
                TaskStatus::Blocked | TaskStatus::ReadyForReview | TaskStatus::Failed
            )
        {
            attention_count = attention_count.saturating_add(1);
        }
    }
    if attention_count > 0 {
        (TaskSemanticDot::Abnormal, attention_count)
    } else if global_paused {
        (TaskSemanticDot::None, 0)
    } else {
        (TaskSemanticDot::Normal, 0)
    }
}
