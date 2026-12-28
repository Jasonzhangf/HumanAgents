//! Shared pure task projection kernel (zero IO, zero UI/backend split).
//!
//! Single source for backend shared chips and `ha-ui` projections:
//! lifecycle predicates, actor role identity, main-session classification,
//! board lanes, timeline buckets, role display table, task tree construction,
//! semantic dot and action chips.

use std::sync::Arc;
// @chip:circuit-pure

use crate::{
    lookup_agent_role_identity_by_key, ConsoleAgentRole, SubagentRole,
    TaskSnapshot, TaskStage, TaskStatus, DEFAULT_CEO_AGENT_KEY,
};
use pipeline_runtime::operators::mux;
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SubagentRoleIdentityRow {
    pub role: SubagentRole,
    pub is_reviewer: bool,
    pub is_worker: bool,
    pub is_auditor: bool,
    pub is_tech_master: bool,
}

// @table:protocols object=SubagentRoleIdentity module=ha-types
pub const SUBAGENT_ROLE_IDENTITY_TABLE: &[SubagentRoleIdentityRow] = &[
    SubagentRoleIdentityRow {
        role: SubagentRole::Reviewer,
        is_reviewer: true,
        is_worker: false,
        is_auditor: false,
        is_tech_master: false,
    },
    SubagentRoleIdentityRow {
        role: SubagentRole::Worker,
        is_reviewer: false,
        is_worker: true,
        is_auditor: false,
        is_tech_master: false,
    },
    SubagentRoleIdentityRow {
        role: SubagentRole::Auditor,
        is_reviewer: false,
        is_worker: false,
        is_auditor: true,
        is_tech_master: false,
    },
    SubagentRoleIdentityRow {
        role: SubagentRole::TechMaster,
        is_reviewer: false,
        is_worker: false,
        is_auditor: false,
        is_tech_master: true,
    },
];

pub fn lookup_subagent_role_identity(role: SubagentRole) -> &'static SubagentRoleIdentityRow {
    appsdk_table_engine::find_rule(SUBAGENT_ROLE_IDENTITY_TABLE, |row| row.role == role)
        .expect("SUBAGENT_ROLE_IDENTITY_TABLE must have unique roles")
        .expect("SUBAGENT_ROLE_IDENTITY_TABLE must cover every SubagentRole variant")
}

pub fn actor_role_identity(
    actor_key: &str,
    subagent_role: Option<SubagentRole>,
    is_design_member: bool,
) -> ActorRoleIdentity {
    let role_row = lookup_agent_role_identity_by_key(actor_key);
    let parsed_role = role_row.and_then(|row| row.role);
    let sub_row = subagent_role.map(lookup_subagent_role_identity);
    let is_ceo = parsed_role == Some(ConsoleAgentRole::Ceo);
    let is_explicit = parsed_role == Some(ConsoleAgentRole::Explicit);
    let is_implicit = parsed_role == Some(ConsoleAgentRole::Implicit) && subagent_role.is_none();
    let is_reviewer = sub_row.is_some_and(|r| r.is_reviewer);
    let is_worker = sub_row.is_some_and(|r| r.is_worker);
    let is_auditor = sub_row.is_some_and(|r| r.is_auditor);
    let is_tech_master =
        sub_row.is_some_and(|r| r.is_tech_master) || parsed_role == Some(ConsoleAgentRole::TechMaster);
    let is_control_plane = !is_design_member && role_row.is_some_and(|r| r.is_control_plane);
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

pub fn effective_runtime_session_slot(snap: &TaskSnapshot) -> String {
    crate::effective_session_slot_key(effective_runtime_slot(snap), snap.session_id.as_deref())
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
        const LABELS: [&str; 5] = ["执行中", "待验收", "等待 / 阻塞", "已完成", "已归档"];
        LABELS[self as usize]
    }
}

pub fn classify_board_lane_snapshot(snap: &TaskSnapshot) -> BoardLane {
    let flags = task_lifecycle_flags(snap.status);
    let open_lane = mux::mux2_lazy(
        flags.is_closed_success || flags.is_failed_or_cancelled || snap.status == TaskStatus::Succeeded,
        (),
        |_| BoardLane::Completed,
        |_| {
            mux::mux2_lazy(
                snap.status == TaskStatus::ReadyForReview,
                (),
                |_| BoardLane::ReadyForReview,
                |_| {
                    mux::mux2_lazy(
                        snap.status == TaskStatus::Running,
                        (),
                        |_| BoardLane::Running,
                        |_| mux::mux2(flags.is_live, BoardLane::Waiting, BoardLane::Completed),
                    )
                },
            )
        },
    );
    mux::mux2_lazy(
        snap.archived,
        (),
        |_| BoardLane::Archived,
        |_| {
            mux::mux2(snap.stage == Some(TaskStage::Closed), BoardLane::Completed, open_lane)
        },
    )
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
        self as u8
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TaskTimelineBucketRule {
    pub is_archived: Option<bool>,
    pub is_closed_or_terminal: Option<bool>,
    pub has_attention: Option<bool>,
    pub is_live: Option<bool>,
    pub bucket: TaskTimelineBucket,
}

// @table:decisions object=TaskTimelineBucket module=ha-types
pub const TASK_TIMELINE_BUCKET_TABLE: &[TaskTimelineBucketRule] = &[
    TaskTimelineBucketRule {
        is_archived: Some(true),
        is_closed_or_terminal: None,
        has_attention: None,
        is_live: None,
        bucket: TaskTimelineBucket::Archived,
    },
    TaskTimelineBucketRule {
        is_archived: Some(false),
        is_closed_or_terminal: Some(true),
        has_attention: None,
        is_live: None,
        bucket: TaskTimelineBucket::History,
    },
    TaskTimelineBucketRule {
        is_archived: Some(false),
        is_closed_or_terminal: Some(false),
        has_attention: Some(true),
        is_live: None,
        bucket: TaskTimelineBucket::Attention,
    },
    TaskTimelineBucketRule {
        is_archived: Some(false),
        is_closed_or_terminal: Some(false),
        has_attention: Some(false),
        is_live: Some(true),
        bucket: TaskTimelineBucket::Active,
    },
    TaskTimelineBucketRule {
        is_archived: Some(false),
        is_closed_or_terminal: Some(false),
        has_attention: Some(false),
        is_live: Some(false),
        bucket: TaskTimelineBucket::History,
    },
];

pub fn task_has_attention_flag(snap: &TaskSnapshot) -> bool {
    let flags = task_lifecycle_flags(snap.status);
    let closed_or_terminal =
        snap.archived || snap.stage == Some(TaskStage::Closed) || flags.is_terminal;
    !closed_or_terminal
        && (snap.pending_approval.is_some()
            || snap.pending_ask.is_some()
            || (snap.status == TaskStatus::Waiting && snap.waiting_question.is_some())
            || matches!(
                snap.status,
                TaskStatus::ReadyForReview | TaskStatus::Blocked
            ))
}

pub fn classify_task_timeline_bucket(snap: &TaskSnapshot) -> TaskTimelineBucket {
    let flags = task_lifecycle_flags(snap.status);
    let is_closed_or_terminal = snap.stage == Some(TaskStage::Closed) || flags.is_terminal;
    let has_attention = task_has_attention_flag(snap);
    appsdk_table_engine::find_rule(TASK_TIMELINE_BUCKET_TABLE, |r| {
        r.is_archived.is_none_or(|v| v == snap.archived)
            && r.is_closed_or_terminal
                .is_none_or(|v| v == is_closed_or_terminal)
            && r.has_attention.is_none_or(|v| v == has_attention)
            && r.is_live.is_none_or(|v| v == flags.is_live)
    })
    .ok()
    .flatten()
    .map(|r| r.bucket)
    .unwrap_or(TaskTimelineBucket::History)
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
    pub sidebar_label: &'static str,
    pub taxonomy_css_class: &'static str,
    pub always_visible_in_tree: bool,
    pub sort_rank: u8,
    pub icon_key: &'static str,
}

// @table:protocols object=AgentRoleDisplay module=ha-types
pub const AGENT_ROLE_DISPLAY_TABLE: &[AgentRoleDisplayRow] = &[
    AgentRoleDisplayRow {
        role_key: "ceo",
        display_label: "交互 · CEO",
        short_badge: "交互",
        sidebar_label: "CEO",
        taxonomy_css_class: "role-kind-interactive",
        always_visible_in_tree: true,
        sort_rank: 0,
        icon_key: "agent_ceo",
    },
    AgentRoleDisplayRow {
        role_key: "explicit",
        display_label: "交互",
        short_badge: "交互",
        sidebar_label: "交互",
        taxonomy_css_class: "role-kind-interactive",
        always_visible_in_tree: true,
        sort_rank: 1,
        icon_key: "agent_explicit",
    },
    AgentRoleDisplayRow {
        role_key: "tech_master",
        display_label: "交互 · 技术大师",
        short_badge: "交互",
        sidebar_label: "技术大师",
        taxonomy_css_class: "role-kind-interactive",
        always_visible_in_tree: true,
        sort_rank: 2,
        icon_key: "agent_tech_master",
    },
    AgentRoleDisplayRow {
        role_key: "implicit",
        display_label: "后台编排",
        short_badge: "Leader",
        sidebar_label: "Leader",
        taxonomy_css_class: "role-kind-orchestrator",
        always_visible_in_tree: false,
        sort_rank: 3,
        icon_key: "agent_implicit",
    },
    AgentRoleDisplayRow {
        role_key: "worker",
        display_label: "后台编排 · Worker",
        short_badge: "Worker",
        sidebar_label: "Worker",
        taxonomy_css_class: "role-kind-worker",
        always_visible_in_tree: false,
        sort_rank: 4,
        icon_key: "agent_worker",
    },
    AgentRoleDisplayRow {
        role_key: "reviewer",
        display_label: "后台编排 · Worker",
        short_badge: "Worker",
        sidebar_label: "Worker",
        taxonomy_css_class: "role-kind-worker",
        always_visible_in_tree: false,
        sort_rank: 5,
        icon_key: "agent_reviewer",
    },
    AgentRoleDisplayRow {
        role_key: "auditor",
        display_label: "后台编排 · Worker",
        short_badge: "Worker",
        sidebar_label: "Worker",
        taxonomy_css_class: "role-kind-worker",
        always_visible_in_tree: false,
        sort_rank: 6,
        icon_key: "agent_auditor",
    },
    AgentRoleDisplayRow {
        role_key: "design",
        display_label: "后台编排 · Worker",
        short_badge: "Worker",
        sidebar_label: "Worker",
        taxonomy_css_class: "role-kind-worker",
        always_visible_in_tree: false,
        sort_rank: 7,
        icon_key: "p_design",
    },
];

pub fn resolve_role_display_row(raw_role_or_key: &str) -> Option<&'static AgentRoleDisplayRow> {
    let trimmed = raw_role_or_key.trim();
    let suffix = trimmed
        .rsplit_once(':')
        .map_or(trimmed, |(_, role_part)| role_part.trim());
    let non_empty = !trimmed.is_empty();
    let normalized = suffix.to_ascii_lowercase();
    mux::mux2_lazy(
        non_empty,
        (),
        |_| {
            appsdk_table_engine::find_rule(AGENT_ROLE_DISPLAY_TABLE, |r| r.role_key == normalized)
                .ok()
                .flatten()
        },
        |_| None,
    )
}

pub fn resolve_role_display_label(raw_role_or_key: &str) -> &'static str {
    resolve_role_display_row(raw_role_or_key)
        .map(|r| r.display_label)
        .unwrap_or("协作成员")
}

pub fn resolve_role_sidebar_label(raw_role_or_key: &str) -> &'static str {
    resolve_role_display_row(raw_role_or_key)
        .map(|r| r.sidebar_label)
        .unwrap_or("协作成员")
}

pub fn resolve_role_taxonomy_css_class(raw_role_or_key: &str) -> &'static str {
    resolve_role_display_row(raw_role_or_key)
        .map(|r| r.taxonomy_css_class)
        .unwrap_or("role-kind-worker")
}

pub fn is_role_always_visible(role: &str) -> bool {
    resolve_role_display_row(role).is_some_and(|r| r.always_visible_in_tree)
}

const SUBAGENT_ROLE_KEYS: &[(SubagentRole, &str)] = &[
    (SubagentRole::Reviewer, "reviewer"),
    (SubagentRole::Auditor, "auditor"),
    (SubagentRole::Worker, "worker"),
    (SubagentRole::TechMaster, "tech_master"),
];

pub fn resolve_task_role_badge(snap: &TaskSnapshot) -> (&'static str, &'static str) {
    let role_key = snap
        .policy_subagent_role()
        .and_then(|role| {
            SUBAGENT_ROLE_KEYS
                .iter()
                .find(|(candidate, _)| *candidate == role)
                .map(|(_, key)| *key)
        })
        .or_else(|| snap.is_design_member().then_some("design"));
    let from_role = role_key
        .and_then(resolve_role_display_row)
        .map(|row| (row.icon_key, row.short_badge));
    let from_agent = snap
        .agent_key
        .as_deref()
        .and_then(resolve_role_display_row)
        .map(|row| (row.icon_key, row.short_badge));
    from_role
        .or(from_agent)
        .unwrap_or(("agent_implicit", "任务"))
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
    mux::mux2(!upd.is_empty(), upd, snap.created_at.trim())
}

fn cmp_task_priority(a: &TaskSnapshot, b: &TaskSnapshot) -> std::cmp::Ordering {
    let rank_cmp = classify_task_timeline_bucket(a)
        .sort_rank()
        .cmp(&classify_task_timeline_bucket(b).sort_rank());
    let ts_cmp = task_sort_timestamp(b).cmp(task_sort_timestamp(a));
    rank_cmp
        .then_with(|| ts_cmp)
        .then_with(|| a.task_id.cmp(&b.task_id))
}

fn build_tree_node<'a>(
    task: &'a TaskSnapshot,
    children_map: &BTreeMap<&'a str, Vec<&'a TaskSnapshot>>,
    visited: &mut BTreeSet<&'a str>,
) -> TaskTreeNode<'a> {
    visited.insert(task.task_id.as_str());
    let mut children = Vec::new();
    let next_children: Vec<_> = children_map
        .get(task.task_id.as_str())
        .into_iter()
        .flatten()
        .copied()
        .filter(|child| !visited.contains(child.task_id.as_str()))
        .collect();
    for child in next_children {
        children.push(build_tree_node(child, children_map, visited));
    }
    TaskTreeNode { task, children }
}

pub fn build_task_tree_nodes<'a>(tasks: &[&'a TaskSnapshot]) -> Vec<TaskTreeNode<'a>> {
    let mut present: BTreeMap<&'a str, &'a TaskSnapshot> = BTreeMap::new();
    for &t in tasks {
        let tid = t.task_id.as_str();
        mux::mux2_lazy(!tid.trim().is_empty(), (), |_| {
            present.insert(tid, t);
        }, |_| ());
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
        parent_in_set.map_or_else(
            || roots.push(t),
            |pid_key| children_map.entry(pid_key).or_default().push(t),
        );
    }

    roots.sort_by(|a, b| cmp_task_priority(a, b));
    for list in children_map.values_mut() {
        list.sort_by(|a, b| cmp_task_priority(a, b));
    }

    let mut visited: BTreeSet<&'a str> = BTreeSet::new();
    let mut forest = Vec::with_capacity(roots.len());
    for root in roots {
        mux::mux2_lazy(!visited.contains(root.task_id.as_str()), (), |_| {
            forest.push(build_tree_node(root, &children_map, &mut visited));
        }, |_| ());
    }

    mux::mux2_lazy(visited.len() < present.len(), (), |_| {
        let mut remaining: Vec<&'a TaskSnapshot> = present
            .iter()
            .filter(|(&tid, _)| !visited.contains(tid))
            .map(|(_, &t)| t)
            .collect();
        remaining.sort_by(|a, b| cmp_task_priority(a, b));
        for task in remaining {
            mux::mux2_lazy(!visited.contains(task.task_id.as_str()), (), |_| {
                forest.push(build_tree_node(task, &children_map, &mut visited));
            }, |_| ());
        }
        forest.sort_by(|a, b| cmp_task_priority(a.task, b.task));
    }, |_| ());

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
    let abnormal_immediately = snap.pending_approval.is_some()
        || snap.pending_ask.is_some()
        || matches!(
            snap.status,
            TaskStatus::Failed | TaskStatus::Blocked | TaskStatus::ReadyForReview
        );
    let waiting_abnormal = snap.status == TaskStatus::Waiting && snap.waiting_question.is_some();
    let normal = !snap.archived
        && (snap.status == TaskStatus::Running || flags.is_closed_success);
    mux::mux2(
        abnormal_immediately,
        TaskSemanticDot::Abnormal,
        mux::mux2(
            snap.archived,
            TaskSemanticDot::None,
            mux::mux2(
                normal,
                TaskSemanticDot::Normal,
                mux::mux2(waiting_abnormal, TaskSemanticDot::Abnormal, TaskSemanticDot::None),
            ),
        ),
    )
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
        const LABELS: [&str; 11] = [
            "询问交互",
            "指示处理",
            "任务详情",
            "进入会话",
            "拓扑图",
            "停止",
            "恢复执行",
            "验收关闭",
            "审批裁决",
            "回答提问",
            "查看 Review 留痕",
        ];
        LABELS[self as usize]
    }
}

pub fn derive_task_actions(snap: &TaskSnapshot) -> Vec<UiTaskAction> {
    let flags = task_lifecycle_flags(snap.status);
    let mut actions = Vec::with_capacity(8);
    actions.extend(snap.pending_approval.is_some().then_some(UiTaskAction::ResolveApproval));
    actions.extend(snap.pending_ask.is_some().then_some(UiTaskAction::AnswerPendingAsk));
    actions.extend(flags.is_live.then_some(UiTaskAction::AskInteract));
    actions.extend(flags.is_live.then_some(UiTaskAction::InstructSteer));
    actions.push(UiTaskAction::InspectSession);
    actions.extend(
        snap.agent_key
            .as_deref()
            .is_some_and(|k| !k.trim().is_empty())
            .then_some(UiTaskAction::JumpOwnerSession),
    );
    actions.push(UiTaskAction::OpenGraph);
    actions.extend((!snap.review_receipts.is_empty()).then_some(UiTaskAction::ViewReviewReceipt));
    let accept_ready = snap.status == TaskStatus::ReadyForReview
        || (snap.requires_manager_acceptance
            && snap.status == TaskStatus::Succeeded
            && snap.closed_at.is_none());
    actions.extend(accept_ready.then_some(UiTaskAction::AcceptClose));
    let can_stop = flags.is_live && snap.status != TaskStatus::ReadyForReview;
    actions.extend(can_stop.then_some(UiTaskAction::StopTask));
    let is_orphaned_block =
        snap.status == TaskStatus::Blocked && snap.pending_approval.is_none();
    let is_orphaned_wait = snap.status == TaskStatus::Waiting
        && snap.pending_approval.is_none()
        && snap.pending_ask.is_none()
        && snap.waiting_question.is_none();
    let can_resume = !snap.archived
        && snap.parent_task_id.is_none()
        && ((!can_stop && matches!(snap.status, TaskStatus::Stopped | TaskStatus::Failed))
            || is_orphaned_block
            || is_orphaned_wait);
    actions.extend(can_resume.then_some(UiTaskAction::ResumeTask));
    actions
}

pub fn aggregate_ceo_pulse<'a, I>(tasks: I, global_paused: bool) -> (TaskSemanticDot, u32)
where
    I: IntoIterator<Item = &'a TaskSnapshot>,
{
    let attention_count = tasks
        .into_iter()
        .filter(|t| {
            !t.archived
                && (t.pending_approval.is_some()
                    || t.pending_ask.is_some()
                    || matches!(
                        t.status,
                        TaskStatus::Blocked | TaskStatus::ReadyForReview | TaskStatus::Failed
                    ))
        })
        .count() as u32;
    mux::mux2(
        attention_count > 0,
        (TaskSemanticDot::Abnormal, attention_count),
        mux::mux2(
            global_paused,
            (TaskSemanticDot::None, 0),
            (TaskSemanticDot::Normal, 0),
        ),
    )
}


// ============================================================================
// Cross-crate project-scope attribution & cycle-safe ancestry kernels
// ============================================================================

pub type SharedTaskLifecycleFlags = TaskLifecycleFlags;
pub use task_lifecycle_flags as lookup_task_lifecycle_flags;
pub use task_lifecycle_flags_with_table as eval_task_lifecycle_table;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SharedProjectScopeOutcome {
    pub effective_project_id: Option<String>,
    pub matches_target: bool,
    pub is_global_only: bool,
}

/// Evaluates authoritative project-scope attribution and target matching across backend operators,
/// runtime queries, and frontend WASM stores without duplicating `project_id` vs actor-key rules.
pub fn evaluate_task_project_scope<'a>(
    target_project_id: &str,
    task_project_id: Option<&'a str>,
    actor_keys: &[Option<&'a str>],
) -> SharedProjectScopeOutcome {
    let explicit = task_project_id.map(str::trim).filter(|p| !p.is_empty());
    let explicit_global = explicit.is_some_and(crate::is_global_project);
    let explicit_non_global = explicit.filter(|p| !crate::is_global_project(p));
    let attributed = explicit_non_global.map(crate::canonical_project_id).or_else(|| {
        mux::mux2_lazy(
            explicit_global,
            (),
            |_| None,
            |_| {
                actor_project_attribution(actor_keys.iter().copied(), crate::is_global_project)
                    .map(crate::canonical_project_id)
            },
        )
    });
    let target_raw = target_project_id.trim();
    let target = crate::canonical_project_id(target_raw);
    let actor_has_global = actor_keys.iter().flatten().any(|key| {
        key.trim().split_once(':').is_some_and(|(project_id, _)| {
            !project_id.is_empty() && crate::is_global_project(project_id)
        })
    });
    let matches_target = mux::mux2_lazy(
        target_raw.is_empty(),
        (),
        |_| false,
        |_| {
            attributed.as_deref().map_or_else(
                || target == crate::DEFAULT_GLOBAL_PROJECT_ID && (explicit_global || actor_has_global),
                |project_id| project_id.eq_ignore_ascii_case(&target),
            )
        },
    );
    SharedProjectScopeOutcome {
        effective_project_id: attributed.map(str::to_string),
        matches_target,
        is_global_only: attributed.is_none(),
    }
}

/// Returns `true` iff `task` attributes to `target_project_id` via explicit `project_id` or
/// canonical actor-key attribution (`agent_key`, `current_owner`, `creator_id`).
pub fn shared_task_in_project_scope(task: &TaskSnapshot, target_project_id: &str) -> bool {
    let keys = [
        task.agent_key.as_deref(),
        task.current_owner.as_deref(),
        task.creator_id.as_deref(),
    ];
    evaluate_task_project_scope(target_project_id, task.project_id.as_deref(), &keys).matches_target
}

/// Walks `parent_task_id` chain up to `max_hops` with cycle protection and returns root `task_id`.
pub fn task_ancestry_root(
    tasks: &std::collections::HashMap<String, Arc<TaskSnapshot>>,
    task_id: &str,
    max_hops: usize,
) -> String {
    let cur = task_id.trim().to_string();
    mux::mux2_lazy(
        cur.is_empty(),
        cur,
        |cur| cur,
        |mut cur| {
            let mut seen = std::collections::HashSet::from([cur.clone()]);
            for _ in 0..max_hops {
                let Some(parent) = tasks
                    .get(&cur)
                    .and_then(|t| t.parent_task_id.as_deref())
                    .map(str::trim)
                    .filter(|p| !p.is_empty() && *p != cur.as_str())
                else {
                    break;
                };
                let Some(_) = seen.insert(parent.to_string()).then_some(()) else {
                    break;
                };
                cur = parent.to_string();
            }
            cur
        },
    )
}

/// Walks `parent_task_id` chain up to `max_hops` with cycle protection and returns root `&TaskSnapshot`.
pub fn task_ancestry_root_ref<'a>(
    tasks: &'a std::collections::HashMap<String, Arc<TaskSnapshot>>,
    start: &'a TaskSnapshot,
    max_hops: usize,
) -> &'a TaskSnapshot {
    let mut cur = start;
    let mut seen = std::collections::HashSet::from([cur.task_id.as_str()]);
    for _ in 0..max_hops {
        let Some(pid) = cur.parent_task_id.as_deref().map(str::trim).filter(|p| !p.is_empty()) else {
            break;
        };
        let Some(_) = seen.insert(pid).then_some(()) else {
            break;
        };
        let Some(parent) = tasks.get(pid) else {
            break;
        };
        cur = parent;
    }
    cur
}

/// Returns `true` iff `ancestor_id` appears in `task`'s `parent_task_id` chain within `max_hops`.
pub fn task_has_ancestor(
    tasks: &std::collections::HashMap<String, Arc<TaskSnapshot>>,
    task: &TaskSnapshot,
    ancestor_id: &str,
    max_hops: usize,
) -> bool {
    let mut cur = task.parent_task_id.as_deref().map(str::trim).filter(|p| !p.is_empty());
    let mut seen = std::collections::HashSet::from([task.task_id.as_str()]);
    let mut found = false;
    for _ in 0..max_hops {
        let Some(pid) = cur else { break };
        let is_target = pid == ancestor_id;
        found |= is_target;
        let fresh = seen.insert(pid);
        let Some(_) = (!is_target && fresh).then_some(()) else { break };
        cur = tasks
            .get(pid)
            .and_then(|p| p.parent_task_id.as_deref())
            .map(str::trim)
            .filter(|p| !p.is_empty());
    }
    found
}

/// Returns whether `snap` and all reachable ancestors satisfy `closed`, along with depth walked.
pub fn task_ancestry_all_closed_with_depth(
    tasks: &std::collections::HashMap<String, Arc<TaskSnapshot>>,
    snap: &TaskSnapshot,
    closed: impl Fn(&TaskSnapshot) -> bool,
) -> (bool, usize) {
    let Some(_) = closed(snap).then_some(()) else {
        return (false, 0);
    };
    let mut depth = 0usize;
    let mut cursor = snap.parent_task_id.as_deref();
    let mut seen = std::collections::HashSet::from([snap.task_id.as_str()]);
    while let Some(pid) = cursor {
        let Some(_) = seen.insert(pid).then_some(()) else {
            return (false, depth);
        };
        depth += 1;
        let Some(parent) = tasks.get(pid) else {
            return (true, depth);
        };
        let Some(_) = closed(parent).then_some(()) else {
            return (false, depth);
        };
        cursor = parent.parent_task_id.as_deref();
    }
    (true, depth)
}

// ============================================================================
// Attention classification: internal agent escalation vs human decision
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskAttentionClass {
    None,
    InternalAgentEscalation,
    HumanDecisionRequired,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TaskAttentionRule {
    pub has_pending_approval: Option<bool>,
    pub pending_approval_requires_human: Option<bool>,
    pub has_error: Option<bool>,
    pub internal_escalation_role: Option<bool>,
    pub has_pending_ask: Option<bool>,
    pub has_waiting_question: Option<bool>,
    pub class: TaskAttentionClass,
}

// @table:decisions object=TaskAttentionClass module=ha-types
pub const TASK_ATTENTION_CLASS_TABLE: &[TaskAttentionRule] = &[
    TaskAttentionRule {
        has_pending_approval: Some(true),
        pending_approval_requires_human: Some(false),
        has_error: None,
        internal_escalation_role: None,
        has_pending_ask: None,
        has_waiting_question: None,
        class: TaskAttentionClass::InternalAgentEscalation,
    },
    TaskAttentionRule {
        has_pending_approval: None,
        pending_approval_requires_human: None,
        has_error: Some(true),
        internal_escalation_role: None,
        has_pending_ask: None,
        has_waiting_question: None,
        class: TaskAttentionClass::None,
    },
    TaskAttentionRule {
        has_pending_approval: None,
        pending_approval_requires_human: None,
        has_error: None,
        internal_escalation_role: Some(true),
        has_pending_ask: Some(false),
        has_waiting_question: None,
        class: TaskAttentionClass::InternalAgentEscalation,
    },
    TaskAttentionRule {
        has_pending_approval: Some(true),
        pending_approval_requires_human: Some(true),
        has_error: None,
        internal_escalation_role: None,
        has_pending_ask: None,
        has_waiting_question: None,
        class: TaskAttentionClass::HumanDecisionRequired,
    },
    TaskAttentionRule {
        has_pending_approval: None,
        pending_approval_requires_human: None,
        has_error: None,
        internal_escalation_role: None,
        has_pending_ask: Some(true),
        has_waiting_question: None,
        class: TaskAttentionClass::HumanDecisionRequired,
    },
    TaskAttentionRule {
        has_pending_approval: None,
        pending_approval_requires_human: None,
        has_error: None,
        internal_escalation_role: None,
        has_pending_ask: None,
        has_waiting_question: Some(true),
        class: TaskAttentionClass::HumanDecisionRequired,
    },
    TaskAttentionRule {
        has_pending_approval: None,
        pending_approval_requires_human: None,
        has_error: None,
        internal_escalation_role: None,
        has_pending_ask: None,
        has_waiting_question: None,
        class: TaskAttentionClass::None,
    },
];

/// Classifies whether a waiting/blocked snapshot is idle, an internal agent-to-agent
/// escalation (calm wait), or actively waiting on a human decision.
pub fn classify_task_attention(snap: &TaskSnapshot) -> TaskAttentionClass {
    let active = !snap.archived
        && snap.stage != Some(TaskStage::Closed)
        && matches!(snap.status, TaskStatus::Waiting | TaskStatus::Blocked);
    let has_pending_approval = snap.pending_approval.is_some();
    let pending_approval_requires_human = snap
        .pending_approval
        .as_ref()
        .is_some_and(|ap| ap.requires_human || ap.current_approver.trim() == "human");
    let has_error = snap.error.is_some();
    let internal_escalation_role = matches!(
        snap.subagent_role,
        Some(SubagentRole::Reviewer | SubagentRole::Auditor)
    );
    let has_pending_ask = snap.pending_ask.is_some();
    let has_waiting_question = snap
        .waiting_question
        .as_deref()
        .is_some_and(|q| !q.trim().is_empty());
    let decided = appsdk_table_engine::decide(
        &(TASK_ATTENTION_CLASS_TABLE).iter().collect::<Vec<_>>(),
        appsdk_table_engine::Mode::Ordered,
        |__r| {
            let r = *__r;
            r.has_pending_approval
                .is_none_or(|v| v == has_pending_approval)
                && r.pending_approval_requires_human
                    .is_none_or(|v| v == pending_approval_requires_human)
                && r.has_error.is_none_or(|v| v == has_error)
                && r.internal_escalation_role
                    .is_none_or(|v| v == internal_escalation_role)
                && r.has_pending_ask.is_none_or(|v| v == has_pending_ask)
                && r.has_waiting_question
                    .is_none_or(|v| v == has_waiting_question)
        },
        |__r| Ok(*__r),
    )
    .ok()
    .and_then(|__v| __v.into_iter().next())
    .expect("TASK_ATTENTION_CLASS_TABLE must have a fallback rule")
    .class;
    active.then_some(decided).unwrap_or(TaskAttentionClass::None)
}

pub fn is_internal_agent_escalation(snap: &TaskSnapshot) -> bool {
    classify_task_attention(snap) == TaskAttentionClass::InternalAgentEscalation
}

pub fn is_human_decision_required(snap: &TaskSnapshot) -> bool {
    classify_task_attention(snap) == TaskAttentionClass::HumanDecisionRequired
}
