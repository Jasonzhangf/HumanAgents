//! Pure table-driven Project Center projection & Hybrid Swarm Board peer handoff operators.
//!
//! Every discrete classification and peer-handoff decision in this module is declared as a
//! mutually-exclusive static table evaluated strictly through `appsdk_table_engine::find_rule`.
//! Zero filesystem or network IO; zero local fallback matchers.

use ha_types::{DeliveryOutcome, SubagentRole, TaskSnapshot, TaskStage, TaskStatus};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

fn opt_eq<T: Copy + Eq>(rule: Option<T>, actual: T) -> bool {
    rule.map_or(true, |expected| expected == actual)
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
pub enum PeerBindingCardinality {
    Zero,
    Unique,
    Ambiguous,
}

impl PeerBindingCardinality {
    pub fn from_count(count: usize) -> Self {
        match count {
            0 => Self::Zero,
            1 => Self::Unique,
            _ => Self::Ambiguous,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HybridBoardHandoffAction {
    WakeReviewerPeer,
    WakeWorkerPeerForRework,
    WakeLeader,
}

impl HybridBoardHandoffAction {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::WakeReviewerPeer => "wake_reviewer",
            Self::WakeWorkerPeerForRework => "wake_worker",
            Self::WakeLeader => "wake_leader",
        }
    }

    pub fn wakes_leader(self) -> bool {
        matches!(self, Self::WakeLeader)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HybridBoardHandoffFacts {
    pub actor_role: HybridHandoffActorRole,
    pub outcome_succeeded: bool,
    pub delivery_outcome_pending_review: bool,
    pub review_verdict: HybridReviewVerdict,
    pub peer_reviewer_cardinality: PeerBindingCardinality,
    pub peer_worker_cardinality: PeerBindingCardinality,
    pub rejection_breaker_tripped: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HybridBoardHandoffRule {
    pub actor_role: HybridHandoffActorRole,
    pub outcome_succeeded: Option<bool>,
    pub delivery_outcome_pending_review: Option<bool>,
    pub review_verdict: Option<HybridReviewVerdict>,
    pub peer_reviewer_cardinality: Option<PeerBindingCardinality>,
    pub peer_worker_cardinality: Option<PeerBindingCardinality>,
    pub rejection_breaker_tripped: Option<bool>,
    pub action: HybridBoardHandoffAction,
}

// Mutually-exclusive partition evaluated via appsdk_table_engine::find_rule (Mode::Unique).
// Direct peer handoffs:
//   - Worker (`executed_pending_review`) + Unique explicit-dependsOn Reviewer peer -> WakeReviewerPeer (does NOT wake Leader)
//   - Reviewer (`verdict="rejected"`) under 2-round breaker + Unique explicit-dependsOn Worker peer -> WakeWorkerPeerForRework (does NOT wake Leader)
//   - Zero or Ambiguous peer cardinality, Reviewer (`verdict="ok"`), 2-round breaker tripped, or failed/stopped -> WakeLeader (never guesses a peer)
// @table:decisions object=HybridBoardHandoff module=project_center_op
pub const HYBRID_BOARD_HANDOFF_TABLE: &[HybridBoardHandoffRule] = &[
    HybridBoardHandoffRule {
        actor_role: HybridHandoffActorRole::Other,
        outcome_succeeded: None,
        delivery_outcome_pending_review: None,
        review_verdict: None,
        peer_reviewer_cardinality: None,
        peer_worker_cardinality: None,
        rejection_breaker_tripped: None,
        action: HybridBoardHandoffAction::WakeLeader,
    },
    HybridBoardHandoffRule {
        actor_role: HybridHandoffActorRole::Worker,
        outcome_succeeded: Some(false),
        delivery_outcome_pending_review: None,
        review_verdict: None,
        peer_reviewer_cardinality: None,
        peer_worker_cardinality: None,
        rejection_breaker_tripped: None,
        action: HybridBoardHandoffAction::WakeLeader,
    },
    HybridBoardHandoffRule {
        actor_role: HybridHandoffActorRole::Worker,
        outcome_succeeded: Some(true),
        delivery_outcome_pending_review: Some(false),
        review_verdict: None,
        peer_reviewer_cardinality: None,
        peer_worker_cardinality: None,
        rejection_breaker_tripped: None,
        action: HybridBoardHandoffAction::WakeLeader,
    },
    HybridBoardHandoffRule {
        actor_role: HybridHandoffActorRole::Worker,
        outcome_succeeded: Some(true),
        delivery_outcome_pending_review: Some(true),
        review_verdict: None,
        peer_reviewer_cardinality: Some(PeerBindingCardinality::Zero),
        peer_worker_cardinality: None,
        rejection_breaker_tripped: None,
        action: HybridBoardHandoffAction::WakeLeader,
    },
    HybridBoardHandoffRule {
        actor_role: HybridHandoffActorRole::Worker,
        outcome_succeeded: Some(true),
        delivery_outcome_pending_review: Some(true),
        review_verdict: None,
        peer_reviewer_cardinality: Some(PeerBindingCardinality::Ambiguous),
        peer_worker_cardinality: None,
        rejection_breaker_tripped: None,
        action: HybridBoardHandoffAction::WakeLeader,
    },
    HybridBoardHandoffRule {
        actor_role: HybridHandoffActorRole::Worker,
        outcome_succeeded: Some(true),
        delivery_outcome_pending_review: Some(true),
        review_verdict: None,
        peer_reviewer_cardinality: Some(PeerBindingCardinality::Unique),
        peer_worker_cardinality: None,
        rejection_breaker_tripped: None,
        action: HybridBoardHandoffAction::WakeReviewerPeer,
    },
    HybridBoardHandoffRule {
        actor_role: HybridHandoffActorRole::Reviewer,
        outcome_succeeded: Some(false),
        delivery_outcome_pending_review: None,
        review_verdict: None,
        peer_reviewer_cardinality: None,
        peer_worker_cardinality: None,
        rejection_breaker_tripped: None,
        action: HybridBoardHandoffAction::WakeLeader,
    },
    HybridBoardHandoffRule {
        actor_role: HybridHandoffActorRole::Reviewer,
        outcome_succeeded: Some(true),
        delivery_outcome_pending_review: None,
        review_verdict: Some(HybridReviewVerdict::None),
        peer_reviewer_cardinality: None,
        peer_worker_cardinality: None,
        rejection_breaker_tripped: None,
        action: HybridBoardHandoffAction::WakeLeader,
    },
    HybridBoardHandoffRule {
        actor_role: HybridHandoffActorRole::Reviewer,
        outcome_succeeded: Some(true),
        delivery_outcome_pending_review: None,
        review_verdict: Some(HybridReviewVerdict::Ok),
        peer_reviewer_cardinality: None,
        peer_worker_cardinality: None,
        rejection_breaker_tripped: None,
        action: HybridBoardHandoffAction::WakeLeader,
    },
    HybridBoardHandoffRule {
        actor_role: HybridHandoffActorRole::Reviewer,
        outcome_succeeded: Some(true),
        delivery_outcome_pending_review: None,
        review_verdict: Some(HybridReviewVerdict::Rejected),
        peer_reviewer_cardinality: None,
        peer_worker_cardinality: None,
        rejection_breaker_tripped: Some(true),
        action: HybridBoardHandoffAction::WakeLeader,
    },
    HybridBoardHandoffRule {
        actor_role: HybridHandoffActorRole::Reviewer,
        outcome_succeeded: Some(true),
        delivery_outcome_pending_review: None,
        review_verdict: Some(HybridReviewVerdict::Rejected),
        peer_reviewer_cardinality: None,
        peer_worker_cardinality: Some(PeerBindingCardinality::Zero),
        rejection_breaker_tripped: Some(false),
        action: HybridBoardHandoffAction::WakeLeader,
    },
    HybridBoardHandoffRule {
        actor_role: HybridHandoffActorRole::Reviewer,
        outcome_succeeded: Some(true),
        delivery_outcome_pending_review: None,
        review_verdict: Some(HybridReviewVerdict::Rejected),
        peer_reviewer_cardinality: None,
        peer_worker_cardinality: Some(PeerBindingCardinality::Ambiguous),
        rejection_breaker_tripped: Some(false),
        action: HybridBoardHandoffAction::WakeLeader,
    },
    HybridBoardHandoffRule {
        actor_role: HybridHandoffActorRole::Reviewer,
        outcome_succeeded: Some(true),
        delivery_outcome_pending_review: None,
        review_verdict: Some(HybridReviewVerdict::Rejected),
        peer_reviewer_cardinality: None,
        peer_worker_cardinality: Some(PeerBindingCardinality::Unique),
        rejection_breaker_tripped: Some(false),
        action: HybridBoardHandoffAction::WakeWorkerPeerForRework,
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
            && opt_eq(
                r.peer_reviewer_cardinality,
                facts.peer_reviewer_cardinality,
            )
            && opt_eq(r.peer_worker_cardinality, facts.peer_worker_cardinality)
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
        action: SwarmModelSwitchAction::Deny {
            reason: "待审查交付任务不允许在当前轮次直接改切模型",
        },
    },
    SwarmModelSwitchRule {
        status: Some(TaskStatus::Succeeded),
        is_closed: Some(false),
        has_target_provider_or_model: Some(true),
        action: SwarmModelSwitchAction::Deny {
            reason: "已成功完成的任务不允许切换模型，请先重开",
        },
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SwarmBoardWakeFacts {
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
        is_self_author: Some(true),
        is_closed: None,
        is_actively_running: None,
        is_explicitly_mentioned: None,
        is_broadcast_all: None,
        wake_on_any: None,
        action: SwarmBoardWakeAction::Ignore,
    },
    SwarmBoardWakeRule {
        is_self_author: Some(false),
        is_closed: Some(true),
        is_actively_running: None,
        is_explicitly_mentioned: None,
        is_broadcast_all: None,
        wake_on_any: None,
        action: SwarmBoardWakeAction::Ignore,
    },
    SwarmBoardWakeRule {
        is_self_author: Some(false),
        is_closed: Some(false),
        is_actively_running: None,
        is_explicitly_mentioned: Some(false),
        is_broadcast_all: Some(false),
        wake_on_any: Some(false),
        action: SwarmBoardWakeAction::Ignore,
    },
    SwarmBoardWakeRule {
        is_self_author: Some(false),
        is_closed: Some(false),
        is_actively_running: Some(true),
        is_explicitly_mentioned: Some(true),
        is_broadcast_all: None,
        wake_on_any: None,
        action: SwarmBoardWakeAction::DeferRequeueIfRunning,
    },
    SwarmBoardWakeRule {
        is_self_author: Some(false),
        is_closed: Some(false),
        is_actively_running: Some(true),
        is_explicitly_mentioned: Some(false),
        is_broadcast_all: Some(true),
        wake_on_any: None,
        action: SwarmBoardWakeAction::DeferRequeueIfRunning,
    },
    SwarmBoardWakeRule {
        is_self_author: Some(false),
        is_closed: Some(false),
        is_actively_running: Some(true),
        is_explicitly_mentioned: Some(false),
        is_broadcast_all: Some(false),
        wake_on_any: Some(true),
        action: SwarmBoardWakeAction::DeferRequeueIfRunning,
    },
    SwarmBoardWakeRule {
        is_self_author: Some(false),
        is_closed: Some(false),
        is_actively_running: Some(false),
        is_explicitly_mentioned: Some(true),
        is_broadcast_all: None,
        wake_on_any: None,
        action: SwarmBoardWakeAction::DeliverMentionWake,
    },
    SwarmBoardWakeRule {
        is_self_author: Some(false),
        is_closed: Some(false),
        is_actively_running: Some(false),
        is_explicitly_mentioned: Some(false),
        is_broadcast_all: Some(true),
        wake_on_any: None,
        action: SwarmBoardWakeAction::DeliverAnyWake,
    },
    SwarmBoardWakeRule {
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
        opt_eq(r.is_self_author, facts.is_self_author)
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
    fn hybrid_board_handoff_table_is_exhaustive_unique_and_enforces_peer_routing() {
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
        let cardinalities = [
            PeerBindingCardinality::Zero,
            PeerBindingCardinality::Unique,
            PeerBindingCardinality::Ambiguous,
        ];
        assert_eq!(PeerBindingCardinality::from_count(0), PeerBindingCardinality::Zero);
        assert_eq!(PeerBindingCardinality::from_count(1), PeerBindingCardinality::Unique);
        assert_eq!(PeerBindingCardinality::from_count(2), PeerBindingCardinality::Ambiguous);

        for actor_role in roles {
            for outcome_succeeded in [false, true] {
                for delivery_outcome_pending_review in [false, true] {
                    for review_verdict in verdicts {
                        for peer_reviewer_cardinality in cardinalities {
                            for peer_worker_cardinality in cardinalities {
                                for rejection_breaker_tripped in [false, true] {
                                    let _ = evaluate_hybrid_board_handoff(
                                        HybridBoardHandoffFacts {
                                            actor_role,
                                            outcome_succeeded,
                                            delivery_outcome_pending_review,
                                            review_verdict,
                                            peer_reviewer_cardinality,
                                            peer_worker_cardinality,
                                            rejection_breaker_tripped,
                                        },
                                    )
                                    .expect("hybrid handoff table must be exhaustive and conflict-free");
                                }
                            }
                        }
                    }
                }
            }
        }

        // 1. Worker submits executed_pending_review with Unique bound Reviewer -> wakes Reviewer directly
        assert_eq!(
            evaluate_hybrid_board_handoff(HybridBoardHandoffFacts {
                actor_role: HybridHandoffActorRole::Worker,
                outcome_succeeded: true,
                delivery_outcome_pending_review: true,
                review_verdict: HybridReviewVerdict::None,
                peer_reviewer_cardinality: PeerBindingCardinality::Unique,
                peer_worker_cardinality: PeerBindingCardinality::Zero,
                rejection_breaker_tripped: false,
            })
            .unwrap(),
            HybridBoardHandoffAction::WakeReviewerPeer
        );

        // 2. Zero or Ambiguous Reviewer cardinality escalates to Leader (never guesses a peer)
        for card in [PeerBindingCardinality::Zero, PeerBindingCardinality::Ambiguous] {
            assert_eq!(
                evaluate_hybrid_board_handoff(HybridBoardHandoffFacts {
                    actor_role: HybridHandoffActorRole::Worker,
                    outcome_succeeded: true,
                    delivery_outcome_pending_review: true,
                    review_verdict: HybridReviewVerdict::None,
                    peer_reviewer_cardinality: card,
                    peer_worker_cardinality: PeerBindingCardinality::Zero,
                    rejection_breaker_tripped: false,
                })
                .unwrap(),
                HybridBoardHandoffAction::WakeLeader
            );
        }

        // 3. Reviewer returns verdict=rejected under 2-round breaker with Unique bound Worker -> wakes Worker directly
        assert_eq!(
            evaluate_hybrid_board_handoff(HybridBoardHandoffFacts {
                actor_role: HybridHandoffActorRole::Reviewer,
                outcome_succeeded: true,
                delivery_outcome_pending_review: false,
                review_verdict: HybridReviewVerdict::Rejected,
                peer_reviewer_cardinality: PeerBindingCardinality::Zero,
                peer_worker_cardinality: PeerBindingCardinality::Unique,
                rejection_breaker_tripped: false,
            })
            .unwrap(),
            HybridBoardHandoffAction::WakeWorkerPeerForRework
        );

        // 4. Zero or Ambiguous Worker cardinality escalates to Leader (never guesses a peer)
        for card in [PeerBindingCardinality::Zero, PeerBindingCardinality::Ambiguous] {
            assert_eq!(
                evaluate_hybrid_board_handoff(HybridBoardHandoffFacts {
                    actor_role: HybridHandoffActorRole::Reviewer,
                    outcome_succeeded: true,
                    delivery_outcome_pending_review: false,
                    review_verdict: HybridReviewVerdict::Rejected,
                    peer_reviewer_cardinality: PeerBindingCardinality::Zero,
                    peer_worker_cardinality: card,
                    rejection_breaker_tripped: false,
                })
                .unwrap(),
                HybridBoardHandoffAction::WakeLeader
            );
        }

        // 5. Reviewer returns verdict=rejected when 2-round breaker trips -> wakes Leader
        assert_eq!(
            evaluate_hybrid_board_handoff(HybridBoardHandoffFacts {
                actor_role: HybridHandoffActorRole::Reviewer,
                outcome_succeeded: true,
                delivery_outcome_pending_review: false,
                review_verdict: HybridReviewVerdict::Rejected,
                peer_reviewer_cardinality: PeerBindingCardinality::Zero,
                peer_worker_cardinality: PeerBindingCardinality::Unique,
                rejection_breaker_tripped: true,
            })
            .unwrap(),
            HybridBoardHandoffAction::WakeLeader
        );

        // 6. Reviewer returns verdict=ok -> wakes Leader
        assert_eq!(
            evaluate_hybrid_board_handoff(HybridBoardHandoffFacts {
                actor_role: HybridHandoffActorRole::Reviewer,
                outcome_succeeded: true,
                delivery_outcome_pending_review: false,
                review_verdict: HybridReviewVerdict::Ok,
                peer_reviewer_cardinality: PeerBindingCardinality::Zero,
                peer_worker_cardinality: PeerBindingCardinality::Unique,
                rejection_breaker_tripped: false,
            })
            .unwrap(),
            HybridBoardHandoffAction::WakeLeader
        );

        // 7. Table-mutation proof: mutating the Worker->Reviewer rule changes outcome immediately
        let mut mutated = HYBRID_BOARD_HANDOFF_TABLE.to_vec();
        for row in &mut mutated {
            if row.actor_role == HybridHandoffActorRole::Worker
                && row.peer_reviewer_cardinality == Some(PeerBindingCardinality::Unique)
            {
                row.action = HybridBoardHandoffAction::WakeLeader;
            }
        }
        assert_eq!(
            evaluate_hybrid_board_handoff_with_table(
                HybridBoardHandoffFacts {
                    actor_role: HybridHandoffActorRole::Worker,
                    outcome_succeeded: true,
                    delivery_outcome_pending_review: true,
                    review_verdict: HybridReviewVerdict::None,
                    peer_reviewer_cardinality: PeerBindingCardinality::Unique,
                    peer_worker_cardinality: PeerBindingCardinality::Zero,
                    rejection_breaker_tripped: false,
                },
                &mutated
            )
            .unwrap(),
            HybridBoardHandoffAction::WakeLeader
        );

        // 8. Conflict-rejection proof: duplicate matching rule in table MUST be rejected by find_rule
        let mut conflicting = HYBRID_BOARD_HANDOFF_TABLE.to_vec();
        conflicting.push(HybridBoardHandoffRule {
            actor_role: HybridHandoffActorRole::Worker,
            outcome_succeeded: Some(true),
            delivery_outcome_pending_review: Some(true),
            review_verdict: None,
            peer_reviewer_cardinality: Some(PeerBindingCardinality::Unique),
            peer_worker_cardinality: None,
            rejection_breaker_tripped: None,
            action: HybridBoardHandoffAction::WakeLeader,
        });
        let conflict_err = evaluate_hybrid_board_handoff_with_table(
            HybridBoardHandoffFacts {
                actor_role: HybridHandoffActorRole::Worker,
                outcome_succeeded: true,
                delivery_outcome_pending_review: true,
                review_verdict: HybridReviewVerdict::None,
                peer_reviewer_cardinality: PeerBindingCardinality::Unique,
                peer_worker_cardinality: PeerBindingCardinality::Zero,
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
                status: TaskStatus::Running,
                is_closed: false,
                has_target_provider_or_model: true,
            })
            .unwrap(),
            SwarmModelSwitchAction::Deny { .. }
        ));

        for self_author in [false, true] {
            for is_closed in [false, true] {
                for running in [false, true] {
                    for mentioned in [false, true] {
                        for broadcast_all in [false, true] {
                            for wake_any in [false, true] {
                                let res = evaluate_swarm_board_wake(SwarmBoardWakeFacts {
                                    is_self_author: self_author,
                                    is_closed,
                                    is_actively_running: running,
                                    is_explicitly_mentioned: mentioned,
                                    is_broadcast_all: broadcast_all,
                                    wake_on_any: wake_any,
                                });
                                assert!(res.is_ok(), "board wake table must be total: {res:?}");
                            }
                        }
                    }
                }
            }
        }
        assert_eq!(
            evaluate_swarm_board_wake(SwarmBoardWakeFacts {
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
    }
}
