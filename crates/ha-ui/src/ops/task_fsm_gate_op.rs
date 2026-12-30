//! Tier-0 Operator `O11 task_fsm_gate_op`: direct `TaskSnapshot` projection gate.
//!
//! Adapts shared `ha_types::task_projection_core` semantics to UI `IconId` / `DotSemantic` / CSS
//! classes, while distinguishing human-targeted decisions (`requiresHuman: true` / `ask.user`)
//! from internal agent-to-agent escalations (`requiresHuman: false`, e.g. Reviewer -> Explicit).

#![allow(dead_code)]

use crate::icons::{DotSemantic, IconId};
use ha_types::task_projection_core::TaskSemanticDot;
use ha_types::{AgentRuntimeStatus, TaskSnapshot, TaskStatus};

pub use ha_types::task_projection_core::{
    build_task_tree_nodes, classify_board_lane_snapshot as project_task_board_lane,
    classify_task_timeline_bucket, derive_task_actions, is_role_always_visible,
    is_task_currently_active, resolve_role_display_label, resolve_role_display_row,
    BoardLane, TaskTimelineBucket,
    TaskTreeNode, UiTaskAction,
};

/// Shared table-driven attention classification lives in `ha_types::task_projection_core`;
/// UI consumes the verdict without recomputing it from snapshot text.
pub use ha_types::task_projection_core::{
    is_human_decision_required, is_internal_agent_escalation,
};

/// UI-level attention check excluding internal agent-to-agent escalations.
pub fn ui_task_needs_human_attention(snap: &TaskSnapshot) -> bool {
    !is_internal_agent_escalation(snap)
        && classify_task_timeline_bucket(snap) == TaskTimelineBucket::Attention
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InlineTaskRuntimeFallbackRule {
    pub is_archived: bool,
    pub is_terminal: bool,
    pub is_running: bool,
    pub fallback: AgentRuntimeStatus,
}

// @table:decisions object=InlineTaskRuntimeFallback module=task_fsm_gate_op
pub const INLINE_TASK_RUNTIME_FALLBACK_TABLE: &[InlineTaskRuntimeFallbackRule] = &[
    InlineTaskRuntimeFallbackRule { is_archived: true,  is_terminal: false, is_running: false, fallback: AgentRuntimeStatus::Offline },
    InlineTaskRuntimeFallbackRule { is_archived: true,  is_terminal: false, is_running: true,  fallback: AgentRuntimeStatus::Offline },
    InlineTaskRuntimeFallbackRule { is_archived: true,  is_terminal: true,  is_running: false, fallback: AgentRuntimeStatus::Offline },
    InlineTaskRuntimeFallbackRule { is_archived: true,  is_terminal: true,  is_running: true,  fallback: AgentRuntimeStatus::Offline },
    InlineTaskRuntimeFallbackRule { is_archived: false, is_terminal: true,  is_running: false, fallback: AgentRuntimeStatus::Offline },
    InlineTaskRuntimeFallbackRule { is_archived: false, is_terminal: true,  is_running: true,  fallback: AgentRuntimeStatus::Offline },
    InlineTaskRuntimeFallbackRule { is_archived: false, is_terminal: false, is_running: true,  fallback: AgentRuntimeStatus::Busy    },
    InlineTaskRuntimeFallbackRule { is_archived: false, is_terminal: false, is_running: false, fallback: AgentRuntimeStatus::Idle    },
];

/// Resolves the runtime status for an inline SSE `task` snapshot, ensuring a missing
/// `runtimeStatus` field clears stale `Idle`/`Offline` when status transitions to `Running`.
pub fn resolve_inline_task_runtime_status(
    explicit: Option<AgentRuntimeStatus>,
    status: TaskStatus,
    archived: bool,
) -> Option<AgentRuntimeStatus> {
    if explicit.is_some() {
        return explicit;
    }
    let is_terminal = status.is_terminal();
    let is_running = status == TaskStatus::Running;
    appsdk_table_engine::find_rule(INLINE_TASK_RUNTIME_FALLBACK_TABLE, |r| {
        r.is_archived == archived && r.is_terminal == is_terminal && r.is_running == is_running
    })
    .ok()
    .flatten()
    .map(|r| r.fallback)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TaskRuntimeWorkingRule {
    pub is_archived: bool,
    pub is_status_running: bool,
    pub runtime_state: u8, // 0 = unknown/busy, 1 = idle, 2 = offline
    pub is_working: bool,
}

// @table:decisions object=TaskRuntimeWorking module=task_fsm_gate_op
pub const TASK_RUNTIME_WORKING_TABLE: &[TaskRuntimeWorkingRule] = &[
    TaskRuntimeWorkingRule { is_archived: true,  is_status_running: false, runtime_state: 0, is_working: false },
    TaskRuntimeWorkingRule { is_archived: true,  is_status_running: false, runtime_state: 1, is_working: false },
    TaskRuntimeWorkingRule { is_archived: true,  is_status_running: false, runtime_state: 2, is_working: false },
    TaskRuntimeWorkingRule { is_archived: true,  is_status_running: true,  runtime_state: 0, is_working: false },
    TaskRuntimeWorkingRule { is_archived: true,  is_status_running: true,  runtime_state: 1, is_working: false },
    TaskRuntimeWorkingRule { is_archived: true,  is_status_running: true,  runtime_state: 2, is_working: false },
    TaskRuntimeWorkingRule { is_archived: false, is_status_running: false, runtime_state: 0, is_working: false },
    TaskRuntimeWorkingRule { is_archived: false, is_status_running: false, runtime_state: 1, is_working: false },
    TaskRuntimeWorkingRule { is_archived: false, is_status_running: false, runtime_state: 2, is_working: false },
    TaskRuntimeWorkingRule { is_archived: false, is_status_running: true,  runtime_state: 0, is_working: true  },
    TaskRuntimeWorkingRule { is_archived: false, is_status_running: true,  runtime_state: 1, is_working: false },
    TaskRuntimeWorkingRule { is_archived: false, is_status_running: true,  runtime_state: 2, is_working: false },
];

pub fn is_task_runtime_actively_working(
    snap: &TaskSnapshot,
    runtime_status: Option<AgentRuntimeStatus>,
) -> bool {
    let runtime_state = match runtime_status {
        Some(AgentRuntimeStatus::Idle) => 1,
        Some(AgentRuntimeStatus::Offline) => 2,
        Some(AgentRuntimeStatus::Busy) | None => 0,
    };
    let is_status_running = snap.status == TaskStatus::Running;
    appsdk_table_engine::find_rule(TASK_RUNTIME_WORKING_TABLE, |r| {
        r.is_archived == snap.archived
            && r.is_status_running == is_status_running
            && r.runtime_state == runtime_state
    })
    .ok()
    .flatten()
    .is_some_and(|r| r.is_working)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TaskRuntimeOnlineRule {
    pub is_archived: bool,
    pub is_status_live: bool,
    pub is_runtime_offline: bool,
    pub is_online: bool,
}

// @table:decisions object=TaskRuntimeOnline module=task_fsm_gate_op
pub const TASK_RUNTIME_ONLINE_TABLE: &[TaskRuntimeOnlineRule] = &[
    TaskRuntimeOnlineRule { is_archived: true,  is_status_live: false, is_runtime_offline: false, is_online: false },
    TaskRuntimeOnlineRule { is_archived: true,  is_status_live: false, is_runtime_offline: true,  is_online: false },
    TaskRuntimeOnlineRule { is_archived: true,  is_status_live: true,  is_runtime_offline: false, is_online: false },
    TaskRuntimeOnlineRule { is_archived: true,  is_status_live: true,  is_runtime_offline: true,  is_online: false },
    TaskRuntimeOnlineRule { is_archived: false, is_status_live: false, is_runtime_offline: false, is_online: false },
    TaskRuntimeOnlineRule { is_archived: false, is_status_live: false, is_runtime_offline: true,  is_online: false },
    TaskRuntimeOnlineRule { is_archived: false, is_status_live: true,  is_runtime_offline: true,  is_online: false },
    TaskRuntimeOnlineRule { is_archived: false, is_status_live: true,  is_runtime_offline: false, is_online: true  },
];

pub fn is_task_runtime_online(
    snap: &TaskSnapshot,
    runtime_status: Option<AgentRuntimeStatus>,
) -> bool {
    let is_status_live = snap.status.is_live();
    let is_runtime_offline = matches!(runtime_status, Some(AgentRuntimeStatus::Offline));
    appsdk_table_engine::find_rule(TASK_RUNTIME_ONLINE_TABLE, |r| {
        r.is_archived == snap.archived
            && r.is_status_live == is_status_live
            && r.is_runtime_offline == is_runtime_offline
    })
    .ok()
    .flatten()
    .is_some_and(|r| r.is_online)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpaceProjectBadgeKind {
    Hidden,
    StatusSpan,
    ApprovalsButton,
    HistoryAlertButton,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpaceProjectLabelMode {
    Static,
    RunningCount,
    WaitingCount,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpaceProjectHeaderState {
    pub priority_rank: u8,
    pub dot_cls: &'static str,
    pub state_cls: &'static str,
    pub state_text: String,
    pub badge_kind: SpaceProjectBadgeKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpaceProjectHeaderStateRule {
    pub has_alert: bool,
    pub has_pending_approvals: bool,
    pub has_working: bool,
    pub has_waiting: bool,
    pub priority_rank: u8,
    pub dot_cls: &'static str,
    pub state_cls: &'static str,
    pub static_label: &'static str,
    pub label_mode: SpaceProjectLabelMode,
    pub badge_kind: SpaceProjectBadgeKind,
}

// @table:decisions object=SpaceProjectHeaderState module=task_fsm_gate_op
pub const SPACE_PROJECT_HEADER_STATE_TABLE: &[SpaceProjectHeaderStateRule] = &[
    SpaceProjectHeaderStateRule { has_alert: true,  has_pending_approvals: true,  has_working: false, has_waiting: false, priority_rank: 0, dot_cls: "alert", state_cls: " is-alert", static_label: "待确认", label_mode: SpaceProjectLabelMode::Static,       badge_kind: SpaceProjectBadgeKind::ApprovalsButton },
    SpaceProjectHeaderStateRule { has_alert: true,  has_pending_approvals: true,  has_working: false, has_waiting: true,  priority_rank: 0, dot_cls: "alert", state_cls: " is-alert", static_label: "待确认", label_mode: SpaceProjectLabelMode::Static,       badge_kind: SpaceProjectBadgeKind::ApprovalsButton },
    SpaceProjectHeaderStateRule { has_alert: true,  has_pending_approvals: true,  has_working: true,  has_waiting: false, priority_rank: 0, dot_cls: "alert", state_cls: " is-alert", static_label: "待确认", label_mode: SpaceProjectLabelMode::Static,       badge_kind: SpaceProjectBadgeKind::StatusSpan },
    SpaceProjectHeaderStateRule { has_alert: true,  has_pending_approvals: true,  has_working: true,  has_waiting: true,  priority_rank: 0, dot_cls: "alert", state_cls: " is-alert", static_label: "待确认", label_mode: SpaceProjectLabelMode::Static,       badge_kind: SpaceProjectBadgeKind::StatusSpan },
    SpaceProjectHeaderStateRule { has_alert: true,  has_pending_approvals: false, has_working: false, has_waiting: false, priority_rank: 0, dot_cls: "alert", state_cls: " is-alert", static_label: "异常",   label_mode: SpaceProjectLabelMode::Static,       badge_kind: SpaceProjectBadgeKind::HistoryAlertButton },
    SpaceProjectHeaderStateRule { has_alert: true,  has_pending_approvals: false, has_working: false, has_waiting: true,  priority_rank: 0, dot_cls: "alert", state_cls: " is-alert", static_label: "异常",   label_mode: SpaceProjectLabelMode::Static,       badge_kind: SpaceProjectBadgeKind::HistoryAlertButton },
    SpaceProjectHeaderStateRule { has_alert: true,  has_pending_approvals: false, has_working: true,  has_waiting: false, priority_rank: 0, dot_cls: "alert", state_cls: " is-alert", static_label: "异常",   label_mode: SpaceProjectLabelMode::Static,       badge_kind: SpaceProjectBadgeKind::StatusSpan },
    SpaceProjectHeaderStateRule { has_alert: true,  has_pending_approvals: false, has_working: true,  has_waiting: true,  priority_rank: 0, dot_cls: "alert", state_cls: " is-alert", static_label: "异常",   label_mode: SpaceProjectLabelMode::Static,       badge_kind: SpaceProjectBadgeKind::StatusSpan },
    SpaceProjectHeaderStateRule { has_alert: false, has_pending_approvals: true,  has_working: true,  has_waiting: false, priority_rank: 1, dot_cls: "live",  state_cls: " is-live",  static_label: "运行中", label_mode: SpaceProjectLabelMode::RunningCount, badge_kind: SpaceProjectBadgeKind::StatusSpan },
    SpaceProjectHeaderStateRule { has_alert: false, has_pending_approvals: true,  has_working: true,  has_waiting: true,  priority_rank: 1, dot_cls: "live",  state_cls: " is-live",  static_label: "运行中", label_mode: SpaceProjectLabelMode::RunningCount, badge_kind: SpaceProjectBadgeKind::StatusSpan },
    SpaceProjectHeaderStateRule { has_alert: false, has_pending_approvals: false, has_working: true,  has_waiting: false, priority_rank: 1, dot_cls: "live",  state_cls: " is-live",  static_label: "运行中", label_mode: SpaceProjectLabelMode::RunningCount, badge_kind: SpaceProjectBadgeKind::StatusSpan },
    SpaceProjectHeaderStateRule { has_alert: false, has_pending_approvals: false, has_working: true,  has_waiting: true,  priority_rank: 1, dot_cls: "live",  state_cls: " is-live",  static_label: "运行中", label_mode: SpaceProjectLabelMode::RunningCount, badge_kind: SpaceProjectBadgeKind::StatusSpan },
    SpaceProjectHeaderStateRule { has_alert: false, has_pending_approvals: true,  has_working: false, has_waiting: true,  priority_rank: 2, dot_cls: "wait",  state_cls: " is-wait",  static_label: "后台待命", label_mode: SpaceProjectLabelMode::WaitingCount, badge_kind: SpaceProjectBadgeKind::ApprovalsButton },
    SpaceProjectHeaderStateRule { has_alert: false, has_pending_approvals: false, has_working: false, has_waiting: true,  priority_rank: 2, dot_cls: "wait",  state_cls: " is-wait",  static_label: "后台待命", label_mode: SpaceProjectLabelMode::WaitingCount, badge_kind: SpaceProjectBadgeKind::StatusSpan },
    SpaceProjectHeaderStateRule { has_alert: false, has_pending_approvals: true,  has_working: false, has_waiting: false, priority_rank: 0, dot_cls: "alert", state_cls: " is-alert", static_label: "待确认", label_mode: SpaceProjectLabelMode::Static,       badge_kind: SpaceProjectBadgeKind::ApprovalsButton },
    SpaceProjectHeaderStateRule { has_alert: false, has_pending_approvals: false, has_working: false, has_waiting: false, priority_rank: 3, dot_cls: "idle",  state_cls: "",           static_label: "",       label_mode: SpaceProjectLabelMode::Static,       badge_kind: SpaceProjectBadgeKind::Hidden },
];

pub fn resolve_space_project_header_state(
    has_alert: bool,
    has_pending_approvals: bool,
    working_count: usize,
    waiting_count: usize,
) -> SpaceProjectHeaderState {
    let has_working = working_count > 0;
    let has_waiting = waiting_count > 0;
    let rule = appsdk_table_engine::find_rule(SPACE_PROJECT_HEADER_STATE_TABLE, |r| {
        r.has_alert == has_alert
            && r.has_pending_approvals == has_pending_approvals
            && r.has_working == has_working
            && r.has_waiting == has_waiting
    })
    .expect("SPACE_PROJECT_HEADER_STATE_TABLE must not contain conflicting rules")
    .expect("SPACE_PROJECT_HEADER_STATE_TABLE covers all 16 combinations");
    let state_text = match rule.label_mode {
        SpaceProjectLabelMode::Static => rule.static_label.to_string(),
        SpaceProjectLabelMode::RunningCount => format!("运行 {working_count}"),
        SpaceProjectLabelMode::WaitingCount => format!("后台待命 {waiting_count}"),
    };
    SpaceProjectHeaderState {
        priority_rank: rule.priority_rank,
        dot_cls: rule.dot_cls,
        state_cls: rule.state_cls,
        state_text,
        badge_kind: rule.badge_kind,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpaceRoleBadgeKind {
    Hidden,
    StatusPill,
    AlertJumpButton,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpaceRoleHeaderState {
    pub edge_cls: &'static str,
    pub dot_cls: &'static str,
    pub state_cls: &'static str,
    pub label: &'static str,
    pub badge_kind: SpaceRoleBadgeKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpaceRoleHeaderStateRule {
    pub has_direct_alert: bool,
    pub is_working: bool,
    pub has_waiting: bool,
    pub edge_cls: &'static str,
    pub dot_cls: &'static str,
    pub state_cls: &'static str,
    pub label: &'static str,
    pub badge_kind: SpaceRoleBadgeKind,
}

// @table:decisions object=SpaceRoleHeaderState module=task_fsm_gate_op
pub const SPACE_ROLE_HEADER_STATE_TABLE: &[SpaceRoleHeaderStateRule] = &[
    SpaceRoleHeaderStateRule { has_direct_alert: true,  is_working: false, has_waiting: false, edge_cls: "edge-alert", dot_cls: "alert", state_cls: " is-alert", label: "待确认", badge_kind: SpaceRoleBadgeKind::AlertJumpButton },
    SpaceRoleHeaderStateRule { has_direct_alert: true,  is_working: false, has_waiting: true,  edge_cls: "edge-alert", dot_cls: "alert", state_cls: " is-alert", label: "待确认", badge_kind: SpaceRoleBadgeKind::AlertJumpButton },
    SpaceRoleHeaderStateRule { has_direct_alert: true,  is_working: true,  has_waiting: false, edge_cls: "edge-alert", dot_cls: "alert", state_cls: " is-alert", label: "待确认", badge_kind: SpaceRoleBadgeKind::AlertJumpButton },
    SpaceRoleHeaderStateRule { has_direct_alert: true,  is_working: true,  has_waiting: true,  edge_cls: "edge-alert", dot_cls: "alert", state_cls: " is-alert", label: "待确认", badge_kind: SpaceRoleBadgeKind::AlertJumpButton },
    SpaceRoleHeaderStateRule { has_direct_alert: false, is_working: true,  has_waiting: false, edge_cls: "edge-live",  dot_cls: "live",  state_cls: " is-live",  label: "运行中", badge_kind: SpaceRoleBadgeKind::StatusPill },
    SpaceRoleHeaderStateRule { has_direct_alert: false, is_working: true,  has_waiting: true,  edge_cls: "edge-live",  dot_cls: "live",  state_cls: " is-live",  label: "运行中", badge_kind: SpaceRoleBadgeKind::StatusPill },
    SpaceRoleHeaderStateRule { has_direct_alert: false, is_working: false, has_waiting: true,  edge_cls: "edge-wait",  dot_cls: "wait",  state_cls: " is-wait",  label: "等待中", badge_kind: SpaceRoleBadgeKind::StatusPill },
    SpaceRoleHeaderStateRule { has_direct_alert: false, is_working: false, has_waiting: false, edge_cls: "edge-done",  dot_cls: "idle",  state_cls: "",           label: "",       badge_kind: SpaceRoleBadgeKind::Hidden },
];

pub fn resolve_space_role_header_state(
    has_direct_alert: bool,
    is_working: bool,
    has_waiting: bool,
) -> SpaceRoleHeaderState {
    let rule = appsdk_table_engine::find_rule(SPACE_ROLE_HEADER_STATE_TABLE, |r| {
        r.has_direct_alert == has_direct_alert
            && r.is_working == is_working
            && r.has_waiting == has_waiting
    })
    .expect("SPACE_ROLE_HEADER_STATE_TABLE must not contain conflicting rules")
    .expect("SPACE_ROLE_HEADER_STATE_TABLE covers all 8 combinations");
    SpaceRoleHeaderState {
        edge_cls: rule.edge_cls,
        dot_cls: rule.dot_cls,
        state_cls: rule.state_cls,
        label: rule.label,
        badge_kind: rule.badge_kind,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LiveJournalStepAction {
    Keep,
    SetTransientError,
    ClearTransientError,
    RecordTerminalFailure,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LiveJournalTransientStepRule {
    pub kind: &'static str,
    pub action: LiveJournalStepAction,
    pub status_step_status: &'static str,
    pub fallback_note: &'static str,
}

// @table:decisions object=LiveJournalTransientStep module=task_fsm_gate_op
pub const LIVE_JOURNAL_TRANSIENT_STEP_TABLE: &[LiveJournalTransientStepRule] = &[
    LiveJournalTransientStepRule { kind: "task.retry",                action: LiveJournalStepAction::SetTransientError,     status_step_status: "transient_error", fallback_note: "正在退避重试" },
    LiveJournalTransientStepRule { kind: "task.empty_response_retry", action: LiveJournalStepAction::SetTransientError,     status_step_status: "transient_error", fallback_note: "空响应自动重试" },
    LiveJournalTransientStepRule { kind: "task.stalled",              action: LiveJournalStepAction::Keep,                  status_step_status: "",                fallback_note: "" },
    LiveJournalTransientStepRule { kind: "task.error",                action: LiveJournalStepAction::RecordTerminalFailure, status_step_status: "fail",            fallback_note: "推理执行失败" },
    LiveJournalTransientStepRule { kind: "task.failed",               action: LiveJournalStepAction::RecordTerminalFailure, status_step_status: "fail",            fallback_note: "执行失败" },
    LiveJournalTransientStepRule { kind: "task.auto_recovery",        action: LiveJournalStepAction::ClearTransientError,   status_step_status: "ok",              fallback_note: "自动恢复核查" },
    LiveJournalTransientStepRule { kind: "task.retry_resumed",        action: LiveJournalStepAction::ClearTransientError,   status_step_status: "ok",              fallback_note: "重试已恢复，继续推理" },
    LiveJournalTransientStepRule { kind: "provider.failover",         action: LiveJournalStepAction::ClearTransientError,   status_step_status: "ok",              fallback_note: "已切换备用模型继续推理" },
    LiveJournalTransientStepRule { kind: "task.manager_supervision",  action: LiveJournalStepAction::ClearTransientError,   status_step_status: "ok",              fallback_note: "Manager 异常巡检处置" },
    LiveJournalTransientStepRule { kind: "task.waiting",              action: LiveJournalStepAction::ClearTransientError,   status_step_status: "ok",              fallback_note: "等待外部回复" },
    LiveJournalTransientStepRule { kind: "task.reopened",             action: LiveJournalStepAction::ClearTransientError,   status_step_status: "",                fallback_note: "" },
    LiveJournalTransientStepRule { kind: "task.started",              action: LiveJournalStepAction::ClearTransientError,   status_step_status: "",                fallback_note: "" },
    LiveJournalTransientStepRule { kind: "task.resumed",              action: LiveJournalStepAction::ClearTransientError,   status_step_status: "",                fallback_note: "" },
    LiveJournalTransientStepRule { kind: "task.queued",               action: LiveJournalStepAction::ClearTransientError,   status_step_status: "",                fallback_note: "" },
    LiveJournalTransientStepRule { kind: "turn.started",              action: LiveJournalStepAction::ClearTransientError,   status_step_status: "ok",              fallback_note: "开始新一轮推理" },
    LiveJournalTransientStepRule { kind: "tool.call",                 action: LiveJournalStepAction::ClearTransientError,   status_step_status: "",                fallback_note: "" },
    LiveJournalTransientStepRule { kind: "tool.result",               action: LiveJournalStepAction::ClearTransientError,   status_step_status: "",                fallback_note: "" },
    LiveJournalTransientStepRule { kind: "model.text",                action: LiveJournalStepAction::ClearTransientError,   status_step_status: "",                fallback_note: "" },
    LiveJournalTransientStepRule { kind: "model.reasoning",           action: LiveJournalStepAction::ClearTransientError,   status_step_status: "",                fallback_note: "" },
    LiveJournalTransientStepRule { kind: "checkpoint",                action: LiveJournalStepAction::ClearTransientError,   status_step_status: "",                fallback_note: "" },
    LiveJournalTransientStepRule { kind: "task.handoff",              action: LiveJournalStepAction::ClearTransientError,   status_step_status: "",                fallback_note: "" },
    LiveJournalTransientStepRule { kind: "task.succeeded",            action: LiveJournalStepAction::ClearTransientError,   status_step_status: "",                fallback_note: "" },
    LiveJournalTransientStepRule { kind: "task.completed",            action: LiveJournalStepAction::ClearTransientError,   status_step_status: "",                fallback_note: "" },
];

pub fn resolve_live_journal_transient_step(
    kind: &str,
) -> Option<&'static LiveJournalTransientStepRule> {
    appsdk_table_engine::find_rule(LIVE_JOURNAL_TRANSIENT_STEP_TABLE, |r| r.kind == kind)
        .expect("LIVE_JOURNAL_TRANSIENT_STEP_TABLE must not contain duplicate kinds")
}

// Non-table constant whitelist of task statuses eligible for transient error display.
pub const TASK_STATUS_TRANSIENT_ERROR_ELIGIBLE_TABLE: &[&str] = &["running", "queued", "created"];

pub fn task_status_allows_transient_error(status_label: &str) -> bool {
    TASK_STATUS_TRANSIENT_ERROR_ELIGIBLE_TABLE.contains(&status_label)
}

pub const NON_HUMAN_TASK_INPUT_SOURCES_TABLE: &[&str] = &[
    "managed_exec",
    "task_outcome",
    "ticket_wakeup",
    "auto_recovery",
    "manager_supervision",
];

pub fn is_human_origin_task_input(explicit_human: Option<bool>, source: &str) -> bool {
    explicit_human.unwrap_or(!NON_HUMAN_TASK_INPUT_SOURCES_TABLE.contains(&source))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ErrorRecoveryHintRule {
    pub recovery_class: Option<&'static str>,
    pub retryable: Option<bool>,
    pub hint: &'static str,
}

// @table:decisions object=ErrorRecoveryHint module=task_fsm_gate_op
pub const ERROR_RECOVERY_HINT_TABLE: &[ErrorRecoveryHintRule] = &[
    ErrorRecoveryHintRule { recovery_class: Some("recoverable_infra"),               retryable: None,       hint: "临时网络或服务波动，可点击「恢复继续」从断点续跑。" },
    ErrorRecoveryHintRule { recovery_class: Some("recoverable_with_provider_switch"), retryable: None,       hint: "当前模型或供应商不可用，建议切换模型后点击「恢复继续」。" },
    ErrorRecoveryHintRule { recovery_class: Some("requires_user_decision"),          retryable: None,       hint: "需要凭证或人工确认后才能继续处理。" },
    ErrorRecoveryHintRule { recovery_class: Some("terminal_logic"),                  retryable: None,       hint: "触发执行保护或契约异常，请先查看轨迹定位原因再决定是否恢复。" },
    ErrorRecoveryHintRule { recovery_class: None,                                    retryable: Some(true), hint: "该错误支持重试，可点击「恢复继续」从断点续跑。" },
    ErrorRecoveryHintRule { recovery_class: None,                                    retryable: Some(false), hint: "可点击「恢复继续」从断点续跑，或查看轨迹排查原因。" },
];

pub fn resolve_error_recovery_hint(retryable: bool, recovery_class: Option<&str>) -> &'static str {
    let norm = recovery_class
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let refs: Vec<&ErrorRecoveryHintRule> = ERROR_RECOVERY_HINT_TABLE.iter().collect();
    appsdk_table_engine::decide(
        &refs,
        appsdk_table_engine::Mode::Ordered,
        |r| {
            r.recovery_class.is_none_or(|c| norm == Some(c))
                && r.retryable.is_none_or(|b| b == retryable)
        },
        |r| Ok(*r),
    )
    .expect("ERROR_RECOVERY_HINT_TABLE evaluation failed")
    .into_iter()
    .next()
    .expect("ERROR_RECOVERY_HINT_TABLE covers fallback rows")
    .hint
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TaskAnomalyFallbackRule {
    pub kind: &'static str,
    pub fallback_message: &'static str,
    pub clears_anomaly: bool,
    pub clears_reasoning_stream: bool,
    pub is_anomaly: bool,
}

// @table:decisions object=TaskAnomalyFallback module=task_fsm_gate_op
pub const TASK_ANOMALY_EVENT_TABLE: &[TaskAnomalyFallbackRule] = &[
    TaskAnomalyFallbackRule { kind: "task.state_anomaly", fallback_message: "", clears_anomaly: false, clears_reasoning_stream: false, is_anomaly: false },
    TaskAnomalyFallbackRule { kind: "task.error",         fallback_message: "推理执行失败", clears_anomaly: false, clears_reasoning_stream: true,  is_anomaly: true  },
    TaskAnomalyFallbackRule { kind: "task.stalled",       fallback_message: "", clears_anomaly: false, clears_reasoning_stream: false, is_anomaly: false },
    TaskAnomalyFallbackRule { kind: "task.failed",        fallback_message: "执行失败",         clears_anomaly: false, clears_reasoning_stream: true,  is_anomaly: false },
    TaskAnomalyFallbackRule { kind: "task.auto_recovery",       fallback_message: "",                 clears_anomaly: true,  clears_reasoning_stream: false, is_anomaly: false },
    TaskAnomalyFallbackRule { kind: "task.retry_resumed",       fallback_message: "",                 clears_anomaly: true,  clears_reasoning_stream: false, is_anomaly: false },
    TaskAnomalyFallbackRule { kind: "provider.failover",        fallback_message: "",                 clears_anomaly: true,  clears_reasoning_stream: false, is_anomaly: false },
    TaskAnomalyFallbackRule { kind: "model.request",            fallback_message: "",                 clears_anomaly: true,  clears_reasoning_stream: false, is_anomaly: false },
    TaskAnomalyFallbackRule { kind: "task.manager_supervision", fallback_message: "",                 clears_anomaly: true,  clears_reasoning_stream: false, is_anomaly: false },
    TaskAnomalyFallbackRule { kind: "task.stopped",             fallback_message: "",                 clears_anomaly: false, clears_reasoning_stream: true,  is_anomaly: false },
    TaskAnomalyFallbackRule { kind: "task.started",             fallback_message: "",                 clears_anomaly: true,  clears_reasoning_stream: false, is_anomaly: false },
    TaskAnomalyFallbackRule { kind: "task.queued",              fallback_message: "",                 clears_anomaly: true,  clears_reasoning_stream: false, is_anomaly: false },
    TaskAnomalyFallbackRule { kind: "task.reopened",            fallback_message: "",                 clears_anomaly: true,  clears_reasoning_stream: false, is_anomaly: false },
    TaskAnomalyFallbackRule { kind: "task.resumed",             fallback_message: "",                 clears_anomaly: true,  clears_reasoning_stream: false, is_anomaly: false },
    TaskAnomalyFallbackRule { kind: "model.text",               fallback_message: "",                 clears_anomaly: true,  clears_reasoning_stream: false, is_anomaly: false },
    TaskAnomalyFallbackRule { kind: "model.reasoning",          fallback_message: "",                 clears_anomaly: true,  clears_reasoning_stream: false, is_anomaly: false },
    TaskAnomalyFallbackRule { kind: "tool.call",                fallback_message: "",                 clears_anomaly: true,  clears_reasoning_stream: false, is_anomaly: false },
    TaskAnomalyFallbackRule { kind: "tool.result",              fallback_message: "",                 clears_anomaly: true,  clears_reasoning_stream: false, is_anomaly: false },
    TaskAnomalyFallbackRule { kind: "task.succeeded",           fallback_message: "",                 clears_anomaly: true,  clears_reasoning_stream: true,  is_anomaly: false },
    TaskAnomalyFallbackRule { kind: "task.completed",           fallback_message: "",                 clears_anomaly: true,  clears_reasoning_stream: true,  is_anomaly: false },
    TaskAnomalyFallbackRule { kind: "task.closed",              fallback_message: "",                 clears_anomaly: true,  clears_reasoning_stream: false, is_anomaly: false },
];

pub fn resolve_task_anomaly_event(kind: &str) -> Option<&'static TaskAnomalyFallbackRule> {
    appsdk_table_engine::find_rule(TASK_ANOMALY_EVENT_TABLE, |r| r.kind == kind)
        .expect("TASK_ANOMALY_EVENT_TABLE must not contain duplicate kinds")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InlineErrorCardMode {
    Hidden,
    SubduedChildNote,
    RootAutoRecoveryPending,
    RootActionRequired,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InlineErrorCardRule {
    pub show_error_card: Option<bool>,
    pub is_child: Option<bool>,
    pub recovery_class: Option<&'static str>,
    pub mode: InlineErrorCardMode,
}

// @table:decisions object=InlineErrorCard module=task_fsm_gate_op
pub const INLINE_ERROR_CARD_POLICY_TABLE: &[InlineErrorCardRule] = &[
    InlineErrorCardRule { show_error_card: Some(false), is_child: None,        recovery_class: None,                                     mode: InlineErrorCardMode::Hidden },
    InlineErrorCardRule { show_error_card: Some(true),  is_child: Some(true),  recovery_class: None,                                     mode: InlineErrorCardMode::Hidden },
    InlineErrorCardRule { show_error_card: Some(true),  is_child: Some(false), recovery_class: Some("recoverable_infra"),                mode: InlineErrorCardMode::RootAutoRecoveryPending },
    InlineErrorCardRule { show_error_card: Some(true),  is_child: Some(false), recovery_class: Some("recoverable_with_provider_switch"), mode: InlineErrorCardMode::RootAutoRecoveryPending },
    InlineErrorCardRule { show_error_card: Some(true),  is_child: Some(false), recovery_class: None,                                     mode: InlineErrorCardMode::RootActionRequired },
];

pub fn resolve_inline_error_card_mode(
    show_error_card: bool,
    is_child: bool,
    recovery_class: Option<&str>,
) -> InlineErrorCardMode {
    let norm = recovery_class
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let refs: Vec<&InlineErrorCardRule> = INLINE_ERROR_CARD_POLICY_TABLE.iter().collect();
    appsdk_table_engine::decide(
        &refs,
        appsdk_table_engine::Mode::Ordered,
        |r| {
            r.show_error_card.is_none_or(|b| b == show_error_card)
                && r.is_child.is_none_or(|b| b == is_child)
                && r.recovery_class.is_none_or(|c| norm == Some(c))
        },
        |r| Ok(r.mode),
    )
    .expect("INLINE_ERROR_CARD_POLICY_TABLE evaluation failed")
    .into_iter()
    .next()
    .expect("INLINE_ERROR_CARD_POLICY_TABLE covers all inputs")
}

// @table:protocols object=UiResumeHttpOp module=task_fsm_gate_op dir=ui
pub const UI_RESUME_HTTP_OP_TABLE: &[(ha_types::TaskStatus, &'static str)] = &[
    (ha_types::TaskStatus::Failed,    "reopen"),
    (ha_types::TaskStatus::Stopped,   "reopen"),
    (ha_types::TaskStatus::Succeeded, "reopen"),
];

pub fn resolve_ui_resume_http_op(status: Option<ha_types::TaskStatus>) -> &'static str {
    let Some(st) = status else {
        return "resume";
    };
    appsdk_table_engine::find_rule(UI_RESUME_HTTP_OP_TABLE, |(s, _)| *s == st)
        .expect("UI_RESUME_HTTP_OP_TABLE must not contain duplicate statuses")
        .map(|(_, op)| *op)
        .unwrap_or("resume")
}

pub const STALE_APPROVAL_ERROR_MARKERS: &[&str] = &[
    "当前任务未处于等待/阻塞审批态",
    "不存在待处理的审批请求",
    "未在等待人类回复",
    "pending approval state changed concurrently",
];

// @table:protocols object=UiHttpTagLabel module=task_fsm_gate_op dir=label
pub const UI_HTTP_TAG_LABEL_TABLE: &[(&'static str, &'static str)] = &[
    ("op:task.approve:",   "审批操作"),
    ("op:approval_inbox.", "审批操作"),
    ("op:task.",           "任务操作"),
    ("op:agent.",          "会话操作"),
    ("op:workspace.",      "工作区操作"),
    ("op:project.",        "项目操作"),
    ("op:bug.",            "缺陷操作"),
    ("op:memory.",         "记忆操作"),
    ("put:",               "设置保存"),
    ("chat_send",          "消息发送"),
    ("chat:",              "会话加载"),
    ("",                   "操作"),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UiHttpErrorDisposition {
    SilentIgnore,
    ReconcileStaleApproval,
    ShowUserError,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UiHttpErrorPolicyRule {
    pub is_bridge_status_tag: Option<bool>,
    pub is_background_poll: Option<bool>,
    pub is_not_found_or_forbidden: Option<bool>,
    pub is_approve_tag: Option<bool>,
    pub is_stale_approval_error: Option<bool>,
    pub is_bad_request_or_conflict: Option<bool>,
    pub disposition: UiHttpErrorDisposition,
}

// @table:decisions object=UiHttpErrorPolicy module=task_fsm_gate_op
pub const UI_HTTP_ERROR_POLICY_TABLE: &[UiHttpErrorPolicyRule] = &[
    UiHttpErrorPolicyRule { is_bridge_status_tag: Some(true),  is_background_poll: None,       is_not_found_or_forbidden: None,       is_approve_tag: None,       is_stale_approval_error: None,       is_bad_request_or_conflict: None,       disposition: UiHttpErrorDisposition::SilentIgnore },
    UiHttpErrorPolicyRule { is_bridge_status_tag: Some(false), is_background_poll: Some(true), is_not_found_or_forbidden: Some(true), is_approve_tag: None,       is_stale_approval_error: None,       is_bad_request_or_conflict: None,       disposition: UiHttpErrorDisposition::SilentIgnore },
    UiHttpErrorPolicyRule { is_bridge_status_tag: Some(false), is_background_poll: None,       is_not_found_or_forbidden: None,       is_approve_tag: Some(true), is_stale_approval_error: Some(true), is_bad_request_or_conflict: Some(true), disposition: UiHttpErrorDisposition::ReconcileStaleApproval },
    UiHttpErrorPolicyRule { is_bridge_status_tag: None,        is_background_poll: None,       is_not_found_or_forbidden: None,       is_approve_tag: None,       is_stale_approval_error: None,       is_bad_request_or_conflict: None,       disposition: UiHttpErrorDisposition::ShowUserError },
];

pub fn resolve_ui_http_error_disposition(
    tag: &str,
    status_code: u16,
    detail: Option<&str>,
) -> UiHttpErrorDisposition {
    let is_bridge_status_tag = matches!(
        tag,
        "a11y_status" | "android_browser_status" | "ui_state" | "op:runtime.save_ui_state"
    );
    let is_background_poll = !(tag.starts_with("op:")
        || tag.starts_with("put:")
        || tag.starts_with("chat")
        || tag.starts_with("sidebar")
        || tag.starts_with("project:"));
    let is_not_found_or_forbidden = matches!(status_code, 403 | 404);
    let is_approve_tag = tag.starts_with("op:task.approve:") || tag.starts_with("op:approval_inbox.");
    let is_stale_approval_error = detail
        .map(str::trim)
        .is_some_and(|msg| STALE_APPROVAL_ERROR_MARKERS.iter().any(|m| msg.contains(m)));
    let is_bad_request_or_conflict = matches!(status_code, 400 | 409);
    let refs: Vec<&UiHttpErrorPolicyRule> = UI_HTTP_ERROR_POLICY_TABLE.iter().collect();
    appsdk_table_engine::decide(
        &refs,
        appsdk_table_engine::Mode::Ordered,
        |r| {
            r.is_bridge_status_tag.is_none_or(|b| b == is_bridge_status_tag)
                && r.is_background_poll.is_none_or(|b| b == is_background_poll)
                && r.is_not_found_or_forbidden.is_none_or(|b| b == is_not_found_or_forbidden)
                && r.is_approve_tag.is_none_or(|b| b == is_approve_tag)
                && r.is_stale_approval_error.is_none_or(|b| b == is_stale_approval_error)
                && r.is_bad_request_or_conflict.is_none_or(|b| b == is_bad_request_or_conflict)
        },
        |r| Ok(r.disposition),
    )
    .expect("UI_HTTP_ERROR_POLICY_TABLE evaluation failed")
    .into_iter()
    .next()
    .expect("UI_HTTP_ERROR_POLICY_TABLE must have a fallback rule")
}

pub fn format_ui_http_error_notice(
    tag: &str,
    status_code: u16,
    detail: Option<&str>,
) -> String {
    let refs: Vec<&(&'static str, &'static str)> = UI_HTTP_TAG_LABEL_TABLE.iter().collect();
    let label = appsdk_table_engine::decide(
        &refs,
        appsdk_table_engine::Mode::Ordered,
        |(prefix, _)| tag.starts_with(prefix),
        |(_, lbl)| Ok(*lbl),
    )
    .expect("UI_HTTP_TAG_LABEL_TABLE evaluation failed")
    .into_iter()
    .next()
    .unwrap_or("操作");
    match detail.map(str::trim).filter(|s| !s.is_empty()) {
        Some(msg) => format!("{label}失败：{msg}"),
        None => format!("{label}失败 (HTTP {status_code})"),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SseApprovalSyncPlan {
    pub prune_local_approval: bool,
    pub refresh_inbox: bool,
    pub refresh_snapshot: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SseApprovalSyncRule {
    pub is_approval_kind: Option<bool>,
    pub has_decision_field: Option<bool>,
    pub inline_needs_human_decision: Option<bool>,
    pub is_waiting_or_blocked_kind: Option<bool>,
    pub tid_in_local_inbox: Option<bool>,
    pub inline_task_left_waiting: Option<bool>,
    pub prune_local_approval: bool,
    pub refresh_inbox: bool,
    pub refresh_snapshot: bool,
}

// @table:decisions object=SseApprovalSyncPolicy module=task_fsm_gate_op
pub const SSE_APPROVAL_SYNC_POLICY_TABLE: &[SseApprovalSyncRule] = &[
    SseApprovalSyncRule { is_approval_kind: None,       has_decision_field: None,       inline_needs_human_decision: Some(true), is_waiting_or_blocked_kind: None,       tid_in_local_inbox: None,       inline_task_left_waiting: None,       prune_local_approval: false, refresh_inbox: true,  refresh_snapshot: false },
    SseApprovalSyncRule { is_approval_kind: None,       has_decision_field: Some(true), inline_needs_human_decision: None,       is_waiting_or_blocked_kind: None,       tid_in_local_inbox: None,       inline_task_left_waiting: None,       prune_local_approval: true,  refresh_inbox: true,  refresh_snapshot: true  },
    SseApprovalSyncRule { is_approval_kind: None,       has_decision_field: None,       inline_needs_human_decision: None,       is_waiting_or_blocked_kind: None,       tid_in_local_inbox: Some(true), inline_task_left_waiting: Some(true), prune_local_approval: true,  refresh_inbox: true,  refresh_snapshot: true  },
    SseApprovalSyncRule { is_approval_kind: Some(true), has_decision_field: None,       inline_needs_human_decision: None,       is_waiting_or_blocked_kind: None,       tid_in_local_inbox: None,       inline_task_left_waiting: None,       prune_local_approval: false, refresh_inbox: true,  refresh_snapshot: false },
    SseApprovalSyncRule { is_approval_kind: None,       has_decision_field: None,       inline_needs_human_decision: None,       is_waiting_or_blocked_kind: Some(true), tid_in_local_inbox: None,       inline_task_left_waiting: None,       prune_local_approval: false, refresh_inbox: true,  refresh_snapshot: false },
    SseApprovalSyncRule { is_approval_kind: None,       has_decision_field: None,       inline_needs_human_decision: None,       is_waiting_or_blocked_kind: None,       tid_in_local_inbox: Some(true), inline_task_left_waiting: None,       prune_local_approval: false, refresh_inbox: true,  refresh_snapshot: false },
    SseApprovalSyncRule { is_approval_kind: None,       has_decision_field: None,       inline_needs_human_decision: None,       is_waiting_or_blocked_kind: None,       tid_in_local_inbox: None,       inline_task_left_waiting: None,       prune_local_approval: false, refresh_inbox: false, refresh_snapshot: false },
];

pub fn resolve_sse_approval_sync_plan(
    is_approval_kind: bool,
    has_decision_field: bool,
    inline_needs_human_decision: bool,
    is_waiting_or_blocked_kind: bool,
    tid_in_local_inbox: bool,
    inline_task_left_waiting: bool,
) -> SseApprovalSyncPlan {
    let refs: Vec<&SseApprovalSyncRule> = SSE_APPROVAL_SYNC_POLICY_TABLE.iter().collect();
    appsdk_table_engine::decide(
        &refs,
        appsdk_table_engine::Mode::Ordered,
        |r| {
            r.is_approval_kind.is_none_or(|b| b == is_approval_kind)
                && r.has_decision_field.is_none_or(|b| b == has_decision_field)
                && r.inline_needs_human_decision.is_none_or(|b| b == inline_needs_human_decision)
                && r.is_waiting_or_blocked_kind.is_none_or(|b| b == is_waiting_or_blocked_kind)
                && r.tid_in_local_inbox.is_none_or(|b| b == tid_in_local_inbox)
                && r.inline_task_left_waiting.is_none_or(|b| b == inline_task_left_waiting)
        },
        |r| Ok(SseApprovalSyncPlan {
            prune_local_approval: r.prune_local_approval,
            refresh_inbox: r.refresh_inbox,
            refresh_snapshot: r.refresh_snapshot,
        }),
    )
    .expect("SSE_APPROVAL_SYNC_POLICY_TABLE evaluation failed")
    .into_iter()
    .next()
    .expect("SSE_APPROVAL_SYNC_POLICY_TABLE must have a fallback rule")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LiveStreamHeadVisualRule {
    pub has_transient_error: bool,
    pub is_abnormal: bool,
    pub is_running: bool,
    pub icon_kind: &'static str,
    pub icon_spinning: bool,
    pub head_cls: &'static str,
    pub title_cls: &'static str,
}

// @table:decisions object=LiveStreamHeadVisual module=task_fsm_gate_op
pub const LIVE_STREAM_HEAD_VISUAL_TABLE: &[LiveStreamHeadVisualRule] = &[
    LiveStreamHeadVisualRule { has_transient_error: true,  is_abnormal: false, is_running: false, icon_kind: "error",   icon_spinning: false, head_cls: "v2-live-stream-head is-error", title_cls: "v2-live-stream-title is-error" },
    LiveStreamHeadVisualRule { has_transient_error: true,  is_abnormal: false, is_running: true,  icon_kind: "error",   icon_spinning: false, head_cls: "v2-live-stream-head is-error", title_cls: "v2-live-stream-title is-error" },
    LiveStreamHeadVisualRule { has_transient_error: true,  is_abnormal: true,  is_running: false, icon_kind: "error",   icon_spinning: false, head_cls: "v2-live-stream-head is-error", title_cls: "v2-live-stream-title is-error" },
    LiveStreamHeadVisualRule { has_transient_error: true,  is_abnormal: true,  is_running: true,  icon_kind: "error",   icon_spinning: false, head_cls: "v2-live-stream-head is-error", title_cls: "v2-live-stream-title is-error" },
    LiveStreamHeadVisualRule { has_transient_error: false, is_abnormal: true,  is_running: false, icon_kind: "error",   icon_spinning: false, head_cls: "v2-live-stream-head is-error", title_cls: "v2-live-stream-title is-error" },
    LiveStreamHeadVisualRule { has_transient_error: false, is_abnormal: true,  is_running: true,  icon_kind: "error",   icon_spinning: false, head_cls: "v2-live-stream-head is-error", title_cls: "v2-live-stream-title is-error" },
    LiveStreamHeadVisualRule { has_transient_error: false, is_abnormal: false, is_running: true,  icon_kind: "spinner", icon_spinning: true,  head_cls: "v2-live-stream-head",          title_cls: "v2-live-stream-title is-shimmer" },
    LiveStreamHeadVisualRule { has_transient_error: false, is_abnormal: false, is_running: false, icon_kind: "check",   icon_spinning: false, head_cls: "v2-live-stream-head",          title_cls: "v2-live-stream-title" },
];

pub fn resolve_live_stream_head_visual(
    has_transient_error: bool,
    is_abnormal: bool,
    is_running: bool,
) -> &'static LiveStreamHeadVisualRule {
    appsdk_table_engine::find_rule(LIVE_STREAM_HEAD_VISUAL_TABLE, |r| {
        r.has_transient_error == has_transient_error
            && r.is_abnormal == is_abnormal
            && r.is_running == is_running
    })
    .expect("LIVE_STREAM_HEAD_VISUAL_TABLE must not contain conflicting rules")
    .expect("LIVE_STREAM_HEAD_VISUAL_TABLE covers all 8 combinations")
}

/// Backwards-compatible UI name for the shared `BoardLane` enum.
pub type BoardLaneId = BoardLane;

fn icon_id_for_key(icon_key: &str) -> IconId {
    crate::icons::lookup_icon_by_key(icon_key)
        .map(|row| row.id)
        .unwrap_or(IconId::AgentImplicit)
}

fn dot_semantic_from_core(dot: TaskSemanticDot) -> DotSemantic {
    match dot {
        TaskSemanticDot::None => DotSemantic::None,
        TaskSemanticDot::Normal => DotSemantic::Normal,
        TaskSemanticDot::Abnormal => DotSemantic::Abnormal,
    }
}

/// Resolves `(IconId, short_badge)` for a task from the shared role table.
pub fn resolve_task_role_badge(snap: &TaskSnapshot) -> (IconId, &'static str) {
    let (icon_key, badge) = ha_types::task_projection_core::resolve_task_role_badge(snap);
    (icon_id_for_key(icon_key), badge)
}

pub fn is_user_facing_interactive_task(snap: &TaskSnapshot) -> bool {
    resolve_task_role_badge(snap).1 == "交互"
}

/// Maps `TaskSnapshot` + optional backend `AgentRuntimeStatus` to monochrome tree connector edge class.
pub fn task_effective_edge_css_class(
    snap: &TaskSnapshot,
    runtime_status: Option<AgentRuntimeStatus>,
) -> &'static str {
    if is_internal_agent_escalation(snap) {
        return "edge-wait";
    }
    match classify_task_timeline_bucket(snap) {
        TaskTimelineBucket::Attention => "edge-alert",
        TaskTimelineBucket::Active => {
            if is_task_runtime_actively_working(snap, runtime_status) {
                "edge-live"
            } else if matches!(runtime_status, Some(AgentRuntimeStatus::Offline)) {
                "edge-done"
            } else {
                "edge-wait"
            }
        }
        TaskTimelineBucket::History | TaskTimelineBucket::Archived => "edge-done",
    }
}

/// Maps `TaskSnapshot` + optional backend `AgentRuntimeStatus` to monochrome/semantic dot class.
pub fn task_effective_dot_css_class(
    snap: &TaskSnapshot,
    runtime_status: Option<AgentRuntimeStatus>,
) -> &'static str {
    if is_internal_agent_escalation(snap) {
        return "wait";
    }
    match classify_task_timeline_bucket(snap) {
        TaskTimelineBucket::Attention => "alert",
        TaskTimelineBucket::Active => {
            if is_task_runtime_actively_working(snap, runtime_status) {
                "live"
            } else if matches!(runtime_status, Some(AgentRuntimeStatus::Offline)) {
                "idle"
            } else {
                "wait"
            }
        }
        TaskTimelineBucket::History | TaskTimelineBucket::Archived => "done",
    }
}

/// Maps `TaskSnapshot` to monochrome/semantic dot class.
pub fn task_dot_css_class(snap: &TaskSnapshot) -> &'static str {
    task_effective_dot_css_class(snap, None)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TaskStatusShortLabelRule {
    pub internal_escalation: Option<bool>,
    pub pending_approval: Option<bool>,
    pub pending_ask: Option<bool>,
    pub status: Option<TaskStatus>,
    pub waiting_question: Option<bool>,
    pub runtime_key: Option<&'static str>,
    pub label: &'static str,
}

// @table:decisions object=TaskStatusShortLabel module=task_fsm_gate_op
pub const TASK_STATUS_SHORT_LABEL_TABLE: &[TaskStatusShortLabelRule] = &[
    TaskStatusShortLabelRule { internal_escalation: Some(true), pending_approval: None, pending_ask: None, status: None, waiting_question: None, runtime_key: None, label: "内部请示中" },
    TaskStatusShortLabelRule { internal_escalation: None, pending_approval: Some(true), pending_ask: None, status: None, waiting_question: None, runtime_key: None, label: "待审批" },
    TaskStatusShortLabelRule { internal_escalation: None, pending_approval: None, pending_ask: Some(true), status: None, waiting_question: None, runtime_key: None, label: "待你确认" },
    TaskStatusShortLabelRule { internal_escalation: None, pending_approval: None, pending_ask: None, status: Some(TaskStatus::Waiting), waiting_question: Some(true), runtime_key: None, label: "待你确认" },
    TaskStatusShortLabelRule { internal_escalation: None, pending_approval: None, pending_ask: None, status: Some(TaskStatus::ReadyForReview), waiting_question: None, runtime_key: None, label: "待验收" },
    TaskStatusShortLabelRule { internal_escalation: None, pending_approval: None, pending_ask: None, status: Some(TaskStatus::Blocked), waiting_question: None, runtime_key: Some("busy"), label: "异常处理中" },
    TaskStatusShortLabelRule { internal_escalation: None, pending_approval: None, pending_ask: None, status: Some(TaskStatus::Failed), waiting_question: None, runtime_key: Some("busy"), label: "异常处理中" },
    TaskStatusShortLabelRule { internal_escalation: None, pending_approval: None, pending_ask: None, status: Some(TaskStatus::Blocked), waiting_question: None, runtime_key: None, label: "异常 · 未处理" },
    TaskStatusShortLabelRule { internal_escalation: None, pending_approval: None, pending_ask: None, status: Some(TaskStatus::Failed), waiting_question: None, runtime_key: None, label: "异常 · 未处理" },
    TaskStatusShortLabelRule { internal_escalation: None, pending_approval: None, pending_ask: None, status: Some(TaskStatus::Running), waiting_question: None, runtime_key: Some("idle"), label: "等待中" },
    TaskStatusShortLabelRule { internal_escalation: None, pending_approval: None, pending_ask: None, status: Some(TaskStatus::Running), waiting_question: None, runtime_key: Some("offline"), label: "空闲" },
    TaskStatusShortLabelRule { internal_escalation: None, pending_approval: None, pending_ask: None, status: Some(TaskStatus::Running), waiting_question: None, runtime_key: None, label: "运行中" },
    TaskStatusShortLabelRule { internal_escalation: None, pending_approval: None, pending_ask: None, status: Some(TaskStatus::Queued), waiting_question: None, runtime_key: None, label: "排队中" },
    TaskStatusShortLabelRule { internal_escalation: None, pending_approval: None, pending_ask: None, status: Some(TaskStatus::Created), waiting_question: None, runtime_key: None, label: "排队中" },
    TaskStatusShortLabelRule { internal_escalation: None, pending_approval: None, pending_ask: None, status: Some(TaskStatus::Waiting), waiting_question: Some(false), runtime_key: None, label: "等待中" },
    TaskStatusShortLabelRule { internal_escalation: None, pending_approval: None, pending_ask: None, status: Some(TaskStatus::Succeeded), waiting_question: None, runtime_key: None, label: "已完成" },
    TaskStatusShortLabelRule { internal_escalation: None, pending_approval: None, pending_ask: None, status: Some(TaskStatus::Stopped), waiting_question: None, runtime_key: None, label: "已停止" },
];

fn runtime_status_key(runtime_status: Option<AgentRuntimeStatus>) -> &'static str {
    match runtime_status {
        Some(AgentRuntimeStatus::Busy) => "busy",
        Some(AgentRuntimeStatus::Idle) => "idle",
        Some(AgentRuntimeStatus::Offline) => "offline",
        None => "unknown",
    }
}

/// Concise user-facing status label factoring in authoritative backend `AgentRuntimeStatus`.
pub fn task_effective_status_short_label(
    snap: &TaskSnapshot,
    runtime_status: Option<AgentRuntimeStatus>,
) -> &'static str {
    let internal_escalation = is_internal_agent_escalation(snap);
    let pending_approval = snap
        .pending_approval
        .as_ref()
        .is_some_and(|ap| ap.requires_human || ap.current_approver.trim() == "human");
    let pending_ask = snap.pending_ask.is_some();
    let waiting_question = snap.waiting_question.is_some();
    let runtime_key = runtime_status_key(runtime_status);
    let refs = TASK_STATUS_SHORT_LABEL_TABLE.iter().collect::<Vec<_>>();
    let rule = appsdk_table_engine::decide(
        &refs,
        appsdk_table_engine::Mode::Ordered,
        |r| {
            r.internal_escalation
                .map_or(true, |v| v == internal_escalation)
                && r.pending_approval.map_or(true, |v| v == pending_approval)
                && r.pending_ask.map_or(true, |v| v == pending_ask)
                && r.status.map_or(true, |v| v == snap.status)
                && r.waiting_question.map_or(true, |v| v == waiting_question)
                && r.runtime_key.map_or(true, |v| v == runtime_key)
        },
        |r| Ok(*r),
    )
    .expect("TASK_STATUS_SHORT_LABEL_TABLE evaluation failed")
    .into_iter()
    .next()
    .expect("TASK_STATUS_SHORT_LABEL_TABLE covers every task status");
    rule.label
}

/// Concise user-facing status label for `TaskSnapshot`.
pub fn task_status_short_label(snap: &TaskSnapshot) -> &'static str {
    task_effective_status_short_label(snap, None)
}

/// Derives the UI V2 green-normal / red-abnormal / neutral micro-dot from shared kernel.
pub fn derive_task_semantic_dot(snap: &TaskSnapshot) -> DotSemantic {
    if is_internal_agent_escalation(snap) {
        return DotSemantic::None;
    }
    dot_semantic_from_core(ha_types::task_projection_core::derive_task_semantic_dot(snap))
}

/// Aggregates global CEO floating orb pulse state across all visible tasks (excluding internal agent escalations).
pub fn aggregate_ceo_pulse<'a, I>(tasks: I, global_paused: bool) -> (DotSemantic, u32)
where
    I: IntoIterator<Item = &'a TaskSnapshot>,
{
    let filtered = tasks
        .into_iter()
        .filter(|t| !is_internal_agent_escalation(t));
    let (dot, count) = ha_types::task_projection_core::aggregate_ceo_pulse(filtered, global_paused);
    (dot_semantic_from_core(dot), count)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sample_task(status: &str, pending_ask: bool, ready_receipt: bool) -> TaskSnapshot {
        let mut val = json!({
            "taskId": "task-1",
            "title": "WASM 算子测试",
            "directive": "run",
            "agentKey": "proj-1:explicit",
            "ownerEpoch": 1,
            "status": status,
            "createdAt": "2026-12-19T00:00:00Z",
            "updatedAt": "2026-12-19T00:00:00Z"
        });
        if pending_ask {
            val["pendingAsk"] = json!({ "question": "内嵌单二进制？", "options": [] });
        }
        if ready_receipt {
            val["reviewReceipts"] = json!([{
                "receiptId": "rcpt-1",
                "reviewerTaskId": "rev-1",
                "reviewerAgentKey": "sub:reviewer",
                "verdict": "pass",
                "summary": "ok",
                "issuedAt": "2026-12-19T00:00:00Z"
            }]);
        }
        serde_json::from_value(val).unwrap()
    }

    #[test]
    fn project_and_role_status_show_running_waiting_idle_distinctly() {
        let wait_proj = resolve_space_project_header_state(false, false, 0, 3);
        assert_eq!(
            wait_proj,
            SpaceProjectHeaderState {
                priority_rank: 2,
                dot_cls: "wait",
                state_cls: " is-wait",
                state_text: "后台待命 3".to_string(),
                badge_kind: SpaceProjectBadgeKind::StatusSpan,
            }
        );
        let run_proj = resolve_space_project_header_state(false, false, 2, 1);
        assert_eq!(
            run_proj,
            SpaceProjectHeaderState {
                priority_rank: 1,
                dot_cls: "live",
                state_cls: " is-live",
                state_text: "运行 2".to_string(),
                badge_kind: SpaceProjectBadgeKind::StatusSpan,
            }
        );
        let idle_proj = resolve_space_project_header_state(false, false, 0, 0);
        assert_eq!(
            idle_proj,
            SpaceProjectHeaderState {
                priority_rank: 3,
                dot_cls: "idle",
                state_cls: "",
                state_text: String::new(),
                badge_kind: SpaceProjectBadgeKind::Hidden,
            }
        );
        let stale_alert_proj = resolve_space_project_header_state(true, false, 0, 0);
        assert_eq!(
            stale_alert_proj,
            SpaceProjectHeaderState {
                priority_rank: 0,
                dot_cls: "alert",
                state_cls: " is-alert",
                state_text: "异常".to_string(),
                badge_kind: SpaceProjectBadgeKind::HistoryAlertButton,
            }
        );
        let approval_proj = resolve_space_project_header_state(true, true, 0, 0);
        assert_eq!(
            approval_proj,
            SpaceProjectHeaderState {
                priority_rank: 0,
                dot_cls: "alert",
                state_cls: " is-alert",
                state_text: "待确认".to_string(),
                badge_kind: SpaceProjectBadgeKind::ApprovalsButton,
            }
        );
        assert_eq!(
            resolve_space_role_header_state(false, true, false),
            SpaceRoleHeaderState {
                edge_cls: "edge-live",
                dot_cls: "live",
                state_cls: " is-live",
                label: "运行中",
                badge_kind: SpaceRoleBadgeKind::StatusPill,
            }
        );
        assert_eq!(
            resolve_space_role_header_state(false, false, true),
            SpaceRoleHeaderState {
                edge_cls: "edge-wait",
                dot_cls: "wait",
                state_cls: " is-wait",
                label: "等待中",
                badge_kind: SpaceRoleBadgeKind::StatusPill,
            }
        );
        assert_eq!(
            resolve_space_role_header_state(false, false, false),
            SpaceRoleHeaderState {
                edge_cls: "edge-done",
                dot_cls: "idle",
                state_cls: "",
                label: "",
                badge_kind: SpaceRoleBadgeKind::Hidden,
            }
        );
        assert_eq!(
            resolve_space_role_header_state(true, false, false),
            SpaceRoleHeaderState {
                edge_cls: "edge-alert",
                dot_cls: "alert",
                state_cls: " is-alert",
                label: "待确认",
                badge_kind: SpaceRoleBadgeKind::AlertJumpButton,
            }
        );
        let running = sample_task("running", false, false);
        assert_eq!(task_effective_dot_css_class(&running, Some(AgentRuntimeStatus::Idle)), "wait");
        assert_eq!(task_effective_dot_css_class(&running, Some(AgentRuntimeStatus::Offline)), "idle");
        assert_eq!(task_effective_edge_css_class(&running, Some(AgentRuntimeStatus::Offline)), "edge-done");
    }

    #[test]
    fn header_state_tables_are_exhaustive() {
        assert_eq!(SPACE_ROLE_HEADER_STATE_TABLE.len(), 8);
        for has_direct_alert in [false, true] {
            for is_working in [false, true] {
                for has_waiting in [false, true] {
                    let got = resolve_space_role_header_state(
                        has_direct_alert,
                        is_working,
                        has_waiting,
                    );
                    if has_direct_alert {
                        assert_eq!(got.badge_kind, SpaceRoleBadgeKind::AlertJumpButton);
                        assert_eq!(got.label, "待确认");
                    } else if is_working {
                        assert_eq!(got.badge_kind, SpaceRoleBadgeKind::StatusPill);
                        assert_eq!(got.label, "运行中");
                    } else if has_waiting {
                        assert_eq!(got.badge_kind, SpaceRoleBadgeKind::StatusPill);
                        assert_eq!(got.label, "等待中");
                    } else {
                        assert_eq!(got.badge_kind, SpaceRoleBadgeKind::Hidden);
                        assert_eq!(got.label, "");
                        assert_eq!(got.dot_cls, "idle");
                    }
                }
            }
        }

        assert_eq!(SPACE_PROJECT_HEADER_STATE_TABLE.len(), 16);
        for has_alert in [false, true] {
            for has_pending_approvals in [false, true] {
                for working_count in [0usize, 2usize] {
                    for waiting_count in [0usize, 3usize] {
                        let got = resolve_space_project_header_state(
                            has_alert,
                            has_pending_approvals,
                            working_count,
                            waiting_count,
                        );
                        if has_alert {
                            assert_eq!(got.priority_rank, 0);
                            assert_eq!(got.dot_cls, "alert");
                            if has_pending_approvals {
                                assert_eq!(got.state_text, "待确认");
                                assert_eq!(
                                    got.badge_kind,
                                    if working_count == 0 {
                                        SpaceProjectBadgeKind::ApprovalsButton
                                    } else {
                                        SpaceProjectBadgeKind::StatusSpan
                                    }
                                );
                            } else {
                                assert_eq!(got.state_text, "异常");
                                assert_eq!(
                                    got.badge_kind,
                                    if working_count == 0 {
                                        SpaceProjectBadgeKind::HistoryAlertButton
                                    } else {
                                        SpaceProjectBadgeKind::StatusSpan
                                    }
                                );
                            }
                        } else if working_count > 0 {
                            assert_eq!(got.priority_rank, 1);
                            assert_eq!(got.state_text, format!("运行 {working_count}"));
                            assert_eq!(got.badge_kind, SpaceProjectBadgeKind::StatusSpan);
                        } else if waiting_count > 0 {
                            assert_eq!(got.priority_rank, 2);
                            assert_eq!(got.state_text, format!("后台待命 {waiting_count}"));
                            assert_eq!(
                                got.badge_kind,
                                if has_pending_approvals {
                                    SpaceProjectBadgeKind::ApprovalsButton
                                } else {
                                    SpaceProjectBadgeKind::StatusSpan
                                }
                            );
                        } else if has_pending_approvals {
                            assert_eq!(got.priority_rank, 0);
                            assert_eq!(got.state_text, "待确认");
                            assert_eq!(got.badge_kind, SpaceProjectBadgeKind::ApprovalsButton);
                        } else {
                            assert_eq!(got.priority_rank, 3);
                            assert_eq!(got.dot_cls, "idle");
                            assert_eq!(got.state_text, "");
                            assert_eq!(got.badge_kind, SpaceProjectBadgeKind::Hidden);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn derives_green_normal_and_red_abnormal_dots_lanes_and_actions_from_task_snapshot() {
        let running = sample_task("running", false, false);
        assert_eq!(project_task_board_lane(&running), BoardLaneId::Running);
        assert_eq!(derive_task_semantic_dot(&running), DotSemantic::Normal);
        assert!(derive_task_actions(&running).contains(&UiTaskAction::StopTask));
        assert!(derive_task_actions(&running).contains(&UiTaskAction::JumpOwnerSession));
        assert!(!derive_task_actions(&running).contains(&UiTaskAction::AcceptClose));

        let review = sample_task("ready_for_review", false, true);
        assert_eq!(
            project_task_board_lane(&review),
            BoardLaneId::ReadyForReview
        );
        assert_eq!(derive_task_semantic_dot(&review), DotSemantic::Abnormal);
        let acts = derive_task_actions(&review);
        assert!(acts.contains(&UiTaskAction::AcceptClose));
        assert!(acts.contains(&UiTaskAction::ViewReviewReceipt));

        let stopped = sample_task("stopped", false, false);
        assert!(derive_task_actions(&stopped).contains(&UiTaskAction::ResumeTask));

        let asking = sample_task("waiting", true, false);
        let (ceo_dot, cnt) = aggregate_ceo_pulse([&running, &asking], false);
        assert_eq!(ceo_dot, DotSemantic::Abnormal);
        assert_eq!(cnt, 1);
    }

    #[test]
    fn internal_reviewer_escalation_renders_calm_wait_instead_of_red_error() {
        let reviewer_blocked: TaskSnapshot = serde_json::from_value(json!({
            "taskId": "task-256decd8",
            "title": "豆包本轮真实识别及来源失败统一独立终审",
            "directive": "review",
            "agentKey": "proj-1:reviewer",
            "subagentRole": "reviewer",
            "ownerEpoch": 1,
            "status": "blocked",
            "progressNote": "向交互方发起请示",
            "pendingApproval": {
                "approvalId": "ap-1",
                "kind": "feedback",
                "reason": "向交互方核对空态帧",
                "requestedBy": "proj-1:reviewer",
                "originInitiator": "proj-1:explicit",
                "currentApprover": "proj-1:explicit",
                "escalationChain": ["proj-1:explicit"],
                "requiresHuman": false,
                "createdAt": "2026-12-23T10:31:00Z"
            },
            "createdAt": "2026-12-23T10:30:00Z",
            "updatedAt": "2026-12-23T10:31:00Z"
        }))
        .unwrap();
        assert!(is_internal_agent_escalation(&reviewer_blocked));
        assert!(!is_human_decision_required(&reviewer_blocked));
        assert!(!ui_task_needs_human_attention(&reviewer_blocked));
        assert_eq!(task_status_short_label(&reviewer_blocked), "内部请示中");
        assert_eq!(task_dot_css_class(&reviewer_blocked), "wait");
        assert_eq!(
            derive_task_semantic_dot(&reviewer_blocked),
            DotSemantic::None
        );
    }

    fn sample_tree_task(
        id: &str,
        parent: Option<&str>,
        status: &str,
        role: Option<&str>,
        agent_key: &str,
        updated_at: &str,
        waiting_question: Option<&str>,
    ) -> TaskSnapshot {
        let mut val = json!({
            "taskId": id,
            "title": id,
            "directive": "run",
            "agentKey": agent_key,
            "ownerEpoch": 1,
            "status": status,
            "createdAt": updated_at,
            "updatedAt": updated_at
        });
        if let Some(p) = parent {
            val["parentTaskId"] = json!(p);
        }
        if let Some(r) = role {
            val["subagentRole"] = json!(r);
        }
        if let Some(q) = waiting_question {
            val["waitingQuestion"] = json!(q);
        }
        serde_json::from_value(val).unwrap()
    }

    #[test]
    fn short_label_table_covers_overrides_and_runtime_variants() {
        assert_eq!(TASK_STATUS_SHORT_LABEL_TABLE.len(), 17);
        assert!(TASK_STATUS_SHORT_LABEL_TABLE
            .iter()
            .any(|row| row.label == "内部请示中"));
        assert!(TASK_STATUS_SHORT_LABEL_TABLE
            .iter()
            .any(|row| row.label == "待审批"));
        assert!(TASK_STATUS_SHORT_LABEL_TABLE
            .iter()
            .any(|row| row.label == "异常处理中"));
        let ask = sample_task("waiting", true, false);
        assert_eq!(task_status_short_label(&ask), "待你确认");
        let running = sample_task("running", false, false);
        assert_eq!(
            task_effective_status_short_label(&running, Some(AgentRuntimeStatus::Idle)),
            "等待中"
        );
        assert_eq!(
            task_effective_status_short_label(&running, Some(AgentRuntimeStatus::Offline)),
            "空闲"
        );
        assert_eq!(task_effective_status_short_label(&running, None), "运行中");
        assert_eq!(
            task_effective_status_short_label(&running, Some(AgentRuntimeStatus::Busy)),
            "运行中"
        );
    }

    #[test]
    fn resolves_role_display_table_buckets_edges_and_cycle_safe_task_tree() {
        assert_eq!(resolve_role_display_label("global:ceo"), "交互 · CEO");
        assert_eq!(
            resolve_role_display_label("proj-43ed7fd5:explicit"),
            "交互"
        );
        assert_eq!(resolve_role_display_label("tech_master"), "交互 · 技术大师");
        assert_eq!(resolve_role_display_label("proj-1:implicit"), "后台编排");
        assert_eq!(resolve_role_display_label("sub:reviewer"), "后台编排 · Worker");
        assert!(is_role_always_visible("ceo"));
        assert!(is_role_always_visible("explicit"));
        assert!(is_role_always_visible("tech_master"));
        assert!(!is_role_always_visible("implicit"));
        assert!(!is_role_always_visible("worker"));

        let ask = sample_tree_task(
            "t-ask",
            None,
            "waiting",
            None,
            "humanagent:explicit",
            "2026-12-20T01:00:00Z",
            Some("是否确认方案？"),
        );
        let run_old = sample_tree_task(
            "t-run-old",
            None,
            "running",
            None,
            "proj-1:implicit",
            "2026-12-20T01:00:00Z",
            None,
        );
        let run_new = sample_tree_task(
            "t-run-new",
            None,
            "running",
            Some("worker"),
            "proj-1:implicit",
            "2026-12-20T02:00:00Z",
            None,
        );
        let queued = sample_tree_task(
            "t-queued",
            Some("t-run-new"),
            "queued",
            Some("reviewer"),
            "proj-1:implicit",
            "2026-12-20T02:05:00Z",
            None,
        );
        let orphan = sample_tree_task(
            "t-orphan",
            Some("missing-parent"),
            "succeeded",
            None,
            "unknown:custom",
            "2026-12-19T00:00:00Z",
            None,
        );

        assert_eq!(
            classify_task_timeline_bucket(&ask),
            TaskTimelineBucket::Attention
        );
        assert!(is_task_currently_active(&ask));
        assert_eq!(task_effective_edge_css_class(&ask, None), "edge-alert");
        assert_eq!(task_dot_css_class(&ask), "alert");
        assert_eq!(task_status_short_label(&ask), "待你确认");

        assert_eq!(task_effective_edge_css_class(&run_new, None), "edge-live");
        assert_eq!(task_dot_css_class(&run_new), "live");
        assert_eq!(task_status_short_label(&run_new), "运行中");
        assert_eq!(resolve_task_role_badge(&run_new).1, "Worker");

        assert_eq!(task_effective_edge_css_class(&queued, None), "edge-wait");
        assert_eq!(task_dot_css_class(&queued), "wait");
        assert_eq!(task_status_short_label(&queued), "排队中");
        assert_eq!(resolve_task_role_badge(&queued).1, "Worker");

        assert_eq!(
            classify_task_timeline_bucket(&orphan),
            TaskTimelineBucket::History
        );
        assert!(!is_task_currently_active(&orphan));
        assert_eq!(task_effective_edge_css_class(&orphan, None), "edge-done");
        assert_eq!(task_dot_css_class(&orphan), "done");
        assert_eq!(resolve_task_role_badge(&orphan).1, "任务");

        let mut tm_mode_task = orphan.clone();
        tm_mode_task.task_id = "t-tm-mode".into();
        tm_mode_task.agent_key = Some("proj-787818a8:explicit".into());
        tm_mode_task.interactive_mode = Some(ha_types::InteractiveMode::TechMaster);
        assert_eq!(resolve_task_role_badge(&tm_mode_task).1, "交互");

        let forest = build_task_tree_nodes(&[&orphan, &run_old, &queued, &run_new, &ask]);
        let root_ids: Vec<&str> = forest.iter().map(|n| n.task.task_id.as_str()).collect();
        assert_eq!(root_ids, vec!["t-ask", "t-run-new", "t-run-old", "t-orphan"]);
        assert_eq!(forest[1].children.len(), 1);
        assert_eq!(forest[1].children[0].task.task_id, "t-queued");
    }

    #[test]
    fn live_journal_transient_step_and_head_visual_tables_are_exhaustive() {
        assert_eq!(LIVE_JOURNAL_TRANSIENT_STEP_TABLE.len(), 23);
        assert_eq!(
            resolve_inline_error_card_mode(true, true, Some("recoverable_infra")),
            InlineErrorCardMode::Hidden
        );
        assert_eq!(
            resolve_inline_error_card_mode(true, false, Some("recoverable_infra")),
            InlineErrorCardMode::RootAutoRecoveryPending
        );
        assert_eq!(
            resolve_inline_error_card_mode(true, false, Some("terminal_logic")),
            InlineErrorCardMode::RootActionRequired
        );
        assert_eq!(
            resolve_ui_resume_http_op(Some(TaskStatus::Failed)),
            "reopen"
        );
        assert_eq!(
            resolve_ui_resume_http_op(Some(TaskStatus::Stopped)),
            "reopen"
        );
        assert_eq!(
            resolve_ui_resume_http_op(Some(TaskStatus::Waiting)),
            "resume"
        );
        for row in LIVE_JOURNAL_TRANSIENT_STEP_TABLE {
            assert_eq!(resolve_live_journal_transient_step(row.kind), Some(row));
        }
        let err_rule = resolve_live_journal_transient_step("task.error").unwrap();
        assert_eq!(err_rule.action, LiveJournalStepAction::RecordTerminalFailure);
        assert_eq!(err_rule.status_step_status, "fail");
        assert_eq!(err_rule.fallback_note, "推理执行失败");
        let stall_rule = resolve_live_journal_transient_step("task.stalled").unwrap();
        assert_eq!(stall_rule.action, LiveJournalStepAction::Keep);
        assert_eq!(stall_rule.status_step_status, "");
        assert_eq!(stall_rule.fallback_note, "");
        assert!(!resolve_task_anomaly_event("task.stalled").unwrap().is_anomaly);
        assert!(!resolve_task_anomaly_event("task.state_anomaly").unwrap().is_anomaly);
        assert!(resolve_error_recovery_hint(false, Some("recoverable_with_provider_switch")).contains("切换模型"));
        assert!(resolve_error_recovery_hint(true, None).contains("支持重试"));
        assert!(resolve_error_recovery_hint(false, None).contains("恢复继续"));
        assert!(!is_human_origin_task_input(None, "managed_exec"));
        assert!(!is_human_origin_task_input(None, "task_outcome"));
        assert!(!is_human_origin_task_input(None, "ticket_wakeup"));
        assert!(!is_human_origin_task_input(None, "manager_supervision"));
        assert!(!is_human_origin_task_input(Some(false), "chat"));
        assert!(is_human_origin_task_input(Some(true), "managed_exec"));
        assert!(is_human_origin_task_input(None, "chat"));
        assert_eq!(resolve_live_journal_transient_step("task.unknown_event"), None);
        assert_eq!(resolve_live_journal_transient_step("task.manager_supervision").unwrap().action, LiveJournalStepAction::ClearTransientError);
        assert_eq!(resolve_live_journal_transient_step("task.retry_resumed").unwrap().action, LiveJournalStepAction::ClearTransientError);
        assert_eq!(resolve_live_journal_transient_step("provider.failover").unwrap().action, LiveJournalStepAction::ClearTransientError);
        assert_eq!(resolve_task_anomaly_event("task.error").unwrap().clears_reasoning_stream, true);
        assert_eq!(resolve_task_anomaly_event("task.started").unwrap().clears_anomaly, true);
        for kind in [
            "model.text",
            "model.reasoning",
            "model.request",
            "tool.call",
            "tool.result",
            "task.queued",
            "task.reopened",
            "task.resumed",
            "task.retry_resumed",
            "provider.failover",
            "task.manager_supervision",
        ] {
            assert!(
                resolve_task_anomaly_event(kind).is_some_and(|r| r.clears_anomaly && !r.is_anomaly),
                "{kind} must clear stale task anomalies"
            );
        }
        assert!(task_status_allows_transient_error("running"));
        assert!(task_status_allows_transient_error("queued"));
        assert!(task_status_allows_transient_error("created"));
        assert!(!task_status_allows_transient_error("ready_for_review"));
        assert!(!task_status_allows_transient_error("waiting"));
        assert!(!task_status_allows_transient_error("succeeded"));
        assert!(!task_status_allows_transient_error("failed"));

        assert_eq!(LIVE_STREAM_HEAD_VISUAL_TABLE.len(), 8);
        for has_transient_error in [false, true] {
            for is_abnormal in [false, true] {
                for is_running in [false, true] {
                    let got = resolve_live_stream_head_visual(
                        has_transient_error,
                        is_abnormal,
                        is_running,
                    );
                    if has_transient_error || is_abnormal {
                        assert_eq!(got.icon_kind, "error");
                        assert!(!got.icon_spinning);
                        assert_eq!(got.head_cls, "v2-live-stream-head is-error");
                        assert_eq!(got.title_cls, "v2-live-stream-title is-error");
                    } else if is_running {
                        assert_eq!(got.icon_kind, "spinner");
                        assert!(got.icon_spinning);
                        assert_eq!(got.head_cls, "v2-live-stream-head");
                        assert_eq!(got.title_cls, "v2-live-stream-title is-shimmer");
                    } else {
                        assert_eq!(got.icon_kind, "check");
                        assert!(!got.icon_spinning);
                        assert_eq!(got.head_cls, "v2-live-stream-head");
                        assert_eq!(got.title_cls, "v2-live-stream-title");
                    }
                }
            }
        }
    }

    #[test]
    fn ui_http_error_and_sse_approval_sync_tables_cover_stale_approval_and_labels() {
        assert_eq!(
            resolve_ui_http_error_disposition(
                "op:task.approve:task-456e2f08",
                400,
                Some("当前任务未处于等待/阻塞审批态")
            ),
            UiHttpErrorDisposition::ReconcileStaleApproval
        );
        assert_eq!(
            resolve_ui_http_error_disposition(
                "op:task.approve:task-456e2f08",
                409,
                Some("pending approval state changed concurrently")
            ),
            UiHttpErrorDisposition::ReconcileStaleApproval
        );
        assert_eq!(
            resolve_ui_http_error_disposition("a11y_status", 500, Some("err")),
            UiHttpErrorDisposition::SilentIgnore
        );
        assert_eq!(
            resolve_ui_http_error_disposition("some_poll", 404, None),
            UiHttpErrorDisposition::SilentIgnore
        );
        assert_eq!(
            resolve_ui_http_error_disposition("op:task.stop:task-xyz", 500, Some("内部调度异常")),
            UiHttpErrorDisposition::ShowUserError
        );
        assert_eq!(
            format_ui_http_error_notice("op:task.stop:task-xyz", 500, Some("内部调度异常")),
            "任务操作失败：内部调度异常"
        );
        assert_eq!(
            format_ui_http_error_notice("op:task.approve:task-1", 400, None),
            "审批操作失败 (HTTP 400)"
        );
        assert_eq!(
            format_ui_http_error_notice("custom_unknown", 502, Some("bad gateway")),
            "操作失败：bad gateway"
        );
        assert_eq!(
            resolve_sse_approval_sync_plan(false, true, false, false, false, false),
            SseApprovalSyncPlan {
                prune_local_approval: true,
                refresh_inbox: true,
                refresh_snapshot: true,
            }
        );
        assert_eq!(
            resolve_sse_approval_sync_plan(false, true, true, false, true, false),
            SseApprovalSyncPlan {
                prune_local_approval: false,
                refresh_inbox: true,
                refresh_snapshot: false,
            }
        );
        assert_eq!(
            resolve_sse_approval_sync_plan(false, false, false, false, true, true),
            SseApprovalSyncPlan {
                prune_local_approval: true,
                refresh_inbox: true,
                refresh_snapshot: true,
            }
        );
        assert_eq!(
            resolve_sse_approval_sync_plan(false, false, false, false, false, false),
            SseApprovalSyncPlan {
                prune_local_approval: false,
                refresh_inbox: false,
                refresh_snapshot: false,
            }
        );
    }

    #[test]
    fn task_runtime_online_table_includes_live_non_offline_and_excludes_offline_archived_terminal() {
        let mk = |status: TaskStatus, archived: bool| -> TaskSnapshot {
            serde_json::from_value(serde_json::json!({
                "taskId": "t-online",
                "title": "Online check",
                "directive": "d",
                "projectId": "p1",
                "agentKey": "p1:implicit",
                "ownerEpoch": 1,
                "status": status,
                "archived": archived,
                "createdAt": "2026-12-28T00:00:00Z",
                "updatedAt": "2026-12-28T00:00:00Z"
            }))
            .unwrap()
        };
        assert!(is_task_runtime_online(&mk(TaskStatus::Running, false), Some(AgentRuntimeStatus::Busy)));
        assert!(is_task_runtime_online(&mk(TaskStatus::Queued, false), Some(AgentRuntimeStatus::Idle)));
        assert!(is_task_runtime_online(&mk(TaskStatus::Waiting, false), Some(AgentRuntimeStatus::Idle)));
        assert!(is_task_runtime_online(&mk(TaskStatus::Running, false), None));
        assert!(!is_task_runtime_online(&mk(TaskStatus::Running, false), Some(AgentRuntimeStatus::Offline)));
        assert!(!is_task_runtime_online(&mk(TaskStatus::Queued, false), Some(AgentRuntimeStatus::Offline)));
        assert!(!is_task_runtime_online(&mk(TaskStatus::Running, true), Some(AgentRuntimeStatus::Busy)));
        assert!(!is_task_runtime_online(&mk(TaskStatus::Succeeded, false), Some(AgentRuntimeStatus::Idle)));
        assert!(!is_task_runtime_online(&mk(TaskStatus::Failed, false), Some(AgentRuntimeStatus::Idle)));
        assert!(!is_task_runtime_online(&mk(TaskStatus::Stopped, false), None));
    }

    #[test]
    fn global_workers_distribution_counts_only_running_and_separates_pending_queue() {
        let mut store = crate::store::UiV2AppStore::new(1440);
        crate::live_sync::clear_demo_seeds_for_live_mode(&mut store);
        store.projects = vec![
            crate::store::WorkspaceProjectEntry {
                id: "proj-a".into(),
                name: "Alpha".into(),
                raw_name: "Alpha".into(),
                workspace_id: "ws-a".into(),
                workspace_group: "WS".into(),
                host_id: "local".into(),
                cwd: "/srv/alpha".into(),
                pinned: false,
                paused: false,
                high_concurrency: false,
                max_concurrency: 1,
                berserk_mode: false,
                auto_dispatch_bugs_enabled: false,
                auto_dispatch_idle_threshold: 0,
                auto_dispatch_cooldown_secs: 0,
                running_count: 0,
                alert_count: 0,
                explicit_agent_key: "proj-a:explicit".into(),
                is_self_source: false,
                agents: Vec::new(),
            },
            crate::store::WorkspaceProjectEntry {
                id: "proj-idle".into(),
                name: "apktry".into(),
                raw_name: "apktry".into(),
                workspace_id: "ws-b".into(),
                workspace_group: "WS".into(),
                host_id: "local".into(),
                cwd: "/srv/apktry".into(),
                pinned: false,
                paused: false,
                high_concurrency: false,
                max_concurrency: 1,
                berserk_mode: false,
                auto_dispatch_bugs_enabled: false,
                auto_dispatch_idle_threshold: 0,
                auto_dispatch_cooldown_secs: 0,
                running_count: 0,
                alert_count: 0,
                explicit_agent_key: "proj-idle:explicit".into(),
                is_self_source: false,
                agents: Vec::new(),
            },
        ];
        let mk = |tid: &str, pid: &str, ak: &str, role: Option<&str>, status: &str, sid: Option<&str>, rt: AgentRuntimeStatus| {
            let mut v = serde_json::json!({
                "taskId": tid,
                "title": tid,
                "directive": "d",
                "projectId": pid,
                "agentKey": ak,
                "currentOwner": ak,
                "subagentRole": role,
                "ownerEpoch": 1,
                "status": status,
                "createdAt": "2026-12-28T10:00:00Z",
                "updatedAt": "2026-12-28T10:01:00Z"
            });
            if let Some(s) = sid {
                v["sessionId"] = serde_json::json!(s);
            }
            let snap: TaskSnapshot = serde_json::from_value(v).unwrap();
            (snap, rt)
        };
        for (snap, rt) in [
            mk("t-w1", "proj-a", "proj-a:implicit", Some("worker"), "running", Some("tkt-ceo-0044"), AgentRuntimeStatus::Busy),
            mk("t-rev", "proj-a", "proj-a:implicit", Some("reviewer"), "running", Some("main"), AgentRuntimeStatus::Busy),
            mk("t-wait", "proj-a", "proj-a:explicit", None, "waiting", Some("tkt-ceo-0044"), AgentRuntimeStatus::Idle),
            mk("t-blk", "proj-a", "proj-a:implicit", Some("worker"), "blocked", Some("main"), AgentRuntimeStatus::Idle),
            mk("t-patrol-q", "proj-idle", "global:patrol", None, "queued", None, AgentRuntimeStatus::Idle),
            mk("t-mem-q", "proj-a", "global:memory", None, "queued", None, AgentRuntimeStatus::Idle),
            mk("t-ceo-run", "global", "global:implicit", Some("worker"), "running", Some("main"), AgentRuntimeStatus::Busy),
            mk("t-offline", "proj-a", "proj-a:implicit", Some("worker"), "running", Some("main"), AgentRuntimeStatus::Offline),
        ] {
            let tid = snap.task_id.clone();
            store.sse_store.upsert_task_snapshot(None, snap);
            store.task_runtime_status.insert(tid, rt);
        }

        let dist = build_global_workers_distribution(&store);
        assert_eq!(dist.running_total, 3);
        assert_eq!(dist.waiting_total, 1);
        assert_eq!(dist.queued_total, 2);
        assert_eq!(dist.blocked_total, 1);
        assert_eq!(dist.project_running_count("proj-a"), 2);
        assert_eq!(dist.project_running_count("proj-idle"), 0, "queued patrol must NOT count as running worker");
        assert_eq!(dist.ceo_running_count(), 1);
        assert_eq!(dist.ceo_running_count() + dist.project_running_count("proj-a") + dist.project_running_count("proj-idle"), dist.running_total);

        let html = render_global_workers_drawer(&store);
        assert!(html.contains(r#"data-global-workers-drawer="1""#));
        assert!(html.contains("各项目运行中分布"));
        assert!(html.contains("等待与排队中（不计入运行中 Workers）"));
        assert!(html.contains("工单 tkt-ceo-0044"));
        assert!(html.contains("后台巡检"));
        assert!(html.contains("后台记忆"));
        assert!(html.contains(r#"data-select-project="proj-a""#));
        assert!(html.contains(r#"data-drill-task="t-w1""#));
    }
}

/// Single-owner optimistic view-model status string setter for UI live-sync projections.
pub fn set_ui_optimistic_status(slot: &mut String, next: &str) {
    *slot = next.to_string();
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct GlobalWorkerRoleRule {
    role_key: &'static str,
    role_label: &'static str,
    short_label: &'static str,
    order: u8,
}

// @table:config object=GlobalWorkerRole module=task_fsm_gate_op
const GLOBAL_WORKER_ROLE_TABLE: &[GlobalWorkerRoleRule] = &[
    GlobalWorkerRoleRule { role_key: "worker",      role_label: "Worker",          short_label: "Worker",       order: 0 },
    GlobalWorkerRoleRule { role_key: "reviewer",    role_label: "Reviewer",        short_label: "Reviewer",     order: 1 },
    GlobalWorkerRoleRule { role_key: "implicit",    role_label: "后台编排",         short_label: "编排",          order: 2 },
    GlobalWorkerRoleRule { role_key: "tech_master", role_label: "技术大师",         short_label: "技术大师",      order: 3 },
    GlobalWorkerRoleRule { role_key: "explicit",    role_label: "交互 Agent",       short_label: "交互",          order: 4 },
    GlobalWorkerRoleRule { role_key: "patrol",      role_label: "巡检 Patrol",      short_label: "巡检",          order: 5 },
    GlobalWorkerRoleRule { role_key: "memory",      role_label: "记忆 Memory",      short_label: "记忆",          order: 6 },
    GlobalWorkerRoleRule { role_key: "ceo",         role_label: "CEO 总控",         short_label: "CEO",          order: 7 },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct GlobalWorkerStatusRule {
    status_key: &'static str,
    status_label: &'static str,
    dot_cls: &'static str,
    order: u8,
}

// @table:config object=GlobalWorkerStatus module=task_fsm_gate_op
const GLOBAL_WORKER_STATUS_TABLE: &[GlobalWorkerStatusRule] = &[
    GlobalWorkerStatusRule { status_key: "running", status_label: "运行中", dot_cls: "live",  order: 0 },
    GlobalWorkerStatusRule { status_key: "blocked", status_label: "受阻",   dot_cls: "alert", order: 1 },
    GlobalWorkerStatusRule { status_key: "queued",  status_label: "排队中", dot_cls: "idle",  order: 2 },
    GlobalWorkerStatusRule { status_key: "waiting", status_label: "等待中", dot_cls: "wait",  order: 3 },
];

fn classify_global_worker_role_parts(
    sub: Option<ha_types::SubagentRole>,
    raw_agent_key: &str,
) -> &'static GlobalWorkerRoleRule {
    let ak = raw_agent_key.trim();
    let key = if sub == Some(ha_types::SubagentRole::Worker) {
        "worker"
    } else if sub == Some(ha_types::SubagentRole::Reviewer) {
        "reviewer"
    } else if ak == "global:patrol" {
        "patrol"
    } else if ak == "global:memory" {
        "memory"
    } else if ak == "global:ceo" {
        "ceo"
    } else if ak.ends_with(":tech_master") {
        "tech_master"
    } else if ak.ends_with(":explicit") {
        "explicit"
    } else {
        "implicit"
    };
    appsdk_table_engine::find_rule(GLOBAL_WORKER_ROLE_TABLE, |r| r.role_key == key)
        .ok()
        .flatten()
        .unwrap_or(&GLOBAL_WORKER_ROLE_TABLE[2])
}

fn classify_global_worker_role(snap: &TaskSnapshot) -> &'static GlobalWorkerRoleRule {
    let ak = snap
        .agent_key
        .as_deref()
        .or(snap.current_owner.as_deref())
        .unwrap_or("");
    classify_global_worker_role_parts(snap.policy_subagent_role(), ak)
}

fn classify_global_worker_status(
    snap: &TaskSnapshot,
    is_working: bool,
) -> &'static GlobalWorkerStatusRule {
    let key = if is_working {
        "running"
    } else {
        match snap.status {
            TaskStatus::Blocked => "blocked",
            TaskStatus::Queued => "queued",
            TaskStatus::Waiting | TaskStatus::Running => "waiting",
            _ => "waiting",
        }
    };
    appsdk_table_engine::find_rule(GLOBAL_WORKER_STATUS_TABLE, |r| r.status_key == key)
        .ok()
        .flatten()
        .unwrap_or(&GLOBAL_WORKER_STATUS_TABLE[3])
}

fn format_global_worker_session_label(role_key: &str, raw_sid: Option<&str>) -> String {
    let sid = raw_sid.map(str::trim).unwrap_or("");
    if role_key == "patrol" && (sid.is_empty() || sid == ha_types::DEFAULT_MAIN_SESSION_ID) {
        return "后台巡检".to_string();
    }
    if role_key == "memory" && (sid.is_empty() || sid == ha_types::DEFAULT_MAIN_SESSION_ID) {
        return "后台记忆".to_string();
    }
    if sid.starts_with("tkt-") {
        return format!("工单 {sid}");
    }
    if sid.is_empty() || sid == ha_types::DEFAULT_MAIN_SESSION_ID {
        return "主会话".to_string();
    }
    format!("会话 {sid}")
}

/// Resolves the sidebar project bucket id for an online task (`None` maps to CEO/global).
pub fn resolve_online_task_project_bucket<'a>(
    store: &'a crate::store::UiV2AppStore,
    task: &TaskSnapshot,
) -> Option<&'a str> {
    store
        .projects
        .iter()
        .find(|proj| store.task_belongs_to_project(task, &proj.id))
        .map(|proj| proj.id.as_str())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GlobalWorkerTaskItem {
    pub task_id: String,
    pub title: String,
    pub role_key: &'static str,
    pub role_label: &'static str,
    pub status_key: &'static str,
    pub status_label: &'static str,
    pub dot_cls: &'static str,
    pub status_order: u8,
    pub session_label: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GlobalWorkerProjectGroup {
    pub project_id: String,
    pub project_name: String,
    pub is_global: bool,
    pub running: usize,
    pub waiting: usize,
    pub queued: usize,
    pub blocked: usize,
    pub tasks: Vec<GlobalWorkerTaskItem>,
}

impl GlobalWorkerProjectGroup {
    pub fn total(&self) -> usize {
        self.tasks.len()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OnlineHoldCategory {
    HumanTodo,
    ScheduledTimer,
    BackgroundStandby,
}

#[derive(Debug, Clone, Copy)]
pub struct OnlineHoldCategoryRule {
    pub is_human_todo: Option<bool>,
    pub is_scheduled_timer: Option<bool>,
    pub category: OnlineHoldCategory,
}

// @table:decisions object=UiV2OnlineHoldCategory kind=online_hold_category module=task_fsm_gate_op
pub const ONLINE_HOLD_CATEGORY_TABLE: &[OnlineHoldCategoryRule] = &[
    OnlineHoldCategoryRule {
        is_human_todo: Some(true),
        is_scheduled_timer: None,
        category: OnlineHoldCategory::HumanTodo,
    },
    OnlineHoldCategoryRule {
        is_human_todo: Some(false),
        is_scheduled_timer: Some(true),
        category: OnlineHoldCategory::ScheduledTimer,
    },
    OnlineHoldCategoryRule {
        is_human_todo: Some(false),
        is_scheduled_timer: Some(false),
        category: OnlineHoldCategory::BackgroundStandby,
    },
];

pub fn classify_online_hold_category(
    task: &TaskSnapshot,
    is_timer: bool,
) -> OnlineHoldCategory {
    let is_human = is_human_decision_required(task);
    appsdk_table_engine::find_rule(ONLINE_HOLD_CATEGORY_TABLE, |r| {
        r.is_human_todo.is_none_or(|v| v == is_human)
            && r.is_scheduled_timer.is_none_or(|v| v == is_timer)
    })
    .ok()
    .flatten()
    .map(|r| r.category)
    .unwrap_or(OnlineHoldCategory::BackgroundStandby)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GlobalWorkersDistribution {
    pub running_total: usize,
    pub waiting_total: usize,
    pub queued_total: usize,
    pub blocked_total: usize,
    pub running_role_counts: Vec<(&'static str, usize)>,
    pub running_groups: Vec<GlobalWorkerProjectGroup>,
    pub pending_groups: Vec<GlobalWorkerProjectGroup>,
    project_running_map: std::collections::BTreeMap<String, usize>,
    ceo_running: usize,
    project_waiting_map: std::collections::BTreeMap<String, usize>,
    ceo_waiting: usize,
    project_timer_map: std::collections::BTreeMap<String, usize>,
    ceo_timer: usize,
    pub working_task_ids: std::collections::BTreeSet<String>,
}

impl GlobalWorkersDistribution {
    pub fn project_running_count(&self, project_id: &str) -> usize {
        self.project_running_map.get(project_id).copied().unwrap_or(0)
    }

    pub fn ceo_running_count(&self) -> usize {
        self.ceo_running
    }

    pub fn project_waiting_count(&self, project_id: &str) -> usize {
        self.project_waiting_map.get(project_id).copied().unwrap_or(0)
    }

    pub fn ceo_waiting_count(&self) -> usize {
        self.ceo_waiting
    }

    pub fn project_timer_task_count(&self, project_id: &str) -> usize {
        self.project_timer_map.get(project_id).copied().unwrap_or(0)
    }

    pub fn ceo_timer_task_count(&self) -> usize {
        self.ceo_timer
    }

    pub fn is_task_working(&self, task_id: &str) -> bool {
        self.working_task_ids.contains(task_id)
    }

    pub fn non_running_total(&self) -> usize {
        self.waiting_total + self.queued_total + self.blocked_total
    }
}

/// Single-owner projection of all online tasks split strictly into genuinely executing
/// (`running`) Workers versus non-executing (`HumanTodo`, `ScheduledTimer`, `BackgroundStandby`).
/// Prefers the backend's `AuthoritativeStatusProjection` (`S11_BOARD_PROJECTION`) when present
/// so incomplete task slices never undercount active workers.
/// Guarantees `running_total == ceo_running_count() + sum(project_running_count())`.
pub fn build_global_workers_distribution(
    store: &crate::store::UiV2AppStore,
) -> GlobalWorkersDistribution {
    let mut running_total = 0usize;
    let mut waiting_total = 0usize;
    let mut queued_total = 0usize;
    let mut blocked_total = 0usize;
    let mut ceo_running = 0usize;
    let mut project_running_map: std::collections::BTreeMap<String, usize> =
        std::collections::BTreeMap::new();
    let mut ceo_waiting = 0usize;
    let mut project_waiting_map: std::collections::BTreeMap<String, usize> =
        std::collections::BTreeMap::new();
    let mut ceo_timer = 0usize;
    let mut project_timer_map: std::collections::BTreeMap<String, usize> =
        std::collections::BTreeMap::new();
    let mut working_task_ids: std::collections::BTreeSet<String> =
        std::collections::BTreeSet::new();
    let mut role_counts_arr = [0usize; 8];
    let mut running_buckets: std::collections::BTreeMap<String, GlobalWorkerProjectGroup> =
        std::collections::BTreeMap::new();
    let mut pending_buckets: std::collections::BTreeMap<String, GlobalWorkerProjectGroup> =
        std::collections::BTreeMap::new();
    let mut counted_running_ids: std::collections::BTreeSet<String> =
        std::collections::BTreeSet::new();

    let push_item = |buckets: &mut std::collections::BTreeMap<String, GlobalWorkerProjectGroup>,
                     proj_id: String,
                     proj_name: String,
                     is_global: bool,
                     item: GlobalWorkerTaskItem| {
        let st_key = item.status_key;
        let grp = buckets
            .entry(proj_id.clone())
            .or_insert_with(|| GlobalWorkerProjectGroup {
                project_id: proj_id,
                project_name: proj_name,
                is_global,
                running: 0,
                waiting: 0,
                queued: 0,
                blocked: 0,
                tasks: Vec::new(),
            });
        match st_key {
            "running" => grp.running += 1,
            "blocked" => grp.blocked += 1,
            "queued" => grp.queued += 1,
            _ => grp.waiting += 1,
        }
        grp.tasks.push(item);
    };

    let auth_proj = store.authoritative_projection.as_ref();
    let auth_is_behind = auth_proj
        .is_some_and(|p| store.sse_store.last_tasks_version() > p.tasks_version);
    if let Some(proj) = auth_proj {
        for (auth_pid, p_proj) in &proj.projects {
            for rt in &p_proj.reasoning_tasks {
                let Some(tid) = rt.task_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) else {
                    continue;
                };
                let snap_opt = store.sse_store.get_task(tid);
                if snap_opt.is_some_and(|s| s.archived || s.status.is_terminal()) {
                    continue;
                }
                if auth_is_behind {
                    if let Some(snap) = snap_opt {
                        if !crate::ops::is_task_runtime_actively_working(
                            snap,
                            store.task_runtime_status_for(&snap.task_id),
                        ) {
                            continue;
                        }
                    }
                }
                if !counted_running_ids.insert(tid.to_string()) {
                    continue;
                }
                working_task_ids.insert(tid.to_string());
                let (proj_id, proj_name, is_global) = if store.projects.iter().any(|p| p.id == *auth_pid) {
                    (
                        auth_pid.clone(),
                        store.project_display_name(Some(auth_pid), None),
                        false,
                    )
                } else if let Some(pid) =
                    snap_opt.and_then(|s| resolve_online_task_project_bucket(store, s))
                {
                    (
                        pid.to_string(),
                        store.project_display_name(Some(pid), None),
                        false,
                    )
                } else {
                    ("global".to_string(), "CEO · 全局".to_string(), true)
                };

                let (title, role, session_label, updated_at) = if let Some(task) = snap_opt {
                    let role = classify_global_worker_role(task);
                    let title_trimmed = task.title.trim();
                    let title = if title_trimmed.is_empty() {
                        rt.title
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .unwrap_or(&task.task_id)
                            .to_string()
                    } else {
                        title_trimmed.to_string()
                    };
                    (
                        title,
                        role,
                        format_global_worker_session_label(
                            role.role_key,
                            task.session_id.as_deref(),
                        ),
                        task.updated_at.clone(),
                    )
                } else {
                    let role = classify_global_worker_role_parts(rt.subagent_role, &rt.agent_key);
                    let title = rt
                        .title
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or(tid)
                        .to_string();
                    let session_label = if role.role_key == "worker" {
                        "后台执行".to_string()
                    } else {
                        format_global_worker_session_label(role.role_key, None)
                    };
                    (title, role, session_label, String::new())
                };

                running_total += 1;
                role_counts_arr[role.order as usize] += 1;
                if is_global {
                    ceo_running += 1;
                } else {
                    *project_running_map.entry(proj_id.clone()).or_insert(0) += 1;
                }
                push_item(
                    &mut running_buckets,
                    proj_id,
                    proj_name,
                    is_global,
                    GlobalWorkerTaskItem {
                        task_id: tid.to_string(),
                        title,
                        role_key: role.role_key,
                        role_label: role.role_label,
                        status_key: "running",
                        status_label: "运行中",
                        dot_cls: "live",
                        status_order: 0,
                        session_label,
                        updated_at,
                    },
                );
            }
        }
    }

    let allow_delta_running = auth_proj
        .is_none_or(|p| store.sse_store.last_tasks_version() > p.tasks_version);

    for task in store.sse_store.tasks().values() {
        if counted_running_ids.contains(&task.task_id) || !store.is_task_online(task) {
            continue;
        }
        let is_working = allow_delta_running && store.is_task_actually_working(task);
        let role = classify_global_worker_role(task);
        let st = classify_global_worker_status(task, is_working);
        let bucket_opt = resolve_online_task_project_bucket(store, task);
        let (proj_id, proj_name, is_global) = match bucket_opt {
            Some(pid) => (
                pid.to_string(),
                store.project_display_name(Some(pid), None),
                false,
            ),
            None => ("global".to_string(), "CEO · 全局".to_string(), true),
        };
        let title_trimmed = task.title.trim();
        let item = GlobalWorkerTaskItem {
            task_id: task.task_id.clone(),
            title: if title_trimmed.is_empty() {
                task.task_id.clone()
            } else {
                title_trimmed.to_string()
            },
            role_key: role.role_key,
            role_label: role.role_label,
            status_key: st.status_key,
            status_label: st.status_label,
            dot_cls: st.dot_cls,
            status_order: st.order,
            session_label: format_global_worker_session_label(
                role.role_key,
                task.session_id.as_deref(),
            ),
            updated_at: task.updated_at.clone(),
        };

        if is_working {
            running_total += 1;
            working_task_ids.insert(task.task_id.clone());
            role_counts_arr[role.order as usize] += 1;
            if is_global {
                ceo_running += 1;
            } else {
                *project_running_map.entry(proj_id.clone()).or_insert(0) += 1;
            }
            push_item(&mut running_buckets, proj_id, proj_name, is_global, item);
        } else {
            let is_timer = store.is_task_waiting_on_timer(&task.task_id);
            match classify_online_hold_category(task, is_timer) {
                OnlineHoldCategory::HumanTodo => {}
                OnlineHoldCategory::ScheduledTimer => {
                    if is_global {
                        ceo_timer += 1;
                    } else {
                        *project_timer_map.entry(proj_id.clone()).or_insert(0) += 1;
                    }
                }
                OnlineHoldCategory::BackgroundStandby => {
                    if is_global {
                        ceo_waiting += 1;
                    } else {
                        *project_waiting_map.entry(proj_id.clone()).or_insert(0) += 1;
                    }
                }
            }
            match st.status_key {
                "blocked" => blocked_total += 1,
                "queued" => queued_total += 1,
                _ => waiting_total += 1,
            }
            push_item(&mut pending_buckets, proj_id, proj_name, is_global, item);
        }
    }

    let finalize_groups = |map: std::collections::BTreeMap<String, GlobalWorkerProjectGroup>| {
        let mut groups: Vec<GlobalWorkerProjectGroup> = map.into_values().collect();
        for g in &mut groups {
            g.tasks.sort_by(|a, b| {
                a.status_order
                    .cmp(&b.status_order)
                    .then_with(|| b.updated_at.cmp(&a.updated_at))
                    .then_with(|| a.task_id.cmp(&b.task_id))
            });
        }
        groups.sort_by(|a, b| {
            b.total()
                .cmp(&a.total())
                .then_with(|| a.is_global.cmp(&b.is_global))
                .then_with(|| a.project_name.cmp(&b.project_name))
        });
        groups
    };

    let running_role_counts = GLOBAL_WORKER_ROLE_TABLE
        .iter()
        .filter_map(|r| {
            let n = role_counts_arr[r.order as usize];
            (n > 0).then_some((r.short_label, n))
        })
        .collect();

    GlobalWorkersDistribution {
        running_total,
        waiting_total,
        queued_total,
        blocked_total,
        running_role_counts,
        running_groups: finalize_groups(running_buckets),
        pending_groups: finalize_groups(pending_buckets),
        project_running_map,
        ceo_running,
        project_waiting_map,
        ceo_waiting,
        project_timer_map,
        ceo_timer,
        working_task_ids,
    }
}

fn render_gw_group_html(grp: &GlobalWorkerProjectGroup, is_running_section: bool) -> String {
    use crate::ops::escape_html;
    let esc_pid = escape_html(&grp.project_id);
    let esc_pname = escape_html(&grp.project_name);
    let mut parts: Vec<String> = Vec::new();
    if grp.running > 0 {
        parts.push(format!("运行 {}", grp.running));
    }
    if grp.blocked > 0 {
        parts.push(format!("受阻 {}", grp.blocked));
    }
    if grp.queued > 0 {
        parts.push(format!("排队 {}", grp.queued));
    }
    if grp.waiting > 0 {
        parts.push(format!("后台待命 {}", grp.waiting));
    }
    let summary = parts.join(" · ");
    let badge_lbl = if is_running_section {
        format!("{} 运行中", grp.total())
    } else {
        format!("{} 项", grp.total())
    };
    let rows: String = grp
        .tasks
        .iter()
        .map(|t| {
            let esc_tid = escape_html(&t.task_id);
            let esc_title = escape_html(&t.title);
            let esc_meta = escape_html(&format!(
                "{} · {} · {}",
                t.role_label, t.status_label, t.session_label
            ));
            format!(
                r#"<button type="button" class="gw-task-row" data-drill-task="{esc_tid}"><span class="dot {dot}" aria-hidden="true"></span><span class="gw-task-main"><span class="gw-task-title">{esc_title}</span><span class="gw-task-meta">{esc_meta}</span></span><span class="gw-task-go">轨迹 ›</span></button>"#,
                dot = t.dot_cls,
            )
        })
        .collect();
    let enter_lbl = if grp.is_global { "进入 CEO ›" } else { "进入项目 ›" };
    format!(
        r#"<section class="gw-group" data-gw-project="{esc_pid}"><div class="gw-group-head"><div class="gw-group-meta"><span class="gw-group-title">{esc_pname}</span><span class="gw-group-sub tabular">{summary}</span></div><div class="gw-group-actions"><span class="gw-group-count tabular">{badge_lbl}</span><button type="button" class="gw-enter-btn" data-select-project="{esc_pid}">{enter_lbl}</button></div></div><div class="gw-task-list">{rows}</div></section>"#
    )
}

pub fn render_global_workers_drawer(store: &crate::store::UiV2AppStore) -> String {
    let dist = build_global_workers_distribution(store);
    let non_running = dist.non_running_total();

    let role_strip = if dist.running_role_counts.is_empty() {
        String::new()
    } else {
        let chips: String = dist
            .running_role_counts
            .iter()
            .map(|(lbl, n)| {
                format!(r#"<span class="gw-role-chip tabular">{lbl} {n}</span>"#)
            })
            .collect();
        format!(r#"<div class="gw-role-strip">{chips}</div>"#)
    };

    let running_body = if dist.running_groups.is_empty() {
        r#"<div class="gw-empty">当前没有正在运行的 Worker。</div>"#.to_string()
    } else {
        dist.running_groups
            .iter()
            .map(|g| render_gw_group_html(g, true))
            .collect::<Vec<_>>()
            .join("")
    };

    let pending_section = if non_running == 0 {
        String::new()
    } else {
        let pending_body = dist
            .pending_groups
            .iter()
            .map(|g| render_gw_group_html(g, false))
            .collect::<Vec<_>>()
            .join("");
        format!(
            r#"<div class="gw-section-head"><span>等待与排队中（不计入运行中 Workers）</span><span class="tabular">{non_running} 项</span></div>{pending_body}"#
        )
    };

    format!(
        r#"<div class="gw-drawer" data-global-workers-drawer="1"><div class="gw-summary"><div class="gw-summary-title tabular">全局运行中 {running} 个</div><div class="gw-summary-sub">顶部与左侧仅统计运行中（{running} 个）；等待与排队任务单独列在下方，不计入运行中 Workers。</div></div><div class="gw-kpi-grid"><div class="gw-kpi-cell"><span class="gw-kpi-label"><span class="dot live" aria-hidden="true"></span>运行中</span><span class="gw-kpi-val tabular">{running}</span></div><div class="gw-kpi-cell"><span class="gw-kpi-label"><span class="dot wait" aria-hidden="true"></span>等待中</span><span class="gw-kpi-val tabular">{waiting}</span></div><div class="gw-kpi-cell"><span class="gw-kpi-label"><span class="dot idle" aria-hidden="true"></span>排队中</span><span class="gw-kpi-val tabular">{queued}</span></div><div class="gw-kpi-cell"><span class="gw-kpi-label"><span class="dot alert" aria-hidden="true"></span>受阻</span><span class="gw-kpi-val tabular">{blocked}</span></div></div>{role_strip}<div class="gw-section-head"><span>各项目运行中分布</span><span class="tabular">{running} 个</span></div>{running_body}{pending_section}</div>"#,
        running = dist.running_total,
        waiting = dist.waiting_total,
        queued = dist.queued_total,
        blocked = dist.blocked_total,
    )
}
