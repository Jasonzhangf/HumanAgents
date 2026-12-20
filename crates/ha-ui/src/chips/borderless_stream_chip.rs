//! Tier-2 Composite Surface Chip `C3 BorderlessStreamChip` (`O12 UiCircuit2 + MC01 + MC02 + MC05 + MC06 + MC07 + O08 + O10`).
//!
//! Renders the pure `#000000` borderless center conversation canvas across all 3 `PrimaryScene`s,
//! including Startup Inference Gate resolution, Older Chat History pagination, Session Fork/Rerun/Stop,
//! and full Task Detail + Auditor/Stall/Approval actions.

use crate::icons::{render_icon_svg, DotSemantic, IconId};
use crate::micro_chips::{
    render_count_pill, render_dot_label, render_planar_group_box, render_present_deck_html,
    render_task_action_card, render_tool_trace_fold, PlanarGroupRow,
};
use crate::ops::{
    escape_html, render_safe_markdown_html, ui_l0_dom_projection, ui_l0_view_guard, FoldSet,
    PrimaryScene, UiL0DomProjection, UiL0ViewGuard, UiV2ChipPolicyTable, UI_V2_CHIP_POLICY_TABLE,
};
use appsdk_chip_compiler::compile_chips;
use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};
use crate::store::{
    AgentSessionEntry, AskUserCard, ConversationTurnEntry, TaskDetailView, UiV2AppStore,
    WorkspaceProjectEntry,
};
use ha_types::TaskSnapshot;

pub struct StreamCanvasViewModel<'a> {
    pub scene: PrimaryScene,
    pub daemon_base_url: &'a str,
    pub active_agent_key: &'a str,
    pub header_title: String,
    pub header_subtitle: String,
    pub startup_gate_reason: Option<&'a str>,
    pub status_notice: Option<&'a str>,
    pub session_pills: Vec<AgentSessionEntry>,
    pub session_has_live_task: bool,
    pub has_older_chat: bool,
    pub projects: &'a [WorkspaceProjectEntry],
    pub turns: &'a [ConversationTurnEntry],
    pub folds: &'a FoldSet,
    pub live_tasks: Vec<&'a TaskSnapshot>,
    pub drill_task_id: Option<&'a str>,
    pub drill_task: Option<&'a TaskSnapshot>,
    pub drill_detail: Option<&'a TaskDetailView>,
    pub live_hydrating: bool,
    pub open_bugs_count: usize,
    pub pending_approvals_count: usize,
    pub show_scroll_jump_pill: bool,
    pub unread_below_count: u32,
}

fn project_stream_vm(store: &UiV2AppStore) -> Result<StreamCanvasViewModel<'_>, String> {
    let turns = store.turns_for_active_session();
    let (header_title, header_subtitle, session_pills, drill_task, drill_detail) = match store.scene
    {
        PrimaryScene::CeoOriginHome => (
            format!("CEO 全局总控 ({})", store.active_agent_key),
            format!(
                "默认主页 · 在线主机 {} 台 · 项目 {} 个 · 待拍板 {} 项",
                store.hosts.iter().filter(|h| h.online).count().max(1),
                store.projects.len(),
                store.pending_approval_count()
            ),
            store.global_agents.clone(),
            None,
            None,
        ),
        PrimaryScene::ProjectExplicitSession => {
            let proj = store.active_project();
            let proj_name = proj
                .map(|p| p.name.as_str())
                .filter(|s| !s.is_empty())
                .unwrap_or(store.active_project_id.as_str());
            let pills = proj
                .map(|p| p.agents.clone())
                .filter(|v| !v.is_empty())
                .unwrap_or_else(|| store.global_agents.clone());
            let role_label = pills
                .iter()
                .find(|a| a.key == store.active_agent_key)
                .map(|a| a.name.as_str())
                .unwrap_or("交互主会话");
            let title = if proj_name.is_empty() || store.active_agent_key.starts_with("global:") {
                format!("{role_label} ({})", store.active_agent_key)
            } else {
                format!("{proj_name} · {role_label}")
            };
            (
                title,
                format!(
                    "{} · {} · {}",
                    store.active_agent_key,
                    store.provider_model.active_provider,
                    store.provider_model.active_model
                ),
                pills,
                None,
                None,
            )
        }
        PrimaryScene::ImplicitReadonlyDrill => {
            let tid = store.active_drill_task_id.as_deref().unwrap_or("subagent");
            let task = store.sse_store.get_task(tid);
            let detail = store.task_details.get(tid);
            let t_title = detail
                .map(|d| d.title.as_str())
                .filter(|s| !s.is_empty())
                .or_else(|| task.map(|t| t.title.as_str()))
                .unwrap_or(tid);
            let owner_ak = detail
                .and_then(|d| d.agent_key.as_deref())
                .or_else(|| task.and_then(|t| t.agent_key.as_deref()))
                .unwrap_or("subagent");
            (
                format!("任务执行详情与轨迹 · {t_title}"),
                format!("Task ID: {tid} · 归属会话: {owner_ak}"),
                Vec::new(),
                task,
                detail,
            )
        }
    };

    let prefix = format!("{}:", store.active_project_id);
    let live_tasks: Vec<&TaskSnapshot> = store
        .sse_store
        .tasks()
        .values()
        .filter(|t| {
            !t.archived
                && (store.scene == PrimaryScene::CeoOriginHome
                    || store.active_agent_key.starts_with("global:")
                    || t.project_id.as_deref() == Some(store.active_project_id.as_str())
                    || t.agent_key.as_deref() == Some(store.active_agent_key.as_str())
                    || (!store.active_project_id.is_empty()
                        && t.agent_key
                            .as_deref()
                            .is_some_and(|ak| ak.starts_with(&prefix))))
        })
        .collect();

    let session_has_live_task = store.sse_store.tasks().values().any(|t| {
        t.status.is_live()
            && (t.agent_key.as_deref() == Some(store.active_agent_key.as_str())
                || t.current_owner.as_deref() == Some(store.active_agent_key.as_str()))
    });
    let has_older_chat = store
        .chat_has_more
        .get(&store.active_agent_key)
        .copied()
        .unwrap_or(false);

    Ok(StreamCanvasViewModel {
        scene: store.scene,
        daemon_base_url: &store.conn.active_url,
        active_agent_key: &store.active_agent_key,
        header_title,
        header_subtitle,
        startup_gate_reason: store.startup_gate_reason.as_deref(),
        status_notice: store.remote_flags.status_notice.as_deref(),
        session_pills,
        session_has_live_task,
        has_older_chat,
        projects: &store.projects,
        turns,
        folds: &store.folds,
        live_tasks,
        drill_task_id: store.active_drill_task_id.as_deref(),
        drill_task,
        drill_detail,
        live_hydrating: store.live_hydrating,
        open_bugs_count: store.bugs.iter().filter(|b| !b.dispatched).count(),
        pending_approvals_count: store.pending_approval_count(),
        show_scroll_jump_pill: store.scroll_anchor.reading_locked,
        unread_below_count: store.scroll_anchor.unread_below_count,
    })
}

fn render_ask_user_card(turn_id: &str, ask: &AskUserCard) -> String {
    let tid = escape_html(turn_id);
    if let Some(chosen) = &ask.resolved_choice {
        return format!(
            r#"<div class="ask-user-box" style="margin-top:10px;padding:11px 13px;border-radius:12px;background:#161616;border:1px solid rgba(255,255,255,0.10);">{}<div style="font-size:12.5px;color:#d6d6d6;margin-top:4px;">已确认选择：<strong>{}</strong></div></div>"#,
            render_dot_label(DotSemantic::Normal, "关键决策已拍板", true),
            escape_html(chosen)
        );
    }
    let mut opts = String::new();
    for opt in &ask.options {
        let clean = escape_html(opt);
        opts.push_str(&format!(
            r#"<button type="button" class="mini-pill-action" data-ask-turn="{tid}" data-ask-choice="{clean}" style="background:#222222;color:#ffffff;">{clean}</button>"#
        ));
    }
    format!(
        r#"<div class="ask-user-box" style="margin-top:10px;padding:12px 14px;border-radius:14px;background:#161616;border:1px solid rgba(255,255,255,0.16);"><div style="margin-bottom:6px;">{}</div><div style="font-size:13.5px;color:#ffffff;font-weight:600;margin-bottom:10px;">{}</div><div style="display:flex;flex-wrap:wrap;gap:8px;">{opts}</div></div>"#,
        render_dot_label(DotSemantic::Abnormal, "需要您拍板确认 (ask.user)", true),
        escape_html(&ask.question)
    )
}

fn render_drill_detail_view(vm: &StreamCanvasViewModel<'_>, out: &mut String) {
    let tid_raw = vm.drill_task_id.unwrap_or("");
    let tid_esc = escape_html(tid_raw);

    if let Some(task) = vm.drill_task {
        out.push_str(&render_task_action_card(task));
        for rcpt in &task.review_receipts {
            out.push_str(&format!(
                r#"<div class="group-box" style="margin-top:10px;padding:12px 14px;"><div style="font-size:12px;color:#a0a0a0;">ReviewReceipt · {} ({})</div><div style="font-size:13.5px;color:#ffffff;margin-top:4px;">{}</div></div>"#,
                escape_html(&rcpt.receipt_id),
                escape_html(&rcpt.verdict),
                escape_html(&rcpt.summary)
            ));
        }
    }

    if !tid_raw.is_empty() {
        let is_arch = vm
            .drill_detail
            .map(|d| d.archived)
            .or_else(|| vm.drill_task.map(|t| t.archived))
            .unwrap_or(false);
        let arch_act = if is_arch { "unarchive" } else { "archive" };
        let arch_lbl = if is_arch { "取消归档" } else { "归档任务" };
        let needs_ap = vm
            .drill_detail
            .is_some_and(|d| d.pending_approval || d.waiting_question.is_some())
            || vm.drill_task.is_some_and(|t| t.waiting_question.is_some());
        let ap_btns = if needs_ap {
            format!(
                r#"<button type="button" class="chip-btn" style="background:#ffffff;color:#000000;font-weight:650;" data-task-act="approve" data-tid="{tid_esc}">批准放行</button><button type="button" class="chip-btn" data-task-act="reject" data-tid="{tid_esc}">驳回请求</button>"#
            )
        } else {
            String::new()
        };
        out.push_str(&format!(
            r#"<div style="display:flex;flex-wrap:wrap;gap:6px;margin:8px 0 12px;">{ap_btns}<button type="button" class="chip-btn" data-task-act="audit" data-tid="{tid_esc}">发起深度审计 (Auditor)</button><button type="button" class="chip-btn" data-task-act="inspect_stall" data-tid="{tid_esc}">停滞诊断</button><button type="button" class="chip-btn" data-task-act="{arch_act}" data-tid="{tid_esc}">{arch_lbl}</button></div>"#
        ));
    }

    if let Some(detail) = vm.drill_detail {
        if detail.loading {
            out.push_str(
                r#"<div class="group-box" style="padding:14px;font-size:13px;color:#d6d6d6;">正在向守护进程拉取完整任务指令、执行产出与工具轨迹...</div>"#,
            );
            return;
        }
        if !detail.directive.trim().is_empty() {
            out.push_str(&format!(
                r#"<div class="settings-sec-label"><span>任务原始指令 (Directive)</span><span>{}</span></div><div class="group-box" style="padding:12px 14px;font-size:13.5px;color:#eaeaea;line-height:1.6;">{}</div>"#,
                escape_html(&detail.status_label),
                render_safe_markdown_html(&detail.directive)
            ));
        }
        if let Some(ref err) = detail.error_text {
            out.push_str(&format!(
                r#"<div class="group-box" style="padding:12px 14px;border-color:rgba(239,68,68,0.4);">{}<div style="font-size:13px;color:#ffffff;margin-top:6px;">{}</div></div>"#,
                render_dot_label(DotSemantic::Abnormal, "执行异常详情", true),
                escape_html(err)
            ));
        }
        if let Some(ref wq) = detail.waiting_question {
            let tid_turn = format!("task-{}", detail.task_id);
            let card = AskUserCard {
                question: wq.clone(),
                options: vec!["确认继续".to_string()],
                resolved_choice: None,
            };
            out.push_str(&render_ask_user_card(&tid_turn, &card));
        }
        if !detail.plan_steps.is_empty() {
            out.push_str(
                r#"<div class="settings-sec-label"><span>计划步骤 (Plan)</span><span>Steps</span></div>"#,
            );
            let rows: Vec<PlanarGroupRow> = detail
                .plan_steps
                .iter()
                .map(|(st, step)| {
                    let dot = if st == "completed" || st == "done" {
                        DotSemantic::Normal
                    } else if st == "failed" {
                        DotSemantic::Abnormal
                    } else {
                        DotSemantic::None
                    };
                    PlanarGroupRow::static_kv(step.clone(), st.clone(), dot)
                })
                .collect();
            out.push_str(&render_planar_group_box(&rows));
        }
        if !detail.journal_traces.is_empty() {
            out.push_str(
                r#"<div class="settings-sec-label"><span>工具调用轨迹 (Tool Calls)</span><span>Trace</span></div>"#,
            );
            let fold_key = format!("drill_trace:{}", detail.task_id);
            out.push_str(&render_tool_trace_fold(
                &fold_key,
                vm.folds,
                &detail.journal_traces,
            ));
        }
        if !detail.output_markdown.trim().is_empty() {
            out.push_str(&format!(
                r#"<div class="settings-sec-label"><span>完整执行产出 / 结论 (Output)</span><span>Markdown</span></div><div class="group-box md-prose" style="padding:14px 16px;color:#eaeaea;font-size:14px;line-height:1.68;">{}</div>"#,
                render_safe_markdown_html(&detail.output_markdown)
            ));
        }
        if !detail.changed_files.is_empty() {
            out.push_str(
                r#"<div class="settings-sec-label"><span>变更文件清单</span><span>Files</span></div>"#,
            );
            let rows: Vec<PlanarGroupRow> = detail
                .changed_files
                .iter()
                .map(|p| PlanarGroupRow::static_kv(p.clone(), "已修改", DotSemantic::Normal))
                .collect();
            out.push_str(&render_planar_group_box(&rows));
        }
        if !detail.journal_events.is_empty() {
            out.push_str(
                r#"<div class="settings-sec-label"><span>运行事件时间线 (Journal)</span><span>Timeline</span></div>"#,
            );
            let rows: Vec<PlanarGroupRow> = detail
                .journal_events
                .iter()
                .rev()
                .take(25)
                .map(|(k, sum)| PlanarGroupRow::static_kv(sum.clone(), k.clone(), DotSemantic::None))
                .collect();
            out.push_str(&render_planar_group_box(&rows));
        }
    } else if vm.drill_task.is_none() {
        out.push_str(&format!(
            r#"<div class="group-box" style="padding:14px;color:#a0a0a0;">未找到任务 `{tid_esc}` 的本地快照，可点击右上角刷新同步最新状态。</div>"#
        ));
    }
}

fn emit_stream_html(vm: StreamCanvasViewModel<'_>) -> Result<String, String> {
    let mut out = String::with_capacity(8600);
    out.push_str(r#"<main class="ha-stream-canvas" id="ha-stream-scroll"><div class="stream-inner-wrap" style="max-width:820px;margin:0 auto;">"#);

    let mut session_strip = String::new();
    if vm.session_pills.len() > 1 || vm.session_has_live_task {
        session_strip.push_str(r#"<div style="display:flex;flex-wrap:wrap;gap:6px;margin-top:8px;">"#);
        for ag in &vm.session_pills {
            let active = ag.key == vm.active_agent_key;
            let style = if active {
                "background:#ffffff;color:#000000;font-weight:650;"
            } else {
                ""
            };
            session_strip.push_str(&format!(
                r#"<button type="button" class="chip-btn" data-select-session="{}" style="{style}">{} <span style="opacity:0.7;font-size:11px;">({})</span></button>"#,
                escape_html(&ag.key),
                escape_html(&ag.name),
                escape_html(&ag.role)
            ));
        }
        if vm.session_has_live_task {
            session_strip.push_str(&format!(
                r#"<button type="button" class="chip-btn" data-bop="runtime:{}:stop_agent" style="border-color:rgba(239,68,68,0.45);color:#ffffff;">{}<span>停止当前会话推理</span></button>"#,
                escape_html(vm.active_agent_key),
                render_icon_svg(IconId::ToolGuard, 12, DotSemantic::Abnormal)
            ));
        }
        session_strip.push_str("</div>");
    }

    let bug_dot = if vm.open_bugs_count > 0 {
        DotSemantic::Abnormal
    } else {
        DotSemantic::Normal
    };
    let quick_project_pills = match vm.scene {
        PrimaryScene::ProjectExplicitSession => format!(
            r#"{session_strip}<div style="display:flex;flex-wrap:wrap;gap:6px;margin-top:8px;"><button type="button" class="chip-btn" data-goto-panel="board">{}<span>Board 五泳道</span></button><button type="button" class="chip-btn" data-goto-panel="graph">{}<span>Graph 拓扑</span></button><button type="button" class="chip-btn" data-goto-panel="members">{}<span>Members 成员</span></button><button type="button" class="chip-btn" data-goto-panel="tickets">{}<span>Tickets 留痕</span></button><button type="button" class="chip-btn" data-goto-panel="design">{}<span>Design 群聊</span></button><button type="button" class="chip-btn" data-goto-panel="bugs">{}<span>Bugs 账本</span></button></div>"#,
            render_icon_svg(IconId::PanelBoard, 13, DotSemantic::Normal),
            render_icon_svg(IconId::PanelGraph, 13, DotSemantic::None),
            render_icon_svg(IconId::PanelMembers, 13, DotSemantic::Normal),
            render_icon_svg(IconId::PanelTickets, 13, DotSemantic::None),
            render_icon_svg(IconId::PanelDesign, 13, DotSemantic::None),
            render_icon_svg(IconId::PanelBugs, 13, bug_dot),
        ),
        PrimaryScene::ImplicitReadonlyDrill => {
            let owner_ak = vm
                .drill_detail
                .and_then(|d| d.agent_key.as_deref())
                .or_else(|| vm.drill_task.and_then(|t| t.agent_key.as_deref()));
            let proj_id = vm
                .drill_detail
                .and_then(|d| d.project_id.as_deref())
                .or_else(|| vm.drill_task.and_then(|t| t.project_id.as_deref()));
            let mut nav_btns = String::from(
                r#"<button type="button" class="chip-btn" data-ui-act="exit-drill" style="background:#ffffff;color:#000000;font-weight:650;">← 返回上一会话</button>"#,
            );
            if let Some(ak) = owner_ak.filter(|s| !s.is_empty()) {
                nav_btns.push_str(&format!(
                    r#"<button type="button" class="chip-btn" data-select-session="{}">进入所属会话 ({}) ↗</button>"#,
                    escape_html(ak),
                    escape_html(ak)
                ));
            }
            if let Some(pid) = proj_id.filter(|s| !s.is_empty() && *s != "global") {
                nav_btns.push_str(&format!(
                    r#"<button type="button" class="chip-btn" data-select-project="{}">进入项目 ({}) ↗</button>"#,
                    escape_html(pid),
                    escape_html(pid)
                ));
            }
            format!(r#"<div style="display:flex;flex-wrap:wrap;gap:6px;margin-top:8px;">{nav_btns}</div>"#)
        }
        PrimaryScene::CeoOriginHome => format!(
            r#"{session_strip}<div style="display:flex;flex-wrap:wrap;gap:6px;margin-top:8px;"><button type="button" class="chip-btn" data-goto-panel="board">{}<span>全局五泳道看板</span></button><button type="button" class="chip-btn" data-route="nav.ceo_pulse">{}<span>待拍板审批 ({})</span></button><button type="button" class="chip-btn" data-goto-panel="stats">{}<span>跨机算力监控</span></button><button type="button" class="chip-btn" data-goto-panel="bugs">{}<span>全局缺陷账本</span></button></div>"#,
            render_icon_svg(IconId::PanelBoard, 13, DotSemantic::Normal),
            render_icon_svg(
                IconId::CeoHome,
                13,
                if vm.pending_approvals_count > 0 {
                    DotSemantic::Abnormal
                } else {
                    DotSemantic::Normal
                }
            ),
            vm.pending_approvals_count,
            render_icon_svg(IconId::PanelStats, 13, DotSemantic::Normal),
            render_icon_svg(IconId::PanelBugs, 13, bug_dot),
        ),
    };

    out.push_str(&format!(
        r#"<header class="stream-scene-whisper" style="padding:10px 0 14px;border-bottom:1px solid rgba(255,255,255,0.07);margin-bottom:14px;"><div style="display:flex;align-items:center;gap:10px;min-width:0;">{}<div style="min-width:0;"><div style="font-size:15px;font-weight:650;color:#ffffff;">{}</div><div style="font-size:11.5px;color:var(--text-2);margin-top:2px;">{}</div></div></div>{quick_project_pills}</header>"#,
        render_icon_svg(
            if vm.scene == PrimaryScene::CeoOriginHome {
                IconId::AppMark
            } else if vm.scene == PrimaryScene::ImplicitReadonlyDrill {
                IconId::ToolAudit
            } else {
                IconId::ActFolder
            },
            22,
            DotSemantic::Normal
        ),
        escape_html(&vm.header_title),
        escape_html(&vm.header_subtitle),
    ));

    if let Some(gate_reason) = vm.startup_gate_reason {
        out.push_str(&format!(
            r#"<div class="group-box" style="margin-bottom:14px;padding:12px 14px;border-color:rgba(239,68,68,0.45);"><div style="margin-bottom:6px;">{}</div><div style="font-size:13px;color:#eaeaea;line-height:1.55;margin-bottom:10px;">{}</div><div style="display:flex;gap:8px;"><button type="button" class="mini-pill-action" data-bop="runtime:global:resolve_startup_gate" data-bop-arg1="true" style="background:#ffffff;color:#000000;font-weight:650;">继续恢复推理</button><button type="button" class="mini-pill-action" data-bop="runtime:global:resolve_startup_gate" data-bop-arg1="false">暂不推理（保持空闲）</button></div></div>"#,
            render_dot_label(DotSemantic::Abnormal, "启动推理门禁（重启风暴保护）", true),
            escape_html(gate_reason)
        ));
    }

    if let Some(notice) = vm.status_notice {
        out.push_str(&format!(
            r#"<div class="context-notice-pill" style="margin-bottom:12px;padding:8px 12px;border-radius:10px;background:#161616;border:1px solid var(--line-1);">{}</div>"#,
            render_dot_label(DotSemantic::Normal, notice, true)
        ));
    }

    if vm.scene == PrimaryScene::ImplicitReadonlyDrill {
        render_drill_detail_view(&vm, &mut out);
    } else {
        if vm.scene == PrimaryScene::CeoOriginHome && !vm.projects.is_empty() {
            out.push_str(
                r#"<div class="settings-sec-label"><span>已接入工作区项目（点击进入对应项目主会话）</span><span>Projects</span></div>"#,
            );
            let proj_rows: Vec<PlanarGroupRow> = vm
                .projects
                .iter()
                .map(|p| {
                    let dot = if p.alert_count > 0 {
                        DotSemantic::Abnormal
                    } else if p.running_count > 0 {
                        DotSemantic::Normal
                    } else {
                        DotSemantic::None
                    };
                    let right = if p.alert_count > 0 {
                        format!("{} 待处理 · 进入 ›", p.alert_count)
                    } else if p.running_count > 0 {
                        format!("{} 运行中 · 进入 ›", p.running_count)
                    } else {
                        "进入会话 ›".to_string()
                    };
                    PlanarGroupRow {
                        leading_icon: Some((IconId::ActFolder, dot)),
                        title: p.name.clone(),
                        subtitle: Some(format!("{} · {}", p.workspace_group, p.cwd)),
                        trailing_text: Some(right),
                        trailing_dot: dot,
                        action_attr: Some(("data-select-project".into(), p.id.clone())),
                        highlighted: false,
                    }
                })
                .collect();
            out.push_str(&render_planar_group_box(&proj_rows));
        }

        if vm.has_older_chat {
            out.push_str(
                r#"<div style="display:flex;justify-content:center;margin-bottom:14px;"><button type="button" class="chip-btn" data-ui-act="load-older-chat">↑ 加载更早历史对话</button></div>"#,
            );
        }

        if vm.turns.is_empty() {
            let empty_msg = if vm.live_hydrating {
                "正在从守护进程加载真实会话历史..."
            } else {
                "当前会话暂无对话消息 · 在下方输入框发送指令即可直接与守护进程交互"
            };
            out.push_str(&format!(
                r#"<div class="group-box" style="padding:16px;font-size:13px;color:var(--text-2);margin-bottom:14px;">{}</div>"#,
                escape_html(empty_msg)
            ));
        }

        for turn in vm.turns {
            let tid = escape_html(&turn.turn_id);
            out.push_str(&format!(
                r#"<article class="stream-turn-block" data-turn-id="{tid}" style="margin-bottom:20px;"><div class="user-bubble-row" style="display:flex;justify-content:flex-end;margin-bottom:10px;"><div class="user-bubble" style="background:#1c1c1c;color:#ffffff;padding:10px 14px;border-radius:18px;max-width:86%;font-size:14px;line-height:1.5;">{}</div></div>"#,
                escape_html(&turn.user_prompt)
            ));

            let fold_key = format!("trace:{}", turn.turn_id);
            out.push_str(&render_tool_trace_fold(&fold_key, vm.folds, &turn.tool_traces));

            if !turn.assistant_markdown.trim().is_empty() {
                out.push_str(&format!(
                    r#"<div class="ai-borderless-prose md-prose" style="margin-top:10px;color:#eaeaea;font-size:14px;line-height:1.65;">{}</div>"#,
                    render_safe_markdown_html(&turn.assistant_markdown)
                ));
            }

            if !turn.deliverables.is_empty() {
                out.push_str(&format!(
                    r#"<div class="turn-deliverable-zone" style="margin-top:10px;">{}</div>"#,
                    render_present_deck_html(vm.daemon_base_url, &turn.deliverables)
                ));
            }

            if let Some(ask) = &turn.pending_ask {
                out.push_str(&render_ask_user_card(&turn.turn_id, ask));
            }

            let fork_btn = match turn.seq {
                Some(seq) => format!(
                    r#"<button type="button" class="text-link-mini" data-bop="agent:{}:session_fork" data-bop-arg1="{seq}"><span>从此轮分叉</span></button>"#,
                    escape_html(vm.active_agent_key)
                ),
                None => String::new(),
            };

            out.push_str(&format!(
                r#"<div class="turn-micro-actions" style="display:flex;gap:12px;margin-top:8px;"><button type="button" class="text-link-mini" data-rerun-turn="{tid}">{}<span>从此轮重跑</span></button>{fork_btn}<button type="button" class="text-link-mini" data-copy-turn="{tid}">{}<span>复制结论</span></button></div></article>"#,
                render_icon_svg(IconId::ActRerun, 13, DotSemantic::None),
                render_icon_svg(IconId::ActCopy, 13, DotSemantic::None),
            ));
        }

        if !vm.live_tasks.is_empty() {
            out.push_str(&format!(
                r#"<section class="live-delegated-strip" aria-label="关联执行任务" style="margin-top:14px;padding-top:12px;border-top:1px solid rgba(255,255,255,0.08);"><div style="display:flex;justify-content:space-between;align-items:center;margin-bottom:8px;"><span style="font-size:12px;font-weight:600;color:#d6d6d6;">当前作用域任务列表（点击任意任务查看完整日志，或点「进入会话」）</span>{}</div>"#,
                render_count_pill(&format!("{} 任务", vm.live_tasks.len()), DotSemantic::Normal)
            ));
            for snap in vm.live_tasks {
                out.push_str(&render_task_action_card(snap));
            }
            out.push_str("</section>");
        }
    }

    let jump_cls = if vm.show_scroll_jump_pill {
        "scroll-jump-pill is-visible"
    } else {
        "scroll-jump-pill"
    };
    let unread_suffix = if vm.unread_below_count > 0 {
        format!(" ({} 条新进展)", vm.unread_below_count)
    } else {
        String::new()
    };
    out.push_str(&format!(
        r#"<button type="button" id="ha-scroll-jump-pill" class="{jump_cls}" data-ui-act="jump-bottom">↓ 回到底部{}</button></div></main>"#,
        escape_html(&unread_suffix)
    ));
    Ok(out)
}

#[derive(Clone, Copy)]
pub struct BorderlessStreamCircuitReq<'a>(pub &'a UiV2AppStore);

impl<'a> UiL0ViewGuard<UiV2ChipPolicyTable> for BorderlessStreamCircuitReq<'a> {
    type Output = StreamCanvasViewModel<'a>;
    fn guard(_cold: &UiV2ChipPolicyTable, req: Self) -> Result<Self::Output, String> {
        project_stream_vm(req.0)
    }
}

impl<'a> UiL0DomProjection<UiV2ChipPolicyTable> for StreamCanvasViewModel<'a> {
    type Output = String;
    fn project(_cold: &UiV2ChipPolicyTable, vm: Self) -> Result<String, String> {
        emit_stream_html(vm)
    }
}

#[compile_chips(typed)]
pub fn ui_v2_borderless_stream_circuit<'a>(
) -> impl CompositeChip<UiV2ChipPolicyTable, BorderlessStreamCircuitReq<'a>, String> {
    StaticChain::bind_chips(
        "UiV2BorderlessStreamCircuit",
        "ui_v2_store_ref",
        "borderless_stream_html",
        [
            Chip::new(
                "ui_l0_view_guard",
                "ui_v2_store_ref",
                "stream_canvas_vm",
                Effect::Pure,
                ui_l0_view_guard,
            ),
            Chip::new(
                "ui_l0_dom_projection",
                "stream_canvas_vm",
                "borderless_stream_html",
                Effect::Pure,
                ui_l0_dom_projection,
            ),
        ],
    )
}

pub fn render_borderless_stream_chip(store: &UiV2AppStore) -> Result<String, String> {
    ui_v2_borderless_stream_circuit()
        .run(&UI_V2_CHIP_POLICY_TABLE, BorderlessStreamCircuitReq(store))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::UiV2Action;

    #[test]
    fn renders_ceo_home_project_explicit_deliverables_and_task_drill_navigation() {
        let mut store = UiV2AppStore::new(392);
        let ceo_html = render_borderless_stream_chip(&store).unwrap();
        assert!(ceo_html.contains("CEO 全局总控 (global:ceo)"));
        assert!(ceo_html.contains("跨机项目实时脉冲"));
        assert!(ceo_html.contains(r#"data-select-project="humanagent""#));

        store
            .apply_action(UiV2Action::SelectProject {
                project_id: "humanagent".into(),
            })
            .unwrap();
        let proj_html = render_borderless_stream_chip(&store).unwrap();
        assert!(proj_html.contains("Board 五泳道"));
        assert!(proj_html.contains("Members 成员"));
        assert!(proj_html.contains("ask.user"));
        assert!(proj_html.contains("[Worker]"));

        store
            .apply_action(UiV2Action::DrillTask {
                task_id: "task-reviewer-gate".into(),
            })
            .unwrap();
        let drill_html = render_borderless_stream_chip(&store).unwrap();
        assert!(drill_html.contains("任务执行详情与轨迹"));
        assert!(drill_html.contains("发起深度审计"));
        assert!(drill_html.contains("ReviewReceipt"));
        assert!(drill_html.contains("返回上一会话"));
        assert!(!drill_html.contains("3b82f6"));
    }
}
