//! Pure table-driven Project Center projection & Hybrid Swarm Board peer handoff operators.
//!
//! Every discrete classification and peer-handoff decision in this module is declared as a
//! mutually-exclusive static table evaluated strictly through `appsdk_table_engine::find_rule`.
//! Zero filesystem or network IO; zero local fallback matchers.

use ha_types::{
    DeadUpstreamAuditProjection, DeliveryOutcome, SubagentRole, TaskSnapshot, TaskStage,
    TaskStatus,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};

fn opt_eq<T: Copy + Eq>(rule: Option<T>, actual: T) -> bool {
    rule.is_none_or(|expected| expected == actual)
}

// ---------------------------------------------------------------------------
// 1. Project Center Tabs & Status UI Metadata Tables
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProjectCenterTabRow {
    pub id: &'static str,
    pub label: &'static str,
    pub group: &'static str,
    pub mobile_primary: bool,
    pub is_default: bool,
}

// @table:ui object=ProjectCenterTab kind=project_center_tabs module=project_center_op
pub const PROJECT_CENTER_TABS_TABLE: &[ProjectCenterTabRow] = &[
    ProjectCenterTabRow {
        id: "overview",
        label: "总览",
        group: "primary",
        mobile_primary: true,
        is_default: true,
    },
    ProjectCenterTabRow {
        id: "board",
        label: "任务板",
        group: "primary",
        mobile_primary: true,
        is_default: false,
    },
    ProjectCenterTabRow {
        id: "members",
        label: "成员",
        group: "primary",
        mobile_primary: true,
        is_default: false,
    },
    ProjectCenterTabRow {
        id: "graph",
        label: "执行图",
        group: "primary",
        mobile_primary: true,
        is_default: false,
    },
    ProjectCenterTabRow {
        id: "design",
        label: "Design",
        group: "secondary",
        mobile_primary: false,
        is_default: false,
    },
    ProjectCenterTabRow {
        id: "bugs",
        label: "Bugs",
        group: "secondary",
        mobile_primary: false,
        is_default: false,
    },
    ProjectCenterTabRow {
        id: "tickets",
        label: "Tickets",
        group: "secondary",
        mobile_primary: false,
        is_default: false,
    },
    ProjectCenterTabRow {
        id: "patrol",
        label: "Patrol",
        group: "secondary",
        mobile_primary: false,
        is_default: false,
    },
    ProjectCenterTabRow {
        id: "browser",
        label: "Browser",
        group: "secondary",
        mobile_primary: false,
        is_default: false,
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemberStatusUiMetaRow {
    pub key: &'static str,
    pub label: &'static str,
    pub badge_cls: &'static str,
    pub healthy: bool,
}

// @table:ui object=MemberBusinessStatus kind=member_business_status_ui module=project_center_op
pub const MEMBER_BUSINESS_STATUS_UI_TABLE: &[MemberStatusUiMetaRow] = &[
    MemberStatusUiMetaRow {
        key: "executing",
        label: "执行中",
        badge_cls: "pc-biz-executing",
        healthy: true,
    },
    MemberStatusUiMetaRow {
        key: "waiting_dependency",
        label: "等待依赖",
        badge_cls: "pc-biz-waiting",
        healthy: true,
    },
    MemberStatusUiMetaRow {
        key: "submitted",
        label: "已提交",
        badge_cls: "pc-biz-submitted",
        healthy: true,
    },
    MemberStatusUiMetaRow {
        key: "pending_review",
        label: "待审查",
        badge_cls: "pc-biz-review",
        healthy: true,
    },
    MemberStatusUiMetaRow {
        key: "completed",
        label: "已完成",
        badge_cls: "pc-biz-completed",
        healthy: true,
    },
    MemberStatusUiMetaRow {
        key: "idle",
        label: "空闲",
        badge_cls: "pc-biz-idle",
        healthy: true,
    },
    MemberStatusUiMetaRow {
        key: "failed",
        label: "异常",
        badge_cls: "pc-biz-failed",
        healthy: false,
    },
];

// @table:ui object=MemberRuntimeStatus kind=member_runtime_status_ui module=project_center_op
pub const MEMBER_RUNTIME_STATUS_UI_TABLE: &[MemberStatusUiMetaRow] = &[
    MemberStatusUiMetaRow {
        key: "running",
        label: "运行中",
        badge_cls: "pc-rt-running",
        healthy: true,
    },
    MemberStatusUiMetaRow {
        key: "not_started",
        label: "未启动",
        badge_cls: "pc-rt-not-started",
        healthy: true,
    },
    MemberStatusUiMetaRow {
        key: "released",
        label: "已释放",
        badge_cls: "pc-rt-released",
        healthy: true,
    },
    MemberStatusUiMetaRow {
        key: "offline",
        label: "失联",
        badge_cls: "pc-rt-offline",
        healthy: false,
    },
];

pub fn export_project_center_tabs_json() -> Value {
    Value::Array(
        PROJECT_CENTER_TABS_TABLE
            .iter()
            .map(|row| {
                json!({
                    "id": row.id,
                    "label": row.label,
                    "group": row.group,
                    "mobilePrimary": row.mobile_primary,
                    "default": row.is_default,
                })
            })
            .collect(),
    )
}

pub fn export_project_center_ui_schema_json() -> Value {
    let mut business = Map::new();
    for row in MEMBER_BUSINESS_STATUS_UI_TABLE {
        business.insert(
            row.key.to_string(),
            json!({
                "label": row.label,
                "badgeCls": row.badge_cls,
                "healthy": row.healthy,
            }),
        );
    }
    let mut runtime = Map::new();
    for row in MEMBER_RUNTIME_STATUS_UI_TABLE {
        runtime.insert(
            row.key.to_string(),
            json!({
                "label": row.label,
                "badgeCls": row.badge_cls,
                "healthy": row.healthy,
            }),
        );
    }
    json!({
        "projectCenterTabs": export_project_center_tabs_json(),
        "memberBusinessStatuses": business,
        "memberRuntimeStatuses": runtime,
    })
}

// ---------------------------------------------------------------------------
// 2. Project Center Board Column Classification Table
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProjectCenterBoardColumn {
    Pending,
    InProgress,
    PendingReview,
    Done,
}

impl ProjectCenterBoardColumn {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::InProgress => "in_progress",
            Self::PendingReview => "pending_review",
            Self::Done => "done",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProjectCenterBoardColumnFacts {
    pub is_closed: bool,
    pub status: TaskStatus,
    pub awaits_review: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProjectCenterBoardColumnRule {
    pub is_closed: bool,
    pub status: Option<TaskStatus>,
    pub awaits_review: Option<bool>,
    pub column: ProjectCenterBoardColumn,
}

// @table:decisions object=ProjectCenterBoardColumn module=project_center_op
// Mutually-exclusive partition evaluated via appsdk_table_engine::find_rule (Mode::Unique).
pub const PROJECT_CENTER_BOARD_COLUMN_TABLE: &[ProjectCenterBoardColumnRule] = &[
    ProjectCenterBoardColumnRule {
        is_closed: true,
        status: None,
        awaits_review: None,
        column: ProjectCenterBoardColumn::Done,
    },
    ProjectCenterBoardColumnRule {
        is_closed: false,
        status: Some(TaskStatus::Created),
        awaits_review: None,
        column: ProjectCenterBoardColumn::Pending,
    },
    ProjectCenterBoardColumnRule {
        is_closed: false,
        status: Some(TaskStatus::Queued),
        awaits_review: None,
        column: ProjectCenterBoardColumn::Pending,
    },
    ProjectCenterBoardColumnRule {
        is_closed: false,
        status: Some(TaskStatus::Running),
        awaits_review: None,
        column: ProjectCenterBoardColumn::InProgress,
    },
    ProjectCenterBoardColumnRule {
        is_closed: false,
        status: Some(TaskStatus::Waiting),
        awaits_review: Some(true),
        column: ProjectCenterBoardColumn::PendingReview,
    },
    ProjectCenterBoardColumnRule {
        is_closed: false,
        status: Some(TaskStatus::Waiting),
        awaits_review: Some(false),
        column: ProjectCenterBoardColumn::Pending,
    },
    ProjectCenterBoardColumnRule {
        is_closed: false,
        status: Some(TaskStatus::Blocked),
        awaits_review: None,
        column: ProjectCenterBoardColumn::Pending,
    },
    ProjectCenterBoardColumnRule {
        is_closed: false,
        status: Some(TaskStatus::ReadyForReview),
        awaits_review: None,
        column: ProjectCenterBoardColumn::PendingReview,
    },
    ProjectCenterBoardColumnRule {
        is_closed: false,
        status: Some(TaskStatus::Succeeded),
        awaits_review: None,
        column: ProjectCenterBoardColumn::Done,
    },
    ProjectCenterBoardColumnRule {
        is_closed: false,
        status: Some(TaskStatus::Failed),
        awaits_review: None,
        column: ProjectCenterBoardColumn::Done,
    },
    ProjectCenterBoardColumnRule {
        is_closed: false,
        status: Some(TaskStatus::Stopped),
        awaits_review: None,
        column: ProjectCenterBoardColumn::Done,
    },
];

pub fn evaluate_project_center_board_column_with_table(
    facts: ProjectCenterBoardColumnFacts,
    rules: &[ProjectCenterBoardColumnRule],
) -> Result<ProjectCenterBoardColumn, String> {
    let row = appsdk_table_engine::find_rule(rules, |r| {
        r.is_closed == facts.is_closed
            && opt_eq(r.status, facts.status)
            && opt_eq(r.awaits_review, facts.awaits_review)
    })
    .map_err(|code| format!("PROJECT_CENTER_BOARD_COLUMN_TABLE conflict: {code}"))?
    .ok_or_else(|| {
        format!(
            "PROJECT_CENTER_BOARD_COLUMN_TABLE missing rule for {:?}",
            facts
        )
    })?;
    Ok(row.column)
}

pub fn evaluate_project_center_board_column(
    facts: ProjectCenterBoardColumnFacts,
) -> Result<ProjectCenterBoardColumn, String> {
    evaluate_project_center_board_column_with_table(facts, PROJECT_CENTER_BOARD_COLUMN_TABLE)
}

// ---------------------------------------------------------------------------
// 3. Member Dual-Axis Status Tables: BusinessStatus vs RuntimeStatus
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemberBusinessStatus {
    Executing,
    WaitingDependency,
    Submitted,
    PendingReview,
    Completed,
    Idle,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemberBusinessStatusFacts {
    pub has_task: bool,
    pub is_closed: bool,
    pub status: TaskStatus,
    pub has_unsatisfied_dependency: bool,
    pub awaits_review: bool,
    pub has_error: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemberBusinessStatusRule {
    pub has_task: bool,
    pub is_closed: Option<bool>,
    pub status: Option<TaskStatus>,
    pub has_unsatisfied_dependency: Option<bool>,
    pub awaits_review: Option<bool>,
    pub has_error: Option<bool>,
    pub business_status: MemberBusinessStatus,
}

// @table:decisions object=MemberBusinessStatus module=project_center_op
// Mutually-exclusive partition evaluated via appsdk_table_engine::find_rule (Mode::Unique).
pub const MEMBER_BUSINESS_STATUS_TABLE: &[MemberBusinessStatusRule] = &[
    MemberBusinessStatusRule {
        has_task: false,
        is_closed: None,
        status: None,
        has_unsatisfied_dependency: None,
        awaits_review: None,
        has_error: None,
        business_status: MemberBusinessStatus::Idle,
    },
    MemberBusinessStatusRule {
        has_task: true,
        is_closed: None,
        status: Some(TaskStatus::Failed),
        has_unsatisfied_dependency: None,
        awaits_review: None,
        has_error: None,
        business_status: MemberBusinessStatus::Failed,
    },
    MemberBusinessStatusRule {
        has_task: true,
        is_closed: None,
        status: Some(TaskStatus::Stopped),
        has_unsatisfied_dependency: None,
        awaits_review: None,
        has_error: Some(true),
        business_status: MemberBusinessStatus::Failed,
    },
    MemberBusinessStatusRule {
        has_task: true,
        is_closed: None,
        status: Some(TaskStatus::Stopped),
        has_unsatisfied_dependency: None,
        awaits_review: None,
        has_error: Some(false),
        business_status: MemberBusinessStatus::Idle,
    },
    MemberBusinessStatusRule {
        has_task: true,
        is_closed: None,
        status: Some(TaskStatus::Succeeded),
        has_unsatisfied_dependency: None,
        awaits_review: None,
        has_error: None,
        business_status: MemberBusinessStatus::Completed,
    },
    MemberBusinessStatusRule {
        has_task: true,
        is_closed: Some(true),
        status: Some(TaskStatus::Created),
        has_unsatisfied_dependency: None,
        awaits_review: None,
        has_error: None,
        business_status: MemberBusinessStatus::Completed,
    },
    MemberBusinessStatusRule {
        has_task: true,
        is_closed: Some(true),
        status: Some(TaskStatus::Queued),
        has_unsatisfied_dependency: None,
        awaits_review: None,
        has_error: None,
        business_status: MemberBusinessStatus::Completed,
    },
    MemberBusinessStatusRule {
        has_task: true,
        is_closed: Some(true),
        status: Some(TaskStatus::Running),
        has_unsatisfied_dependency: None,
        awaits_review: None,
        has_error: None,
        business_status: MemberBusinessStatus::Completed,
    },
    MemberBusinessStatusRule {
        has_task: true,
        is_closed: Some(true),
        status: Some(TaskStatus::Waiting),
        has_unsatisfied_dependency: None,
        awaits_review: None,
        has_error: None,
        business_status: MemberBusinessStatus::Completed,
    },
    MemberBusinessStatusRule {
        has_task: true,
        is_closed: Some(true),
        status: Some(TaskStatus::Blocked),
        has_unsatisfied_dependency: None,
        awaits_review: None,
        has_error: None,
        business_status: MemberBusinessStatus::Completed,
    },
    MemberBusinessStatusRule {
        has_task: true,
        is_closed: Some(true),
        status: Some(TaskStatus::ReadyForReview),
        has_unsatisfied_dependency: None,
        awaits_review: None,
        has_error: None,
        business_status: MemberBusinessStatus::Completed,
    },
    MemberBusinessStatusRule {
        has_task: true,
        is_closed: Some(false),
        status: Some(TaskStatus::Running),
        has_unsatisfied_dependency: None,
        awaits_review: None,
        has_error: None,
        business_status: MemberBusinessStatus::Executing,
    },
    MemberBusinessStatusRule {
        has_task: true,
        is_closed: Some(false),
        status: Some(TaskStatus::Created),
        has_unsatisfied_dependency: Some(true),
        awaits_review: None,
        has_error: None,
        business_status: MemberBusinessStatus::WaitingDependency,
    },
    MemberBusinessStatusRule {
        has_task: true,
        is_closed: Some(false),
        status: Some(TaskStatus::Created),
        has_unsatisfied_dependency: Some(false),
        awaits_review: None,
        has_error: None,
        business_status: MemberBusinessStatus::Idle,
    },
    MemberBusinessStatusRule {
        has_task: true,
        is_closed: Some(false),
        status: Some(TaskStatus::Queued),
        has_unsatisfied_dependency: Some(true),
        awaits_review: None,
        has_error: None,
        business_status: MemberBusinessStatus::WaitingDependency,
    },
    MemberBusinessStatusRule {
        has_task: true,
        is_closed: Some(false),
        status: Some(TaskStatus::Queued),
        has_unsatisfied_dependency: Some(false),
        awaits_review: None,
        has_error: None,
        business_status: MemberBusinessStatus::Idle,
    },
    MemberBusinessStatusRule {
        has_task: true,
        is_closed: Some(false),
        status: Some(TaskStatus::ReadyForReview),
        has_unsatisfied_dependency: None,
        awaits_review: Some(true),
        has_error: None,
        business_status: MemberBusinessStatus::PendingReview,
    },
    MemberBusinessStatusRule {
        has_task: true,
        is_closed: Some(false),
        status: Some(TaskStatus::ReadyForReview),
        has_unsatisfied_dependency: None,
        awaits_review: Some(false),
        has_error: None,
        business_status: MemberBusinessStatus::Submitted,
    },
    MemberBusinessStatusRule {
        has_task: true,
        is_closed: Some(false),
        status: Some(TaskStatus::Waiting),
        has_unsatisfied_dependency: None,
        awaits_review: Some(true),
        has_error: None,
        business_status: MemberBusinessStatus::PendingReview,
    },
    MemberBusinessStatusRule {
        has_task: true,
        is_closed: Some(false),
        status: Some(TaskStatus::Waiting),
        has_unsatisfied_dependency: Some(true),
        awaits_review: Some(false),
        has_error: None,
        business_status: MemberBusinessStatus::WaitingDependency,
    },
    MemberBusinessStatusRule {
        has_task: true,
        is_closed: Some(false),
        status: Some(TaskStatus::Waiting),
        has_unsatisfied_dependency: Some(false),
        awaits_review: Some(false),
        has_error: None,
        business_status: MemberBusinessStatus::WaitingDependency,
    },
    MemberBusinessStatusRule {
        has_task: true,
        is_closed: Some(false),
        status: Some(TaskStatus::Blocked),
        has_unsatisfied_dependency: None,
        awaits_review: None,
        has_error: Some(true),
        business_status: MemberBusinessStatus::Failed,
    },
    MemberBusinessStatusRule {
        has_task: true,
        is_closed: Some(false),
        status: Some(TaskStatus::Blocked),
        has_unsatisfied_dependency: None,
        awaits_review: None,
        has_error: Some(false),
        business_status: MemberBusinessStatus::WaitingDependency,
    },
];

pub fn evaluate_member_business_status_with_table(
    facts: MemberBusinessStatusFacts,
    rules: &[MemberBusinessStatusRule],
) -> Result<MemberBusinessStatus, String> {
    let row = appsdk_table_engine::find_rule(rules, |r| {
        r.has_task == facts.has_task
            && opt_eq(r.is_closed, facts.is_closed)
            && opt_eq(r.status, facts.status)
            && opt_eq(r.has_unsatisfied_dependency, facts.has_unsatisfied_dependency)
            && opt_eq(r.awaits_review, facts.awaits_review)
            && opt_eq(r.has_error, facts.has_error)
    })
    .map_err(|code| format!("MEMBER_BUSINESS_STATUS_TABLE conflict: {code}"))?
    .ok_or_else(|| format!("MEMBER_BUSINESS_STATUS_TABLE missing rule for {:?}", facts))?;
    Ok(row.business_status)
}

pub fn evaluate_member_business_status(
    facts: MemberBusinessStatusFacts,
) -> Result<MemberBusinessStatus, String> {
    evaluate_member_business_status_with_table(facts, MEMBER_BUSINESS_STATUS_TABLE)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemberRuntimeStatus {
    Running,
    NotStarted,
    Released,
    Offline,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemberRuntimeStatusFacts {
    pub agent_offline: bool,
    pub in_active_pool: bool,
    pub has_ever_run: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemberRuntimeStatusRule {
    pub agent_offline: bool,
    pub in_active_pool: Option<bool>,
    pub has_ever_run: Option<bool>,
    pub runtime_status: MemberRuntimeStatus,
}

// @table:decisions object=MemberRuntimeStatus module=project_center_op
// Mutually-exclusive partition evaluated via appsdk_table_engine::find_rule (Mode::Unique).
pub const MEMBER_RUNTIME_STATUS_TABLE: &[MemberRuntimeStatusRule] = &[
    MemberRuntimeStatusRule {
        agent_offline: true,
        in_active_pool: None,
        has_ever_run: None,
        runtime_status: MemberRuntimeStatus::Offline,
    },
    MemberRuntimeStatusRule {
        agent_offline: false,
        in_active_pool: Some(true),
        has_ever_run: None,
        runtime_status: MemberRuntimeStatus::Running,
    },
    MemberRuntimeStatusRule {
        agent_offline: false,
        in_active_pool: Some(false),
        has_ever_run: Some(true),
        runtime_status: MemberRuntimeStatus::Released,
    },
    MemberRuntimeStatusRule {
        agent_offline: false,
        in_active_pool: Some(false),
        has_ever_run: Some(false),
        runtime_status: MemberRuntimeStatus::NotStarted,
    },
];

pub fn evaluate_member_runtime_status_with_table(
    facts: MemberRuntimeStatusFacts,
    rules: &[MemberRuntimeStatusRule],
) -> Result<MemberRuntimeStatus, String> {
    let row = appsdk_table_engine::find_rule(rules, |r| {
        r.agent_offline == facts.agent_offline
            && opt_eq(r.in_active_pool, facts.in_active_pool)
            && opt_eq(r.has_ever_run, facts.has_ever_run)
    })
    .map_err(|code| format!("MEMBER_RUNTIME_STATUS_TABLE conflict: {code}"))?
    .ok_or_else(|| format!("MEMBER_RUNTIME_STATUS_TABLE missing rule for {:?}", facts))?;
    Ok(row.runtime_status)
}

pub fn evaluate_member_runtime_status(
    facts: MemberRuntimeStatusFacts,
) -> Result<MemberRuntimeStatus, String> {
    evaluate_member_runtime_status_with_table(facts, MEMBER_RUNTIME_STATUS_TABLE)
}

// ---------------------------------------------------------------------------
// 4. Project Goal Current Stage & Needs Attention Admission Tables
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProjectGoalStageFacts {
    pub has_needs_attention: bool,
    pub has_in_progress: bool,
    pub has_pending_review: bool,
    pub has_waiting: bool,
    pub has_done: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProjectGoalStageRule {
    pub has_needs_attention: bool,
    pub has_in_progress: Option<bool>,
    pub has_pending_review: Option<bool>,
    pub has_waiting: Option<bool>,
    pub has_done: Option<bool>,
    pub stage_label: &'static str,
}

// @table:decisions object=ProjectGoalStage module=project_center_op
// Mutually-exclusive partition evaluated via appsdk_table_engine::find_rule (Mode::Unique).
pub const PROJECT_GOAL_STAGE_TABLE: &[ProjectGoalStageRule] = &[
    ProjectGoalStageRule {
        has_needs_attention: true,
        has_in_progress: None,
        has_pending_review: None,
        has_waiting: None,
        has_done: None,
        stage_label: "等待你介入",
    },
    ProjectGoalStageRule {
        has_needs_attention: false,
        has_in_progress: Some(true),
        has_pending_review: None,
        has_waiting: None,
        has_done: None,
        stage_label: "执行中",
    },
    ProjectGoalStageRule {
        has_needs_attention: false,
        has_in_progress: Some(false),
        has_pending_review: Some(true),
        has_waiting: None,
        has_done: None,
        stage_label: "待审查",
    },
    ProjectGoalStageRule {
        has_needs_attention: false,
        has_in_progress: Some(false),
        has_pending_review: Some(false),
        has_waiting: Some(true),
        has_done: None,
        stage_label: "等待中",
    },
    ProjectGoalStageRule {
        has_needs_attention: false,
        has_in_progress: Some(false),
        has_pending_review: Some(false),
        has_waiting: Some(false),
        has_done: Some(true),
        stage_label: "已完成",
    },
    ProjectGoalStageRule {
        has_needs_attention: false,
        has_in_progress: Some(false),
        has_pending_review: Some(false),
        has_waiting: Some(false),
        has_done: Some(false),
        stage_label: "空闲",
    },
];

pub fn evaluate_project_goal_stage(facts: ProjectGoalStageFacts) -> Result<&'static str, String> {
    let row = appsdk_table_engine::find_rule(PROJECT_GOAL_STAGE_TABLE, |r| {
        r.has_needs_attention == facts.has_needs_attention
            && opt_eq(r.has_in_progress, facts.has_in_progress)
            && opt_eq(r.has_pending_review, facts.has_pending_review)
            && opt_eq(r.has_waiting, facts.has_waiting)
            && opt_eq(r.has_done, facts.has_done)
    })
    .map_err(|code| format!("PROJECT_GOAL_STAGE_TABLE conflict: {code}"))?
    .ok_or_else(|| format!("PROJECT_GOAL_STAGE_TABLE missing rule for {:?}", facts))?;
    Ok(row.stage_label)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskNeedsAttentionKind {
    None,
    AskUser,
    Approval,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TaskNeedsAttentionFacts {
    pub is_eligible_wait_state: bool,
    pub is_internal_non_human_role: bool,
    pub has_explicit_human_approval: bool,
    pub is_feedback_ask_user: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TaskNeedsAttentionRule {
    pub is_eligible_wait_state: bool,
    pub is_internal_non_human_role: Option<bool>,
    pub has_explicit_human_approval: Option<bool>,
    pub is_feedback_ask_user: Option<bool>,
    pub kind: TaskNeedsAttentionKind,
}

// @table:decisions object=NeedsAttentionAdmission module=project_center_op
// Passive-framework admission table: ONLY explicit human approvals / ask.user enter needsAttention.
// Routine worker waits, internal reviews, and provider retries are explicitly rejected (None).
pub const NEEDS_ATTENTION_ADMISSION_TABLE: &[TaskNeedsAttentionRule] = &[
    TaskNeedsAttentionRule {
        is_eligible_wait_state: false,
        is_internal_non_human_role: None,
        has_explicit_human_approval: None,
        is_feedback_ask_user: None,
        kind: TaskNeedsAttentionKind::None,
    },
    TaskNeedsAttentionRule {
        is_eligible_wait_state: true,
        is_internal_non_human_role: Some(true),
        has_explicit_human_approval: None,
        is_feedback_ask_user: None,
        kind: TaskNeedsAttentionKind::None,
    },
    TaskNeedsAttentionRule {
        is_eligible_wait_state: true,
        is_internal_non_human_role: Some(false),
        has_explicit_human_approval: Some(false),
        is_feedback_ask_user: None,
        kind: TaskNeedsAttentionKind::None,
    },
    TaskNeedsAttentionRule {
        is_eligible_wait_state: true,
        is_internal_non_human_role: Some(false),
        has_explicit_human_approval: Some(true),
        is_feedback_ask_user: Some(true),
        kind: TaskNeedsAttentionKind::AskUser,
    },
    TaskNeedsAttentionRule {
        is_eligible_wait_state: true,
        is_internal_non_human_role: Some(false),
        has_explicit_human_approval: Some(true),
        is_feedback_ask_user: Some(false),
        kind: TaskNeedsAttentionKind::Approval,
    },
];

pub fn evaluate_task_needs_attention(
    facts: TaskNeedsAttentionFacts,
) -> Result<TaskNeedsAttentionKind, String> {
    let row = appsdk_table_engine::find_rule(NEEDS_ATTENTION_ADMISSION_TABLE, |r| {
        r.is_eligible_wait_state == facts.is_eligible_wait_state
            && opt_eq(r.is_internal_non_human_role, facts.is_internal_non_human_role)
            && opt_eq(
                r.has_explicit_human_approval,
                facts.has_explicit_human_approval,
            )
            && opt_eq(r.is_feedback_ask_user, facts.is_feedback_ask_user)
    })
    .map_err(|code| format!("NEEDS_ATTENTION_ADMISSION_TABLE conflict: {code}"))?
    .ok_or_else(|| format!("NEEDS_ATTENTION_ADMISSION_TABLE missing rule for {:?}", facts))?;
    Ok(row.kind)
}

// ---------------------------------------------------------------------------
// 4b. Overview Priority Tier Table (`OVERVIEW_PRIORITY_TIER_TABLE`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OverviewPriorityTier {
    Urgent,
    Running,
    Completed,
}

impl OverviewPriorityTier {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Urgent => "urgent",
            Self::Running => "running",
            Self::Completed => "completed",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OverviewPriorityTierFacts {
    pub needs_attention: bool,
    pub dead_upstream_blocked: bool,
    pub is_pending_review: bool,
    pub is_failed_unclosed: bool,
    pub is_completed: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct OverviewPriorityTierRule {
    pub needs_attention: Option<bool>,
    pub dead_upstream_blocked: Option<bool>,
    pub is_pending_review: Option<bool>,
    pub is_failed_unclosed: Option<bool>,
    pub is_completed: Option<bool>,
    pub tier: OverviewPriorityTier,
}

pub const OVERVIEW_PRIORITY_TIER_TABLE: &[OverviewPriorityTierRule] = &[
    OverviewPriorityTierRule {
        needs_attention: Some(true),
        dead_upstream_blocked: None,
        is_pending_review: None,
        is_failed_unclosed: None,
        is_completed: None,
        tier: OverviewPriorityTier::Urgent,
    },
    OverviewPriorityTierRule {
        needs_attention: Some(false),
        dead_upstream_blocked: Some(true),
        is_pending_review: None,
        is_failed_unclosed: None,
        is_completed: None,
        tier: OverviewPriorityTier::Urgent,
    },
    OverviewPriorityTierRule {
        needs_attention: Some(false),
        dead_upstream_blocked: Some(false),
        is_pending_review: Some(true),
        is_failed_unclosed: None,
        is_completed: None,
        tier: OverviewPriorityTier::Urgent,
    },
    OverviewPriorityTierRule {
        needs_attention: Some(false),
        dead_upstream_blocked: Some(false),
        is_pending_review: Some(false),
        is_failed_unclosed: Some(true),
        is_completed: None,
        tier: OverviewPriorityTier::Urgent,
    },
    OverviewPriorityTierRule {
        needs_attention: Some(false),
        dead_upstream_blocked: Some(false),
        is_pending_review: Some(false),
        is_failed_unclosed: Some(false),
        is_completed: Some(true),
        tier: OverviewPriorityTier::Completed,
    },
    OverviewPriorityTierRule {
        needs_attention: Some(false),
        dead_upstream_blocked: Some(false),
        is_pending_review: Some(false),
        is_failed_unclosed: Some(false),
        is_completed: Some(false),
        tier: OverviewPriorityTier::Running,
    },
];

pub fn evaluate_overview_priority_tier(
    facts: OverviewPriorityTierFacts,
) -> Result<OverviewPriorityTier, String> {
    let row = appsdk_table_engine::find_rule(OVERVIEW_PRIORITY_TIER_TABLE, |r| {
        opt_eq(r.needs_attention, facts.needs_attention)
            && opt_eq(r.dead_upstream_blocked, facts.dead_upstream_blocked)
            && opt_eq(r.is_pending_review, facts.is_pending_review)
            && opt_eq(r.is_failed_unclosed, facts.is_failed_unclosed)
            && opt_eq(r.is_completed, facts.is_completed)
    })
    .map_err(|code| format!("OVERVIEW_PRIORITY_TIER_TABLE conflict: {code}"))?
    .ok_or_else(|| format!("OVERVIEW_PRIORITY_TIER_TABLE missing rule for {:?}", facts))?;
    Ok(row.tier)
}

// ---------------------------------------------------------------------------
// 4b. Urgent Item Action Guidance Table (`URGENT_ACTION_GUIDANCE_TABLE`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UrgentItemKind {
    AskUser,
    Approval,
    DesignPausedForHuman,
    DeadUpstream,
    PendingReview,
    Failed,
}

impl UrgentItemKind {
    pub fn from_str_loose(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "ask_user" => Some(Self::AskUser),
            "approval" => Some(Self::Approval),
            "design_paused_for_human" => Some(Self::DesignPausedForHuman),
            "dead_upstream" => Some(Self::DeadUpstream),
            "pending_review" => Some(Self::PendingReview),
            "failed" => Some(Self::Failed),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UrgentHandlerKind {
    Human,
    Agent,
}

impl UrgentHandlerKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Human => "human",
            Self::Agent => "agent",
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct UrgentActionGuidanceRow {
    pub item_kind: UrgentItemKind,
    pub handler_kind: UrgentHandlerKind,
    pub status_label: &'static str,
    pub expected_input: &'static str,
    pub read_only: bool,
}

/// @table:decisions object=UrgentActionGuidance module=project_center_op
pub const URGENT_ACTION_GUIDANCE_TABLE: &[UrgentActionGuidanceRow] = &[
    UrgentActionGuidanceRow {
        item_kind: UrgentItemKind::AskUser,
        handler_kind: UrgentHandlerKind::Human,
        status_label: "需要你回复",
        expected_input: "请回答上方问题或选择预设选项",
        read_only: false,
    },
    UrgentActionGuidanceRow {
        item_kind: UrgentItemKind::Approval,
        handler_kind: UrgentHandlerKind::Human,
        status_label: "待人工审批",
        expected_input: "请批准或拒绝该请求，可附说明",
        read_only: false,
    },
    UrgentActionGuidanceRow {
        item_kind: UrgentItemKind::DesignPausedForHuman,
        handler_kind: UrgentHandlerKind::Human,
        status_label: "设计方案待裁决",
        expected_input: "请确认当前设计方案或补充修改意见",
        read_only: false,
    },
    UrgentActionGuidanceRow {
        item_kind: UrgentItemKind::DeadUpstream,
        handler_kind: UrgentHandlerKind::Agent,
        status_label: "依赖阻塞",
        expected_input: "系统内部自动处理（深度审计与交互 Agent 协调清理），仅提供只读观测",
        read_only: true,
    },
    UrgentActionGuidanceRow {
        item_kind: UrgentItemKind::PendingReview,
        handler_kind: UrgentHandlerKind::Agent,
        status_label: "内部待审",
        expected_input: "系统内部由父任务或独立 Reviewer 自动裁决，无需人工验收，仅提供只读观测",
        read_only: true,
    },
    UrgentActionGuidanceRow {
        item_kind: UrgentItemKind::Failed,
        handler_kind: UrgentHandlerKind::Agent,
        status_label: "异常未闭环",
        expected_input: "系统内部由交互 Agent / 隐式 Leader 自动处理或止损，仅提供只读观测",
        read_only: true,
    },
];

pub fn evaluate_urgent_action_guidance(
    item_kind: UrgentItemKind,
) -> Result<&'static UrgentActionGuidanceRow, String> {
    appsdk_table_engine::find_rule(URGENT_ACTION_GUIDANCE_TABLE, |r| {
        r.item_kind == item_kind
    })
    .map_err(|code| format!("URGENT_ACTION_GUIDANCE_TABLE conflict: {code}"))?
    .ok_or_else(|| format!("URGENT_ACTION_GUIDANCE_TABLE missing rule for {:?}", item_kind))
}

// ---------------------------------------------------------------------------
// 5. Hybrid Swarm Board Peer Handoff Table (`HYBRID_BOARD_HANDOFF_TABLE`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HybridHandoffActorRole {
    Worker,
    Reviewer,
    Other,
}

impl HybridHandoffActorRole {
    pub fn from_subagent_role(role: Option<SubagentRole>) -> Self {
        match role {
            Some(SubagentRole::Worker) => Self::Worker,
            Some(SubagentRole::Reviewer) => Self::Reviewer,
            _ => Self::Other,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HybridReviewVerdict {
    None,
    Ok,
    Rejected,
}

impl HybridReviewVerdict {
    pub fn from_opt(verdict: Option<&str>) -> Self {
        match verdict.map(str::trim) {
            Some(v) if v.eq_ignore_ascii_case("ok") => Self::Ok,
            Some(v) if v.eq_ignore_ascii_case("rejected") => Self::Rejected,
            _ => Self::None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HybridBoardHandoffAction {
    NotApplicable,
    WakeLeader,
}

impl HybridBoardHandoffAction {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NotApplicable => "not_applicable",
            Self::WakeLeader => "wake_leader",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HybridBoardHandoffFacts {
    pub actor_role: HybridHandoffActorRole,
    pub outcome_succeeded: bool,
    pub delivery_outcome_pending_review: bool,
    pub review_verdict: HybridReviewVerdict,
    pub rejection_breaker_tripped: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HybridBoardHandoffRule {
    pub actor_role: HybridHandoffActorRole,
    pub outcome_succeeded: Option<bool>,
    pub delivery_outcome_pending_review: Option<bool>,
    pub review_verdict: Option<HybridReviewVerdict>,
    pub rejection_breaker_tripped: Option<bool>,
    pub action: HybridBoardHandoffAction,
}

// Single-track closeout-only Reviewer handoff table evaluated via appsdk_table_engine::find_rule (Mode::Unique).
// Intermediate Worker<->Reviewer peer-to-peer bypass is completely ablated:
//   - All Worker & Reviewer completions return strictly to Leader (`WakeLeader`), who integrates
//     slices and dispatches at most ONE consolidated closeout Reviewer for L1/L2 (L0 exempt).
//   - Non-Worker/Reviewer subagents return `NotApplicable`.
// @table:decisions object=HybridBoardHandoff module=project_center_op
pub const HYBRID_BOARD_HANDOFF_TABLE: &[HybridBoardHandoffRule] = &[
    HybridBoardHandoffRule {
        actor_role: HybridHandoffActorRole::Other,
        outcome_succeeded: None,
        delivery_outcome_pending_review: None,
        review_verdict: None,
        rejection_breaker_tripped: None,
        action: HybridBoardHandoffAction::NotApplicable,
    },
    HybridBoardHandoffRule {
        actor_role: HybridHandoffActorRole::Worker,
        outcome_succeeded: None,
        delivery_outcome_pending_review: None,
        review_verdict: None,
        rejection_breaker_tripped: None,
        action: HybridBoardHandoffAction::WakeLeader,
    },
    HybridBoardHandoffRule {
        actor_role: HybridHandoffActorRole::Reviewer,
        outcome_succeeded: None,
        delivery_outcome_pending_review: None,
        review_verdict: None,
        rejection_breaker_tripped: None,
        action: HybridBoardHandoffAction::WakeLeader,
    },
];

pub fn evaluate_hybrid_board_handoff_with_table(
    facts: HybridBoardHandoffFacts,
    rules: &[HybridBoardHandoffRule],
) -> Result<HybridBoardHandoffAction, String> {
    let row = appsdk_table_engine::find_rule(rules, |r| {
        r.actor_role == facts.actor_role
            && opt_eq(r.outcome_succeeded, facts.outcome_succeeded)
            && opt_eq(
                r.delivery_outcome_pending_review,
                facts.delivery_outcome_pending_review,
            )
            && opt_eq(r.review_verdict, facts.review_verdict)
            && opt_eq(r.rejection_breaker_tripped, facts.rejection_breaker_tripped)
    })
    .map_err(|code| format!("HYBRID_BOARD_HANDOFF_TABLE conflict: {code}"))?
    .ok_or_else(|| format!("HYBRID_BOARD_HANDOFF_TABLE missing rule for {:?}", facts))?;
    Ok(row.action)
}

pub fn evaluate_hybrid_board_handoff(
    facts: HybridBoardHandoffFacts,
) -> Result<HybridBoardHandoffAction, String> {
    evaluate_hybrid_board_handoff_with_table(facts, HYBRID_BOARD_HANDOFF_TABLE)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SwarmModelSwitchFacts {
    pub status: TaskStatus,
    pub is_closed: bool,
    pub has_target_provider_or_model: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SwarmModelSwitchAction {
    Allow,
    Deny { reason: &'static str },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SwarmModelSwitchRule {
    pub status: Option<TaskStatus>,
    pub is_closed: Option<bool>,
    pub has_target_provider_or_model: Option<bool>,
    pub action: SwarmModelSwitchAction,
}

// @table:decisions object=SwarmTask kind=model_switch module=project-center
pub const SWARM_MODEL_SWITCH_TABLE: &[SwarmModelSwitchRule] = &[
    SwarmModelSwitchRule {
        status: None,
        is_closed: None,
        has_target_provider_or_model: Some(false),
        action: SwarmModelSwitchAction::Deny {
            reason: "切换模型/Provider 时必须至少指定 providerId 或 model",
        },
    },
    SwarmModelSwitchRule {
        status: None,
        is_closed: Some(true),
        has_target_provider_or_model: Some(true),
        action: SwarmModelSwitchAction::Deny {
            reason: "已关闭任务不允许切换模型，请先重开任务",
        },
    },
    SwarmModelSwitchRule {
        status: Some(TaskStatus::Running),
        is_closed: Some(false),
        has_target_provider_or_model: Some(true),
        action: SwarmModelSwitchAction::Deny {
            reason: "正在运行中的任务不允许热切模型，请先暂停/等待当前轮次结束",
        },
    },
    SwarmModelSwitchRule {
        status: Some(TaskStatus::Queued),
        is_closed: Some(false),
        has_target_provider_or_model: Some(true),
        action: SwarmModelSwitchAction::Deny {
            reason: "排队中的任务不允许热切模型，请先暂停或等待调度",
        },
    },
    SwarmModelSwitchRule {
        status: Some(TaskStatus::ReadyForReview),
        is_closed: Some(false),
        has_target_provider_or_model: Some(true),
        action: SwarmModelSwitchAction::Allow,
    },
    SwarmModelSwitchRule {
        status: Some(TaskStatus::Succeeded),
        is_closed: Some(false),
        has_target_provider_or_model: Some(true),
        action: SwarmModelSwitchAction::Allow,
    },
    SwarmModelSwitchRule {
        status: Some(TaskStatus::Created),
        is_closed: Some(false),
        has_target_provider_or_model: Some(true),
        action: SwarmModelSwitchAction::Allow,
    },
    SwarmModelSwitchRule {
        status: Some(TaskStatus::Waiting),
        is_closed: Some(false),
        has_target_provider_or_model: Some(true),
        action: SwarmModelSwitchAction::Allow,
    },
    SwarmModelSwitchRule {
        status: Some(TaskStatus::Blocked),
        is_closed: Some(false),
        has_target_provider_or_model: Some(true),
        action: SwarmModelSwitchAction::Allow,
    },
    SwarmModelSwitchRule {
        status: Some(TaskStatus::Failed),
        is_closed: Some(false),
        has_target_provider_or_model: Some(true),
        action: SwarmModelSwitchAction::Allow,
    },
    SwarmModelSwitchRule {
        status: Some(TaskStatus::Stopped),
        is_closed: Some(false),
        has_target_provider_or_model: Some(true),
        action: SwarmModelSwitchAction::Allow,
    },
];

pub fn evaluate_swarm_model_switch(
    facts: SwarmModelSwitchFacts,
) -> Result<SwarmModelSwitchAction, String> {
    let row = appsdk_table_engine::find_rule(SWARM_MODEL_SWITCH_TABLE, |r| {
        opt_eq(r.status, facts.status)
            && opt_eq(r.is_closed, facts.is_closed)
            && opt_eq(
                r.has_target_provider_or_model,
                facts.has_target_provider_or_model,
            )
    })
    .map_err(|code| format!("SWARM_MODEL_SWITCH_TABLE conflict: {code}"))?
    .ok_or_else(|| format!("SWARM_MODEL_SWITCH_TABLE missing rule for {:?}", facts))?;
    Ok(row.action)
}

/// Classifies whether a Swarm Board `kind` is interrupt-grade (`question` | `blocker` | `status`).
/// Routine informational kinds (`note` | `progress` | `brief` | `handoff` | `review_ok`) record
/// silently on the board without waking sleeping members or scheduling mid-turn requeues.
pub fn is_board_interrupt_kind(kind: &str) -> bool {
    matches!(
        kind.trim().to_ascii_lowercase().as_str(),
        "question" | "blocker" | "status"
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SwarmBoardWakeFacts {
    pub is_interrupt_kind: bool,
    pub is_self_author: bool,
    pub is_closed: bool,
    pub is_actively_running: bool,
    pub is_explicitly_mentioned: bool,
    pub is_broadcast_all: bool,
    pub wake_on_any: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SwarmBoardWakeAction {
    Ignore,
    DeliverMentionWake,
    DeliverAnyWake,
    DeferRequeueIfRunning,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SwarmBoardWakeRule {
    pub is_interrupt_kind: Option<bool>,
    pub is_self_author: Option<bool>,
    pub is_closed: Option<bool>,
    pub is_actively_running: Option<bool>,
    pub is_explicitly_mentioned: Option<bool>,
    pub is_broadcast_all: Option<bool>,
    pub wake_on_any: Option<bool>,
    pub action: SwarmBoardWakeAction,
}

// @table:decisions object=SwarmBoard kind=board_wake module=project-center
pub const SWARM_BOARD_WAKE_TABLE: &[SwarmBoardWakeRule] = &[
    SwarmBoardWakeRule {
        is_interrupt_kind: Some(false),
        is_self_author: None,
        is_closed: None,
        is_actively_running: None,
        is_explicitly_mentioned: None,
        is_broadcast_all: None,
        wake_on_any: None,
        action: SwarmBoardWakeAction::Ignore,
    },
    SwarmBoardWakeRule {
        is_interrupt_kind: Some(true),
        is_self_author: Some(true),
        is_closed: None,
        is_actively_running: None,
        is_explicitly_mentioned: None,
        is_broadcast_all: None,
        wake_on_any: None,
        action: SwarmBoardWakeAction::Ignore,
    },
    SwarmBoardWakeRule {
        is_interrupt_kind: Some(true),
        is_self_author: Some(false),
        is_closed: Some(true),
        is_actively_running: None,
        is_explicitly_mentioned: None,
        is_broadcast_all: None,
        wake_on_any: None,
        action: SwarmBoardWakeAction::Ignore,
    },
    SwarmBoardWakeRule {
        is_interrupt_kind: Some(true),
        is_self_author: Some(false),
        is_closed: Some(false),
        is_actively_running: None,
        is_explicitly_mentioned: Some(false),
        is_broadcast_all: Some(false),
        wake_on_any: Some(false),
        action: SwarmBoardWakeAction::Ignore,
    },
    SwarmBoardWakeRule {
        is_interrupt_kind: Some(true),
        is_self_author: Some(false),
        is_closed: Some(false),
        is_actively_running: Some(true),
        is_explicitly_mentioned: Some(true),
        is_broadcast_all: None,
        wake_on_any: None,
        action: SwarmBoardWakeAction::DeferRequeueIfRunning,
    },
    SwarmBoardWakeRule {
        is_interrupt_kind: Some(true),
        is_self_author: Some(false),
        is_closed: Some(false),
        is_actively_running: Some(true),
        is_explicitly_mentioned: Some(false),
        is_broadcast_all: Some(true),
        wake_on_any: None,
        action: SwarmBoardWakeAction::DeferRequeueIfRunning,
    },
    SwarmBoardWakeRule {
        is_interrupt_kind: Some(true),
        is_self_author: Some(false),
        is_closed: Some(false),
        is_actively_running: Some(true),
        is_explicitly_mentioned: Some(false),
        is_broadcast_all: Some(false),
        wake_on_any: Some(true),
        action: SwarmBoardWakeAction::DeferRequeueIfRunning,
    },
    SwarmBoardWakeRule {
        is_interrupt_kind: Some(true),
        is_self_author: Some(false),
        is_closed: Some(false),
        is_actively_running: Some(false),
        is_explicitly_mentioned: Some(true),
        is_broadcast_all: None,
        wake_on_any: None,
        action: SwarmBoardWakeAction::DeliverMentionWake,
    },
    SwarmBoardWakeRule {
        is_interrupt_kind: Some(true),
        is_self_author: Some(false),
        is_closed: Some(false),
        is_actively_running: Some(false),
        is_explicitly_mentioned: Some(false),
        is_broadcast_all: Some(true),
        wake_on_any: None,
        action: SwarmBoardWakeAction::DeliverAnyWake,
    },
    SwarmBoardWakeRule {
        is_interrupt_kind: Some(true),
        is_self_author: Some(false),
        is_closed: Some(false),
        is_actively_running: Some(false),
        is_explicitly_mentioned: Some(false),
        is_broadcast_all: Some(false),
        wake_on_any: Some(true),
        action: SwarmBoardWakeAction::DeliverAnyWake,
    },
];

pub fn evaluate_swarm_board_wake(
    facts: SwarmBoardWakeFacts,
) -> Result<SwarmBoardWakeAction, String> {
    let row = appsdk_table_engine::find_rule(SWARM_BOARD_WAKE_TABLE, |r| {
        opt_eq(r.is_interrupt_kind, facts.is_interrupt_kind)
            && opt_eq(r.is_self_author, facts.is_self_author)
            && opt_eq(r.is_closed, facts.is_closed)
            && opt_eq(r.is_actively_running, facts.is_actively_running)
            && opt_eq(r.is_explicitly_mentioned, facts.is_explicitly_mentioned)
            && opt_eq(r.is_broadcast_all, facts.is_broadcast_all)
            && opt_eq(r.wake_on_any, facts.wake_on_any)
    })
    .map_err(|code| format!("SWARM_BOARD_WAKE_TABLE conflict: {code}"))?
    .ok_or_else(|| format!("SWARM_BOARD_WAKE_TABLE missing rule for {:?}", facts))?;
    Ok(row.action)
}

/// Pure helper extracting whether a task snapshot is currently awaiting review.
pub fn task_awaits_review(snap: &TaskSnapshot, has_live_reviewer_child: bool) -> bool {
    has_live_reviewer_child
        || snap.delivery_outcome == Some(DeliveryOutcome::ExecutedPendingReview)
        || snap.stage == Some(TaskStage::ReadyForReview)
}

/// Pure helper extracting whether a task has executed at least once (for RuntimeStatus `released` vs `not_started`).
pub fn task_has_ever_run(snap: &TaskSnapshot) -> bool {
    snap.turn_count > 0
        || snap.checkpoint.is_some()
        || !snap.checkpoints.is_empty()
        || snap.status.is_terminal()
        || matches!(
            snap.status,
            TaskStatus::ReadyForReview | TaskStatus::Waiting | TaskStatus::Blocked
        )
}

// ---------------------------------------------------------------------------
// 7. Semantic Graph Tables: Tree Global Status, Local Dependency Status,
//    Semantic Role, Critical Path Weights, Edge Visual Kind & Sockets
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GraphTreeGlobalStatus {
    CriticalBlocked,
    WaitingDependency,
    InReview,
    Executing,
    Completed,
    Stopped,
}

impl GraphTreeGlobalStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::CriticalBlocked => "critical_blocked",
            Self::WaitingDependency => "waiting_dependency",
            Self::InReview => "in_review",
            Self::Executing => "executing",
            Self::Completed => "completed",
            Self::Stopped => "stopped",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GraphTreeGlobalStatusFacts {
    pub has_dead_nodes: bool,
    pub has_waiting_nodes: bool,
    pub has_review_nodes: bool,
    pub has_active_nodes: bool,
    pub all_succeeded: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GraphTreeGlobalStatusDecision {
    pub status: GraphTreeGlobalStatus,
    pub label: &'static str,
    pub badge_cls: &'static str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GraphTreeGlobalStatusRule {
    pub has_dead_nodes: Option<bool>,
    pub has_waiting_nodes: Option<bool>,
    pub has_review_nodes: Option<bool>,
    pub has_active_nodes: Option<bool>,
    pub all_succeeded: Option<bool>,
    pub decision: GraphTreeGlobalStatusDecision,
}

// @table:decisions object=GraphTreeGlobalStatus module=project_center_op
pub const GRAPH_TREE_GLOBAL_STATUS_TABLE: &[GraphTreeGlobalStatusRule] = &[
    GraphTreeGlobalStatusRule {
        has_dead_nodes: Some(true),
        has_waiting_nodes: None,
        has_review_nodes: None,
        has_active_nodes: None,
        all_succeeded: None,
        decision: GraphTreeGlobalStatusDecision {
            status: GraphTreeGlobalStatus::CriticalBlocked,
            label: "死上游阻断",
            badge_cls: "pc-biz-failed",
        },
    },
    GraphTreeGlobalStatusRule {
        has_dead_nodes: Some(false),
        has_waiting_nodes: Some(true),
        has_review_nodes: None,
        has_active_nodes: None,
        all_succeeded: None,
        decision: GraphTreeGlobalStatusDecision {
            status: GraphTreeGlobalStatus::WaitingDependency,
            label: "等待依赖推进",
            badge_cls: "pc-biz-waiting",
        },
    },
    GraphTreeGlobalStatusRule {
        has_dead_nodes: Some(false),
        has_waiting_nodes: Some(false),
        has_review_nodes: Some(true),
        has_active_nodes: None,
        all_succeeded: None,
        decision: GraphTreeGlobalStatusDecision {
            status: GraphTreeGlobalStatus::InReview,
            label: "待独立审查",
            badge_cls: "pc-biz-review",
        },
    },
    GraphTreeGlobalStatusRule {
        has_dead_nodes: Some(false),
        has_waiting_nodes: Some(false),
        has_review_nodes: Some(false),
        has_active_nodes: Some(true),
        all_succeeded: None,
        decision: GraphTreeGlobalStatusDecision {
            status: GraphTreeGlobalStatus::Executing,
            label: "正在推进",
            badge_cls: "pc-biz-executing",
        },
    },
    GraphTreeGlobalStatusRule {
        has_dead_nodes: Some(false),
        has_waiting_nodes: Some(false),
        has_review_nodes: Some(false),
        has_active_nodes: Some(false),
        all_succeeded: Some(true),
        decision: GraphTreeGlobalStatusDecision {
            status: GraphTreeGlobalStatus::Completed,
            label: "已闭环完成",
            badge_cls: "pc-biz-completed",
        },
    },
    GraphTreeGlobalStatusRule {
        has_dead_nodes: Some(false),
        has_waiting_nodes: Some(false),
        has_review_nodes: Some(false),
        has_active_nodes: Some(false),
        all_succeeded: Some(false),
        decision: GraphTreeGlobalStatusDecision {
            status: GraphTreeGlobalStatus::Stopped,
            label: "已终止/未完成",
            badge_cls: "pc-biz-idle",
        },
    },
];

pub fn evaluate_graph_tree_global_status(
    facts: GraphTreeGlobalStatusFacts,
) -> Result<GraphTreeGlobalStatusDecision, String> {
    let row = appsdk_table_engine::find_rule(GRAPH_TREE_GLOBAL_STATUS_TABLE, |r| {
        opt_eq(r.has_dead_nodes, facts.has_dead_nodes)
            && opt_eq(r.has_waiting_nodes, facts.has_waiting_nodes)
            && opt_eq(r.has_review_nodes, facts.has_review_nodes)
            && opt_eq(r.has_active_nodes, facts.has_active_nodes)
            && opt_eq(r.all_succeeded, facts.all_succeeded)
    })
    .map_err(|code| format!("GRAPH_TREE_GLOBAL_STATUS_TABLE conflict: {code}"))?
    .ok_or_else(|| format!("GRAPH_TREE_GLOBAL_STATUS_TABLE missing rule for {:?}", facts))?;
    Ok(row.decision)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GraphLocalDepStatus {
    NoDependencies,
    BlockedDeadUpstream,
    WaitingUpstream,
    AllSatisfied,
}

impl GraphLocalDepStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NoDependencies => "no_dependencies",
            Self::BlockedDeadUpstream => "blocked_dead_upstream",
            Self::WaitingUpstream => "waiting_upstream",
            Self::AllSatisfied => "all_satisfied",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GraphLocalDepStatusFacts {
    pub has_upstream: bool,
    pub has_dead_upstream: bool,
    pub all_satisfied: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GraphLocalDepStatusDecision {
    pub status: GraphLocalDepStatus,
    pub label: &'static str,
    pub badge_cls: &'static str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GraphLocalDepStatusRule {
    pub has_upstream: bool,
    pub has_dead_upstream: Option<bool>,
    pub all_satisfied: Option<bool>,
    pub decision: GraphLocalDepStatusDecision,
}

// @table:decisions object=GraphLocalDepStatus module=project_center_op
pub const GRAPH_LOCAL_DEP_STATUS_TABLE: &[GraphLocalDepStatusRule] = &[
    GraphLocalDepStatusRule {
        has_upstream: false,
        has_dead_upstream: None,
        all_satisfied: None,
        decision: GraphLocalDepStatusDecision {
            status: GraphLocalDepStatus::NoDependencies,
            label: "无前置依赖",
            badge_cls: "pc-dep-none",
        },
    },
    GraphLocalDepStatusRule {
        has_upstream: true,
        has_dead_upstream: Some(true),
        all_satisfied: None,
        decision: GraphLocalDepStatusDecision {
            status: GraphLocalDepStatus::BlockedDeadUpstream,
            label: "上游已终止阻断",
            badge_cls: "pc-dep-dead",
        },
    },
    GraphLocalDepStatusRule {
        has_upstream: true,
        has_dead_upstream: Some(false),
        all_satisfied: Some(false),
        decision: GraphLocalDepStatusDecision {
            status: GraphLocalDepStatus::WaitingUpstream,
            label: "等待前置完成",
            badge_cls: "pc-dep-wait",
        },
    },
    GraphLocalDepStatusRule {
        has_upstream: true,
        has_dead_upstream: Some(false),
        all_satisfied: Some(true),
        decision: GraphLocalDepStatusDecision {
            status: GraphLocalDepStatus::AllSatisfied,
            label: "前置已全部就绪",
            badge_cls: "pc-dep-ok",
        },
    },
];

pub fn evaluate_graph_local_dep_status(
    facts: GraphLocalDepStatusFacts,
) -> Result<GraphLocalDepStatusDecision, String> {
    let row = appsdk_table_engine::find_rule(GRAPH_LOCAL_DEP_STATUS_TABLE, |r| {
        r.has_upstream == facts.has_upstream
            && opt_eq(r.has_dead_upstream, facts.has_dead_upstream)
            && opt_eq(r.all_satisfied, facts.all_satisfied)
    })
    .map_err(|code| format!("GRAPH_LOCAL_DEP_STATUS_TABLE conflict: {code}"))?
    .ok_or_else(|| format!("GRAPH_LOCAL_DEP_STATUS_TABLE missing rule for {:?}", facts))?;
    Ok(row.decision)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GraphSocketState {
    None,
    CriticalDead,
    CriticalWaiting,
    CriticalActive,
    DepDead,
    DepWaiting,
    DepSatisfied,
    TreeLink,
}

impl GraphSocketState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::CriticalDead => "critical_dead",
            Self::CriticalWaiting => "critical_waiting",
            Self::CriticalActive => "critical_active",
            Self::DepDead => "dep_dead",
            Self::DepWaiting => "dep_waiting",
            Self::DepSatisfied => "dep_satisfied",
            Self::TreeLink => "tree_link",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GraphSocketStateFacts {
    pub has_links: bool,
    pub on_critical_path: bool,
    pub has_dead_link: bool,
    pub has_waiting_link: bool,
    pub has_dependency_link: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GraphSocketStateRule {
    pub has_links: bool,
    pub on_critical_path: Option<bool>,
    pub has_dead_link: Option<bool>,
    pub has_waiting_link: Option<bool>,
    pub has_dependency_link: Option<bool>,
    pub state: GraphSocketState,
}

// @table:decisions object=GraphSocketState module=project_center_op
pub const GRAPH_SOCKET_STATE_TABLE: &[GraphSocketStateRule] = &[
    GraphSocketStateRule {
        has_links: false,
        on_critical_path: None,
        has_dead_link: None,
        has_waiting_link: None,
        has_dependency_link: None,
        state: GraphSocketState::None,
    },
    GraphSocketStateRule {
        has_links: true,
        on_critical_path: Some(true),
        has_dead_link: Some(true),
        has_waiting_link: None,
        has_dependency_link: None,
        state: GraphSocketState::CriticalDead,
    },
    GraphSocketStateRule {
        has_links: true,
        on_critical_path: Some(true),
        has_dead_link: Some(false),
        has_waiting_link: Some(true),
        has_dependency_link: None,
        state: GraphSocketState::CriticalWaiting,
    },
    GraphSocketStateRule {
        has_links: true,
        on_critical_path: Some(true),
        has_dead_link: Some(false),
        has_waiting_link: Some(false),
        has_dependency_link: None,
        state: GraphSocketState::CriticalActive,
    },
    GraphSocketStateRule {
        has_links: true,
        on_critical_path: Some(false),
        has_dead_link: Some(true),
        has_waiting_link: None,
        has_dependency_link: None,
        state: GraphSocketState::DepDead,
    },
    GraphSocketStateRule {
        has_links: true,
        on_critical_path: Some(false),
        has_dead_link: Some(false),
        has_waiting_link: Some(true),
        has_dependency_link: None,
        state: GraphSocketState::DepWaiting,
    },
    GraphSocketStateRule {
        has_links: true,
        on_critical_path: Some(false),
        has_dead_link: Some(false),
        has_waiting_link: Some(false),
        has_dependency_link: Some(true),
        state: GraphSocketState::DepSatisfied,
    },
    GraphSocketStateRule {
        has_links: true,
        on_critical_path: Some(false),
        has_dead_link: Some(false),
        has_waiting_link: Some(false),
        has_dependency_link: Some(false),
        state: GraphSocketState::TreeLink,
    },
];

pub fn evaluate_graph_socket_state(
    facts: GraphSocketStateFacts,
) -> Result<GraphSocketState, String> {
    let row = appsdk_table_engine::find_rule(GRAPH_SOCKET_STATE_TABLE, |r| {
        r.has_links == facts.has_links
            && opt_eq(r.on_critical_path, facts.on_critical_path)
            && opt_eq(r.has_dead_link, facts.has_dead_link)
            && opt_eq(r.has_waiting_link, facts.has_waiting_link)
            && opt_eq(r.has_dependency_link, facts.has_dependency_link)
    })
    .map_err(|code| format!("GRAPH_SOCKET_STATE_TABLE conflict: {code}"))?
    .ok_or_else(|| format!("GRAPH_SOCKET_STATE_TABLE missing rule for {:?}", facts))?;
    Ok(row.state)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DownstreamAwaitsUpstreamFacts {
    pub archived: bool,
    pub is_closed: bool,
    pub is_terminal: bool,
    pub is_upstream_dep_failure: bool,
    pub ancestor_closed_or_terminal: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DownstreamAwaitsUpstreamRule {
    pub archived: Option<bool>,
    pub is_closed: Option<bool>,
    pub is_terminal: Option<bool>,
    pub is_upstream_dep_failure: Option<bool>,
    pub ancestor_closed_or_terminal: Option<bool>,
    pub awaits: bool,
}

// @table:decisions object=DownstreamAwaitsUpstream module=project_center_op
// Mutually-exclusive exhaustive partition evaluated via appsdk_table_engine::find_rule.
pub const DOWNSTREAM_AWAITS_UPSTREAM_TABLE: &[DownstreamAwaitsUpstreamRule] = &[
    DownstreamAwaitsUpstreamRule {
        archived: Some(true),
        is_closed: None,
        is_terminal: None,
        is_upstream_dep_failure: None,
        ancestor_closed_or_terminal: None,
        awaits: false,
    },
    DownstreamAwaitsUpstreamRule {
        archived: Some(false),
        is_closed: Some(true),
        is_terminal: None,
        is_upstream_dep_failure: None,
        ancestor_closed_or_terminal: None,
        awaits: false,
    },
    DownstreamAwaitsUpstreamRule {
        archived: Some(false),
        is_closed: Some(false),
        is_terminal: Some(false),
        is_upstream_dep_failure: None,
        ancestor_closed_or_terminal: None,
        awaits: true,
    },
    DownstreamAwaitsUpstreamRule {
        archived: Some(false),
        is_closed: Some(false),
        is_terminal: Some(true),
        is_upstream_dep_failure: Some(true),
        ancestor_closed_or_terminal: Some(false),
        awaits: true,
    },
    DownstreamAwaitsUpstreamRule {
        archived: Some(false),
        is_closed: Some(false),
        is_terminal: Some(true),
        is_upstream_dep_failure: Some(true),
        ancestor_closed_or_terminal: Some(true),
        awaits: false,
    },
    DownstreamAwaitsUpstreamRule {
        archived: Some(false),
        is_closed: Some(false),
        is_terminal: Some(true),
        is_upstream_dep_failure: Some(false),
        ancestor_closed_or_terminal: None,
        awaits: false,
    },
];

pub fn evaluate_downstream_awaits_upstream(
    facts: DownstreamAwaitsUpstreamFacts,
) -> Result<bool, String> {
    let row = appsdk_table_engine::find_rule(DOWNSTREAM_AWAITS_UPSTREAM_TABLE, |r| {
        opt_eq(r.archived, facts.archived)
            && opt_eq(r.is_closed, facts.is_closed)
            && opt_eq(r.is_terminal, facts.is_terminal)
            && opt_eq(r.is_upstream_dep_failure, facts.is_upstream_dep_failure)
            && opt_eq(
                r.ancestor_closed_or_terminal,
                facts.ancestor_closed_or_terminal,
            )
    })
    .map_err(|code| format!("DOWNSTREAM_AWAITS_UPSTREAM_TABLE conflict: {code}"))?
    .ok_or_else(|| format!("DOWNSTREAM_AWAITS_UPSTREAM_TABLE missing rule for {:?}", facts))?;
    Ok(row.awaits)
}

/// Returns `true` when any ancestor along `parent_task_id` is formally closed,
/// archived, or in a non-resumable failure/stopped state. Explicitly excludes
/// `IdleYielded` (`status == Succeeded && stage != Closed`) so yielded Implicit
/// Leaders continue to surface live `dead_producer` alerts while coordinating.
pub fn has_terminated_ancestor(
    s: &ha_types::TaskSnapshot,
    snaps_by_id: &HashMap<String, ha_types::TaskSnapshot>,
) -> bool {
    let mut visited = HashSet::new();
    let mut cur_parent = s.parent_task_id.as_deref();
    while let Some(pid) = cur_parent.map(str::trim).filter(|id| !id.is_empty()) {
        if !visited.insert(pid.to_string()) {
            break;
        }
        let Some(parent) = snaps_by_id.get(pid) else {
            break;
        };
        if parent.archived
            || parent.stage == Some(TaskStage::Closed)
            || matches!(parent.status, TaskStatus::Failed | TaskStatus::Stopped)
        {
            return true;
        }
        cur_parent = parent.parent_task_id.as_deref();
    }
    false
}

/// Single-owner classifier for task failure error codes caused by an unrecoverable or failed
/// upstream dependency producer.
pub fn is_upstream_dependency_failure_error_code(code: &str) -> bool {
    matches!(
        code,
        "upstream_dependency_unrecoverable_no_producer" | "upstream_dependency_failed"
    )
}

fn build_downstream_awaits_facts(
    s: &ha_types::TaskSnapshot,
    ancestor_closed_or_terminal: bool,
) -> DownstreamAwaitsUpstreamFacts {
    let is_upstream_dep_failure = s.status == TaskStatus::Failed
        && s.error
            .as_ref()
            .is_some_and(|e| is_upstream_dependency_failure_error_code(&e.code));
    DownstreamAwaitsUpstreamFacts {
        archived: s.archived,
        is_closed: s.stage == Some(TaskStage::Closed),
        is_terminal: s.status.is_terminal(),
        is_upstream_dep_failure,
        ancestor_closed_or_terminal,
    }
}

/// Scope-aware single-source evaluator: already-failed children under a closed, archived,
/// failed, or stopped ancestor tree no longer surface as live dead-producer bottlenecks.
pub fn downstream_awaits_upstream_in_scope(
    s: &ha_types::TaskSnapshot,
    snaps_by_id: &HashMap<String, ha_types::TaskSnapshot>,
) -> bool {
    let anc_done = has_terminated_ancestor(s, snaps_by_id);
    evaluate_downstream_awaits_upstream(build_downstream_awaits_facts(s, anc_done)).unwrap_or(false)
}

pub fn task_in_project_scope(task: &ha_types::TaskSnapshot, project_id: &str) -> bool {
    let target = ha_types::canonical_project_id(project_id);
    if let Some(pid) = task.project_id.as_deref() {
        return ha_types::canonical_project_id(pid) == target;
    }
    let prefix = format!("{target}:");
    task.agent_key
        .as_deref()
        .is_some_and(|k| k.starts_with(&prefix))
        || task
            .current_owner
            .as_deref()
            .is_some_and(|k| k.starts_with(&prefix))
}

pub use crate::subjects::s11_graph_semantic_plan::{
    find_cleanup_task_for_dead_audit, format_dead_upstream_cleanup_event_id,
    summarize_dead_upstream_task_text, EvaluatedTaskUpstreamDeps, GraphCriticalEdgeInput,
    GraphCriticalNodeInput, GraphCriticalPathResult,
};

pub const DEAD_UPSTREAM_CLEANUP_MARKER_PREFIX: &str = "dead-upstream-cleanup:";

/// Shared dead-upstream & dependency-edge evaluator delegated to `S11UpstreamDepReadinessPlan`.
pub fn evaluate_task_upstream_deps_shared(
    s: &ha_types::TaskSnapshot,
    snaps_by_id: &std::collections::HashMap<String, ha_types::TaskSnapshot>,
    has_live_non_reviewer_child: bool,
    boot_check: bool,
) -> EvaluatedTaskUpstreamDeps {
    use crate::subjects::s11_graph_semantic_plan::{
        s11_upstream_dep_readiness_plan, UpstreamDepReadinessContext, UpstreamDepReadinessRequest,
    };
    use pipeline_runtime::ontology::CompositeChip;
    let ctx = UpstreamDepReadinessContext {
        task: s,
        snaps_by_id,
    };
    s11_upstream_dep_readiness_plan()
        .run(
            &ctx,
            UpstreamDepReadinessRequest {
                has_live_non_reviewer_child,
                boot_check,
            },
        )
        .expect("S11UpstreamDepReadinessPlan is infallible")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeadUpstreamAuditUiPhase {
    Idle,
    AuditQueued,
    AuditRunning,
    CleanupRunning,
    Completed,
    Failed,
}

impl DeadUpstreamAuditUiPhase {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::AuditQueued => "audit_queued",
            Self::AuditRunning => "audit_running",
            Self::CleanupRunning => "cleanup_running",
            Self::Completed => "completed",
            Self::Failed => "failed",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeadUpstreamAuditPhaseFacts {
    pub has_audit: bool,
    pub audit_live: bool,
    pub audit_running: bool,
    pub audit_succeeded: bool,
    pub cleanup_live: bool,
    pub cleanup_succeeded: bool,
    pub cleanup_failed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeadUpstreamAuditPhaseDecision {
    pub phase: DeadUpstreamAuditUiPhase,
    pub label: &'static str,
    pub badge_cls: &'static str,
    pub cta_label: &'static str,
    pub step1_cls: &'static str,
    pub step2_cls: &'static str,
    pub is_live: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeadUpstreamAuditPhaseRule {
    pub has_audit: bool,
    pub audit_live: Option<bool>,
    pub audit_running: Option<bool>,
    pub audit_succeeded: Option<bool>,
    pub cleanup_live: Option<bool>,
    pub cleanup_succeeded: Option<bool>,
    pub cleanup_failed: Option<bool>,
    pub condition: &'static str,
    pub action: &'static str,
    pub rationale: &'static str,
    pub decision: DeadUpstreamAuditPhaseDecision,
}

// @table:decisions object=DeadUpstreamAuditPhase module=project_center_op
pub const DEAD_UPSTREAM_AUDIT_PHASE_TABLE: &[DeadUpstreamAuditPhaseRule] = &[
    DeadUpstreamAuditPhaseRule {
        has_audit: false,
        audit_live: None,
        audit_running: None,
        audit_succeeded: None,
        cleanup_live: None,
        cleanup_succeeded: None,
        cleanup_failed: None,
        condition: "!has_audit",
        action: "Idle",
        rationale: "尚未派发死上游深度审计任务",
        decision: DeadUpstreamAuditPhaseDecision {
            phase: DeadUpstreamAuditUiPhase::Idle,
            label: "未发起审计",
            badge_cls: "pc-biz-idle",
            cta_label: "一键派发深度审计并清理死上游",
            step1_cls: "",
            step2_cls: "",
            is_live: false,
        },
    },
    DeadUpstreamAuditPhaseRule {
        has_audit: true,
        audit_live: Some(true),
        audit_running: Some(true),
        audit_succeeded: None,
        cleanup_live: None,
        cleanup_succeeded: None,
        cleanup_failed: None,
        condition: "has_audit && audit_live && audit_running",
        action: "AuditRunning",
        rationale: "深度审计 Auditor 正在只读核查死上游阻塞节点",
        decision: DeadUpstreamAuditPhaseDecision {
            phase: DeadUpstreamAuditUiPhase::AuditRunning,
            label: "深度审计中",
            badge_cls: "pc-biz-executing",
            cta_label: "深度审计 Auditor 运行中 · 查看进度",
            step1_cls: "is-active",
            step2_cls: "",
            is_live: true,
        },
    },
    DeadUpstreamAuditPhaseRule {
        has_audit: true,
        audit_live: Some(true),
        audit_running: Some(false),
        audit_succeeded: None,
        cleanup_live: None,
        cleanup_succeeded: None,
        cleanup_failed: None,
        condition: "has_audit && audit_live && !audit_running",
        action: "AuditQueued",
        rationale: "深度审计 Auditor 任务已入队或暂停待运行",
        decision: DeadUpstreamAuditPhaseDecision {
            phase: DeadUpstreamAuditUiPhase::AuditQueued,
            label: "审计排队中",
            badge_cls: "pc-biz-waiting",
            cta_label: "深度审计 Auditor 排队中 · 查看进度",
            step1_cls: "is-active",
            step2_cls: "",
            is_live: true,
        },
    },
    DeadUpstreamAuditPhaseRule {
        has_audit: true,
        audit_live: Some(false),
        audit_running: None,
        audit_succeeded: Some(true),
        cleanup_live: Some(true),
        cleanup_succeeded: None,
        cleanup_failed: None,
        condition: "has_audit && !audit_live && audit_succeeded && cleanup_live",
        action: "CleanupRunning",
        rationale: "Auditor 只读核查已通过，交互 Agent 正在执行二阶段清理",
        decision: DeadUpstreamAuditPhaseDecision {
            phase: DeadUpstreamAuditUiPhase::CleanupRunning,
            label: "执行清理中",
            badge_cls: "pc-biz-executing",
            cta_label: "交互 Agent 清理中 · 查看进度",
            step1_cls: "is-done",
            step2_cls: "is-active",
            is_live: true,
        },
    },
    DeadUpstreamAuditPhaseRule {
        has_audit: true,
        audit_live: Some(false),
        audit_running: None,
        audit_succeeded: Some(true),
        cleanup_live: Some(false),
        cleanup_succeeded: Some(true),
        cleanup_failed: Some(false),
        condition: "has_audit && !audit_live && audit_succeeded && !cleanup_live && cleanup_succeeded",
        action: "CompletedCleanup",
        rationale: "深度审计与二阶段显式清理均已成功完成",
        decision: DeadUpstreamAuditPhaseDecision {
            phase: DeadUpstreamAuditUiPhase::Completed,
            label: "清理已完成",
            badge_cls: "pc-biz-completed",
            cta_label: "重新审计死上游",
            step1_cls: "is-done",
            step2_cls: "is-done",
            is_live: false,
        },
    },
    DeadUpstreamAuditPhaseRule {
        has_audit: true,
        audit_live: Some(false),
        audit_running: None,
        audit_succeeded: Some(true),
        cleanup_live: Some(false),
        cleanup_succeeded: Some(false),
        cleanup_failed: Some(false),
        condition: "has_audit && !audit_live && audit_succeeded && !cleanup_live && !cleanup_succeeded && !cleanup_failed",
        action: "CompletedAuditOnly",
        rationale: "深度审计已完成，当前无待执行的清理子任务",
        decision: DeadUpstreamAuditPhaseDecision {
            phase: DeadUpstreamAuditUiPhase::Completed,
            label: "审计已完成",
            badge_cls: "pc-biz-completed",
            cta_label: "重新审计死上游",
            step1_cls: "is-done",
            step2_cls: "",
            is_live: false,
        },
    },
    DeadUpstreamAuditPhaseRule {
        has_audit: true,
        audit_live: Some(false),
        audit_running: None,
        audit_succeeded: Some(true),
        cleanup_live: Some(false),
        cleanup_succeeded: None,
        cleanup_failed: Some(true),
        condition: "has_audit && !audit_live && audit_succeeded && !cleanup_live && cleanup_failed",
        action: "FailedCleanup",
        rationale: "一阶段审计已完成，但二阶段显式清理任务失败或被中止",
        decision: DeadUpstreamAuditPhaseDecision {
            phase: DeadUpstreamAuditUiPhase::Failed,
            label: "清理失败/中止",
            badge_cls: "pc-biz-failed",
            cta_label: "重新发起深度审计并清理",
            step1_cls: "is-done",
            step2_cls: "is-failed",
            is_live: false,
        },
    },
    DeadUpstreamAuditPhaseRule {
        has_audit: true,
        audit_live: Some(false),
        audit_running: None,
        audit_succeeded: Some(false),
        cleanup_live: None,
        cleanup_succeeded: None,
        cleanup_failed: None,
        condition: "has_audit && !audit_live && !audit_succeeded",
        action: "FailedAudit",
        rationale: "一阶段深度审计失败或被停止",
        decision: DeadUpstreamAuditPhaseDecision {
            phase: DeadUpstreamAuditUiPhase::Failed,
            label: "审计已中止",
            badge_cls: "pc-biz-failed",
            cta_label: "重新发起深度审计",
            step1_cls: "is-failed",
            step2_cls: "",
            is_live: false,
        },
    },
];

pub fn evaluate_dead_upstream_audit_phase(
    facts: DeadUpstreamAuditPhaseFacts,
) -> Result<DeadUpstreamAuditPhaseDecision, String> {
    let row = appsdk_table_engine::find_rule(DEAD_UPSTREAM_AUDIT_PHASE_TABLE, |r| {
        r.has_audit == facts.has_audit
            && opt_eq(r.audit_live, facts.audit_live)
            && opt_eq(r.audit_running, facts.audit_running)
            && opt_eq(r.audit_succeeded, facts.audit_succeeded)
            && opt_eq(r.cleanup_live, facts.cleanup_live)
            && opt_eq(r.cleanup_succeeded, facts.cleanup_succeeded)
            && opt_eq(r.cleanup_failed, facts.cleanup_failed)
    })
    .map_err(|code| format!("DEAD_UPSTREAM_AUDIT_PHASE_TABLE conflict: {code}"))?
    .ok_or_else(|| format!("DEAD_UPSTREAM_AUDIT_PHASE_TABLE missing rule for {:?}", facts))?;
    Ok(row.decision)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeadUpstreamCleanupHandoffAction {
    SkipNotEligible,
    SkipAlreadyHandedOff,
    HandoffToProjectExplicit,
    HandoffToGlobalCeo,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeadUpstreamCleanupHandoffFacts {
    pub audit_succeeded: bool,
    pub is_dead_upstream_audit_purpose: bool,
    pub already_handed_off: bool,
    pub is_global_project: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeadUpstreamCleanupHandoffRule {
    pub audit_succeeded: Option<bool>,
    pub is_dead_upstream_audit_purpose: Option<bool>,
    pub already_handed_off: Option<bool>,
    pub is_global_project: Option<bool>,
    pub condition: &'static str,
    pub action: DeadUpstreamCleanupHandoffAction,
    pub rationale: &'static str,
}

// @table:decisions object=DeadUpstreamCleanupHandoff module=project_center_op
pub const DEAD_UPSTREAM_CLEANUP_HANDOFF_TABLE: &[DeadUpstreamCleanupHandoffRule] = &[
    DeadUpstreamCleanupHandoffRule {
        audit_succeeded: Some(false),
        is_dead_upstream_audit_purpose: None,
        already_handed_off: None,
        is_global_project: None,
        condition: "!audit_succeeded",
        action: DeadUpstreamCleanupHandoffAction::SkipNotEligible,
        rationale: "未以 Succeeded 结案的审计任务严禁触发二阶段清理移交",
    },
    DeadUpstreamCleanupHandoffRule {
        audit_succeeded: Some(true),
        is_dead_upstream_audit_purpose: Some(false),
        already_handed_off: None,
        is_global_project: None,
        condition: "audit_succeeded && !is_dead_upstream_audit_purpose",
        action: DeadUpstreamCleanupHandoffAction::SkipNotEligible,
        rationale: "非 DeadUpstreamAudit 目的任务不走死上游二阶段清理移交",
    },
    DeadUpstreamCleanupHandoffRule {
        audit_succeeded: Some(true),
        is_dead_upstream_audit_purpose: Some(true),
        already_handed_off: Some(true),
        is_global_project: None,
        condition: "audit_succeeded && is_dead_upstream_audit_purpose && already_handed_off",
        action: DeadUpstreamCleanupHandoffAction::SkipAlreadyHandedOff,
        rationale: "同一死上游审计只允许创建一次二阶段清理任务（幂等门禁）",
    },
    DeadUpstreamCleanupHandoffRule {
        audit_succeeded: Some(true),
        is_dead_upstream_audit_purpose: Some(true),
        already_handed_off: Some(false),
        is_global_project: Some(true),
        condition: "audit_succeeded && is_dead_upstream_audit_purpose && !already_handed_off && is_global_project",
        action: DeadUpstreamCleanupHandoffAction::HandoffToGlobalCeo,
        rationale: "全局项目死上游审计通过后移交 global:ceo 执行 task.close 清理",
    },
    DeadUpstreamCleanupHandoffRule {
        audit_succeeded: Some(true),
        is_dead_upstream_audit_purpose: Some(true),
        already_handed_off: Some(false),
        is_global_project: Some(false),
        condition: "audit_succeeded && is_dead_upstream_audit_purpose && !already_handed_off && !is_global_project",
        action: DeadUpstreamCleanupHandoffAction::HandoffToProjectExplicit,
        rationale: "普通项目死上游审计通过后移交 <project>:explicit 执行 task.close 清理",
    },
];

pub fn evaluate_dead_upstream_cleanup_handoff(
    facts: DeadUpstreamCleanupHandoffFacts,
) -> Result<DeadUpstreamCleanupHandoffAction, String> {
    let row = appsdk_table_engine::find_rule(DEAD_UPSTREAM_CLEANUP_HANDOFF_TABLE, |r| {
        opt_eq(r.audit_succeeded, facts.audit_succeeded)
            && opt_eq(
                r.is_dead_upstream_audit_purpose,
                facts.is_dead_upstream_audit_purpose,
            )
            && opt_eq(r.already_handed_off, facts.already_handed_off)
            && opt_eq(r.is_global_project, facts.is_global_project)
    })
    .map_err(|code| format!("DEAD_UPSTREAM_CLEANUP_HANDOFF_TABLE conflict: {code}"))?
    .ok_or_else(|| {
        format!(
            "DEAD_UPSTREAM_CLEANUP_HANDOFF_TABLE missing rule for {:?}",
            facts
        )
    })?;
    Ok(row.action)
}

/// Shared pure single-entry projection builder delegated to `s11_graph_semantic_plan`.
pub fn project_dead_upstream_audit_entry(
    audit_snap: &TaskSnapshot,
    cleanup_snap: Option<&TaskSnapshot>,
    active_ids: &HashSet<String>,
    covered_task_ids: &[String],
) -> Result<DeadUpstreamAuditProjection, String> {
    crate::subjects::s11_graph_semantic_plan::project_dead_upstream_audit_entry_with_policy(
        audit_snap,
        cleanup_snap,
        active_ids,
        covered_task_ids,
        &crate::subjects::s11_graph_semantic_plan::DEFAULT_GRAPH_SEMANTIC_POLICY_TABLE,
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GraphSemanticRoleKind {
    Explicit,
    Ceo,
    Implicit,
    Worker,
    Reviewer,
    Auditor,
    Patrol,
    Memory,
    Task,
}

impl GraphSemanticRoleKind {
    pub fn from_role_str(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "explicit" => Self::Explicit,
            "ceo" => Self::Ceo,
            "implicit" => Self::Implicit,
            "worker" => Self::Worker,
            "reviewer" => Self::Reviewer,
            "auditor" => Self::Auditor,
            "patrol" => Self::Patrol,
            "memory" => Self::Memory,
            _ => Self::Task,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GraphSemanticRoleRule {
    pub role: GraphSemanticRoleKind,
    pub label: &'static str,
}

// @table:decisions object=GraphSemanticRole module=project_center_op
pub const GRAPH_NODE_SEMANTIC_ROLE_TABLE: &[GraphSemanticRoleRule] = &[
    GraphSemanticRoleRule { role: GraphSemanticRoleKind::Explicit, label: "目标负责" },
    GraphSemanticRoleRule { role: GraphSemanticRoleKind::Ceo, label: "全局总控" },
    GraphSemanticRoleRule { role: GraphSemanticRoleKind::Implicit, label: "拆解编排" },
    GraphSemanticRoleRule { role: GraphSemanticRoleKind::Worker, label: "工程实施" },
    GraphSemanticRoleRule { role: GraphSemanticRoleKind::Reviewer, label: "独立审查" },
    GraphSemanticRoleRule { role: GraphSemanticRoleKind::Auditor, label: "深度审计" },
    GraphSemanticRoleRule { role: GraphSemanticRoleKind::Patrol, label: "定时巡检" },
    GraphSemanticRoleRule { role: GraphSemanticRoleKind::Memory, label: "记忆整理" },
    GraphSemanticRoleRule { role: GraphSemanticRoleKind::Task, label: "任务执行" },
];

pub fn resolve_graph_semantic_role(raw_role: &str) -> Result<&'static str, String> {
    let kind = GraphSemanticRoleKind::from_role_str(raw_role);
    let row = appsdk_table_engine::find_rule(GRAPH_NODE_SEMANTIC_ROLE_TABLE, |r| r.role == kind)
        .map_err(|code| format!("GRAPH_NODE_SEMANTIC_ROLE_TABLE conflict: {code}"))?
        .ok_or_else(|| format!("GRAPH_NODE_SEMANTIC_ROLE_TABLE missing rule for {:?}", kind))?;
    Ok(row.label)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GraphCriticalWeightRule {
    pub dead_producer: bool,
    pub business_status: Option<MemberBusinessStatus>,
    pub weight: u32,
}

// @table:decisions object=GraphCriticalWeight module=project_center_op
pub const GRAPH_CRITICAL_NODE_WEIGHT_TABLE: &[GraphCriticalWeightRule] = &[
    GraphCriticalWeightRule {
        dead_producer: true,
        business_status: None,
        weight: 100,
    },
    GraphCriticalWeightRule {
        dead_producer: false,
        business_status: Some(MemberBusinessStatus::Failed),
        weight: 60,
    },
    GraphCriticalWeightRule {
        dead_producer: false,
        business_status: Some(MemberBusinessStatus::WaitingDependency),
        weight: 40,
    },
    GraphCriticalWeightRule {
        dead_producer: false,
        business_status: Some(MemberBusinessStatus::Executing),
        weight: 25,
    },
    GraphCriticalWeightRule {
        dead_producer: false,
        business_status: Some(MemberBusinessStatus::PendingReview),
        weight: 25,
    },
    GraphCriticalWeightRule {
        dead_producer: false,
        business_status: Some(MemberBusinessStatus::Submitted),
        weight: 20,
    },
    GraphCriticalWeightRule {
        dead_producer: false,
        business_status: Some(MemberBusinessStatus::Idle),
        weight: 10,
    },
    GraphCriticalWeightRule {
        dead_producer: false,
        business_status: Some(MemberBusinessStatus::Completed),
        weight: 1,
    },
];

pub fn evaluate_graph_critical_node_weight(
    dead_producer: bool,
    business_status: MemberBusinessStatus,
) -> Result<u32, String> {
    let row = appsdk_table_engine::find_rule(GRAPH_CRITICAL_NODE_WEIGHT_TABLE, |r| {
        r.dead_producer == dead_producer && opt_eq(r.business_status, business_status)
    })
    .map_err(|code| format!("GRAPH_CRITICAL_NODE_WEIGHT_TABLE conflict: {code}"))?
    .ok_or_else(|| {
        format!(
            "GRAPH_CRITICAL_NODE_WEIGHT_TABLE missing rule for dead={dead_producer}, status={business_status:?}"
        )
    })?;
    Ok(row.weight)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GraphEdgeVisualFacts {
    pub is_dependency: bool,
    pub on_critical_path: bool,
    pub dead_producer: bool,
    pub satisfied: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GraphEdgeVisualRule {
    pub is_dependency: bool,
    pub on_critical_path: Option<bool>,
    pub dead_producer: Option<bool>,
    pub satisfied: Option<bool>,
    pub visual_kind: &'static str,
}

// @table:decisions object=GraphEdgeVisualKind module=project_center_op
pub const GRAPH_EDGE_VISUAL_KIND_TABLE: &[GraphEdgeVisualRule] = &[
    GraphEdgeVisualRule {
        is_dependency: false,
        on_critical_path: Some(true),
        dead_producer: None,
        satisfied: None,
        visual_kind: "decomposition_critical",
    },
    GraphEdgeVisualRule {
        is_dependency: false,
        on_critical_path: Some(false),
        dead_producer: None,
        satisfied: None,
        visual_kind: "decomposition",
    },
    GraphEdgeVisualRule {
        is_dependency: true,
        on_critical_path: Some(true),
        dead_producer: Some(true),
        satisfied: None,
        visual_kind: "critical_dead",
    },
    GraphEdgeVisualRule {
        is_dependency: true,
        on_critical_path: Some(true),
        dead_producer: Some(false),
        satisfied: Some(false),
        visual_kind: "critical_waiting",
    },
    GraphEdgeVisualRule {
        is_dependency: true,
        on_critical_path: Some(true),
        dead_producer: Some(false),
        satisfied: Some(true),
        visual_kind: "critical_active",
    },
    GraphEdgeVisualRule {
        is_dependency: true,
        on_critical_path: Some(false),
        dead_producer: Some(true),
        satisfied: None,
        visual_kind: "dependency_dead",
    },
    GraphEdgeVisualRule {
        is_dependency: true,
        on_critical_path: Some(false),
        dead_producer: Some(false),
        satisfied: Some(false),
        visual_kind: "dependency_waiting",
    },
    GraphEdgeVisualRule {
        is_dependency: true,
        on_critical_path: Some(false),
        dead_producer: Some(false),
        satisfied: Some(true),
        visual_kind: "dependency_satisfied",
    },
];

pub fn evaluate_graph_edge_visual_kind(
    facts: GraphEdgeVisualFacts,
) -> Result<&'static str, String> {
    let row = appsdk_table_engine::find_rule(GRAPH_EDGE_VISUAL_KIND_TABLE, |r| {
        r.is_dependency == facts.is_dependency
            && opt_eq(r.on_critical_path, facts.on_critical_path)
            && opt_eq(r.dead_producer, facts.dead_producer)
            && opt_eq(r.satisfied, facts.satisfied)
    })
    .map_err(|code| format!("GRAPH_EDGE_VISUAL_KIND_TABLE conflict: {code}"))?
    .ok_or_else(|| format!("GRAPH_EDGE_VISUAL_KIND_TABLE missing rule for {:?}", facts))?;
    Ok(row.visual_kind)
}

/// Pure cycle-safe DAG longest-weighted-path operator delegated to `S11GraphCriticalPathPlan`.
pub fn compute_graph_critical_path(
    nodes: &[GraphCriticalNodeInput],
    edges: &[GraphCriticalEdgeInput],
) -> GraphCriticalPathResult {
    use crate::subjects::s11_graph_semantic_plan::{
        s11_graph_critical_path_plan, GraphCriticalPathContext, GraphCriticalPathRequest,
    };
    use pipeline_runtime::ontology::CompositeChip;
    let ctx = GraphCriticalPathContext { nodes, edges };
    s11_graph_critical_path_plan()
        .run(&ctx, GraphCriticalPathRequest { include_bottleneck: true })
        .expect("S11GraphCriticalPathPlan is infallible")
}

// ---------------------------------------------------------------------------
// 7. Project Requirements Goal Probing Priority Tables & Pure Parsers
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RequirementsDocFormat {
    AppSdkJson,
    MarkdownHeading,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RequirementsDocCandidateRow {
    pub priority: u8,
    pub rel_path: &'static str,
    pub format: RequirementsDocFormat,
}

// @table:decisions object=RequirementsDocCandidate module=project_center_op
pub const REQUIREMENTS_DOC_CANDIDATE_TABLE: &[RequirementsDocCandidateRow] = &[
    RequirementsDocCandidateRow {
        priority: 1,
        rel_path: ".appsdk/requirements.json",
        format: RequirementsDocFormat::AppSdkJson,
    },
    RequirementsDocCandidateRow {
        priority: 2,
        rel_path: "docs/requirements.md",
        format: RequirementsDocFormat::MarkdownHeading,
    },
    RequirementsDocCandidateRow {
        priority: 3,
        rel_path: "REQUIREMENTS.md",
        format: RequirementsDocFormat::MarkdownHeading,
    },
];

pub fn requirements_doc_candidate_count() -> u8 {
    REQUIREMENTS_DOC_CANDIDATE_TABLE.len() as u8
}

pub fn requirements_doc_candidate(priority: u8) -> Option<&'static RequirementsDocCandidateRow> {
    appsdk_table_engine::find_rule(REQUIREMENTS_DOC_CANDIDATE_TABLE, |r| {
        r.priority == priority
    })
    .expect("REQUIREMENTS_DOC_CANDIDATE_TABLE must have unique priorities")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RequirementsJsonExtractorKind {
    RootField(&'static str),
    FirstRequirementField(&'static str),
    ActiveChangeResultFirstLine,
    ActiveChangeResultField(&'static str),
    LatestChangeRequestProjectId,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RequirementsGoalJsonFieldRow {
    pub priority: u8,
    pub extractor: RequirementsJsonExtractorKind,
}

// @table:decisions object=RequirementsGoalJsonField module=project_center_op
pub const REQUIREMENTS_GOAL_JSON_FIELD_PRIORITY_TABLE: &[RequirementsGoalJsonFieldRow] = &[
    RequirementsGoalJsonFieldRow {
        priority: 1,
        extractor: RequirementsJsonExtractorKind::RootField("title"),
    },
    RequirementsGoalJsonFieldRow {
        priority: 2,
        extractor: RequirementsJsonExtractorKind::RootField("goal"),
    },
    RequirementsGoalJsonFieldRow {
        priority: 3,
        extractor: RequirementsJsonExtractorKind::RootField("name"),
    },
    RequirementsGoalJsonFieldRow {
        priority: 4,
        extractor: RequirementsJsonExtractorKind::FirstRequirementField("title"),
    },
    RequirementsGoalJsonFieldRow {
        priority: 5,
        extractor: RequirementsJsonExtractorKind::FirstRequirementField("summary"),
    },
    RequirementsGoalJsonFieldRow {
        priority: 6,
        extractor: RequirementsJsonExtractorKind::FirstRequirementField("id"),
    },
    RequirementsGoalJsonFieldRow {
        priority: 7,
        extractor: RequirementsJsonExtractorKind::ActiveChangeResultFirstLine,
    },
    RequirementsGoalJsonFieldRow {
        priority: 8,
        extractor: RequirementsJsonExtractorKind::ActiveChangeResultField("requirement_id"),
    },
    RequirementsGoalJsonFieldRow {
        priority: 9,
        extractor: RequirementsJsonExtractorKind::LatestChangeRequestProjectId,
    },
    RequirementsGoalJsonFieldRow {
        priority: 10,
        extractor: RequirementsJsonExtractorKind::RootField("project_id"),
    },
    RequirementsGoalJsonFieldRow {
        priority: 11,
        extractor: RequirementsJsonExtractorKind::RootField("projectId"),
    },
];

fn non_empty_trimmed(val: Option<&Value>) -> Option<String> {
    val.and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
}

fn eval_json_goal_extractor(val: &Value, kind: RequirementsJsonExtractorKind) -> Option<String> {
    match kind {
        RequirementsJsonExtractorKind::RootField(key) => non_empty_trimmed(val.get(key)),
        RequirementsJsonExtractorKind::FirstRequirementField(key) => val
            .get("requirements")
            .and_then(Value::as_array)
            .and_then(|arr| arr.first())
            .and_then(|item| non_empty_trimmed(item.get(key))),
        RequirementsJsonExtractorKind::ActiveChangeResultFirstLine => val
            .get("changes")
            .and_then(Value::as_array)
            .and_then(|changes| {
                changes
                    .iter()
                    .rev()
                    .filter_map(|chg| chg.get("result"))
                    .find(|res| {
                        res.get("status")
                            .and_then(Value::as_str)
                            .map(|s| s.eq_ignore_ascii_case("active"))
                            .unwrap_or(false)
                    })
                    .and_then(|res| res.get("text").and_then(Value::as_str))
                    .and_then(|txt| {
                        txt.lines()
                            .map(str::trim)
                            .find(|l| !l.is_empty())
                            .map(|l| l.chars().take(120).collect::<String>())
                    })
            }),
        RequirementsJsonExtractorKind::ActiveChangeResultField(key) => val
            .get("changes")
            .and_then(Value::as_array)
            .and_then(|changes| {
                changes
                    .iter()
                    .rev()
                    .filter_map(|chg| chg.get("result"))
                    .find(|res| {
                        res.get("status")
                            .and_then(Value::as_str)
                            .map(|s| s.eq_ignore_ascii_case("active"))
                            .unwrap_or(false)
                    })
                    .and_then(|res| non_empty_trimmed(res.get(key)))
            }),
        RequirementsJsonExtractorKind::LatestChangeRequestProjectId => val
            .get("changes")
            .and_then(Value::as_array)
            .and_then(|changes| {
                changes
                    .iter()
                    .rev()
                    .filter_map(|chg| {
                        chg.get("request")
                            .and_then(|req| req.get("project_id"))
                            .and_then(Value::as_str)
                    })
                    .map(str::trim)
                    .find(|s| !s.is_empty())
                    .map(ToString::to_string)
            }),
    }
}

pub fn extract_requirements_goal_from_json(raw: &str) -> Option<String> {
    let val = serde_json::from_str::<Value>(raw).ok()?;
    for priority in 1..=REQUIREMENTS_GOAL_JSON_FIELD_PRIORITY_TABLE.len() as u8 {
        if let Some(row) = appsdk_table_engine::find_rule(
            REQUIREMENTS_GOAL_JSON_FIELD_PRIORITY_TABLE,
            |r| r.priority == priority,
        )
        .expect("REQUIREMENTS_GOAL_JSON_FIELD_PRIORITY_TABLE must have unique priorities")
        {
            if let Some(found) = eval_json_goal_extractor(&val, row.extractor) {
                return Some(found);
            }
        }
    }
    None
}

pub fn extract_requirements_goal_from_markdown(raw: &str) -> Option<String> {
    raw.lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .map(|l| l.trim_start_matches('#').trim())
        .filter(|s| !s.is_empty())
        .map(|heading| heading.chars().take(120).collect())
}

pub fn extract_requirements_goal_from_doc(
    format: RequirementsDocFormat,
    raw: &str,
) -> Option<String> {
    match format {
        RequirementsDocFormat::AppSdkJson => extract_requirements_goal_from_json(raw),
        RequirementsDocFormat::MarkdownHeading => extract_requirements_goal_from_markdown(raw),
    }
}

/// Pure display-name normalization for Project Center scopes.
/// Single owner for workspace/project short-name rules; runtime only reads raw names.
pub fn normalize_project_center_short_name(
    raw_proj_name: &str,
    ws_name: &str,
    single_proj_in_ws: bool,
) -> String {
    let trimmed = raw_proj_name.trim();
    let ws_trimmed = ws_name.trim();
    if single_proj_in_ws && !ws_trimmed.is_empty() {
        return ws_trimmed.to_string();
    }
    if trimmed.is_empty() {
        return ws_trimmed.to_string();
    }
    if (trimmed == "新项目"
        || trimmed.contains('…')
        || trimmed.contains('：')
        || trimmed.chars().count() > 24)
        && !ws_trimmed.is_empty()
    {
        return ws_trimmed.to_string();
    }
    trimmed
        .strip_suffix(" 项目")
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(trimmed)
        .to_string()
}

/// Pure Project Center workspace scope resolution from the workspace registry.
pub struct ProjectCenterScope {
    pub project_name: String,
    pub project_cwd: String,
    pub registered_agents: Vec<ha_types::AgentNode>,
    pub global_agent_live_map: HashMap<String, bool>,
    pub project_names_by_id: HashMap<String, String>,
    pub total_managed_projects: usize,
}

/// Resolve the active project's display metadata and agent roster without IO.
pub fn resolve_project_center_scope(
    workspaces: &ha_types::WorkspaceRegistry,
    pid: &str,
) -> ProjectCenterScope {
    let mut found_proj: Option<(String, String, Vec<ha_types::AgentNode>)> = None;
    let mut global_live: HashMap<String, bool> = HashMap::new();
    let mut project_names_by_id: HashMap<String, String> = HashMap::new();
    project_names_by_id.insert("global".to_string(), "全局 (CEO)".to_string());
    for p in &workspaces.global_projects {
        for a in &p.agents {
            global_live.insert(a.key.clone(), a.live);
        }
        if !ha_types::is_global_project(&p.id) && !p.id.trim().is_empty() {
            project_names_by_id.insert(
                p.id.clone(),
                normalize_project_center_short_name(&p.name, "", false),
            );
        }
        if p.id == pid {
            found_proj = Some((p.name.clone(), p.cwd.clone(), p.agents.clone()));
        }
    }
    let mut managed_project_count = 0usize;
    for w in &workspaces.workspaces {
        let single_proj_in_ws = w.projects.len() == 1;
        for p in &w.projects {
            managed_project_count += 1;
            project_names_by_id.insert(
                p.id.clone(),
                normalize_project_center_short_name(&p.name, &w.name, single_proj_in_ws),
            );
        }
        if found_proj.is_none() {
            if let Some(p) = w.projects.iter().find(|p| p.id == pid) {
                let cwd = if p.cwd.trim().is_empty() {
                    w.cwd.clone()
                } else {
                    p.cwd.clone()
                };
                found_proj = Some((p.name.clone(), cwd, p.agents.clone()));
            }
        }
    }
    let total_managed_projects = managed_project_count.max(1);
    let (project_name, project_cwd, registered_agents) = found_proj.unwrap_or_else(|| {
        let fallback_name = if ha_types::is_global_project(pid) {
            "全局 (CEO)".to_string()
        } else {
            pid.to_string()
        };
        (fallback_name, String::new(), Vec::new())
    });
    ProjectCenterScope {
        project_name,
        project_cwd,
        registered_agents,
        global_agent_live_map: global_live,
        project_names_by_id,
        total_managed_projects,
    }
}

/// Pure header fingerprint hash for the Project Center response cache.
pub fn hash_project_center_header(
    h: &mut impl std::hash::Hasher,
    pid: &str,
    is_global_ceo_scope: bool,
    total_managed_projects: usize,
    section_key: &str,
    root_filter: Option<&str>,
    history_limit: Option<usize>,
    history_offset: usize,
    done_limit: Option<usize>,
    done_offset: usize,
    deliverables_limit: Option<usize>,
    agents: &[ha_types::AgentNode],
) {
    use std::hash::Hash;
    pid.hash(h);
    is_global_ceo_scope.hash(h);
    total_managed_projects.hash(h);
    section_key.hash(h);
    root_filter.hash(h);
    history_limit.hash(h);
    history_offset.hash(h);
    done_limit.hash(h);
    done_offset.hash(h);
    deliverables_limit.hash(h);
    for a in agents {
        a.key.hash(h);
        a.live.hash(h);
    }
}

/// Pure per-snapshot fingerprint hash over the matched visible tasks.
pub fn hash_project_center_snapshots(
    h: &mut impl std::hash::Hasher,
    snaps: &[&TaskSnapshot],
    active: &HashSet<String>,
) {
    use std::hash::Hash;
    for snap in snaps {
        snap.task_id.hash(h);
        snap.updated_at.hash(h);
        snap.closed_at.hash(h);
        std::mem::discriminant(&snap.status).hash(h);
        snap.stage.as_ref().map(std::mem::discriminant).hash(h);
        active.contains(&snap.task_id).hash(h);
        snap.turn_count.hash(h);
        snap.delivery_version.hash(h);
        snap.pending_approval
            .as_ref()
            .map(|a| (&a.approval_id, &a.reason, a.requires_human))
            .hash(h);
        snap.pending_ask.as_ref().map(|a| &a.question).hash(h);
        snap.review_receipts.len().hash(h);
        snap.checkpoint
            .as_ref()
            .map(|c| c.checkpoint_id.as_str())
            .hash(h);
        snap.progress_note.hash(h);
        snap.leader_agent_key.hash(h);
        snap.current_owner.hash(h);
        snap.depends_on.hash(h);
    }
}

/// Pure task visibility filter for Project Center read-model assembly.
pub fn project_center_task_visible(snap: &TaskSnapshot) -> bool {
    !snap.archived
        && !snap.is_design_member()
        && !snap.is_memory_background()
        && !snap.is_system_wakeup_or_diagnostic()
}

/// Pure Project Center project-id normalization (empty defaults to global).
pub fn normalize_project_center_pid(project_id: &str) -> String {
    let trimmed = project_id.trim();
    if trimmed.is_empty() {
        ha_types::DEFAULT_GLOBAL_PROJECT_ID.to_string()
    } else {
        trimmed.to_string()
    }
}

/// Pure Project Center root filter normalization.
pub fn normalize_project_center_root_filter(root_task_id: Option<&str>) -> Option<String> {
    root_task_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
}

/// Pure deliverable journal-fallback eligibility predicate.
pub fn project_center_deliverable_journal_fallback_eligible(
    status: TaskStatus,
    delivery_outcome: Option<DeliveryOutcome>,
) -> bool {
    matches!(status, TaskStatus::Succeeded | TaskStatus::ReadyForReview)
        || delivery_outcome == Some(DeliveryOutcome::VerifiedDelivered)
}

/// Pure center-column + awaits-review projection from the S11 board fact.
pub fn project_center_entry_board_state(
    fact: Option<&ha_types::ProjectedTaskBoardFacts>,
) -> (bool, ProjectCenterBoardColumn) {
    let Some(fact) = fact else {
        return (false, ProjectCenterBoardColumn::Pending);
    };
    let column = match fact.center_column {
        ha_types::ProjectedCenterColumnKind::Pending => ProjectCenterBoardColumn::Pending,
        ha_types::ProjectedCenterColumnKind::InProgress => ProjectCenterBoardColumn::InProgress,
        ha_types::ProjectedCenterColumnKind::PendingReview => {
            ProjectCenterBoardColumn::PendingReview
        }
        ha_types::ProjectedCenterColumnKind::Done => ProjectCenterBoardColumn::Done,
    };
    (fact.awaits_review, column)
}

/// Pure root filter / default board-hint root selection over matched tasks.
pub fn pick_project_center_board_hint_root_id(
    matched_snaps: &[&TaskSnapshot],
    root_filter: Option<&str>,
) -> Option<String> {
    if let Some(root) = root_filter {
        return Some(root.to_string());
    }
    let matched_ids: HashSet<&str> = matched_snaps.iter().map(|s| s.task_id.as_str()).collect();
    let mut best: Option<(&TaskSnapshot, bool)> = None;
    for snap in matched_snaps {
        let is_root = snap
            .parent_task_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|p| !matched_ids.contains(p))
            .unwrap_or(true);
        if !is_root {
            continue;
        }
        let active = matches!(
            crate::fsm::task_fsm_op::classify_task_lifecycle_state(snap),
            crate::fsm::task_fsm_op::TaskLifecycleState::Created
                | crate::fsm::task_fsm_op::TaskLifecycleState::Queued
                | crate::fsm::task_fsm_op::TaskLifecycleState::Running
                | crate::fsm::task_fsm_op::TaskLifecycleState::Waiting
                | crate::fsm::task_fsm_op::TaskLifecycleState::Blocked
                | crate::fsm::task_fsm_op::TaskLifecycleState::ReadyForReview
        );
        let replace = match best {
            None => true,
            Some((prev, prev_act)) => {
                (active, snap.updated_at.as_str()) > (prev_act, prev.updated_at.as_str())
            }
        };
        if replace {
            best = Some((snap, active));
        }
    }
    best.map(|(s, _)| s.task_id.clone())
}

/// Pure deliverable source precedence after runtime IO has loaded each candidate.
pub fn select_project_center_deliverable_content(
    from_report: Option<String>,
    from_compressed: Option<String>,
    from_output: Option<String>,
    from_model_text: Option<String>,
) -> Option<String> {
    from_report
        .or(from_compressed)
        .or(from_output)
        .or(from_model_text)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL_TASK_STATUSES: [TaskStatus; 9] = [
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

    #[test]
    fn board_column_table_is_exhaustive_unique_and_responsive_to_rule_mutation() {
        for is_closed in [false, true] {
            for status in ALL_TASK_STATUSES {
                for awaits_review in [false, true] {
                    let col = evaluate_project_center_board_column(ProjectCenterBoardColumnFacts {
                        is_closed,
                        status,
                        awaits_review,
                    })
                    .expect("every combination must match uniquely");
                    if is_closed {
                        assert_eq!(col, ProjectCenterBoardColumn::Done);
                    }
                }
            }
        }
        assert_eq!(
            evaluate_project_center_board_column(ProjectCenterBoardColumnFacts {
                is_closed: false,
                status: TaskStatus::Waiting,
                awaits_review: true,
            })
            .unwrap(),
            ProjectCenterBoardColumn::PendingReview
        );
        assert_eq!(
            evaluate_project_center_board_column(ProjectCenterBoardColumnFacts {
                is_closed: false,
                status: TaskStatus::Waiting,
                awaits_review: false,
            })
            .unwrap(),
            ProjectCenterBoardColumn::Pending
        );

        // Rule-mutation proof: mutating the Running row changes the decision immediately.
        let mut mutated = PROJECT_CENTER_BOARD_COLUMN_TABLE.to_vec();
        for row in &mut mutated {
            if !row.is_closed && row.status == Some(TaskStatus::Running) {
                row.column = ProjectCenterBoardColumn::PendingReview;
            }
        }
        assert_eq!(
            evaluate_project_center_board_column_with_table(
                ProjectCenterBoardColumnFacts {
                    is_closed: false,
                    status: TaskStatus::Running,
                    awaits_review: false,
                },
                &mutated
            )
            .unwrap(),
            ProjectCenterBoardColumn::PendingReview
        );
    }

    #[test]
    fn member_dual_status_tables_are_exhaustive_and_distinguish_healthy_wait_from_running() {
        for has_task in [false, true] {
            for is_closed in [false, true] {
                for status in ALL_TASK_STATUSES {
                    for has_unsatisfied_dependency in [false, true] {
                        for awaits_review in [false, true] {
                            for has_error in [false, true] {
                                let _ = evaluate_member_business_status(MemberBusinessStatusFacts {
                                    has_task,
                                    is_closed,
                                    status,
                                    has_unsatisfied_dependency,
                                    awaits_review,
                                    has_error,
                                })
                                .expect("business status table must be exhaustive and conflict-free");
                            }
                        }
                    }
                }
            }
        }
        for agent_offline in [false, true] {
            for in_active_pool in [false, true] {
                for has_ever_run in [false, true] {
                    let _ = evaluate_member_runtime_status(MemberRuntimeStatusFacts {
                        agent_offline,
                        in_active_pool,
                        has_ever_run,
                    })
                    .expect("runtime status table must be exhaustive and conflict-free");
                }
            }
        }

        // Submitted worker with released runtime is healthy (`submitted` + `released`)
        assert_eq!(
            evaluate_member_business_status(MemberBusinessStatusFacts {
                has_task: true,
                is_closed: false,
                status: TaskStatus::ReadyForReview,
                has_unsatisfied_dependency: false,
                awaits_review: false,
                has_error: false,
            })
            .unwrap(),
            MemberBusinessStatus::Submitted
        );
        assert_eq!(
            evaluate_member_runtime_status(MemberRuntimeStatusFacts {
                agent_offline: false,
                in_active_pool: false,
                has_ever_run: true,
            })
            .unwrap(),
            MemberRuntimeStatus::Released
        );

        // Dependency-waiting worker that hasn't started yet (`waiting_dependency` + `not_started`)
        assert_eq!(
            evaluate_member_business_status(MemberBusinessStatusFacts {
                has_task: true,
                is_closed: false,
                status: TaskStatus::Queued,
                has_unsatisfied_dependency: true,
                awaits_review: false,
                has_error: false,
            })
            .unwrap(),
            MemberBusinessStatus::WaitingDependency
        );
        assert_eq!(
            evaluate_member_runtime_status(MemberRuntimeStatusFacts {
                agent_offline: false,
                in_active_pool: false,
                has_ever_run: false,
            })
            .unwrap(),
            MemberRuntimeStatus::NotStarted
        );
    }

    #[test]
    fn goal_stage_and_needs_attention_tables_are_exhaustive_and_passive() {
        for na in [false, true] {
            for ip in [false, true] {
                for pr in [false, true] {
                    for wt in [false, true] {
                        for dn in [false, true] {
                            let label = evaluate_project_goal_stage(ProjectGoalStageFacts {
                                has_needs_attention: na,
                                has_in_progress: ip,
                                has_pending_review: pr,
                                has_waiting: wt,
                                has_done: dn,
                            })
                            .expect("goal stage table must cover every combination uniquely");
                            assert!(!label.is_empty());
                        }
                    }
                }
            }
        }

        for eligible in [false, true] {
            for internal in [false, true] {
                for human_ap in [false, true] {
                    for feedback in [false, true] {
                        let kind = evaluate_task_needs_attention(TaskNeedsAttentionFacts {
                            is_eligible_wait_state: eligible,
                            is_internal_non_human_role: internal,
                            has_explicit_human_approval: human_ap,
                            is_feedback_ask_user: feedback,
                        })
                        .expect("needs attention table must cover every combination uniquely");
                        if !eligible || internal || !human_ap {
                            assert_eq!(kind, TaskNeedsAttentionKind::None);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn hybrid_board_handoff_table_is_exhaustive_unique_and_enforces_single_track_leader_routing() {
        let roles = [
            HybridHandoffActorRole::Worker,
            HybridHandoffActorRole::Reviewer,
            HybridHandoffActorRole::Other,
        ];
        let verdicts = [
            HybridReviewVerdict::None,
            HybridReviewVerdict::Ok,
            HybridReviewVerdict::Rejected,
        ];

        for actor_role in roles {
            for outcome_succeeded in [false, true] {
                for delivery_outcome_pending_review in [false, true] {
                    for review_verdict in verdicts {
                        for rejection_breaker_tripped in [false, true] {
                            let act = evaluate_hybrid_board_handoff(HybridBoardHandoffFacts {
                                actor_role,
                                outcome_succeeded,
                                delivery_outcome_pending_review,
                                review_verdict,
                                rejection_breaker_tripped,
                            })
                            .expect("hybrid handoff table must be exhaustive and conflict-free");
                            match actor_role {
                                HybridHandoffActorRole::Other => {
                                    assert_eq!(act, HybridBoardHandoffAction::NotApplicable);
                                }
                                HybridHandoffActorRole::Worker
                                | HybridHandoffActorRole::Reviewer => {
                                    assert_eq!(act, HybridBoardHandoffAction::WakeLeader);
                                }
                            }
                        }
                    }
                }
            }
        }

        // Table-mutation proof: mutating the Worker row changes outcome immediately
        let mut mutated = HYBRID_BOARD_HANDOFF_TABLE.to_vec();
        for row in &mut mutated {
            if row.actor_role == HybridHandoffActorRole::Worker {
                row.action = HybridBoardHandoffAction::NotApplicable;
            }
        }
        assert_eq!(
            evaluate_hybrid_board_handoff_with_table(
                HybridBoardHandoffFacts {
                    actor_role: HybridHandoffActorRole::Worker,
                    outcome_succeeded: true,
                    delivery_outcome_pending_review: true,
                    review_verdict: HybridReviewVerdict::None,
                    rejection_breaker_tripped: false,
                },
                &mutated
            )
            .unwrap(),
            HybridBoardHandoffAction::NotApplicable
        );

        // Conflict-rejection proof: duplicate matching rule in table MUST be rejected by find_rule
        let mut conflicting = HYBRID_BOARD_HANDOFF_TABLE.to_vec();
        conflicting.push(HybridBoardHandoffRule {
            actor_role: HybridHandoffActorRole::Worker,
            outcome_succeeded: Some(true),
            delivery_outcome_pending_review: Some(true),
            review_verdict: None,
            rejection_breaker_tripped: None,
            action: HybridBoardHandoffAction::NotApplicable,
        });
        let conflict_err = evaluate_hybrid_board_handoff_with_table(
            HybridBoardHandoffFacts {
                actor_role: HybridHandoffActorRole::Worker,
                outcome_succeeded: true,
                delivery_outcome_pending_review: true,
                review_verdict: HybridReviewVerdict::None,
                rejection_breaker_tripped: false,
            },
            &conflicting,
        )
        .expect_err("conflicting table rules must be rejected by appsdk_table_engine::find_rule");
        assert!(
            conflict_err.contains("conflict"),
            "expected conflict error, got: {conflict_err}"
        );
    }

    #[test]
    fn ui_schema_exports_all_nine_project_center_tabs_and_dual_member_statuses() {
        let schema = export_project_center_ui_schema_json();
        let tabs = schema["projectCenterTabs"].as_array().unwrap();
        assert_eq!(tabs.len(), 9);
        assert_eq!(tabs[0]["id"], "overview");
        assert_eq!(tabs[0]["default"], true);
        assert_eq!(tabs[0]["mobilePrimary"], true);
        assert_eq!(tabs[4]["id"], "design");
        assert_eq!(tabs[4]["mobilePrimary"], false);
        assert_eq!(schema["memberBusinessStatuses"]["waiting_dependency"]["healthy"], true);
        assert_eq!(schema["memberBusinessStatuses"]["waiting_dependency"]["badgeCls"], "pc-biz-waiting");
        assert_eq!(schema["memberBusinessStatuses"]["executing"]["badgeCls"], "pc-biz-executing");
        assert_eq!(schema["memberBusinessStatuses"]["pending_review"]["badgeCls"], "pc-biz-review");
        assert_eq!(schema["memberRuntimeStatuses"]["released"]["healthy"], true);
        assert_eq!(schema["memberRuntimeStatuses"]["released"]["badgeCls"], "pc-rt-released");
        assert_eq!(schema["memberRuntimeStatuses"]["not_started"]["badgeCls"], "pc-rt-not-started");
        assert_eq!(schema["memberRuntimeStatuses"]["offline"]["healthy"], false);
        assert_eq!(schema["memberRuntimeStatuses"]["offline"]["badgeCls"], "pc-rt-offline");
    }

    #[test]
    fn swarm_model_switch_and_board_wake_tables_are_total_and_mutually_exclusive() {
        let all_statuses = [
            TaskStatus::Created,
            TaskStatus::Queued,
            TaskStatus::Running,
            TaskStatus::Waiting,
            TaskStatus::Blocked,
            TaskStatus::ReadyForReview,
            TaskStatus::Succeeded,
            TaskStatus::Failed,
            TaskStatus::Stopped,
        ];
        for status in all_statuses {
            for is_closed in [false, true] {
                for has_target in [false, true] {
                    let res = evaluate_swarm_model_switch(SwarmModelSwitchFacts {
                        status,
                        is_closed,
                        has_target_provider_or_model: has_target,
                    });
                    assert!(
                        res.is_ok(),
                        "model switch table must cover ({status:?}, closed={is_closed}, target={has_target}): {res:?}"
                    );
                }
            }
        }
        assert!(matches!(
            evaluate_swarm_model_switch(SwarmModelSwitchFacts {
                status: TaskStatus::Waiting,
                is_closed: false,
                has_target_provider_or_model: true,
            })
            .unwrap(),
            SwarmModelSwitchAction::Allow
        ));
        assert!(matches!(
            evaluate_swarm_model_switch(SwarmModelSwitchFacts {
                status: TaskStatus::ReadyForReview,
                is_closed: false,
                has_target_provider_or_model: true,
            })
            .unwrap(),
            SwarmModelSwitchAction::Allow
        ));
        assert!(matches!(
            evaluate_swarm_model_switch(SwarmModelSwitchFacts {
                status: TaskStatus::Succeeded,
                is_closed: false,
                has_target_provider_or_model: true,
            })
            .unwrap(),
            SwarmModelSwitchAction::Allow
        ));
        assert!(matches!(
            evaluate_swarm_model_switch(SwarmModelSwitchFacts {
                status: TaskStatus::Running,
                is_closed: false,
                has_target_provider_or_model: true,
            })
            .unwrap(),
            SwarmModelSwitchAction::Deny { .. }
        ));

        for (kind, exp_handler, exp_read_only, exp_label) in [
            (UrgentItemKind::AskUser, UrgentHandlerKind::Human, false, "需要你回复"),
            (UrgentItemKind::Approval, UrgentHandlerKind::Human, false, "待人工审批"),
            (UrgentItemKind::DesignPausedForHuman, UrgentHandlerKind::Human, false, "设计方案待裁决"),
            (UrgentItemKind::DeadUpstream, UrgentHandlerKind::Agent, true, "依赖阻塞"),
            (UrgentItemKind::PendingReview, UrgentHandlerKind::Agent, true, "内部待审"),
            (UrgentItemKind::Failed, UrgentHandlerKind::Agent, true, "异常未闭环"),
        ] {
            let row = evaluate_urgent_action_guidance(kind).expect("urgent guidance must cover kind");
            assert_eq!(row.handler_kind, exp_handler);
            assert_eq!(row.read_only, exp_read_only);
            assert_eq!(row.status_label, exp_label);
            assert!(!row.expected_input.trim().is_empty());
        }

        assert!(is_board_interrupt_kind("question"));
        assert!(is_board_interrupt_kind("blocker"));
        assert!(is_board_interrupt_kind("status"));
        assert!(!is_board_interrupt_kind("note"));
        assert!(!is_board_interrupt_kind("progress"));
        assert!(!is_board_interrupt_kind("brief"));
        assert!(!is_board_interrupt_kind("handoff"));
        assert!(!is_board_interrupt_kind("review_ok"));

        for is_interrupt in [false, true] {
            for self_author in [false, true] {
                for is_closed in [false, true] {
                    for running in [false, true] {
                        for mentioned in [false, true] {
                            for broadcast_all in [false, true] {
                                for wake_any in [false, true] {
                                    let res = evaluate_swarm_board_wake(SwarmBoardWakeFacts {
                                        is_interrupt_kind: is_interrupt,
                                        is_self_author: self_author,
                                        is_closed,
                                        is_actively_running: running,
                                        is_explicitly_mentioned: mentioned,
                                        is_broadcast_all: broadcast_all,
                                        wake_on_any: wake_any,
                                    });
                                    assert!(res.is_ok(), "board wake table must be total: {res:?}");
                                    if !is_interrupt {
                                        assert_eq!(res.unwrap(), SwarmBoardWakeAction::Ignore);
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        assert_eq!(
            evaluate_swarm_board_wake(SwarmBoardWakeFacts {
                is_interrupt_kind: true,
                is_self_author: false,
                is_closed: false,
                is_actively_running: false,
                is_explicitly_mentioned: true,
                is_broadcast_all: false,
                wake_on_any: false,
            })
            .unwrap(),
            SwarmBoardWakeAction::DeliverMentionWake
        );
        assert_eq!(
            evaluate_swarm_board_wake(SwarmBoardWakeFacts {
                is_interrupt_kind: true,
                is_self_author: false,
                is_closed: false,
                is_actively_running: true,
                is_explicitly_mentioned: true,
                is_broadcast_all: false,
                wake_on_any: false,
            })
            .unwrap(),
            SwarmBoardWakeAction::DeferRequeueIfRunning
        );
        assert_eq!(
            evaluate_swarm_board_wake(SwarmBoardWakeFacts {
                is_interrupt_kind: false,
                is_self_author: false,
                is_closed: false,
                is_actively_running: false,
                is_explicitly_mentioned: true,
                is_broadcast_all: true,
                wake_on_any: true,
            })
            .unwrap(),
            SwarmBoardWakeAction::Ignore
        );
    }

    #[test]
    fn semantic_graph_tables_are_exhaustive_exclusive_and_compute_critical_path() {
        for has_dead in [false, true] {
            for has_wait in [false, true] {
                for has_rev in [false, true] {
                    for has_active in [false, true] {
                        for all_ok in [false, true] {
                            let d = evaluate_graph_tree_global_status(GraphTreeGlobalStatusFacts {
                                has_dead_nodes: has_dead,
                                has_waiting_nodes: has_wait,
                                has_review_nodes: has_rev,
                                has_active_nodes: has_active,
                                all_succeeded: all_ok,
                            })
                            .expect("tree global status table must cover all facts");
                            if has_dead {
                                assert_eq!(d.status, GraphTreeGlobalStatus::CriticalBlocked);
                            }
                        }
                    }
                }
            }
        }

        for has_up in [false, true] {
            for has_dead in [false, true] {
                for all_sat in [false, true] {
                    evaluate_graph_local_dep_status(GraphLocalDepStatusFacts {
                        has_upstream: has_up,
                        has_dead_upstream: has_dead,
                        all_satisfied: all_sat,
                    })
                    .expect("local dep status table must be exhaustive");
                }
            }
        }

        for has_links in [false, true] {
            for on_cp in [false, true] {
                for has_dead in [false, true] {
                    for has_wait in [false, true] {
                        for has_dep in [false, true] {
                            evaluate_graph_socket_state(GraphSocketStateFacts {
                                has_links,
                                on_critical_path: on_cp,
                                has_dead_link: has_dead,
                                has_waiting_link: has_wait,
                                has_dependency_link: has_dep,
                            })
                            .expect("socket state table must be exhaustive");
                        }
                    }
                }
            }
        }

        for is_dep in [false, true] {
            for on_cp in [false, true] {
                for dead in [false, true] {
                    for sat in [false, true] {
                        evaluate_graph_edge_visual_kind(GraphEdgeVisualFacts {
                            is_dependency: is_dep,
                            on_critical_path: on_cp,
                            dead_producer: dead,
                            satisfied: sat,
                        })
                        .expect("edge visual kind table must be exhaustive");
                    }
                }
            }
        }

        for role in [
            "explicit",
            "ceo",
            "implicit",
            "worker",
            "reviewer",
            "auditor",
            "patrol",
            "memory",
            "unknown_role",
        ] {
            assert!(!resolve_graph_semantic_role(role).unwrap().is_empty());
        }

        for dead in [false, true] {
            for bs in [
                MemberBusinessStatus::Executing,
                MemberBusinessStatus::WaitingDependency,
                MemberBusinessStatus::Submitted,
                MemberBusinessStatus::PendingReview,
                MemberBusinessStatus::Completed,
                MemberBusinessStatus::Idle,
                MemberBusinessStatus::Failed,
            ] {
                assert!(evaluate_graph_critical_node_weight(dead, bs).is_ok());
            }
        }

        let bug_ids = ["BUG-proj-787818a8-0018".to_string()];
        let sem_out = {
            use pipeline_runtime::ontology::CompositeChip;
            crate::subjects::s11_graph_semantic_plan::s11_graph_semantic_abstraction_plan()
                .run(
                    &crate::subjects::s11_graph_semantic_plan::GraphSemanticAbstractionContext {
                        raw_title: "Ticket [tkt-proj-787818a8-0206] [BUG-proj-787818a8-0018] [P0][State-CAS] 修复状态跃迁静默吞错",
                        bug_ids: &bug_ids,
                        waiting_reason: None,
                        checkpoint_summary: None,
                        directive: "",
                        policy: &crate::subjects::s11_graph_semantic_plan::DEFAULT_GRAPH_SEMANTIC_POLICY_TABLE,
                    },
                    crate::subjects::s11_graph_semantic_plan::GraphSemanticAbstractionRequest { delivery_outcome: None },
                )
                .unwrap()
        };
        let (title, badges) = (sem_out.semantic_title, sem_out.record_badges);
        assert_eq!(title, "修复状态跃迁静默吞错");
        assert_eq!(badges, vec!["BUG-0018", "TKT-0206", "P0"]);

        let cp = compute_graph_critical_path(
            &[
                GraphCriticalNodeInput {
                    task_id: "root".into(),
                    weight: 25,
                    finished: false,
                },
                GraphCriticalNodeInput {
                    task_id: "fast-done".into(),
                    weight: 1,
                    finished: true,
                },
                GraphCriticalNodeInput {
                    task_id: "dead-up".into(),
                    weight: 60,
                    finished: true,
                },
                GraphCriticalNodeInput {
                    task_id: "blocked-down".into(),
                    weight: 100,
                    finished: false,
                },
            ],
            &[
                GraphCriticalEdgeInput {
                    from: "root".into(),
                    to: "fast-done".into(),
                    is_dependency: false,
                },
                GraphCriticalEdgeInput {
                    from: "root".into(),
                    to: "dead-up".into(),
                    is_dependency: false,
                },
                GraphCriticalEdgeInput {
                    from: "dead-up".into(),
                    to: "blocked-down".into(),
                    is_dependency: true,
                },
            ],
        );
        assert_eq!(cp.node_ids, vec!["root", "dead-up", "blocked-down"]);
        assert_eq!(cp.edge_keys, vec!["root->dead-up", "dead-up->blocked-down"]);
        assert_eq!(cp.bottleneck_task_id.as_deref(), Some("blocked-down"));

        // Cycle safety: self-loops or cycles never panic or loop infinitely.
        let cyclic = compute_graph_critical_path(
            &[
                GraphCriticalNodeInput { task_id: "a".into(), weight: 25, finished: false },
                GraphCriticalNodeInput { task_id: "b".into(), weight: 40, finished: false },
            ],
            &[
                GraphCriticalEdgeInput { from: "a".into(), to: "b".into(), is_dependency: true },
                GraphCriticalEdgeInput { from: "b".into(), to: "a".into(), is_dependency: true },
            ],
        );
        assert!(!cyclic.node_ids.is_empty());

        assert_eq!(
            format_dead_upstream_cleanup_event_id("audit-12345678"),
            "dead-upstream-cleanup:audit-12345678"
        );
        for rule in DEAD_UPSTREAM_AUDIT_PHASE_TABLE {
            assert!(!rule.condition.is_empty());
            assert!(!rule.action.is_empty());
            assert!(!rule.rationale.is_empty());
        }
        for rule in DEAD_UPSTREAM_CLEANUP_HANDOFF_TABLE {
            assert!(!rule.condition.is_empty());
            assert!(!rule.rationale.is_empty());
        }

        for has_audit in [false, true] {
            for audit_live in [false, true] {
                for audit_running in [false, true] {
                    for audit_succeeded in [false, true] {
                        for cleanup_live in [false, true] {
                            for cleanup_succeeded in [false, true] {
                                for cleanup_failed in [false, true] {
                                    let dec = evaluate_dead_upstream_audit_phase(
                                        DeadUpstreamAuditPhaseFacts {
                                            has_audit,
                                            audit_live,
                                            audit_running,
                                            audit_succeeded,
                                            cleanup_live,
                                            cleanup_succeeded,
                                            cleanup_failed,
                                        },
                                    )
                                    .expect("DEAD_UPSTREAM_AUDIT_PHASE_TABLE must be total and unique");
                                    assert!(!dec.label.is_empty());
                                    assert!(!dec.badge_cls.is_empty());
                                    assert!(!dec.cta_label.is_empty());
                                    assert!(!dec.phase.as_str().is_empty());
                                    assert!(
                                        matches!(dec.step1_cls, "" | "is-active" | "is-done" | "is-failed")
                                            && matches!(dec.step2_cls, "" | "is-active" | "is-done" | "is-failed")
                                    );
                                }
                            }
                        }
                    }
                }
            }
        }

        for audit_succeeded in [false, true] {
            for is_dead_upstream_audit_purpose in [false, true] {
                for already_handed_off in [false, true] {
                    for is_global_project in [false, true] {
                        let _ = evaluate_dead_upstream_cleanup_handoff(
                            DeadUpstreamCleanupHandoffFacts {
                                audit_succeeded,
                                is_dead_upstream_audit_purpose,
                                already_handed_off,
                                is_global_project,
                            },
                        )
                        .expect("DEAD_UPSTREAM_CLEANUP_HANDOFF_TABLE must be total and unique");
                    }
                }
            }
        }

        for needs_attention in [false, true] {
            for dead_upstream_blocked in [false, true] {
                for is_pending_review in [false, true] {
                    for is_failed_unclosed in [false, true] {
                        for is_completed in [false, true] {
                            let tier = evaluate_overview_priority_tier(OverviewPriorityTierFacts {
                                needs_attention,
                                dead_upstream_blocked,
                                is_pending_review,
                                is_failed_unclosed,
                                is_completed,
                            })
                            .expect("OVERVIEW_PRIORITY_TIER_TABLE must be total and unique");
                            assert!(!tier.as_str().is_empty());
                            if needs_attention
                                || dead_upstream_blocked
                                || is_pending_review
                                || is_failed_unclosed
                            {
                                assert_eq!(tier, OverviewPriorityTier::Urgent);
                            } else if is_completed {
                                assert_eq!(tier, OverviewPriorityTier::Completed);
                            } else {
                                assert_eq!(tier, OverviewPriorityTier::Running);
                            }
                        }
                    }
                }
            }
        }

        for archived in [false, true] {
            for is_closed in [false, true] {
                for is_terminal in [false, true] {
                    for is_upstream_dep_failure in [false, true] {
                        for ancestor_closed_or_terminal in [false, true] {
                            let awaits = evaluate_downstream_awaits_upstream(
                                DownstreamAwaitsUpstreamFacts {
                                    archived,
                                    is_closed,
                                    is_terminal,
                                    is_upstream_dep_failure,
                                    ancestor_closed_or_terminal,
                                },
                            )
                            .expect("DOWNSTREAM_AWAITS_UPSTREAM_TABLE must be total and unique");
                            if archived || is_closed {
                                assert!(!awaits);
                            } else if !is_terminal {
                                assert!(awaits);
                            } else {
                                assert_eq!(
                                    awaits,
                                    is_upstream_dep_failure && !ancestor_closed_or_terminal
                                );
                            }
                        }
                    }
                }
            }
        }

        let make_snap = |tid: &str, status: TaskStatus, stage: Option<TaskStage>| -> TaskSnapshot {
            serde_json::from_value(json!({
                "taskId": tid,
                "title": tid,
                "directive": "test",
                "status": status,
                "stage": stage,
                "ownerEpoch": 1,
                "turnCount": 0,
                "createdAt": "2026-12-16T00:00:00Z",
                "updatedAt": "2026-12-16T00:00:00Z",
            }))
            .unwrap()
        };
        let mut upstream_dead = make_snap("up-dead", TaskStatus::Stopped, Some(TaskStage::Closed));
        upstream_dead.delivery_outcome = Some(DeliveryOutcome::Rejected);

        let mut failed_child = make_snap("down-fail", TaskStatus::Failed, None);
        failed_child.depends_on = vec!["up-dead".into()];
        failed_child.error = Some(ha_types::TaskErrorInfo {
            code: "upstream_dependency_failed".into(),
            message: "upstream failed".into(),
            retryable: false,
        });

        // Closed ancestor -> failed child is settled history (dead_producer = false)
        let closed_parent = make_snap("p-closed", TaskStatus::Succeeded, Some(TaskStage::Closed));
        failed_child.parent_task_id = Some("p-closed".into());
        let closed_tree = HashMap::from([
            ("up-dead".into(), upstream_dead.clone()),
            ("p-closed".into(), closed_parent),
            ("down-fail".into(), failed_child.clone()),
        ]);
        let eval_closed =
            evaluate_task_upstream_deps_shared(&failed_child, &closed_tree, false, false);
        assert!(
            !eval_closed.dead_producer,
            "failed child under closed parent must not stay a live deadProducer"
        );

        // IdleYielded ancestor (status=Succeeded, stage=None, deliveryOutcome=handed_off) is NOT terminated!
        let mut yielded_parent = make_snap("p-yielded", TaskStatus::Succeeded, None);
        yielded_parent.delivery_outcome = Some(DeliveryOutcome::HandedOff);
        failed_child.parent_task_id = Some("p-yielded".into());
        let yielded_tree = HashMap::from([
            ("up-dead".into(), upstream_dead),
            ("p-yielded".into(), yielded_parent),
            ("down-fail".into(), failed_child.clone()),
        ]);
        let eval_yielded =
            evaluate_task_upstream_deps_shared(&failed_child, &yielded_tree, false, false);
        assert!(
            eval_yielded.dead_producer,
            "IdleYielded leader must NOT suppress unclosed failed child deadProducer alert"
        );
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FailedTaskOverviewVisibility {
    Hide,
    HideSuperseded,
    ShowWithLiveHandling,
    ShowNeedsInternalRecovery,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FailedTaskOverviewVisibilityFacts {
    pub is_failed_or_stopped_unclosed: bool,
    pub has_dead_ancestor: bool,
    pub superseded_by_newer_sibling: bool,
    pub parent_is_actively_handling: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct FailedTaskOverviewVisibilityRule {
    pub is_failed_or_stopped_unclosed: Option<bool>,
    pub has_dead_ancestor: Option<bool>,
    pub superseded_by_newer_sibling: Option<bool>,
    pub parent_is_actively_handling: Option<bool>,
    pub visibility: FailedTaskOverviewVisibility,
}

/// @table:decisions object=FailedTaskOverviewVisibility module=project_center_op
/// Retires superseded failed attempts once a newer sibling (same parent & role) is active or
/// succeeded, preventing repeated historical retries from lingering in Overview's urgent list.
pub const FAILED_TASK_OVERVIEW_VISIBILITY_TABLE: &[FailedTaskOverviewVisibilityRule] = &[
    FailedTaskOverviewVisibilityRule {
        is_failed_or_stopped_unclosed: Some(false),
        has_dead_ancestor: None,
        superseded_by_newer_sibling: None,
        parent_is_actively_handling: None,
        visibility: FailedTaskOverviewVisibility::Hide,
    },
    FailedTaskOverviewVisibilityRule {
        is_failed_or_stopped_unclosed: Some(true),
        has_dead_ancestor: Some(true),
        superseded_by_newer_sibling: None,
        parent_is_actively_handling: None,
        visibility: FailedTaskOverviewVisibility::Hide,
    },
    FailedTaskOverviewVisibilityRule {
        is_failed_or_stopped_unclosed: Some(true),
        has_dead_ancestor: Some(false),
        superseded_by_newer_sibling: Some(true),
        parent_is_actively_handling: None,
        visibility: FailedTaskOverviewVisibility::HideSuperseded,
    },
    FailedTaskOverviewVisibilityRule {
        is_failed_or_stopped_unclosed: Some(true),
        has_dead_ancestor: Some(false),
        superseded_by_newer_sibling: Some(false),
        parent_is_actively_handling: Some(true),
        visibility: FailedTaskOverviewVisibility::ShowWithLiveHandling,
    },
    FailedTaskOverviewVisibilityRule {
        is_failed_or_stopped_unclosed: Some(true),
        has_dead_ancestor: Some(false),
        superseded_by_newer_sibling: Some(false),
        parent_is_actively_handling: Some(false),
        visibility: FailedTaskOverviewVisibility::ShowNeedsInternalRecovery,
    },
];

pub fn evaluate_failed_task_overview_visibility(
    facts: FailedTaskOverviewVisibilityFacts,
) -> Result<FailedTaskOverviewVisibility, String> {
    let m = |opt: Option<bool>, actual: bool| opt.is_none_or(|v| v == actual);
    appsdk_table_engine::find_rule(FAILED_TASK_OVERVIEW_VISIBILITY_TABLE, |r| {
        m(
            r.is_failed_or_stopped_unclosed,
            facts.is_failed_or_stopped_unclosed,
        ) && m(r.has_dead_ancestor, facts.has_dead_ancestor)
            && m(
                r.superseded_by_newer_sibling,
                facts.superseded_by_newer_sibling,
            )
            && m(
                r.parent_is_actively_handling,
                facts.parent_is_actively_handling,
            )
    })
    .map_err(|code| format!("FAILED_TASK_OVERVIEW_VISIBILITY_TABLE conflict: {code}"))?
    .map(|r| r.visibility)
    .ok_or_else(|| "FAILED_TASK_OVERVIEW_VISIBILITY_TABLE non-exhaustive".to_string())
}

#[cfg(test)]
mod failed_task_overview_visibility_tests {
    use super::*;

    #[test]
    fn failed_task_overview_visibility_retires_superseded_and_classifies_live_handling() {
        assert_eq!(
            evaluate_failed_task_overview_visibility(FailedTaskOverviewVisibilityFacts {
                is_failed_or_stopped_unclosed: false,
                has_dead_ancestor: false,
                superseded_by_newer_sibling: false,
                parent_is_actively_handling: true,
            })
            .unwrap(),
            FailedTaskOverviewVisibility::Hide
        );
        assert_eq!(
            evaluate_failed_task_overview_visibility(FailedTaskOverviewVisibilityFacts {
                is_failed_or_stopped_unclosed: true,
                has_dead_ancestor: true,
                superseded_by_newer_sibling: false,
                parent_is_actively_handling: true,
            })
            .unwrap(),
            FailedTaskOverviewVisibility::Hide
        );
        assert_eq!(
            evaluate_failed_task_overview_visibility(FailedTaskOverviewVisibilityFacts {
                is_failed_or_stopped_unclosed: true,
                has_dead_ancestor: false,
                superseded_by_newer_sibling: true,
                parent_is_actively_handling: true,
            })
            .unwrap(),
            FailedTaskOverviewVisibility::HideSuperseded
        );
        assert_eq!(
            evaluate_failed_task_overview_visibility(FailedTaskOverviewVisibilityFacts {
                is_failed_or_stopped_unclosed: true,
                has_dead_ancestor: false,
                superseded_by_newer_sibling: false,
                parent_is_actively_handling: true,
            })
            .unwrap(),
            FailedTaskOverviewVisibility::ShowWithLiveHandling
        );
        assert_eq!(
            evaluate_failed_task_overview_visibility(FailedTaskOverviewVisibilityFacts {
                is_failed_or_stopped_unclosed: true,
                has_dead_ancestor: false,
                superseded_by_newer_sibling: false,
                parent_is_actively_handling: false,
            })
            .unwrap(),
            FailedTaskOverviewVisibility::ShowNeedsInternalRecovery
        );
    }
}

#[cfg(test)]
mod wave3_cartesian_uniqueness_tests {
    use super::*;

    #[test]
    fn failed_task_overview_visibility_table_is_complete_and_disjoint_over_all_16_states() {
        for a in [false, true] {
            for b in [false, true] {
                for c in [false, true] {
                    for d in [false, true] {
                        let res = evaluate_failed_task_overview_visibility(
                            FailedTaskOverviewVisibilityFacts {
                                is_failed_or_stopped_unclosed: a,
                                has_dead_ancestor: b,
                                superseded_by_newer_sibling: c,
                                parent_is_actively_handling: d,
                            },
                        );
                        assert!(res.is_ok(), "failed for ({a},{b},{c},{d}): {res:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn requirements_goal_probing_tables_respect_priority_order() {
        assert_eq!(requirements_doc_candidate_count(), 3);
        assert_eq!(
            requirements_doc_candidate(1).map(|r| r.rel_path),
            Some(".appsdk/requirements.json")
        );
        assert_eq!(
            requirements_doc_candidate(2).map(|r| r.rel_path),
            Some("docs/requirements.md")
        );
        assert_eq!(
            requirements_doc_candidate(3).map(|r| r.rel_path),
            Some("REQUIREMENTS.md")
        );

        let j1 = r#"{"title":"Top Title","goal":"Fallback Goal","project_id":"p1"}"#;
        assert_eq!(
            extract_requirements_goal_from_json(j1).as_deref(),
            Some("Top Title")
        );

        let j2 = r#"{"requirements":[{"summary":"Req Summary"}],"project_id":"p1"}"#;
        assert_eq!(
            extract_requirements_goal_from_json(j2).as_deref(),
            Some("Req Summary")
        );

        let j3 = r#"{"changes":[{"result":{"status":"active","text":"First line\nSecond line"}}],"project_id":"p1"}"#;
        assert_eq!(
            extract_requirements_goal_from_json(j3).as_deref(),
            Some("First line")
        );

        let j4 = r#"{"projectId":"proj-camel"}"#;
        assert_eq!(
            extract_requirements_goal_from_json(j4).as_deref(),
            Some("proj-camel")
        );

        assert_eq!(
            extract_requirements_goal_from_markdown("\n# Main Goal\nDetails").as_deref(),
            Some("Main Goal")
        );
    }
}
