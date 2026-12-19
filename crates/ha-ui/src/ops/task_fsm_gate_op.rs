//! Tier-0 Operator `O11 task_fsm_gate_op`: Direct `TaskSnapshot` Status, Lane & Action Gate Operator.
//!
//! Directly consumes `ha_types::{TaskSnapshot, TaskStatus}` in Rust so the frontend never guesses
//! task status strings, board swimlanes, or enabled action chips. Replaces `status-selector.js`
//! (258L), `task-tree.js` (380L), `task-activity.js` (444L), and `ui-state-dag.js` (300L).

use crate::icons::DotSemantic;
use ha_types::{TaskSnapshot, TaskStatus};
use serde::{Deserialize, Serialize};

/// Five canonical Project Board lanes matching `board-view.js` & `board-projection-chips.js`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BoardLaneId {
    Running,
    ReadyForReview,
    Waiting,
    Completed,
    Archived,
}

impl BoardLaneId {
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

/// Canonical task actions rendered uniformly across live delegated strip, Board cards, Overview, and Tickets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UiTaskAction {
    AskInteract,
    InstructSteer,
    InspectSession,
    OpenGraph,
    StopTask,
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
            Self::InspectSession => "查看会话",
            Self::OpenGraph => "拓扑图",
            Self::StopTask => "停止",
            Self::AcceptClose => "验收关闭",
            Self::ResolveApproval => "审批裁决",
            Self::AnswerPendingAsk => "回答提问",
            Self::ViewReviewReceipt => "查看 Review 留痕",
        }
    }
}

/// Projects `TaskSnapshot` onto one of the 5 Board lanes with zero ad-hoc string heuristics.
pub fn project_task_board_lane(snap: &TaskSnapshot) -> BoardLaneId {
    if snap.archived {
        return BoardLaneId::Archived;
    }
    match snap.status {
        TaskStatus::Running => BoardLaneId::Running,
        TaskStatus::ReadyForReview => BoardLaneId::ReadyForReview,
        TaskStatus::Created | TaskStatus::Queued | TaskStatus::Waiting | TaskStatus::Blocked => {
            BoardLaneId::Waiting
        }
        TaskStatus::Succeeded | TaskStatus::Stopped | TaskStatus::Failed => BoardLaneId::Completed,
    }
}

/// Derives the UI V2 green-normal / red-abnormal / neutral micro-dot for `TaskSnapshot`.
/// - Red (`Abnormal`): failed, blocked, pending approval/human ask, or awaiting manager review/acceptance;
/// - Green (`Normal`): actively running healthy or succeeded cleanly;
/// - Neutral (`None`): queued/created/stopped/archived.
pub fn derive_task_semantic_dot(snap: &TaskSnapshot) -> DotSemantic {
    if snap.pending_approval.is_some()
        || snap.pending_ask.is_some()
        || matches!(
            snap.status,
            TaskStatus::Failed | TaskStatus::Blocked | TaskStatus::ReadyForReview
        )
    {
        return DotSemantic::Abnormal;
    }
    if snap.archived {
        return DotSemantic::None;
    }
    match snap.status {
        TaskStatus::Running | TaskStatus::Succeeded => DotSemantic::Normal,
        TaskStatus::Waiting if snap.waiting_question.is_some() => DotSemantic::Abnormal,
        TaskStatus::Created | TaskStatus::Queued | TaskStatus::Waiting | TaskStatus::Stopped => {
            DotSemantic::None
        }
        TaskStatus::Failed | TaskStatus::Blocked | TaskStatus::ReadyForReview => {
            DotSemantic::Abnormal
        }
    }
}

/// Derives the ordered list of permitted `UiTaskAction` chips for `TaskSnapshot`.
pub fn derive_task_actions(snap: &TaskSnapshot) -> Vec<UiTaskAction> {
    let mut actions = Vec::with_capacity(6);
    if snap.pending_approval.is_some() {
        actions.push(UiTaskAction::ResolveApproval);
    }
    if snap.pending_ask.is_some() {
        actions.push(UiTaskAction::AnswerPendingAsk);
    }
    if snap.status.is_live() {
        actions.push(UiTaskAction::AskInteract);
        actions.push(UiTaskAction::InstructSteer);
    }
    actions.push(UiTaskAction::InspectSession);
    actions.push(UiTaskAction::OpenGraph);
    if !snap.review_receipts.is_empty() {
        actions.push(UiTaskAction::ViewReviewReceipt);
    }
    if snap.status == TaskStatus::ReadyForReview
        || (snap.requires_manager_acceptance && snap.status == TaskStatus::Succeeded && snap.closed_at.is_none())
    {
        actions.push(UiTaskAction::AcceptClose);
    }
    if matches!(
        snap.status,
        TaskStatus::Created
            | TaskStatus::Queued
            | TaskStatus::Running
            | TaskStatus::Waiting
            | TaskStatus::Blocked
    ) {
        actions.push(UiTaskAction::StopTask);
    }
    actions
}

/// Aggregates global CEO floating orb pulse state across all visible tasks (`green` = healthy, `red` = needs decision).
pub fn aggregate_ceo_pulse<'a, I>(tasks: I, global_paused: bool) -> (DotSemantic, u32)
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
            || matches!(t.status, TaskStatus::Blocked | TaskStatus::ReadyForReview | TaskStatus::Failed)
        {
            attention_count = attention_count.saturating_add(1);
        }
    }
    if attention_count > 0 {
        (DotSemantic::Abnormal, attention_count)
    } else if global_paused {
        (DotSemantic::None, 0)
    } else {
        (DotSemantic::Normal, 0)
    }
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
        assert!(!derive_task_actions(&running).contains(&UiTaskAction::AcceptClose));

        let review = sample_task("ready_for_review", false, true);
        assert_eq!(project_task_board_lane(&review), BoardLaneId::ReadyForReview);
        assert_eq!(derive_task_semantic_dot(&review), DotSemantic::Abnormal);
        let acts = derive_task_actions(&review);
        assert!(acts.contains(&UiTaskAction::AcceptClose));
        assert!(acts.contains(&UiTaskAction::ViewReviewReceipt));

        let asking = sample_task("waiting", true, false);
        let (ceo_dot, cnt) = aggregate_ceo_pulse([&running, &asking], false);
        assert_eq!(ceo_dot, DotSemantic::Abnormal);
        assert_eq!(cnt, 1);
    }
}
