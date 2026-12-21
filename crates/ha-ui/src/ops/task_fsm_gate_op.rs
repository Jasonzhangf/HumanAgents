//! Tier-0 Operator `O11 task_fsm_gate_op`: direct `TaskSnapshot` projection gate.
//!
//! All bucket, lane, role table, task-tree and action semantics live in the shared pure
//! projection kernel `ha_types::task_projection_core`; this module only adapts the
//! shared semantic types to UI `IconId` / `DotSemantic` / CSS classes.

use crate::icons::{DotSemantic, IconId};
use ha_types::task_projection_core::TaskSemanticDot;
use ha_types::{TaskSnapshot, TaskStatus};

pub use ha_types::task_projection_core::{
    build_task_tree_nodes, classify_board_lane_snapshot as project_task_board_lane,
    classify_task_timeline_bucket, derive_task_actions, is_role_always_visible,
    is_task_currently_active, resolve_role_display_label, resolve_role_display_row,
    BoardLane, TaskTimelineBucket, TaskTreeNode, UiTaskAction,
};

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

/// Maps `TaskSnapshot` to monochrome tree connector edge class.
pub fn task_edge_css_class(snap: &TaskSnapshot) -> &'static str {
    match classify_task_timeline_bucket(snap) {
        TaskTimelineBucket::Attention => "edge-alert",
        TaskTimelineBucket::Active => {
            if snap.status == TaskStatus::Running {
                "edge-live"
            } else {
                "edge-wait"
            }
        }
        TaskTimelineBucket::History | TaskTimelineBucket::Archived => "edge-done",
    }
}

/// Maps `TaskSnapshot` to monochrome/semantic dot class.
pub fn task_dot_css_class(snap: &TaskSnapshot) -> &'static str {
    match classify_task_timeline_bucket(snap) {
        TaskTimelineBucket::Attention => "alert",
        TaskTimelineBucket::Active => {
            if snap.status == TaskStatus::Running {
                "live"
            } else {
                "wait"
            }
        }
        TaskTimelineBucket::History | TaskTimelineBucket::Archived => "done",
    }
}

/// Concise user-facing status label for `TaskSnapshot`.
pub fn task_status_short_label(snap: &TaskSnapshot) -> &'static str {
    if snap.pending_approval.is_some() {
        return "待审批";
    }
    if snap.pending_ask.is_some() {
        return "待你确认";
    }
    match snap.status {
        TaskStatus::Waiting if snap.waiting_question.is_some() => "待你确认",
        TaskStatus::ReadyForReview => "待验收",
        TaskStatus::Blocked => "阻塞",
        TaskStatus::Failed => "失败",
        TaskStatus::Running => "运行中",
        TaskStatus::Queued | TaskStatus::Created => "排队中",
        TaskStatus::Waiting => "等待中",
        TaskStatus::Succeeded => "已完成",
        TaskStatus::Stopped => "已停止",
    }
}

/// Derives the UI V2 green-normal / red-abnormal / neutral micro-dot from shared kernel.
pub fn derive_task_semantic_dot(snap: &TaskSnapshot) -> DotSemantic {
    dot_semantic_from_core(ha_types::task_projection_core::derive_task_semantic_dot(snap))
}

/// Aggregates global CEO floating orb pulse state across all visible tasks.
pub fn aggregate_ceo_pulse<'a, I>(tasks: I, global_paused: bool) -> (DotSemantic, u32)
where
    I: IntoIterator<Item = &'a TaskSnapshot>,
{
    let (dot, count) =
        ha_types::task_projection_core::aggregate_ceo_pulse(tasks, global_paused);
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
        assert_eq!(project_task_board_lane(&review), BoardLaneId::ReadyForReview);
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
    fn resolves_role_display_table_buckets_edges_and_cycle_safe_task_tree() {
        assert_eq!(resolve_role_display_label("global:ceo"), "CEO 全局总控");
        assert_eq!(
            resolve_role_display_label("proj-43ed7fd5:explicit"),
            "交互 Agent"
        );
        assert_eq!(resolve_role_display_label("tech_master"), "技术大师");
        assert_eq!(resolve_role_display_label("proj-1:implicit"), "隐式编排");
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

        assert_eq!(classify_task_timeline_bucket(&ask), TaskTimelineBucket::Attention);
        assert!(is_task_currently_active(&ask));
        assert_eq!(task_edge_css_class(&ask), "edge-alert");
        assert_eq!(task_dot_css_class(&ask), "alert");
        assert_eq!(task_status_short_label(&ask), "待你确认");

        assert_eq!(task_edge_css_class(&run_new), "edge-live");
        assert_eq!(task_dot_css_class(&run_new), "live");
        assert_eq!(task_status_short_label(&run_new), "运行中");
        assert_eq!(resolve_task_role_badge(&run_new).1, "Worker");

        assert_eq!(task_edge_css_class(&queued), "edge-wait");
        assert_eq!(task_dot_css_class(&queued), "wait");
        assert_eq!(task_status_short_label(&queued), "排队中");
        assert_eq!(resolve_task_role_badge(&queued).1, "审阅");

        assert_eq!(classify_task_timeline_bucket(&orphan), TaskTimelineBucket::History);
        assert!(!is_task_currently_active(&orphan));
        assert_eq!(task_edge_css_class(&orphan), "edge-done");
        assert_eq!(task_dot_css_class(&orphan), "done");
        assert_eq!(resolve_task_role_badge(&orphan).1, "任务");

        let forest = build_task_tree_nodes(&[&orphan, &run_old, &queued, &run_new, &ask]);
        let root_ids: Vec<&str> = forest.iter().map(|n| n.task.task_id.as_str()).collect();
        assert_eq!(root_ids, vec!["t-ask", "t-run-new", "t-run-old", "t-orphan"]);
        assert_eq!(forest[1].children.len(), 1);
        assert_eq!(forest[1].children[0].task.task_id, "t-queued");

        let cyc_a = sample_tree_task(
            "cyc-a",
            Some("cyc-b"),
            "running",
            None,
            "proj-1:implicit",
            "2026-12-20T03:00:00Z",
            None,
        );
        let cyc_b = sample_tree_task(
            "cyc-b",
            Some("cyc-a"),
            "running",
            None,
            "proj-1:implicit",
            "2026-12-20T02:00:00Z",
            None,
        );
        let cyc_self = sample_tree_task(
            "cyc-self",
            Some("cyc-self"),
            "running",
            None,
            "proj-1:implicit",
            "2026-12-20T01:00:00Z",
            None,
        );
        let cyc_forest = build_task_tree_nodes(&[&cyc_a, &cyc_b, &cyc_self]);
        assert_eq!(cyc_forest.len(), 2);
        assert_eq!(cyc_forest[0].task.task_id, "cyc-a");
        assert_eq!(cyc_forest[0].children.len(), 1);
        assert_eq!(cyc_forest[0].children[0].task.task_id, "cyc-b");
        assert_eq!(cyc_forest[1].task.task_id, "cyc-self");
        assert!(cyc_forest[1].children.is_empty());
    }
}
