//! Tier-1 Shared Micro-Chip `MC07 TaskActionStripChip` (`O01 + O02 + O11`).

// @chip:circuit-pure
//!
//! Consumes `&ha_types::TaskSnapshot` directly and renders an interactive task card (clicking the
//! header drills into full task journal & output, clicking `进入会话` jumps directly to the task's
//! `agentKey` session, plus `询问交互`, `指示处理`, `拓扑图`, `查看 Review 留痕`, `验收关闭`, `恢复执行`, `停止`).

use crate::icons::DotSemantic;
use crate::micro_chips::action_bar_card::{render_chip_btn, ChipBtn};
use crate::micro_chips::status_semantic::render_dot_label;
use crate::ops::{
    classify_task_timeline_bucket, derive_task_actions, derive_task_semantic_dot, escape_html,
    resolve_task_role_badge, task_dot_css_class, task_effective_dot_css_class,
    task_effective_edge_css_class, task_effective_status_short_label, task_status_short_label,
    ui_l0_dom_projection, ui_l0_view_guard, FoldSet, TaskTimelineBucket, TaskTreeNode,
    UiL0DomProjection, UiL0ViewGuard, UiTaskAction, UiV2ChipPolicyTable, UI_V2_CHIP_POLICY_TABLE,
};
use appsdk_chip_compiler::compile_chips;
use pipeline_runtime::operators::mux;
use ha_types::{AgentRuntimeStatus, SubagentRole, TaskSnapshot};
use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};
use std::collections::BTreeMap;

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

fn action_chip_btn<'a>(
    act: UiTaskAction,
    lbl: &'a str,
    tid: &'a str,
    title: &'a str,
    agent_key: Option<&'a str>,
) -> Option<ChipBtn<'a>> {
    mux::priority_mux_lazy(
        (lbl, tid, title, agent_key),
        [
            (
                act == UiTaskAction::AcceptClose,
                |(l, t, _, _)| Some(ChipBtn::task_act(l, "accept_close", t, true)),
            ),
            (
                act == UiTaskAction::StopTask,
                |(l, t, _, _)| Some(ChipBtn::task_danger(l, "stop", t)),
            ),
            (
                act == UiTaskAction::ResumeTask,
                |(l, t, _, _)| Some(ChipBtn::task_act(l, "resume", t, false)),
            ),
            (
                act == UiTaskAction::AskInteract,
                |(l, t, tt, _)| {
                    Some(
                        ChipBtn::attr(l, "data-del-ref", "ask", false)
                            .with_attr2("data-tid", t)
                            .with_attr3("data-ttitle", tt),
                    )
                },
            ),
            (
                act == UiTaskAction::InstructSteer,
                |(l, t, tt, _)| {
                    Some(
                        ChipBtn::attr(l, "data-del-ref", "instruct", false)
                            .with_attr2("data-tid", t)
                            .with_attr3("data-ttitle", tt),
                    )
                },
            ),
            (
                act == UiTaskAction::InspectSession,
                |(l, t, _, _)| Some(ChipBtn::attr(l, "data-drill-task", t, false)),
            ),
            (
                act == UiTaskAction::JumpOwnerSession,
                |(l, _, _, ak)| {
                    ak.filter(|k| !k.trim().is_empty())
                        .map(|ak| ChipBtn::attr(l, "data-select-session", ak, false))
                },
            ),
            (
                act == UiTaskAction::OpenGraph,
                |(l, t, _, _)| {
                    Some(
                        ChipBtn::attr(l, "data-goto-panel", "graph", false)
                            .with_attr2("data-tid", t),
                    )
                },
            ),
            (
                act == UiTaskAction::ViewReviewReceipt,
                |(l, t, _, _)| {
                    Some(
                        ChipBtn::attr(l, "data-goto-panel", "tickets", false)
                            .with_attr2("data-tid", t),
                    )
                },
            ),
            (
                act == UiTaskAction::ResolveApproval
                    || act == UiTaskAction::AnswerPendingAsk,
                |(l, t, _, _)| Some(ChipBtn::attr(l, "data-open-pulse", t, true)),
            ),
        ],
        |_| None,
    )
}

fn emit_task_action_card(snap: &TaskSnapshot) -> String {
    let dot = derive_task_semantic_dot(snap);
    let actions = derive_task_actions(snap);
    let (role_ic, role_badge) = resolve_task_role_badge(snap);
    let status_lbl = task_status_short_label(snap);

    let mut btns = String::with_capacity(actions.len() * 110);
    let (tid_raw, title_raw) = (snap.task_id.as_str(), snap.title.as_str());
    for act in actions {
        let lbl = act.label();
        let spec = action_chip_btn(act, lbl, tid_raw, title_raw, snap.agent_key.as_deref());
        btns.push_str(&mux::mux_opt_lazy(
            spec,
            |btn| render_chip_btn(&btn),
            String::new,
        ));
    }
    let (tid, ttitle) = (escape_html(tid_raw), escape_html(title_raw));

    format!(
        r#"<div class="live-del-row" data-task-card="{tid}"><button type="button" class="task-card-head-btn" data-drill-task="{tid}" style="width:100%;display:flex;justify-content:space-between;align-items:flex-start;gap:8px;font-size:13px;text-align:left;"><span style="display:inline-flex;align-items:flex-start;gap:6px;min-width:0;flex:1;">{}<span style="min-width:0;"><span class="role-tag" style="margin-right:6px;">{}</span>{ttitle}</span></span><span style="color:var(--text-muted);font-size:11.5px;flex-shrink:0;">{}</span></button><div class="live-del-actions" style="display:flex;flex-wrap:wrap;gap:6px;margin-top:8px;">{btns}</div></div>"#,
        crate::icons::render_icon_svg(role_ic, 15, dot),
        escape_html(role_badge),
        render_dot_label(dot, status_lbl, dot == DotSemantic::None)
    )
}

fn role_tag_modifier(snap: &TaskSnapshot, dot_cls: &str) -> &'static str {
    let role = snap.subagent_role;
    let is_lead = role == Some(SubagentRole::TechMaster)
        || (role.is_none() && !snap.is_design_member());
    mux::mux2(
        dot_cls == "done",
        " is-dim",
        mux::mux2(is_lead, " is-lead", ""),
    )
}

fn compact_timestamp(raw: &str) -> String {
    let trimmed = raw.trim();
    let has_t = trimmed.len() >= 16 && trimmed.as_bytes().get(10) == Some(&b'T');
    let formatted = mux::mux2_lazy(
        has_t,
        trimmed,
        |t| format!("{} {}", &t[5..10], &t[11..16]),
        |t| t.chars().take(16).collect(),
    );
    mux::mux2_owned(!trimmed.is_empty(), formatted, String::new())
}

fn append_live_task_tree_level(
    out: &mut String,
    nodes: &[TaskTreeNode<'_>],
    compact: bool,
    depth: usize,
    runtime_map: &BTreeMap<String, AgentRuntimeStatus>,
) {
    out.push_str(&mux::mux2_lazy(
        nodes.is_empty(),
        (nodes, compact, depth, runtime_map),
        |_| String::new(),
        |(nodes, compact, depth, runtime_map)| {
            build_live_task_tree_level(nodes, compact, depth, runtime_map)
        },
    ));
}

fn build_live_task_tree_level(
    nodes: &[TaskTreeNode<'_>],
    compact: bool,
    depth: usize,
    runtime_map: &BTreeMap<String, AgentRuntimeStatus>,
) -> String {
    let mut out = String::new();
    out.push_str(r#"<div class="tree-children">"#);
    for node in nodes {
        let snap = node.task;
        let rt = runtime_map.get(&snap.task_id).copied();
        let tid = escape_html(&snap.task_id);
        let title = escape_html(&snap.title);
        let edge_cls = task_effective_edge_css_class(snap, rt);
        let dot_cls = task_effective_dot_css_class(snap, rt);
        let (_, short_badge) = resolve_task_role_badge(snap);
        let role_mod = role_tag_modifier(snap, dot_cls);
        let title_mod = mux::mux2(
            dot_cls == "done",
            " is-done",
            mux::mux2(depth > 0 || compact, " is-sub", ""),
        );
        let state_mod = mux::mux2(
            dot_cls == "live",
            " is-live",
            mux::mux2(
                dot_cls == "alert",
                " is-alert",
                mux::mux2(dot_cls == "wait", " is-wait", ""),
            ),
        );
        let status_lbl = escape_html(task_effective_status_short_label(snap, rt));
        let ask_q = snap
            .pending_ask
            .as_ref()
            .map(|a| a.question.trim())
            .filter(|s| !s.is_empty())
            .or_else(|| {
                snap.waiting_question
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            })
            .or_else(|| {
                snap.error
                    .as_ref()
                    .map(|e| e.message.trim())
                    .filter(|s| !s.is_empty())
            });
        let subline_html = mux::mux2_lazy(
            !compact,
            ask_q,
            |q| {
                q.map(|q| format!(r#"<div class="node-subline">{}</div>"#, escape_html(q)))
                    .unwrap_or_default()
            },
            |_| String::new(),
        );

        out.push_str(&format!(
            r#"<div class="tree-branch {edge_cls}"><button type="button" class="node-row" data-drill-task="{tid}"><span class="node-main"><span class="dot {dot_cls}"></span><span class="role-tag{role_mod}">{}</span><span style="min-width:0;"><span class="node-title{title_mod}">{title}</span>{subline_html}</span></span><span class="node-state{state_mod}">{status_lbl}</span></button>"#,
            escape_html(short_badge)
        ));
        append_live_task_tree_level(&mut out, &node.children, compact, depth + 1, runtime_map);
        out.push_str("</div>");
    }
    out.push_str("</div>");
    out
}

/// Renders a recursive monochrome connector tree factoring in authoritative backend runtime status.
pub fn render_live_task_tree_html_with_runtime(
    nodes: &[TaskTreeNode<'_>],
    compact: bool,
    runtime_map: &BTreeMap<String, AgentRuntimeStatus>,
) -> String {
    let mut out = String::new();
    append_live_task_tree_level(&mut out, nodes, compact, 0, runtime_map);
    out
}

fn append_history_children(out: &mut String, nodes: &[TaskTreeNode<'_>]) {
    out.push_str(&mux::mux2_lazy(
        nodes.is_empty(),
        nodes,
        |_| String::new(),
        build_history_children,
    ));
}

fn build_history_children(nodes: &[TaskTreeNode<'_>]) -> String {
    let mut out = String::new();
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
        append_history_children(&mut out, &node.children);
        out.push_str("</div>");
    }
    out.push_str("</div>");
    out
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

    let glyph = mux::mux2(is_open, "▾", "▸");
    let toggle_html = mux::mux2_lazy(
        has_children,
        (fold_key.as_str(), glyph, is_open),
        |(fold_key, glyph, is_open)| {
            format!(
                r#"<button type="button" class="hist-toggle" data-toggle-fold="{}" aria-expanded="{is_open}" aria-label="展开或折叠子任务">{glyph}</button>"#,
                escape_html(fold_key)
            )
        },
        |_| r#"<span class="hist-toggle is-empty" aria-hidden="true"></span>"#.to_string(),
    );

    let raw_ts = mux::mux2(
        !snap.updated_at.trim().is_empty(),
        snap.updated_at.as_str(),
        snap.created_at.as_str(),
    );
    let ts_label = compact_timestamp(raw_ts);
    let child_hint = mux::mux2_owned(
        has_children,
        format!("{} 个子任务", node.children.len()),
        String::new(),
    );
    let has_ts = !ts_label.is_empty();
    let has_child = !child_hint.is_empty();
    let meta_note = mux::mux2_owned(
        has_ts,
        mux::mux2_owned(
            has_child,
            format!(
                "<span>{} · {}</span>",
                escape_html(&ts_label),
                escape_html(&child_hint)
            ),
            format!("<span>{}</span>", escape_html(&ts_label)),
        ),
        mux::mux2_owned(
            has_child,
            format!("<span>{}</span>", escape_html(&child_hint)),
            String::new(),
        ),
    );

    let mut out = format!(
        r#"<div class="hist-item"><div class="hist-row-head">{toggle_html}<button type="button" class="hist-main-btn" data-drill-task="{tid}"><div class="hist-top"><span class="hist-title-wrap"><span class="dot done"></span><span class="hist-title">{title}</span></span><span class="node-state">{status_lbl}</span></div><div class="hist-meta"><span class="role-tag is-dim">{}</span>{meta_note}</div></button></div>"#,
        escape_html(short_badge)
    );
    out.push_str(&mux::mux2_lazy(
        is_open,
        &node.children,
        |children| {
            let mut children_html = String::new();
            append_history_children(&mut children_html, children);
            children_html
        },
        |_| String::new(),
    ));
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
    let trimmed = role_label.trim();
    let mid_label = mux::mux2(
        trimmed.is_empty(),
        resolve_task_role_badge(snap).1,
        trimmed,
    );
    let nodes = ["交互入口", mid_label, status_lbl];
    let n = nodes.len();
    let width = 6 + n * 96 - 20 + 6;
    let is_attention = bucket == TaskTimelineBucket::Attention;
    let mut svg = format!(
        r#"<svg width="{width}" height="54" viewBox="0 0 {width} 54" fill="none" role="img" aria-label="任务执行链路图">"#
    );
    for (idx, label) in nodes.iter().enumerate() {
        let x = 6 + idx * 96;
        let is_last = idx + 1 == n;
        let is_active = idx == 1;
        let fill = mux::mux2(
            is_last && is_attention,
            "var(--text)",
            "var(--surface)",
        );
        let stroke = mux::mux2(
            is_attention,
            mux::mux2(
                is_last || is_active,
                "var(--status-danger)",
                "color-mix(in srgb, var(--text) 28%, transparent)",
            ),
            mux::mux2(
                (is_last || is_active) && dot_cls == "live",
                "var(--text)",
                "color-mix(in srgb, var(--text) 28%, transparent)",
            ),
        );
        let dot_color = mux::mux2(
            is_last && is_attention,
            "var(--status-danger)",
            mux::mux2(
                dot_cls == "live" && idx <= 1,
                "var(--status-success)",
                mux::mux2(
                    is_attention && is_active,
                    "var(--status-danger)",
                    "var(--text-muted)",
                ),
            ),
        );
        let short_lbl = escape_html(&truncate_chars(label, 5));
        svg.push_str(&format!(
            r##"<rect x="{x}" y="10" width="76" height="34" rx="7" fill="{fill}" stroke="{stroke}" stroke-width="1.2"/><circle cx="{}" cy="27" r="3" fill="{dot_color}"/><text x="{}" y="31" fill="var(--text)" font-size="11" font-family="-apple-system, sans-serif">{short_lbl}</text>"##,
            x + 12,
            x + 21
        ));
        svg.push_str(&mux::mux2_lazy(
            !is_last,
            (x, idx, n, dot_cls, is_attention),
            |(x, idx, n, dot_cls, is_attention)| {
                let x1 = x + 76;
                let x2 = x + 96;
                let dash = mux::mux2(
                    (dot_cls == "wait" || is_attention) && idx + 2 == n,
                    r#" stroke-dasharray="3 3""#,
                    "",
                );
                format!(
                    r#"<line x1="{x1}" y1="27" x2="{}" y2="27" stroke="color-mix(in srgb, var(--text) 45%, transparent)" stroke-width="1.2"{dash}/><path d="M{} 23.5 L{x2} 27 L{} 30.5" stroke="color-mix(in srgb, var(--text) 45%, transparent)" stroke-width="1.2" fill="none"/>"#,
                    x2 - 2,
                    x2 - 5,
                    x2 - 5
                )
            },
            |_| String::new(),
        ));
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
        assert!(r_html.contains("Worker"));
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
        let live_html = render_live_task_tree_html_with_runtime(&tree, false, &BTreeMap::new());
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
        assert!(svg.contains("var(--status-success)"));
        assert!(svg.contains("var(--surface)"));
    }
}
