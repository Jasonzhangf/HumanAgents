//! Tier-1 Shared Micro-Chip `MC07 TaskActionStripChip` (`O01 + O02 + O11`).
//!
//! Consumes `&ha_types::TaskSnapshot` directly and renders a unified task row + enabled action
//! chip strip (`询问交互`, `指示处理`, `查看会话`, `拓扑图`, `查看 Review 留痕`, `验收关闭`, `停止`).
//! Shared across 4 surfaces:
//! 1. Stream Live Delegated Zone (`C3`),
//! 2. Project Board 5-Swimlane Cards (`C6`),
//! 3. Project Overview Active Tasks (`C6`),
//! 4. Tickets Ledger Linked Tasks (`C6`).
//!
//! Eliminates 2,722 lines of duplicated JS across `task-card.js`, `task-action-chips.js`, and `task-action-events.js`.

use crate::icons::{render_icon_svg, DotSemantic, IconId};
use crate::micro_chips::status_semantic::render_dot_label;
use crate::ops::{
    derive_task_actions, derive_task_semantic_dot, escape_html, UiTaskAction,
};
use ha_types::{SubagentRole, TaskSnapshot, TaskStatus};

fn role_icon_and_tag(snap: &TaskSnapshot) -> (IconId, &'static str) {
    match snap.subagent_role {
        Some(SubagentRole::Reviewer) => (IconId::ToolAudit, "[Reviewer]"),
        Some(SubagentRole::Auditor) => (IconId::ToolAudit, "[Auditor]"),
        Some(SubagentRole::Worker) => (IconId::ToolBash, "[Worker]"),
        Some(SubagentRole::TechMaster) => (IconId::ToolBash, "[TechMaster]"),
        None => {
            if snap.is_design_member() {
                (IconId::PanelDesign, "[Design]")
            } else {
                (IconId::ToolSubagent, "[Agent]")
            }
        }
    }
}

fn status_short_label(snap: &TaskSnapshot) -> &'static str {
    if snap.pending_approval.is_some() {
        return "待审批";
    }
    if snap.pending_ask.is_some() {
        return "待回答";
    }
    match snap.status {
        TaskStatus::Running => "运行正常",
        TaskStatus::ReadyForReview => "待人工验收",
        TaskStatus::Blocked => "异常阻塞",
        TaskStatus::Failed => "执行失败",
        TaskStatus::Waiting => "等待唤醒",
        TaskStatus::Queued | TaskStatus::Created => "排队中",
        TaskStatus::Succeeded => "已完成",
        TaskStatus::Stopped => "已停止",
    }
}

/// Renders a single delegated/board task card with its `EnabledOp`-aligned action chip bar.
pub fn render_task_action_card(snap: &TaskSnapshot) -> String {
    let dot = derive_task_semantic_dot(snap);
    let actions = derive_task_actions(snap);
    let (role_ic, role_tag) = role_icon_and_tag(snap);
    let status_lbl = status_short_label(snap);

    let mut btns = String::with_capacity(actions.len() * 110);
    let tid = escape_html(&snap.task_id);
    let ttitle = escape_html(&snap.title);
    for act in actions {
        let lbl = escape_html(act.label());
        match act {
            UiTaskAction::AcceptClose => btns.push_str(&format!(
                r#"<button type="button" class="chip-btn" style="background:#ffffff;color:#000000;font-weight:600;" data-task-act="accept_close" data-tid="{tid}">{lbl}</button>"#
            )),
            UiTaskAction::StopTask => btns.push_str(&format!(
                r#"<button type="button" class="chip-btn is-danger" data-task-act="stop" data-tid="{tid}">{lbl}</button>"#
            )),
            UiTaskAction::AskInteract => btns.push_str(&format!(
                r#"<button type="button" class="chip-btn" data-del-ref="ask" data-tid="{tid}" data-ttitle="{ttitle}">{lbl}</button>"#
            )),
            UiTaskAction::InstructSteer => btns.push_str(&format!(
                r#"<button type="button" class="chip-btn" data-del-ref="instruct" data-tid="{tid}" data-ttitle="{ttitle}">{lbl}</button>"#
            )),
            UiTaskAction::InspectSession => btns.push_str(&format!(
                r#"<button type="button" class="chip-btn" data-drill-task="{tid}">{lbl}</button>"#
            )),
            UiTaskAction::OpenGraph => btns.push_str(&format!(
                r#"<button type="button" class="chip-btn" data-goto-panel="graph" data-tid="{tid}">{lbl}</button>"#
            )),
            UiTaskAction::ViewReviewReceipt => btns.push_str(&format!(
                r#"<button type="button" class="chip-btn" data-goto-panel="tickets" data-tid="{tid}">{lbl}</button>"#
            )),
            UiTaskAction::ResolveApproval | UiTaskAction::AnswerPendingAsk => {
                btns.push_str(&format!(
                    r#"<button type="button" class="chip-btn" style="background:#ffffff;color:#000000;font-weight:600;" data-open-pulse="{tid}">{lbl}</button>"#
                ));
            }
        }
    }

    format!(
        r#"<div class="live-del-row" data-task-card="{tid}"><div style="display:flex;justify-content:space-between;align-items:center;gap:8px;font-size:13px;"><span style="display:inline-flex;align-items:center;gap:6px;min-width:0;">{}<span><strong>{role_tag}</strong> {}</span></span><span style="color:#a0a0a0;font-size:11.5px;flex-shrink:0;">{}</span></div><div class="live-del-actions">{btns}</div></div>"#,
        render_icon_svg(role_ic, 15, dot),
        ttitle,
        render_dot_label(
            if dot == DotSemantic::None { DotSemantic::None } else { dot },
            status_lbl,
            dot == DotSemantic::None
        )
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn renders_worker_and_reviewer_task_cards_with_exact_gated_actions() {
        let worker: TaskSnapshot = serde_json::from_value(json!({
            "taskId": "task-w1",
            "title": "WASM 路由表验证",
            "directive": "verify",
            "subagentRole": "worker",
            "ownerEpoch": 1,
            "status": "running",
            "createdAt": "2026-12-19T00:00:00Z",
            "updatedAt": "2026-12-19T00:00:00Z"
        }))
        .unwrap();
        let w_html = render_task_action_card(&worker);
        assert!(w_html.contains("[Worker]"));
        assert!(w_html.contains("运行正常"));
        assert!(w_html.contains(r#"data-task-act="stop""#));
        assert!(!w_html.contains(r#"data-task-act="accept_close""#));

        let reviewer: TaskSnapshot = serde_json::from_value(json!({
            "taskId": "task-r1",
            "title": "独立门禁签发",
            "directive": "review",
            "subagentRole": "reviewer",
            "ownerEpoch": 1,
            "status": "ready_for_review",
            "reviewReceipts": [{
                "receiptId": "rcpt-1",
                "reviewerTaskId": "task-r1",
                "reviewerAgentKey": "sub:reviewer",
                "verdict": "pass",
                "summary": "ok",
                "issuedAt": "2026-12-19T00:00:00Z"
            }],
            "createdAt": "2026-12-19T00:00:00Z",
            "updatedAt": "2026-12-19T00:00:00Z"
        }))
        .unwrap();
        let r_html = render_task_action_card(&reviewer);
        assert!(r_html.contains("[Reviewer]"));
        assert!(r_html.contains("待人工验收"));
        assert!(r_html.contains(r#"data-task-act="accept_close""#));
        assert!(r_html.contains("查看 Review 留痕"));
    }
}
