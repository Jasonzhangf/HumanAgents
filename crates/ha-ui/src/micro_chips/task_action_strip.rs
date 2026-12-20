//! Tier-1 Shared Micro-Chip `MC07 TaskActionStripChip` (`O01 + O02 + O11`).
//!
//! Consumes `&ha_types::TaskSnapshot` directly and renders an interactive task card (clicking the
//! header drills into full task journal & output, clicking `进入会话` jumps directly to the task's
//! `agentKey` session, plus `询问交互`, `指示处理`, `拓扑图`, `查看 Review 留痕`, `验收关闭`, `恢复执行`, `停止`).

use crate::icons::DotSemantic;
use crate::micro_chips::status_semantic::render_dot_label;
use crate::ops::{
    classify_task_timeline_bucket, derive_task_actions, derive_task_semantic_dot, escape_html,
    resolve_task_role_badge, task_dot_css_class, task_edge_css_class, task_status_short_label,
    ui_l0_dom_projection, ui_l0_view_guard, FoldSet, TaskTimelineBucket, TaskTreeNode,
    UiL0DomProjection, UiL0ViewGuard, UiTaskAction, UiV2ChipPolicyTable, UI_V2_CHIP_POLICY_TABLE,
};
use appsdk_chip_compiler::compile_chips;
use ha_types::{SubagentRole, TaskSnapshot};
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

/// Renders a single delegated/board task card with clickable title drill-down and `EnabledOp` action chips.
pub fn render_task_action_card(snap: &TaskSnapshot) -> String {
    ui_v2_task_action_strip_chip()
        .run(&UI_V2_CHIP_POLICY_TABLE, TaskActionStripReq(snap))
        .unwrap_or_default()
}

fn emit_task_action_card(snap: &TaskSnapshot) -> String {
    let dot = derive_task_semantic_dot(snap);
    let actions = derive_task_actions(snap);
    let (role_ic, role_badge) = resolve_task_role_badge(snap);
    let status_lbl = task_status_short_label(snap);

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

    format!(
        r#"<div class="live-del-row" data-task-card="{tid}"><button type="button" class="task-card-head-btn" data-drill-task="{tid}" style="width:100%;display:flex;justify-content:space-between;align-items:flex-start;gap:8px;font-size:13px;text-align:left;"><span style="display:inline-flex;align-items:flex-start;gap:6px;min-width:0;flex:1;">{}<span style="min-width:0;"><span class="role-tag" style="margin-right:6px;">{}</span>{ttitle}</span></span><span style="color:#a0a0a0;font-size:11.5px;flex-shrink:0;">{}</span></button><div class="live-del-actions" style="display:flex;flex-wrap:wrap;gap:6px;margin-top:8px;">{btns}</div></div>"#,
        crate::icons::render_icon_svg(role_ic, 15, dot),
        escape_html(role_badge),
        render_dot_label(dot, status_lbl, dot == DotSemantic::None)
    )
}

fn role_tag_modifier(snap: &TaskSnapshot, dot_cls: &str) -> &'static str {
    if dot_cls == "done" {
        return " is-dim";
    }
    match snap.subagent_role {
        Some(SubagentRole::TechMaster) => " is-lead",
        Some(SubagentRole::Worker | SubagentRole::Reviewer | SubagentRole::Auditor) => "",
        None if snap.is_design_member() => "",
        None => " is-lead",
    }
}

fn compact_timestamp(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.len() >= 16 && trimmed.as_bytes().get(10) == Some(&b'T') {
        format!("{} {}", &trimmed[5..10], &trimmed[11..16])
    } else if !trimmed.is_empty() {
        trimmed.chars().take(16).collect()
    } else {
        String::new()
    }
}

fn append_live_task_tree_level(out: &mut String, nodes: &[TaskTreeNode<'_>], compact: bool, depth: usize) {
    if nodes.is_empty() {
        return;
    }
    out.push_str(r#"<div class="tree-children">"#);
    for node in nodes {
        let snap = node.task;
        let tid = escape_html(&snap.task_id);
        let title = escape_html(&snap.title);
        let edge_cls = task_edge_css_class(snap);
        let dot_cls = task_dot_css_class(snap);
        let (_, short_badge) = resolve_task_role_badge(snap);
        let role_mod = role_tag_modifier(snap, dot_cls);
        let title_mod = if dot_cls == "done" {
            " is-done"
        } else if depth > 0 || compact {
            " is-sub"
        } else {
            ""
        };
        let state_mod = match dot_cls {
            "live" => " is-live",
            "alert" => " is-alert",
            _ => "",
        };
        let status_lbl = escape_html(task_status_short_label(snap));
        let subline_html = if !compact {
            let ask_q = snap
                .pending_ask
                .as_ref()
                .map(|a| a.question.trim())
                .filter(|s| !s.is_empty())
                .or_else(|| snap.waiting_question.as_deref().map(str::trim).filter(|s| !s.is_empty()));
            if let Some(q) = ask_q {
                format!(r#"<div class="node-subline">{}</div>"#, escape_html(q))
            } else {
                String::new()
            }
        } else {
            String::new()
        };

        out.push_str(&format!(
            r#"<div class="tree-branch {edge_cls}"><button type="button" class="node-row" data-drill-task="{tid}"><span class="node-main"><span class="dot {dot_cls}"></span><span class="role-tag{role_mod}">{}</span><span style="min-width:0;"><span class="node-title{title_mod}">{title}</span>{subline_html}</span></span><span class="node-state{state_mod}">{status_lbl}</span></button>"#,
            escape_html(short_badge)
        ));
        append_live_task_tree_level(out, &node.children, compact, depth + 1);
        out.push_str("</div>");
    }
    out.push_str("</div>");
}

/// Renders a recursive monochrome connector tree for active/attention tasks.
pub fn render_live_task_tree_html(nodes: &[TaskTreeNode<'_>], compact: bool) -> String {
    let mut out = String::new();
    append_live_task_tree_level(&mut out, nodes, compact, 0);
    out
}

fn append_history_children(out: &mut String, nodes: &[TaskTreeNode<'_>]) {
    if nodes.is_empty() {
        return;
    }
    out.push_str(r#"<div class="tree-children">"#);
    for node in nodes {
        let snap = node.task;
        let tid = escape_html(&snap.task_id);
        let title = escape_html(&snap.title);
        let (_, short_badge) = resolve_task_role_badge(snap);
        let status_lbl = escape_html(task_status_short_label(snap));
        out.push_str(&format!(
            r#"<div class="tree-branch edge-done"><button type="button" class="node-row" data-drill-task="{tid}"><span class="node-main"><span class="dot done"></span><span class="role-tag is-dim">{}</span><span style="min-width:0;"><span class="node-title is-done">{title}</span></span></span><span class="node-state">{status_lbl}</span></button>"#,
            escape_html(short_badge)
        ));
        append_history_children(out, &node.children);
        out.push_str("</div>");
    }
    out.push_str("</div>");
}

/// Renders a concise completed history row with optional collapsible child tree.
pub fn render_history_task_tree_item_html(node: &TaskTreeNode<'_>, folds: &FoldSet) -> String {
    let snap = node.task;
    let tid = escape_html(&snap.task_id);
    let title = escape_html(&snap.title);
    let (_, short_badge) = resolve_task_role_badge(snap);
    let status_lbl = escape_html(task_status_short_label(snap));
    let fold_key = format!("hist_tree:{}", snap.task_id);
    let has_children = !node.children.is_empty();
    let is_open = has_children && folds.is_open(&fold_key);

    let toggle_html = if has_children {
        let glyph = if is_open { "▾" } else { "▸" };
        format!(
            r#"<button type="button" class="hist-toggle" data-toggle-fold="{}" aria-expanded="{is_open}" aria-label="展开或折叠子任务">{glyph}</button>"#,
            escape_html(&fold_key)
        )
    } else {
        r#"<span class="hist-toggle is-empty" aria-hidden="true"></span>"#.to_string()
    };

    let raw_ts = if !snap.updated_at.trim().is_empty() {
        snap.updated_at.as_str()
    } else {
        snap.created_at.as_str()
    };
    let ts_label = compact_timestamp(raw_ts);
    let child_hint = if has_children {
        format!("{} 个子任务", node.children.len())
    } else {
        String::new()
    };
    let meta_note = match (ts_label.is_empty(), child_hint.is_empty()) {
        (false, false) => format!("<span>{} · {}</span>", escape_html(&ts_label), escape_html(&child_hint)),
        (false, true) => format!("<span>{}</span>", escape_html(&ts_label)),
        (true, false) => format!("<span>{}</span>", escape_html(&child_hint)),
        (true, true) => String::new(),
    };

    let mut out = format!(
        r#"<div class="hist-item"><div class="hist-row-head">{toggle_html}<button type="button" class="hist-main-btn" data-drill-task="{tid}"><div class="hist-top"><span class="hist-title-wrap"><span class="dot done"></span><span class="hist-title">{title}</span></span><span class="node-state">{status_lbl}</span></div><div class="hist-meta"><span class="role-tag is-dim">{}</span>{meta_note}</div></button></div>"#,
        escape_html(short_badge)
    );
    if is_open {
        append_history_children(&mut out, &node.children);
    }
    out.push_str("</div>");
    out
}

fn truncate_chars(raw: &str, max_chars: usize) -> String {
    raw.trim().chars().take(max_chars).collect()
}

/// Renders an inline monochrome SVG execution chain diagram for task detail inspection.
pub fn render_execution_chain_svg(snap: &TaskSnapshot, role_label: &str) -> String {
    let bucket = classify_task_timeline_bucket(snap);
    let dot_cls = task_dot_css_class(snap);
    let status_lbl = task_status_short_label(snap);
    let mid_label = {
        let trimmed = role_label.trim();
        if trimmed.is_empty() {
            resolve_task_role_badge(snap).1
        } else {
            trimmed
        }
    };
    let nodes = ["交互入口", mid_label, status_lbl];
    let n = nodes.len();
    let width = 6 + n * 96 - 20 + 6;
    let mut svg = format!(
        r#"<svg width="{width}" height="54" viewBox="0 0 {width} 54" fill="none" role="img" aria-label="任务执行链路图">"#
    );
    for (idx, label) in nodes.iter().enumerate() {
        let x = 6 + idx * 96;
        let is_last = idx + 1 == n;
        let is_active = idx == 1;
        let fill = if is_last && bucket == TaskTimelineBucket::Attention {
            "#1c1212"
        } else {
            "#161616"
        };
        let stroke = if (is_last || is_active) && bucket == TaskTimelineBucket::Attention {
            "#ef4444"
        } else if (is_last || is_active) && dot_cls == "live" {
            "#ffffff"
        } else {
            "rgba(255,255,255,0.28)"
        };
        let dot_color = if is_last && bucket == TaskTimelineBucket::Attention {
            "#ef4444"
        } else if dot_cls == "live" && idx <= 1 {
            "#22c55e"
        } else if bucket == TaskTimelineBucket::Attention && is_active {
            "#ef4444"
        } else {
            "#7a7a7a"
        };
        let short_lbl = escape_html(&truncate_chars(label, 5));
        svg.push_str(&format!(
            r##"<rect x="{x}" y="10" width="76" height="34" rx="7" fill="{fill}" stroke="{stroke}" stroke-width="1.2"/><circle cx="{}" cy="27" r="3" fill="{dot_color}"/><text x="{}" y="31" fill="#e5e5e5" font-size="11" font-family="-apple-system, sans-serif">{short_lbl}</text>"##,
            x + 12,
            x + 21
        ));
        if !is_last {
            let x1 = x + 76;
            let x2 = x + 96;
            let dash = if (dot_cls == "wait" || bucket == TaskTimelineBucket::Attention)
                && idx + 2 == n
            {
                r#" stroke-dasharray="3 3""#
            } else {
                ""
            };
            svg.push_str(&format!(
                r#"<line x1="{x1}" y1="27" x2="{}" y2="27" stroke="rgba(255,255,255,0.45)" stroke-width="1.2"{dash}/><path d="M{} 23.5 L{x2} 27 L{} 30.5" stroke="rgba(255,255,255,0.45)" stroke-width="1.2" fill="none"/>"#,
                x2 - 2,
                x2 - 5,
                x2 - 5
            ));
        }
    }
    svg.push_str("</svg>");
    svg
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ops::build_task_tree_nodes;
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
        assert!(w_html.contains("Worker"));
        assert!(!w_html.contains("[Worker]"));
        assert!(!w_html.contains("[Agent]"));
        assert!(!w_html.contains("Turn #"));
        assert!(w_html.contains("运行中"));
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
        assert!(r_html.contains("审阅"));
        assert!(!r_html.contains("[Reviewer]"));
        assert!(r_html.contains("待验收"));
        assert!(r_html.contains(r#"data-task-act="accept_close""#));
        assert!(r_html.contains("查看 Review 留痕"));
    }

    #[test]
    fn renders_live_tree_history_item_and_monochrome_execution_chain_svg() {
        let root: TaskSnapshot = serde_json::from_value(json!({
            "taskId": "rn-root-live",
            "title": "修复 omniai 路由 403 抖动",
            "directive": "fix",
            "projectId": "proj-43ed7fd5",
            "agentKey": "proj-43ed7fd5:implicit",
            "ownerEpoch": 1,
            "status": "running",
            "turnCount": 7,
            "createdAt": "2026-12-20T01:00:00Z",
            "updatedAt": "2026-12-20T02:00:00Z"
        }))
        .unwrap();
        let worker: TaskSnapshot = serde_json::from_value(json!({
            "taskId": "rn-worker-live",
            "parentTaskId": "rn-root-live",
            "subagentRole": "worker",
            "title": "更新香港节点映射",
            "directive": "update",
            "projectId": "proj-43ed7fd5",
            "agentKey": "proj-43ed7fd5:implicit",
            "ownerEpoch": 1,
            "status": "running",
            "turnCount": 3,
            "createdAt": "2026-12-20T01:10:00Z",
            "updatedAt": "2026-12-20T02:05:00Z"
        }))
        .unwrap();
        let rev: TaskSnapshot = serde_json::from_value(json!({
            "taskId": "rn-rev-wait",
            "parentTaskId": "rn-root-live",
            "subagentRole": "reviewer",
            "title": "等待独立审查签发",
            "directive": "review",
            "projectId": "proj-43ed7fd5",
            "agentKey": "proj-43ed7fd5:implicit",
            "ownerEpoch": 1,
            "status": "queued",
            "turnCount": 0,
            "createdAt": "2026-12-20T01:20:00Z",
            "updatedAt": "2026-12-20T01:20:00Z"
        }))
        .unwrap();
        let tree = build_task_tree_nodes(&[&root, &worker, &rev]);
        let live_html = render_live_task_tree_html(&tree, false);
        assert!(live_html.contains("tree-children"));
        assert!(live_html.contains("tree-branch edge-live"));
        assert!(live_html.contains("tree-branch edge-wait"));
        assert!(live_html.contains("data-drill-task=\"rn-root-live\""));
        assert!(!live_html.contains("proj-43ed7fd5"));
        assert!(!live_html.contains("Turn #"));

        let hist_root: TaskSnapshot = serde_json::from_value(json!({
            "taskId": "rn-hist-root",
            "title": "安装 sculta-3d 并落地配套 Skill",
            "directive": "install",
            "projectId": "proj-43ed7fd5",
            "agentKey": "proj-43ed7fd5:implicit",
            "ownerEpoch": 1,
            "status": "succeeded",
            "turnCount": 3,
            "createdAt": "2026-12-19T01:00:00Z",
            "updatedAt": "2026-12-19T02:30:00Z"
        }))
        .unwrap();
        let hist_child: TaskSnapshot = serde_json::from_value(json!({
            "taskId": "rn-hist-child",
            "parentTaskId": "rn-hist-root",
            "subagentRole": "worker",
            "title": "执行安装自检",
            "directive": "check",
            "projectId": "proj-43ed7fd5",
            "agentKey": "proj-43ed7fd5:implicit",
            "ownerEpoch": 1,
            "status": "succeeded",
            "turnCount": 2,
            "createdAt": "2026-12-19T02:00:00Z",
            "updatedAt": "2026-12-19T02:20:00Z"
        }))
        .unwrap();
        let hist_tree = build_task_tree_nodes(&[&hist_root, &hist_child]);
        let mut folds = FoldSet::new();
        let closed_html = render_history_task_tree_item_html(&hist_tree[0], &folds);
        assert!(closed_html.contains("hist-item"));
        assert!(closed_html.contains(r#"data-toggle-fold="hist_tree:rn-hist-root""#));
        assert!(!closed_html.contains("执行安装自检"));
        assert!(!closed_html.contains("拓扑图"));
        assert!(!closed_html.contains("查看 Review 留痕"));
        assert!(!closed_html.contains("proj-43ed7fd5"));

        folds.open("hist_tree:rn-hist-root");
        let open_html = render_history_task_tree_item_html(&hist_tree[0], &folds);
        assert!(open_html.contains("执行安装自检"));
        assert!(open_html.contains("edge-done"));

        let svg = render_execution_chain_svg(&root, "隐式编排");
        assert!(svg.contains("<svg"));
        assert!(svg.contains(r#"aria-label="任务执行链路图""#));
        assert!(svg.contains("#22c55e"));
        assert!(svg.contains("#161616"));
    }
}
