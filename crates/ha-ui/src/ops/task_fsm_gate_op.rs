//! Tier-0 Operator `O11 task_fsm_gate_op`: direct `TaskSnapshot` projection gate.
//!
//! Adapts shared `ha_types::task_projection_core` semantics to UI `IconId` / `DotSemantic` / CSS
//! classes, while distinguishing human-targeted decisions (`requiresHuman: true` / `ask.user`)
//! from internal agent-to-agent escalations (`requiresHuman: false`, e.g. Reviewer -> Explicit).

use crate::icons::{DotSemantic, IconId};
use ha_types::task_projection_core::TaskSemanticDot;
use ha_types::{AgentRuntimeStatus, SubagentRole, TaskSnapshot, TaskStage, TaskStatus};

pub use ha_types::task_projection_core::{
    build_task_tree_nodes, classify_board_lane_snapshot as project_task_board_lane,
    classify_task_timeline_bucket, derive_task_actions, is_role_always_visible,
    is_task_currently_active, resolve_role_display_label, resolve_role_display_row, BoardLane,
    TaskTimelineBucket, TaskTreeNode, UiTaskAction,
};

/// Returns `true` when a `Waiting` / `Blocked` task is an internal agent-to-agent escalation
/// (such as Reviewer / Worker asking Explicit / Lead with `requires_human == false`), which
/// is handled automatically by the upstream agent and must NOT render as a red human alert.
pub fn is_internal_agent_escalation(snap: &TaskSnapshot) -> bool {
    if snap.archived
        || snap.stage == Some(TaskStage::Closed)
        || !matches!(snap.status, TaskStatus::Waiting | TaskStatus::Blocked)
    {
        return false;
    }
    if let Some(ref ap) = snap.pending_approval {
        return !ap.requires_human && ap.current_approver.trim() != "human";
    }
    if snap.error.is_some() {
        return false;
    }
    let internal_role = matches!(
        snap.subagent_role,
        Some(SubagentRole::Reviewer | SubagentRole::Auditor)
    );
    let internal_note = snap.progress_note.as_deref().is_some_and(|n| {
        n.contains("向交互方发起请示") || n.contains("内部请示") || n.contains("内部协调")
    });
    (internal_role && snap.pending_ask.is_none()) || internal_note
}

/// Returns `true` when `snap` is actively waiting on a human decision (`pendingApproval` with
/// `requires_human: true` or human-targeted `pendingAsk` / `waitingQuestion`).
pub fn is_human_decision_required(snap: &TaskSnapshot) -> bool {
    if snap.archived
        || snap.stage == Some(TaskStage::Closed)
        || !matches!(snap.status, TaskStatus::Waiting | TaskStatus::Blocked)
        || is_internal_agent_escalation(snap)
    {
        return false;
    }
    if let Some(ref ap) = snap.pending_approval {
        if ap.requires_human || ap.current_approver.trim() == "human" {
            return true;
        }
    }
    snap.pending_ask.is_some()
        || snap
            .waiting_question
            .as_deref()
            .is_some_and(|q| !q.trim().is_empty())
}

/// UI-level attention check excluding internal agent-to-agent escalations.
pub fn ui_task_needs_human_attention(snap: &TaskSnapshot) -> bool {
    !is_internal_agent_escalation(snap)
        && classify_task_timeline_bucket(snap) == TaskTimelineBucket::Attention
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
pub struct SpaceProjectHeaderStateRule {
    pub has_alert: bool,
    pub has_working: bool,
    pub is_expanded: bool,
    pub priority_rank: u8,
    pub dot_cls: &'static str,
    pub state_cls: &'static str,
    pub show_running_count: bool,
    pub static_label: &'static str,
}

// @table:decisions object=SpaceProjectHeaderState module=task_fsm_gate_op
pub const SPACE_PROJECT_HEADER_STATE_TABLE: &[SpaceProjectHeaderStateRule] = &[
    SpaceProjectHeaderStateRule {
        has_alert: true,
        has_working: false,
        is_expanded: false,
        priority_rank: 0,
        dot_cls: "alert",
        state_cls: " is-alert",
        show_running_count: false,
        static_label: "待确认",
    },
    SpaceProjectHeaderStateRule {
        has_alert: true,
        has_working: false,
        is_expanded: true,
        priority_rank: 0,
        dot_cls: "alert",
        state_cls: " is-alert",
        show_running_count: false,
        static_label: "待确认",
    },
    SpaceProjectHeaderStateRule {
        has_alert: true,
        has_working: true,
        is_expanded: false,
        priority_rank: 0,
        dot_cls: "alert",
        state_cls: " is-alert",
        show_running_count: false,
        static_label: "待确认",
    },
    SpaceProjectHeaderStateRule {
        has_alert: true,
        has_working: true,
        is_expanded: true,
        priority_rank: 0,
        dot_cls: "alert",
        state_cls: " is-alert",
        show_running_count: false,
        static_label: "待确认",
    },
    SpaceProjectHeaderStateRule {
        has_alert: false,
        has_working: true,
        is_expanded: true,
        priority_rank: 1,
        dot_cls: "live",
        state_cls: "",
        show_running_count: false,
        static_label: "",
    },
    SpaceProjectHeaderStateRule {
        has_alert: false,
        has_working: true,
        is_expanded: false,
        priority_rank: 1,
        dot_cls: "live",
        state_cls: " is-live",
        show_running_count: true,
        static_label: "",
    },
    SpaceProjectHeaderStateRule {
        has_alert: false,
        has_working: false,
        is_expanded: false,
        priority_rank: 2,
        dot_cls: "idle",
        state_cls: "",
        show_running_count: false,
        static_label: "空闲",
    },
    SpaceProjectHeaderStateRule {
        has_alert: false,
        has_working: false,
        is_expanded: true,
        priority_rank: 2,
        dot_cls: "idle",
        state_cls: "",
        show_running_count: false,
        static_label: "空闲",
    },
];

pub fn resolve_space_project_header_state(
    has_alert: bool,
    working_count: usize,
    is_expanded: bool,
) -> (u8, &'static str, &'static str, String) {
    let has_working = working_count > 0;
    let rule = appsdk_table_engine::find_rule(SPACE_PROJECT_HEADER_STATE_TABLE, |r| {
        r.has_alert == has_alert && r.has_working == has_working && r.is_expanded == is_expanded
    })
    .ok()
    .flatten();
    match rule {
        Some(r) if r.show_running_count => (
            r.priority_rank,
            r.dot_cls,
            r.state_cls,
            format!("{working_count} 运行"),
        ),
        Some(r) => (
            r.priority_rank,
            r.dot_cls,
            r.state_cls,
            r.static_label.to_string(),
        ),
        None => (2, "idle", "", "空闲".to_string()),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpaceRoleHeaderStateRule {
    pub has_child_rows: bool,
    pub is_current: bool,
    pub slot_busy: bool,
    pub has_direct_alert: bool,
    pub edge_cls: &'static str,
    pub state_cls: &'static str,
    pub label: &'static str,
}

// @table:decisions object=SpaceRoleHeaderState module=task_fsm_gate_op
pub const SPACE_ROLE_HEADER_STATE_TABLE: &[SpaceRoleHeaderStateRule] = &[
    SpaceRoleHeaderStateRule { has_child_rows: true,  is_current: true,  slot_busy: false, has_direct_alert: false, edge_cls: "edge-done",  state_cls: "",          label: "当前"   },
    SpaceRoleHeaderStateRule { has_child_rows: true,  is_current: true,  slot_busy: false, has_direct_alert: true,  edge_cls: "edge-done",  state_cls: "",          label: "当前"   },
    SpaceRoleHeaderStateRule { has_child_rows: true,  is_current: true,  slot_busy: true,  has_direct_alert: false, edge_cls: "edge-done",  state_cls: "",          label: "当前"   },
    SpaceRoleHeaderStateRule { has_child_rows: true,  is_current: true,  slot_busy: true,  has_direct_alert: true,  edge_cls: "edge-done",  state_cls: "",          label: "当前"   },
    SpaceRoleHeaderStateRule { has_child_rows: true,  is_current: false, slot_busy: false, has_direct_alert: false, edge_cls: "edge-done",  state_cls: "",          label: ""       },
    SpaceRoleHeaderStateRule { has_child_rows: true,  is_current: false, slot_busy: false, has_direct_alert: true,  edge_cls: "edge-done",  state_cls: "",          label: ""       },
    SpaceRoleHeaderStateRule { has_child_rows: true,  is_current: false, slot_busy: true,  has_direct_alert: false, edge_cls: "edge-done",  state_cls: "",          label: ""       },
    SpaceRoleHeaderStateRule { has_child_rows: true,  is_current: false, slot_busy: true,  has_direct_alert: true,  edge_cls: "edge-done",  state_cls: "",          label: ""       },
    SpaceRoleHeaderStateRule { has_child_rows: false, is_current: false, slot_busy: false, has_direct_alert: true,  edge_cls: "edge-alert", state_cls: " is-alert", label: "待确认" },
    SpaceRoleHeaderStateRule { has_child_rows: false, is_current: false, slot_busy: true,  has_direct_alert: true,  edge_cls: "edge-alert", state_cls: " is-alert", label: "待确认" },
    SpaceRoleHeaderStateRule { has_child_rows: false, is_current: true,  slot_busy: false, has_direct_alert: true,  edge_cls: "edge-alert", state_cls: " is-alert", label: "待确认" },
    SpaceRoleHeaderStateRule { has_child_rows: false, is_current: true,  slot_busy: true,  has_direct_alert: true,  edge_cls: "edge-alert", state_cls: " is-alert", label: "待确认" },
    SpaceRoleHeaderStateRule { has_child_rows: false, is_current: false, slot_busy: true,  has_direct_alert: false, edge_cls: "edge-live",  state_cls: " is-live",  label: "运行中" },
    SpaceRoleHeaderStateRule { has_child_rows: false, is_current: true,  slot_busy: true,  has_direct_alert: false, edge_cls: "edge-live",  state_cls: " is-live",  label: "运行中" },
    SpaceRoleHeaderStateRule { has_child_rows: false, is_current: true,  slot_busy: false, has_direct_alert: false, edge_cls: "edge-done",  state_cls: "",          label: "当前"   },
    SpaceRoleHeaderStateRule { has_child_rows: false, is_current: false, slot_busy: false, has_direct_alert: false, edge_cls: "edge-done",  state_cls: "",          label: "空闲"   },
];

pub fn resolve_space_role_header_state(
    has_child_rows: bool,
    is_current: bool,
    slot_busy: bool,
    has_direct_alert: bool,
) -> (&'static str, &'static str, &'static str) {
    appsdk_table_engine::find_rule(SPACE_ROLE_HEADER_STATE_TABLE, |r| {
        r.has_child_rows == has_child_rows
            && r.is_current == is_current
            && r.slot_busy == slot_busy
            && r.has_direct_alert == has_direct_alert
    })
    .ok()
    .flatten()
    .map(|r| (r.edge_cls, r.state_cls, r.label))
    .unwrap_or(("edge-done", "", "空闲"))
}

/// Backwards-compatible UI name for the shared `BoardLane` enum.
pub type BoardLaneId = BoardLane;

fn icon_id_for_key(icon_key: &str) -> IconId {
    match icon_key {
        "ceo_home" => IconId::CeoHome,
        "tool_bash" => IconId::ToolBash,
        "tool_audit" => IconId::ToolAudit,
        "panel_design" => IconId::PanelDesign,
        _ => IconId::ToolSubagent,
    }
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
        assert_eq!(resolve_role_display_label("global:ceo"), "CEO 全局总控");
        assert_eq!(
            resolve_role_display_label("proj-43ed7fd5:explicit"),
            "交互 Agent"
        );
        assert_eq!(resolve_role_display_label("tech_master"), "技术大师");
        assert_eq!(resolve_role_display_label("proj-1:implicit"), "后台编排");
        assert_eq!(resolve_role_display_label("sub:reviewer"), "独立 Reviewer");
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
        assert_eq!(resolve_task_role_badge(&queued).1, "审阅");

        assert_eq!(
            classify_task_timeline_bucket(&orphan),
            TaskTimelineBucket::History
        );
        assert!(!is_task_currently_active(&orphan));
        assert_eq!(task_effective_edge_css_class(&orphan, None), "edge-done");
        assert_eq!(task_dot_css_class(&orphan), "done");
        assert_eq!(resolve_task_role_badge(&orphan).1, "任务");

        let forest = build_task_tree_nodes(&[&orphan, &run_old, &queued, &run_new, &ask]);
        let root_ids: Vec<&str> = forest.iter().map(|n| n.task.task_id.as_str()).collect();
        assert_eq!(root_ids, vec!["t-ask", "t-run-new", "t-run-old", "t-orphan"]);
        assert_eq!(forest[1].children.len(), 1);
        assert_eq!(forest[1].children[0].task.task_id, "t-queued");
    }
}
