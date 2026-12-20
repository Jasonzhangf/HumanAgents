//! Tier-1 Shared Micro-Chip `MC07 TaskActionStripChip` (`O01 + O02 + O11`).
//!
//! Consumes `&ha_types::TaskSnapshot` directly and renders an interactive task card (clicking the
//! header drills into full task journal & output, clicking `进入会话` jumps directly to the task's
//! `agentKey` session, plus `询问交互`, `指示处理`, `拓扑图`, `查看 Review 留痕`, `验收关闭`, `恢复执行`, `停止`).

use crate::icons::{render_icon_svg, DotSemantic, IconId};
use crate::micro_chips::status_semantic::render_dot_label;
use crate::ops::{
    derive_task_actions, derive_task_semantic_dot, escape_html, ui_l0_dom_projection,
    ui_l0_view_guard, UiL0DomProjection, UiL0ViewGuard, UiTaskAction, UiV2ChipPolicyTable,
    UI_V2_CHIP_POLICY_TABLE,
};
use appsdk_chip_compiler::compile_chips;
use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};

#[derive(Clone, Copy)]
pub struct TaskActionStripReq<'a>(pub &'a TaskSnapshot);
#[derive(Clone, Copy)]
pub struct ValidatedTaskActionStripReq<'a>(&'a TaskSnapshot);

impl<'a> UiL0ViewGuard<UiV2ChipPolicyTable> for TaskActionStripReq<'a> {
    type Output = ValidatedTaskActionStripReq<'a>;
    fn guard(_cold: &UiV2ChipPolicyTable, req: Self) -> Result<Self::Output, String> {
        Ok(ValidatedTaskActionStripReq(req.0))
    }
}

impl<'a> UiL0DomProjection<UiV2ChipPolicyTable> for ValidatedTaskActionStripReq<'a> {
    type Output = String;
    fn project(_cold: &UiV2ChipPolicyTable, req: Self) -> Result<String, String> {
        Ok(emit_task_action_card(req.0))
    }
}

#[compile_chips(typed)]
pub fn ui_v2_task_action_strip_chip<'a>(
) -> impl CompositeChip<UiV2ChipPolicyTable, TaskActionStripReq<'a>, String> {
    StaticChain::bind_chips(
        "UiV2TaskActionStripChip",
        "task_action_req",
        "task_action_html",
        [
            Chip::new(
                "ui_l0_view_guard",
                "task_action_req",
                "validated_task_action",
                Effect::Pure,
                ui_l0_view_guard,
            ),
            Chip::new(
                "ui_l0_dom_projection",
                "validated_task_action",
                "task_action_html",
                Effect::Pure,
                ui_l0_dom_projection,
            ),
        ],
    )
}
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

/// Renders a single delegated/board task card with clickable title drill-down and `EnabledOp` action chips.
pub fn render_task_action_card(snap: &TaskSnapshot) -> String {
    ui_v2_task_action_strip_chip()
        .run(&UI_V2_CHIP_POLICY_TABLE, TaskActionStripReq(snap))
        .unwrap_or_default()
}

fn emit_task_action_card(snap: &TaskSnapshot) -> String {
    let dot = derive_task_semantic_dot(snap);
    let actions = derive_task_actions(snap);
    let (role_ic, role_tag) = role_icon_and_tag(snap);
    let status_lbl = status_short_label(snap);

    let mut btns = String::with_capacity(actions.len() * 120);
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
            UiTaskAction::ResumeTask => btns.push_str(&format!(
                r#"<button type="button" class="chip-btn" data-task-act="resume" data-tid="{tid}">{lbl}</button>"#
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
            UiTaskAction::JumpOwnerSession => {
                if let Some(ak) = snap.agent_key.as_deref().filter(|k| !k.trim().is_empty()) {
                    btns.push_str(&format!(
                        r#"<button type="button" class="chip-btn" data-select-session="{}">{lbl}</button>"#,
                        escape_html(ak)
                    ));
                }
            }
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

    let owner_sub = match (
        snap.agent_key.as_deref().filter(|s| !s.is_empty()),
        snap.project_id.as_deref().filter(|s| !s.is_empty()),
    ) {
        (Some(ak), Some(pid)) => format!(
            r#"<div style="font-size:11px;color:var(--text-2);margin-top:4px;font-family:var(--font-mono);">{} · {} · Turn #{}</div>"#,
            escape_html(pid),
            escape_html(ak),
            snap.turn_count
        ),
        (Some(ak), None) => format!(
            r#"<div style="font-size:11px;color:var(--text-2);margin-top:4px;font-family:var(--font-mono);">{} · Turn #{}</div>"#,
            escape_html(ak),
            snap.turn_count
        ),
        _ => String::new(),
    };

    format!(
        r#"<div class="live-del-row" data-task-card="{tid}"><button type="button" class="task-card-head-btn" data-drill-task="{tid}" style="width:100%;display:flex;justify-content:space-between;align-items:flex-start;gap:8px;font-size:13px;text-align:left;"><span style="display:inline-flex;align-items:flex-start;gap:6px;min-width:0;flex:1;">{}<span style="min-width:0;"><strong>{role_tag}</strong> {}{owner_sub}</span></span><span style="color:#a0a0a0;font-size:11.5px;flex-shrink:0;">{}</span></button><div class="live-del-actions" style="display:flex;flex-wrap:wrap;gap:6px;margin-top:8px;">{btns}</div></div>"#,
        render_icon_svg(role_ic, 15, dot),
        ttitle,
        render_dot_label(
            if dot == DotSemantic::None {
                DotSemantic::None
            } else {
                dot
            },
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
    fn renders_worker_and_reviewer_task_cards_with_clickable_drill_and_session_jump() {
        let worker: TaskSnapshot = serde_json::from_value(json!({
            "taskId": "task-w1",
            "title": "WASM 路由表验证",
            "directive": "verify",
            "agentKey": "proj-1:explicit",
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
        assert!(w_html.contains(r#"data-drill-task="task-w1""#));
        assert!(w_html.contains(r#"data-select-session="proj-1:explicit""#));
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
