//! Tier-2 Root Composite Surface Chip `C1 AppShellChip`
//! (`O12 UiCircuit3 + O09 ShellProjection + MC01 + C2..C7`).

// @chip:circuit-pure
//!
//! Single pure-Rust root shell chip mounted at `/v2/` unifying:
//! - Mobile / Narrow Window (`< 720px`): Pure `var(--bg)` borderless 1-column canvas + Four-Corner
//!   floating capsules + damped bottom half/full sheet drawer;
//! - Medium Desktop (`720px .. 1319px`): Docked left `C2 SpaceIndex` + full-width center `C3/C4`
//!   conversation stream + floating right overlay drawer (`is-right-overlay`, zero center squeeze);
//! - Widescreen Desktop (`>= 1320px`): Docked 3-column (`Left C2` + `Center C3/C4` + `Right C5/C6/C7`).

use ha_types::chip_chain::{Chain3, ChipChainSpec, ChipStepSpec};
use crate::chips::{
    render_allowed_paths_drawer_chip, render_borderless_stream_chip, render_ceo_pulse_ckpt_chip,
    render_composer_dock_chip, render_composer_inject_drawer_chip,
    render_dual_layer_settings_chip, render_global_search_modal, render_mcp_picker_drawer_chip,
    render_mobile_exec_drawer, render_model_picker_drawer_chip, render_project_global_panels_chip,
    render_space_index_chip,
};
use crate::icons::{render_icon_svg, DotSemantic, IconId};
use crate::ops::{
    escape_html, is_remote_ui_only_client, lookup_remote_auth_issue_meta,
    render_safe_markdown_html, ui_l0_dom_projection, ui_l0_view_guard, DrawerKind, PrimaryScene,
    ShellFormFactor, ShellProjection, UiL0DomProjection, UiL0ViewGuard, UiV2ChipPolicyTable,
    UI_V2_CHIP_POLICY_TABLE,
};
use pipeline_runtime::operators::mux;
use pipeline_runtime::ontology::{CompositeChip, Effect};
use crate::store::UiV2AppStore;

pub struct ShellLayoutPlan<'a> {
    pub store: &'a UiV2AppStore,
    pub projection: ShellProjection,
    pub drawer_title: &'static str,
}

pub struct AssembledShellSlots {
    pub projection: ShellProjection,
    pub top_chrome_html: String,
    pub left_space_html: String,
    pub center_stream_html: String,
    pub bottom_composer_html: String,
    pub active_drawer_title: &'static str,
    pub active_drawer_body_html: String,
    pub danger_modal_html: String,
}

pub struct RenderedShellSlots {
    pub shell_class: String,
    pub backdrop_hidden: bool,
    pub danger_html: String,
    pub left_class: String,
    pub left_html: Option<String>,
    pub top_html: String,
    pub stream_html: String,
    pub composer_html: String,
    pub drawer_open: bool,
    pub drawer_class: String,
    pub drawer_title: &'static str,
    pub drawer_head_html: String,
    pub drawer_body_html: String,
}

fn shell_mode_class(proj: ShellProjection) -> &'static str {
    mux::mux2(
        proj.form_factor == ShellFormFactor::MobileFourCorner,
        "is-mobile-four-corner",
        mux::mux2(
            proj.right_drawer_docked,
            "is-desktop-docked-split is-three-col",
            "is-desktop-docked-split is-two-col",
        ),
    )
}

fn shell_drawer_class(proj: ShellProjection) -> &'static str {
    mux::priority_mux_lazy(
        proj,
        [
            (proj.right_drawer_docked, |_| "debug-pane ha-adaptive-drawer is-right-docked"),
            (proj.right_drawer_overlay_open, |_| "debug-pane ha-adaptive-drawer is-right-overlay"),
            (
                proj.bottom_drawer_fullscreen,
                |_| "debug-pane ha-adaptive-drawer is-bottom-open is-fullscreen",
            ),
            (proj.bottom_drawer_sheet_open, |_| "debug-pane ha-adaptive-drawer is-bottom-open"),
        ],
        |_| "debug-pane ha-adaptive-drawer is-closed",
    )
}

fn shell_left_classes(proj: ShellProjection) -> (&'static str, &'static str) {
    let left_open_cls = mux::mux2(
        proj.left_space_docked || proj.left_sheet_overlay_open,
        "",
        " collapsed",
    );
    let left_compat_cls = mux::mux2(
        proj.left_space_docked,
        " ha-left-column is-docked",
        " ha-left-column is-sheet-open",
    );
    (left_compat_cls, left_open_cls)
}

fn build_drawer_head_html(proj: ShellProjection, title: &'static str) -> String {
    let size_btn = mux::mux2_lazy(
        proj.form_factor == ShellFormFactor::MobileFourCorner,
        proj.bottom_drawer_fullscreen,
        |full| {
            let lbl = mux::mux2(full, "半屏", "全屏");
            let ic = render_icon_svg(
                mux::mux2(full, IconId::ActCollapse, IconId::ActExpand),
                15,
                DotSemantic::None,
            );
            format!(
                r#"<button type="button" class="subtle-btn icon-only-btn" data-ui-act="toggle-drawer-full" title="{lbl}" aria-label="{lbl}">{ic}</button>"#
            )
        },
        |_| String::new(),
    );
    let close_ic = render_icon_svg(IconId::ActClose, 15, DotSemantic::None);
    format!(
        r#"<span>{}</span><span class="group">{size_btn}<button type="button" class="subtle-btn icon-only-btn" data-ui-act="close-overlays" title="关闭" aria-label="关闭">{close_ic}</button></span>"#,
        escape_html(title),
    )
}

fn drawer_kind_title(kind: DrawerKind, scene: PrimaryScene) -> &'static str {
    mux::priority_mux_lazy(
        (kind, scene),
        [
            (kind == DrawerKind::BentoHub, |_| "工具"),
            (kind == DrawerKind::ComposerInject, |_| "多模态注入与模型预算"),
            (kind == DrawerKind::ModelPicker, |_| "Provider 与模型路由选择"),
            (kind == DrawerKind::McpPicker, |_| "按需 MCP 工具选择"),
            (kind == DrawerKind::AllowedPaths, |_| "免审批工作目录管理"),
            (kind == DrawerKind::ContextLayers, |_| "上下文管理 · 请求与分层解析"),
            (kind == DrawerKind::CeoPulseApprovals, |_| "待审批收件箱"),
            (kind == DrawerKind::GlobalWorkers, |_| "全局 Workers 分布"),
            (kind == DrawerKind::MobileExec, |_| "手机执行"),
            (kind == DrawerKind::MediaPreview, |_| "图像原片预览"),
            (kind == DrawerKind::HtmlPreview, |_| "HTML 沙箱预览"),
            (kind == DrawerKind::MarkdownPreview, |_| "文档在线阅读"),
            (kind == DrawerKind::ChangesDiff, |_| "文件变更集 Diff"),
            (kind == DrawerKind::ProjectOrGlobalPanel, |_| "项目与全局面板"),
        ],
        |_| "系统设置",
    )
}

fn step_plan_shell(store: &UiV2AppStore) -> Result<ShellLayoutPlan<'_>, String> {
    Ok(ShellLayoutPlan {
        store,
        projection: store.drawer.project(),
        drawer_title: drawer_kind_title(store.drawer.drawer_kind, store.scene),
    })
}

fn render_drawer_body(store: &UiV2AppStore, kind: DrawerKind) -> Result<String, String> {
    mux::priority_mux_lazy(
        (kind, store),
        [
            (kind == DrawerKind::ComposerInject, |(_, store)| {
                Ok(render_composer_inject_drawer_chip(store))
            }),
            (kind == DrawerKind::ModelPicker, |(_, store)| {
                Ok(render_model_picker_drawer_chip(store))
            }),
            (kind == DrawerKind::McpPicker, |(_, store)| {
                Ok(render_mcp_picker_drawer_chip(store))
            }),
            (kind == DrawerKind::AllowedPaths, |(_, store)| {
                Ok(render_allowed_paths_drawer_chip(store))
            }),
            (kind == DrawerKind::ContextLayers, |(_, store)| {
                Ok(crate::ops::render_context_inspection_drawer(store))
            }),
            (kind == DrawerKind::CeoPulseApprovals, |(_, store)| {
                render_ceo_pulse_ckpt_chip(store)
            }),
            (kind == DrawerKind::GlobalWorkers, |(_, store)| {
                Ok(crate::ops::render_global_workers_drawer(store))
            }),
            (kind == DrawerKind::MobileExec, |(_, store)| {
                Ok(render_mobile_exec_drawer(store))
            }),
            (kind == DrawerKind::DualLayerSettings, |(_, store)| {
                render_dual_layer_settings_chip(store)
            }),
        ],
        |(_, store)| render_project_global_panels_chip(store),
    )
}

fn render_scope_menu(
    store: &UiV2AppStore,
    proj_label: &str,
    total_pending_cnt: usize,
    live_drill_tid: Option<&str>,
) -> String {
    let policy = crate::wire_tables::resolve_ui_presentation_policy(store.debug_mode);
    let proj_esc = escape_html(proj_label);
    let sess_cur = mux::mux2(store.active_center_tab == "session", "当前", "切换");
    let board_cur = mux::mux2(store.active_center_tab == "board", "当前", "L3 ›");
    let stats_cur = mux::mux2(store.active_center_tab == "stats", "当前", "统计 ›");
    let appr_meta = mux::mux2_lazy(
        total_pending_cnt > 0,
        total_pending_cnt,
        |n| format!("{n} 待处理 ›"),
        |_| "空闲 ›".to_string(),
    );
    let (_, _, ctx_pct) = store.resolve_active_context_usage();
    let trace_attr = mux::mux_opt_lazy(
        live_drill_tid,
        |tid| format!(r#"data-drill-task="{}""#, escape_html(tid)),
        || r#"data-route="nav.ceo_pulse""#.to_string(),
    );
    let mobile_exec_item = mux::mux2(
        is_remote_ui_only_client(&store.bootstrap),
        "",
        r#"<button type="button" class="pop-row" role="menuitem" data-open-drawer="mobile_exec"><span>手机执行（屏幕/Shell/浏览器）</span><span class="muted">L3 ›</span></button>"#,
    );
    let debug_section_html = mux::mux2_lazy(
        policy.show_scope_debug_entries,
        (),
        |_| {
            format!(
                r#"<div class="pop-title pop-title-debug"><span>调试与运维</span><span>Debug</span></div><button type="button" class="pop-row" role="menuitem" {trace_attr}><span>任务轨迹</span><span class="muted">L3 ›</span></button><button type="button" class="pop-row" role="menuitem" data-open-drawer="context"><span>四层上下文与分支树</span><span class="muted">{ctx_pct}% ›</span></button>{mobile_exec_item}<button type="button" class="pop-row" role="menuitem" data-route="nav.bento_hub"><span>更多工作台面板 ›</span><span class="muted">全部</span></button>"#,
            )
        },
        |_| String::new(),
    );
    format!(
        r#"<div class="scope-menu" id="ha-scope-menu" role="menu" aria-label="当前空间视角"><div class="pop-title"><span>当前空间视角</span><span>{proj_esc}</span></div><div class="pop-list"><button type="button" class="pop-row" role="menuitem" data-center-tab="session" data-goto-panel="session"><span>Session 会话流</span><span class="muted">{sess_cur}</span></button><button type="button" class="pop-row" role="menuitem" data-center-tab="board" data-goto-panel="board"><span>Board 看板</span><span class="muted">{board_cur}</span></button><button type="button" class="pop-row" role="menuitem" data-open-drawer="approvals"><span>审批收件箱</span><span class="muted">{appr_meta}</span></button><button type="button" class="pop-row" role="menuitem" data-open-drawer="global_workers"><span>全局 Workers 分布</span><span class="muted">分布 ›</span></button><button type="button" class="pop-row" role="menuitem" data-center-tab="stats" data-goto-panel="stats"><span>用量统计</span><span class="muted">{stats_cur}</span></button><button type="button" class="pop-row" role="menuitem" data-ui-act="open-project-search"><span>搜索当前项目历史会话</span><span class="muted">检索 ›</span></button>{debug_section_html}</div></div>"#
    )
}

fn step_assemble_slots(plan: ShellLayoutPlan<'_>) -> Result<AssembledShellSlots, String> {
    step_assemble_slots_opts(plan, false)
}

fn step_assemble_slots_opts(
    plan: ShellLayoutPlan<'_>,
    skip_hidden_left: bool,
) -> Result<AssembledShellSlots, String> {
    let store = plan.store;
    let proj = plan.projection;

    let total_pending_cnt = store.total_projected_approval_count();
    let dist = crate::ops::build_global_workers_distribution(store);
    let active_worker_cnt = dist.running_total;
    let pending_queue_cnt = dist.non_running_total();
    let show_workers_pill = active_worker_cnt > 0 || pending_queue_cnt > 0;
    let live_drill_tid = dist
        .running_groups
        .first()
        .and_then(|g| g.tasks.first())
        .or_else(|| dist.pending_groups.first().and_then(|g| g.tasks.first()))
        .map(|t| t.task_id.as_str());
    let conflict_paused = store.vscreen_state.conflict_paused;
    let show_busy_pill = show_workers_pill || total_pending_cnt > 0 || conflict_paused;

    let proj_display = mux::mux2_lazy(
        store.scene == PrimaryScene::CeoOriginHome,
        (),
        |_| "CEO".to_string(),
        |_| store.project_display_name(Some(&store.active_project_id), None),
    );
    let header_title = mux::priority_mux_lazy(
        &proj_display,
        [
            (store.active_center_tab == "board", |_| "Board".to_string()),
            (store.active_center_tab == "stats", |_| "用量统计".to_string()),
            (store.active_center_tab == "providers", |_| "Provider 管理".to_string()),
            (store.active_center_tab == "workspaces", |_| "工作空间".to_string()),
            (store.active_center_tab == "history", |_| "历史任务".to_string()),
            (store.active_center_tab == "graph", |_| "任务编排图".to_string()),
            (store.active_center_tab == "design", |_| "设计讨论".to_string()),
            (store.active_center_tab == "overview", |_| "项目总览".to_string()),
            (store.active_center_tab == "bugs", |_| "Bug 清单".to_string()),
            (store.active_center_tab == "tickets", |_| "工单协作".to_string()),
            (store.active_center_tab == "members", |_| "成员拓扑".to_string()),
            (store.active_center_tab == "patrol", |_| "巡检任务".to_string()),
            (store.active_center_tab == "browser", |_| "浏览器".to_string()),
            (store.active_center_tab == "inbox", |_| "收件箱".to_string()),
            (store.active_center_tab == "memory", |_| "记忆管理".to_string()),
            (store.active_center_tab == "nodes", |_| "节点状态".to_string()),
        ],
        |p| p.clone(),
    );
    let scope_sub_raw = mux::priority_mux_lazy(
        (store, &proj_display),
        [
            (store.active_center_tab == "board", |(_, p)| p.clone()),
            (store.active_center_tab == "stats", |(_, p)| p.clone()),
            (store.scene == PrimaryScene::ProjectExplicitSession, |(s, _)| {
                mux::mux2_lazy(
                    s.is_tech_master_mode_active(),
                    (),
                    |_| "技术大师".to_string(),
                    |_| s.role_display_for_agent(&s.active_agent_key),
                )
            }),
        ],
        |_| String::new(),
    );
    let scope_sub_html = mux::mux2_lazy(
        !scope_sub_raw.is_empty() && scope_sub_raw != header_title,
        (),
        |_| format!(r#"<span class="scope-sub">· {}</span>"#, escape_html(&scope_sub_raw)),
        |_| String::new(),
    );

    let gear_dot = mux::mux2(
        store.auth_issue.is_some() || store.conn.last_probe_ok == Some(false),
        DotSemantic::Abnormal,
        DotSemantic::None,
    );
    let ota_btn = mux::mux_opt_lazy(
        store.remote_flags.ota_staged_version.as_deref(),
        |ver| {
            format!(
                r#"<button type="button" class="ota-restart-pill" id="ha-ota-restart-btn" data-remote-flag="apply_ota" title="新版本 {} 已下载就绪，点击在合适时机重启更新">重启更新 →</button>"#,
                escape_html(ver),
            )
        },
        String::new,
    );
    let header_title_esc = escape_html(&header_title);
    let show_center_panel =
        store.active_center_tab != "session" && store.scene != PrimaryScene::ImplicitReadonlyDrill;
    let center_back_btn = mux::mux2(
        show_center_panel,
        r#"<button type="button" class="v2-center-back-btn" id="btn-center-back-session" data-center-tab="session" data-goto-panel="session" aria-label="返回对话">← 返回对话</button>"#,
        "",
    );
    let mobile_space_btn = mux::mux2_lazy(
        proj.show_top_left_trigger,
        (),
        |_| {
            let space_dot = mux::mux2(
                store.remote_flags.global_paused,
                DotSemantic::Abnormal,
                store.conn.status_dot(),
            );
            format!(
                r#"<button type="button" class="subtle-btn sidebar-toggle-btn icon-only-btn" id="btn-tl-spaces" data-route="nav.left_spaces" aria-label="切换项目与工作空间">{}</button>"#,
                render_icon_svg(IconId::SpaceMenu, 16, space_dot)
            )
        },
        |_| String::new(),
    );
    let is_simple_busy = total_pending_cnt == 0 && !conflict_paused;
    let active_worker_present = active_worker_cnt > 0;
    let w_dot = mux::mux2(active_worker_present, "dot breathe is-success", "dot wait");
    let w_short = mux::mux2_owned(
        active_worker_present,
        format!("{active_worker_cnt}"),
        format!("待{pending_queue_cnt}"),
    );
    let w_full = mux::mux2_owned(
        active_worker_present,
        format!("{active_worker_cnt} Workers"),
        format!("待执行 {pending_queue_cnt}"),
    );
    let simple_busy_html = mux::mux2_lazy(
        show_busy_pill && is_simple_busy,
        (),
        |_| {
            let full_esc = escape_html(&w_full);
            format!(
                r#"<button type="button" class="busy-pill tabular" id="ha-busy-pill" data-open-drawer="global_workers" title="{full_esc} · 点击查看各项目分布" aria-label="{full_esc}"><span class="{w_dot}" aria-hidden="true"></span><span class="busy-pill-text-short">{w_short}</span><span class="busy-pill-text-full">{full_esc}</span></button>"#
            )
        },
        |_| String::new(),
    );
    let complex_busy_html = mux::mux2_lazy(
        show_busy_pill && !is_simple_busy,
        (),
        |_| {
            let workers_sibling = mux::mux2_lazy(
                show_workers_pill,
                (),
                |_| {
                    let w_esc = escape_html(&w_full);
                    format!(
                        r#"<button type="button" class="busy-pill tabular" id="ha-workers-pill" data-open-drawer="global_workers" title="{w_esc} · 点击查看各项目分布" aria-label="{w_esc}"><span class="{w_dot}" aria-hidden="true"></span><span class="busy-pill-text-short">{w_short}</span><span class="busy-pill-text-full">{w_esc}</span></button>"#
                    )
                },
                |_| String::new(),
            );
            let dot_cls = mux::mux2(conflict_paused, "dot warn", "dot wait");
            let target_attr = mux::mux2(
                total_pending_cnt > 0,
                r#"data-open-drawer="approvals""#,
                r#"data-open-drawer="mobile_exec""#,
            );
            let short_lbl = mux::mux2_owned(
                conflict_paused,
                format!("{total_pending_cnt}!"),
                format!("{total_pending_cnt}"),
            );
            let pending_part = mux::mux2_owned(
                total_pending_cnt > 0,
                format!("待审批 · {total_pending_cnt}"),
                String::new(),
            );
            let conflict_part = mux::mux2(conflict_paused, "冲突暂停", "");
            let full_lbl = [pending_part.as_str(), conflict_part]
                .into_iter()
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join(" · ");
            let full_esc = escape_html(&full_lbl);
            format!(
                r#"{workers_sibling}<button type="button" class="busy-pill tabular" id="ha-busy-pill" {target_attr} title="{full_esc}" aria-label="{full_esc}"><span class="{dot_cls}" aria-hidden="true"></span><span class="busy-pill-text-short">{short_lbl}</span><span class="busy-pill-text-full">{full_esc}</span></button>"#
            )
        },
        |_| String::new(),
    );
    let busy_pill_html = format!("{simple_busy_html}{complex_busy_html}");
    let scope_expanded = store.scope_menu_open;
    let scope_menu_html = mux::mux2_lazy(
        scope_expanded,
        (),
        |_| render_scope_menu(store, &proj_display, total_pending_cnt, live_drill_tid),
        |_| String::new(),
    );

    let pending_items = store.synthesized_and_inbox_approvals();
    let l2_bar_html = pending_items
        .iter()
        .find(|it| it.kind_tag.contains("确认"))
        .map(|item| {
            format!(
                r#"<div class="ha-l2-question-bar" id="ha-l2-question-bar" role="status" data-question-task="{}"><div class="ha-l2-main"><span class="ha-l2-dot" aria-hidden="true"></span><span class="ha-l2-project">{}</span><span class="ha-l2-text">{}</span></div><button type="button" class="ha-l2-action" data-open-drawer="approvals">查看</button></div>"#,
                escape_html(&item.id),
                escape_html(&item.project_name),
                escape_html(&item.reason),
            )
        })
        .unwrap_or_default();
    let debug_info = format!(
        "scene={:?} active_agent={} active_project={} tab={} approvals={} tasks={}",
        store.scene,
        store.active_agent_key,
        store.active_project_id,
        store.active_center_tab,
        pending_items.len(),
        store.sse_store.tasks().len(),
    );
    let ui_policy = crate::wire_tables::resolve_ui_presentation_policy(store.debug_mode);
    let debug_strip_html = mux::mux2_lazy(
        ui_policy.show_debug_strip,
        (),
        |_| {
            format!(
                r#"<div class="ha-debug-strip" id="ha-debug-strip" data-debug-strip="1" data-debug-info="{}"><button type="button" class="ha-debug-ctx-btn" data-open-drawer="context" title="查看上下文窗口与压缩">查看上下文</button></div>"#,
                escape_html(&debug_info),
            )
        },
        |_| String::new(),
    );
    let danger_title = mux::mux2_owned(
        store.system_danger_message.is_some(),
        "系统告警".to_string(),
        store
            .auth_issue
            .map(|kind| lookup_remote_auth_issue_meta(kind).title.to_string())
            .unwrap_or_default(),
    );
    let danger_body = mux::mux_opt_lazy(
        store.system_danger_message.as_deref(),
        |msg| msg.to_string(),
        || {
            store
                .auth_issue
                .map(|k| lookup_remote_auth_issue_meta(k).guidance.to_string())
                .unwrap_or_default()
        },
    );
    let mut danger_modal_html = mux::mux2_lazy(
        !danger_title.is_empty(),
        (),
        |_| {
            format!(
                r#"<div class="ha-danger-modal" id="ha-l3-danger-modal" role="alertdialog" aria-modal="true" aria-labelledby="ha-l3-danger-title"><div class="ha-danger-card"><div class="ha-danger-title" id="ha-l3-danger-title">{}</div><div class="ha-danger-body">{}</div><div class="ha-danger-actions"><button type="button" class="subtle-btn" data-ui-act="dismiss-danger">忽略</button></div></div></div>"#,
                escape_html(&danger_title),
                escape_html(&danger_body),
            )
        },
        |_| String::new(),
    );
    // Append global search modal and external ingress transfer dialog at root level.
    danger_modal_html.push_str(&mux::mux_opt_lazy(
        store.pending_ingress_transfer.as_ref(),
        |pending| {
            format!(
                r#"<div class="ha-danger-modal" id="ha-ingress-transfer-modal" role="alertdialog" aria-modal="true" aria-labelledby="ha-ingress-transfer-title"><div class="ha-danger-card"><div class="ha-danger-title" id="ha-ingress-transfer-title">转移外部接收权？</div><div class="ha-danger-body">项目当前由「{}」负责接收外部投递。确认复活「{}」并接管外部接收权后，原会话将停止接收后续外部投递（其当前正在执行的轮次仍会自然完成）。</div><div class="ha-danger-actions"><button type="button" class="mini-pill-action" data-ui-act="confirm-ingress-transfer" style="background:var(--text);color:var(--bg);font-weight:650;">确认转移并复活</button><button type="button" class="subtle-btn" data-ui-act="cancel-ingress-transfer">取消</button></div></div></div>"#,
                escape_html(&pending.current_ingress_title),
                escape_html(&pending.target_title),
            )
        },
        String::new,
    ));
    danger_modal_html.push_str(&render_global_search_modal(store));
    danger_modal_html.push_str(&render_thinking_fullscreen_modal(store));

    let search_ic = render_icon_svg(IconId::ToolSearch, 15, DotSemantic::None);
    let theme_ic = render_icon_svg(IconId::ActTheme, 15, DotSemantic::None);
    let gear_ic = render_icon_svg(IconId::SysGear, 15, gear_dot);
    let remote_only = is_remote_ui_only_client(&store.bootstrap);
    let current_machine_label = store
        .hosts
        .iter()
        .find(|h| h.host_id == store.conn.connected_host_id)
        .map(|h| h.display_name.as_str())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| mux::mux2(remote_only, "选择机器", "本机"));
    let machine_dot_cls = mux::mux2(store.conn.last_probe_ok == Some(false), "dot warn", "dot live");
    let machine_label_esc = escape_html(current_machine_label);
    let machine_switch_html = format!(
        r#"<button type="button" class="machine-switch-btn" id="btn-machine-switcher" data-ui-act="open-machine-switcher" title="切换机器" aria-label="切换机器"><span class="{machine_dot_cls}" id="ha-machine-dot" aria-hidden="true"></span><span class="machine-switch-name" id="ha-machine-name">{machine_label_esc}</span><span class="scope-caret" aria-hidden="true">▾</span></button>"#,
    );
    let debug_btn_cls = mux::mux2(store.debug_mode, " is-active", "");
    let debug_aria = mux::mux2(store.debug_mode, "true", "false");
    let debug_dot_cls = mux::mux2(store.debug_mode, "dot live", "dot idle");
    let top_chrome_html = format!(
        r#"<header class="toolbar-wrap ha-top-bar-stack" aria-label="主工具栏"><div class="toolbar-row ha-topbar-single"><div class="group ha-topbar-left">{mobile_space_btn}{center_back_btn}<button type="button" class="scope-trigger" id="btn-scope-trigger" data-ui-act="toggle-scope-menu" aria-expanded="{scope_expanded}" aria-controls="ha-scope-menu"><span class="scope-title" id="btn-tr-session-identity">{header_title_esc}</span>{scope_sub_html}<span class="scope-caret" aria-hidden="true">▾</span></button></div><div class="group ha-topbar-right" id="header-right-actions">{ota_btn}{busy_pill_html}{machine_switch_html}<button type="button" class="subtle-btn icon-only-btn" id="btn-open-search" data-ui-act="open-global-search" title="搜索历史会话" aria-label="搜索历史会话">{search_ic}</button><button type="button" class="subtle-btn icon-only-btn" id="btn-theme-toggle" data-ui-act="toggle-theme" title="切换深浅主题" aria-label="切换深浅主题">{theme_ic}</button><button type="button" class="subtle-btn debug-mode-btn{debug_btn_cls}" id="btn-debug-toggle" data-ui-act="toggle-debug" aria-pressed="{debug_aria}" title="切换正常 / Debug 模式" aria-label="切换正常 / Debug 模式"><span class="{debug_dot_cls}" aria-hidden="true"></span><span class="debug-mode-btn-lbl">Debug</span></button><button type="button" class="subtle-btn icon-only-btn" id="btn-tr-settings" data-route="nav.settings.client" title="全局系统配置（连接账号 &amp; 远端服务器）" aria-label="全局系统配置">{gear_ic}</button></div></div>{scope_menu_html}{l2_bar_html}{debug_strip_html}</header>"#,
    );

    let left_visible = proj.left_space_docked || proj.left_sheet_overlay_open;
    let left_space_html = mux::mux2_lazy(
        skip_hidden_left && !left_visible,
        (),
        |_| Ok(String::new()),
        |_| render_space_index_chip(store),
    )?;
    let (center_stream_html, bottom_composer_html) = mux::mux2_lazy(
        show_center_panel,
        store,
        |store| -> Result<(String, String), String> {
            let panel_html = mux::mux2_lazy(
                store.active_center_tab == "providers",
                store,
                |s| Ok(crate::chips::render_provider_workbench_page(s)),
                render_project_global_panels_chip,
            )?;
            let tab_esc = escape_html(&store.active_center_tab);
            Ok((
                format!(
                    r#"<main class="ha-stream-canvas ha-center-panel-stage" id="ha-stream-scroll" data-center-stage-tab="{tab_esc}"><div class="stream-inner-wrap ha-panel-stage-inner">{panel_html}</div></main>"#
                ),
                String::new(),
            ))
        },
        |store| -> Result<(String, String), String> {
            Ok((
                render_borderless_stream_chip(store)?,
                render_composer_dock_chip(store)?,
            ))
        },
    )?;

    let drawer_visible =
        proj.right_drawer_docked || proj.right_drawer_overlay_open || proj.bottom_drawer_sheet_open;
    let active_drawer_body_html = mux::mux2_lazy(
        drawer_visible,
        store.drawer.drawer_kind,
        |kind| render_drawer_body(store, kind),
        |_| Ok(String::new()),
    )?;

    Ok(AssembledShellSlots {
        projection: proj,
        top_chrome_html,
        left_space_html,
        center_stream_html,
        bottom_composer_html,
        active_drawer_title: plan.drawer_title,
        active_drawer_body_html,
        danger_modal_html,
    })
}

fn step_emit_shell_html(slots: AssembledShellSlots) -> Result<String, String> {
    let proj = slots.projection;
    let mode_cls = shell_mode_class(proj);

    let drawer_open =
        proj.right_drawer_docked || proj.right_drawer_overlay_open || proj.bottom_drawer_sheet_open;
    let drawer_cls = shell_drawer_class(proj);

    let needs_backdrop = proj.left_sheet_overlay_open
        || proj.right_drawer_overlay_open
        || proj.bottom_drawer_sheet_open;
    let backdrop_html = mux::mux2(
        needs_backdrop,
        r#"<div class="sidebar-backdrop ha-overlay-backdrop" data-ui-act="close-overlays" aria-hidden="true"></div>"#,
        r#"<div class="sidebar-backdrop ha-overlay-backdrop" data-ui-act="close-overlays" hidden aria-hidden="true"></div>"#,
    );

    let drawer_section = mux::mux2_lazy(
        drawer_open,
        &slots,
        |slots| {
            let head_html = build_drawer_head_html(proj, slots.active_drawer_title);
            format!(
                r#"<aside class="{drawer_cls}" id="ha-active-drawer" aria-label="{}"><div class="drawer-grabber-head debug-pane-head">{head_html}</div><div class="drawer-scroll-body">{}</div></aside>"#,
                escape_html(slots.active_drawer_title),
                slots.active_drawer_body_html,
            )
        },
        |_| String::new(),
    );

    let (left_compat_cls, left_open_cls) = shell_left_classes(proj);
    let tier_str = proj.tier.as_str();
    let stage_class = "stage";
    Ok(format!(
        r#"<div class="ha-ui-v2-shell v1-replica {mode_cls}" data-shell-tier="{tier_str}" style="background:var(--bg);color:var(--text);">{backdrop_html}{}<aside class="sidebar{left_compat_cls}{left_open_cls}" id="ha-left-space-slot" aria-label="项目与工作区导航">{}</aside><div class="sidebar-resizer" data-sidebar-resizer="1" role="separator" aria-orientation="vertical" aria-label="调整左侧栏宽度" title="拖拽调整宽度，双击重置"></div><div class="main-col" id="ha-center-stage">{}<main class="{stage_class}"><section class="center-shell"><div class="workspace-split" id="workspace-split"><div class="session-wrap" id="agent-session">{}{}</div>{drawer_section}</div></section></main></div></div>"#,
        slots.danger_modal_html,
        slots.left_space_html,
        slots.top_chrome_html,
        slots.center_stream_html,
        slots.bottom_composer_html,
    ))
}

/// Renders individual shell slots for incremental FNV-1a diff patching in WASM.
/// When `skip_hidden_left` is true and the sidebar is collapsed (mobile), `left_html` is `None`
/// and `render_space_index_chip` is skipped completely.
pub fn render_app_shell_slots(
    store: &UiV2AppStore,
    skip_hidden_left: bool,
) -> Result<RenderedShellSlots, String> {
    let plan = step_plan_shell(store)?;
    let slots = step_assemble_slots_opts(plan, skip_hidden_left)?;
    let proj = slots.projection;
    let mode_cls = shell_mode_class(proj);
    let (left_compat_cls, left_open_cls) = shell_left_classes(proj);
    let left_visible = proj.left_space_docked || proj.left_sheet_overlay_open;
    let drawer_open =
        proj.right_drawer_docked || proj.right_drawer_overlay_open || proj.bottom_drawer_sheet_open;
    let needs_backdrop = proj.left_sheet_overlay_open
        || proj.right_drawer_overlay_open
        || proj.bottom_drawer_sheet_open;
    let drawer_head_html = mux::mux2_lazy(
        drawer_open,
        slots.active_drawer_title,
        |title| build_drawer_head_html(proj, title),
        |_| String::new(),
    );
    Ok(RenderedShellSlots {
        shell_class: format!("ha-ui-v2-shell v1-replica {mode_cls}"),
        backdrop_hidden: !needs_backdrop,
        danger_html: slots.danger_modal_html,
        left_class: format!("sidebar{left_compat_cls}{left_open_cls}"),
        left_html: mux::mux2_lazy(
            skip_hidden_left && !left_visible,
            (),
            |_| None,
            |_| Some(slots.left_space_html),
        ),
        top_html: slots.top_chrome_html,
        stream_html: slots.center_stream_html,
        composer_html: slots.bottom_composer_html,
        drawer_open,
        drawer_class: shell_drawer_class(proj).to_string(),
        drawer_title: slots.active_drawer_title,
        drawer_head_html,
        drawer_body_html: slots.active_drawer_body_html,
    })
}

#[derive(Clone, Copy)]
pub struct AppShellCircuitReq<'a>(pub &'a UiV2AppStore);

impl<'a> UiL0ViewGuard<UiV2ChipPolicyTable> for AppShellCircuitReq<'a> {
    type Output = ShellLayoutPlan<'a>;
    fn guard(_cold: &UiV2ChipPolicyTable, req: Self) -> Result<Self::Output, String> {
        step_plan_shell(req.0)
    }
}

fn c1_assemble_slots(
    _cold: &UiV2ChipPolicyTable,
    plan: ShellLayoutPlan<'_>,
) -> Result<AssembledShellSlots, String> {
    step_assemble_slots(plan)
}

impl UiL0DomProjection<UiV2ChipPolicyTable> for AssembledShellSlots {
    type Output = String;
    fn project(_cold: &UiV2ChipPolicyTable, slots: Self) -> Result<String, String> {
        step_emit_shell_html(slots)
    }
}

pub const CHIP_CHAIN_UI_V2_APP_SHELL_CIRCUIT: ChipChainSpec<3> = ChipChainSpec::new(
    "UiV2AppShellCircuit",
    "ui_v2_store_ref",
    "app_shell_html",
    [
        ChipStepSpec::new("ui_l0_view_guard", "ui_v2_store_ref", "shell_layout_plan", Effect::Pure),
        ChipStepSpec::new("AssembleAppShellSlots", "shell_layout_plan", "assembled_shell_slots", Effect::Pure),
        ChipStepSpec::new("ui_l0_dom_projection", "assembled_shell_slots", "app_shell_html", Effect::Pure),
    ],
);

pub fn ui_v2_app_shell_circuit<'a>(
) -> impl CompositeChip<UiV2ChipPolicyTable, AppShellCircuitReq<'a>, String> {
    Chain3::new(
        &CHIP_CHAIN_UI_V2_APP_SHELL_CIRCUIT,
        ui_l0_view_guard,
        c1_assemble_slots,
        ui_l0_dom_projection,
    )
}

/// Executes the root `C1 AppShellChip` 3-stage compiled circuit, composing `C2`..`C7`.
pub fn render_app_shell_chip(store: &UiV2AppStore) -> Result<String, String> {
    ui_v2_app_shell_circuit().run(&UI_V2_CHIP_POLICY_TABLE, AppShellCircuitReq(store))
}

fn render_thinking_fullscreen_modal(store: &UiV2AppStore) -> String {
    mux::mux_opt_lazy(
        store.thinking_modal_task_id.as_deref(),
        |tid| {
            let task = store.sse_store.tasks().get(tid);
            let detail = store.task_details.get(tid);
            let live_stream = store
                .task_live_reasoning_stream
                .get(tid)
                .map(String::as_str)
                .unwrap_or("");
            let detail_thinking = detail.map(|d| d.live_thinking.as_str()).unwrap_or("");
            let merged = crate::chips::borderless_stream_chip::merge_live_thinking(
                detail_thinking,
                live_stream,
            );
            let thinking = merged.trim();
            let raw_title = task
                .map(|t| t.title.trim())
                .filter(|s| !s.is_empty())
                .unwrap_or("思考过程");
            let is_live_thinking = task.is_some_and(|t| t.status.is_live())
                && !live_stream.trim().is_empty();
            let badge = mux::mux2(is_live_thinking, "思考中", "思考过程");
            let body_html = mux::mux2_lazy(
                thinking.is_empty(),
                (),
                |_| r#"<p class="muted">暂无思考内容</p>"#.to_string(),
                |_| render_safe_markdown_html(thinking),
            );
            let close_ic = render_icon_svg(IconId::ActClose, 15, DotSemantic::None);
            let esc_tid = escape_html(tid);
            let esc_title = escape_html(raw_title);
            format!(
                r#"<div class="ha-thinking-modal is-open" id="ha-thinking-modal" role="dialog" aria-modal="true" aria-labelledby="ha-thinking-modal-title" data-thinking-modal-task="{esc_tid}"><div class="ha-thinking-modal-backdrop" data-ui-act="close-thinking-modal" aria-hidden="true"></div><div class="ha-thinking-modal-card"><div class="ha-thinking-modal-head"><div class="ha-thinking-modal-title-wrap"><span class="ha-thinking-modal-title" id="ha-thinking-modal-title">{esc_title}</span><span class="ha-thinking-modal-badge">{badge}</span></div><button type="button" class="subtle-btn" data-ui-act="close-thinking-modal" title="关闭（Esc）" aria-label="关闭完整思考过程">{close_ic}<span>关闭</span></button></div><div class="ha-thinking-modal-body md-prose">{body_html}</div></div></div>"#
            )
        },
        String::new,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ops::{ClientPlatform, SettingsLayer};
    use crate::store::UiV2Action;

    #[test]
    fn projects_mobile_medium_overlay_and_widescreen_docked_split_with_v1_switcher_and_zero_blue() {
        let mut mobile = UiV2AppStore::new(390);
        let m_html = render_app_shell_chip(&mobile).unwrap();
        assert!(m_html.contains("is-mobile-four-corner"));
        assert!(m_html.contains(r#"data-shell-tier="compact""#));
        assert!(!m_html.contains("toolbar-row-2"));
        assert!(!m_html.contains("ha-android-quick-bar"));
        assert!(m_html.contains(r#"class="toolbar-row ha-topbar-single""#));
        assert!(m_html.contains(r#"id="btn-scope-trigger""#));
        assert!(m_html.contains(r#"id="btn-open-search""#));
        assert!(
            m_html.contains(r#"class="sidebar-backdrop ha-overlay-backdrop" data-ui-act="close-overlays" hidden"#),
            "closed shell backdrop must still carry data-ui-act=\"close-overlays\" so DOM patch sync never drops tap-outside exit"
        );
        assert!(m_html.contains("id=\"btn-tl-spaces\""));
        assert!(m_html.contains("id=\"btn-tr-settings\""));
        assert!(m_html.contains("id=\"btn-theme-toggle\""));
        assert!(!m_html.contains("切回 V1") && !m_html.contains("data-switch-ui-v1"));
        assert!(!m_html.contains("CEO · 2"));
        assert!(m_html.contains(">CEO<"));
        assert!(!m_html.to_ascii_lowercase().contains("3b82f6"));
        assert!(!m_html.contains("ha-debug-strip"));
        assert!(!m_html.contains("id=\"ha-scope-menu\""));

        // Idle CEO mock has pending approvals so busy pill shows; clearing approvals & tasks hides it.
        let idle_html_busy = m_html.clone();
        assert!(idle_html_busy.contains("id=\"ha-busy-pill\""));
        let mut truly_idle = UiV2AppStore::new(390);
        crate::live_sync::clear_demo_seeds_for_live_mode(&mut truly_idle);
        let truly_idle_html = render_app_shell_chip(&truly_idle).unwrap();
        assert!(!truly_idle_html.contains("id=\"ha-busy-pill\""));
        truly_idle.vscreen_state.conflict_paused = true;
        let conflict_html = render_app_shell_chip(&truly_idle).unwrap();
        assert!(conflict_html.contains("id=\"ha-busy-pill\""));
        assert!(conflict_html.contains("冲突暂停"));

        // Scope menu toggle renders perspective items.
        mobile.apply_action(UiV2Action::ToggleScopeMenu).unwrap();
        let scope_html = render_app_shell_chip(&mobile).unwrap();
        assert!(scope_html.contains("id=\"ha-scope-menu\""));
        assert!(scope_html.contains(r#"data-center-tab="session""#));
        assert!(scope_html.contains(r#"data-center-tab="board""#));
        assert!(scope_html.contains(r#"data-open-drawer="global_workers""#));
        assert!(scope_html.contains(r#"data-open-drawer="mobile_exec""#));
        assert!(scope_html.contains(r#"data-ui-act="open-project-search""#));
        mobile.apply_action(UiV2Action::ToggleScopeMenu).unwrap();

        // Opening global_workers drawer renders distribution summary and project navigation.
        mobile
            .apply_action(UiV2Action::OpenPreview {
                kind: DrawerKind::GlobalWorkers,
                target: String::new(),
            })
            .unwrap();
        let gw_html = render_app_shell_chip(&mobile).unwrap();
        assert!(gw_html.contains("全局 Workers 分布"), "{gw_html}");
        assert!(gw_html.contains(r#"data-global-workers-drawer="1""#), "{gw_html}");
        assert!(gw_html.contains("各项目运行中分布"), "{gw_html}");
        mobile.apply_action(UiV2Action::CloseOverlays).unwrap();

        mobile
            .apply_action(UiV2Action::SetDebugMode { on: true })
            .unwrap();
        let debug_html = render_app_shell_chip(&mobile).unwrap();
        assert!(debug_html.contains("id=\"ha-debug-strip\""));
        assert!(debug_html.contains("data-open-drawer=\"context\""));
        assert!(debug_html.contains("查看上下文"));
        mobile
            .apply_action(UiV2Action::SetDebugMode { on: false })
            .unwrap();

        mobile
            .apply_action(UiV2Action::SetSettingsLayer {
                layer: SettingsLayer::ClientConnectionAndAccount,
            })
            .unwrap();
        let settings_html = render_app_shell_chip(&mobile).unwrap();
        assert!(settings_html.contains("is-bottom-open"));
        assert!(settings_html.contains("v2-settings-home"));
        assert!(settings_html.contains("连接与节点"));
        assert!(settings_html.contains("模型与 Provider"));

        // MobileExec drawer routes to render_mobile_exec_drawer with title 手机执行.
        mobile
            .apply_action(UiV2Action::Route {
                action_key: "nav.mobile_exec".to_string(),
            })
            .unwrap();
        let mexec_html = render_app_shell_chip(&mobile).unwrap();
        assert!(mexec_html.contains("手机执行"));
        assert!(mexec_html.contains("仅在本机 Android 客户端可用"));
        assert!(!mexec_html.contains(r#"data-mobile-exec-tab="screen""#));
        mobile.bootstrap.platform = ClientPlatform::Android;
        let android_mexec_html = render_app_shell_chip(&mobile).unwrap();
        assert!(android_mexec_html.contains(r#"data-mobile-exec-tab="screen""#));
        assert!(android_mexec_html.contains(r#"data-mobile-exec-tab="shell""#));
        assert!(android_mexec_html.contains(r#"data-mobile-exec-tab="browser""#));
        mobile.bootstrap.platform = ClientPlatform::Web;

        // Foldable (768px): left project sidebar docked, right drawer overlay.
        mobile
            .apply_action(UiV2Action::Resize {
                viewport_width_px: 768,
            })
            .unwrap();
        let foldable_html = render_app_shell_chip(&mobile).unwrap();
        assert!(foldable_html.contains(r#"data-shell-tier="foldable""#));
        assert!(foldable_html.contains("is-two-col"));
        assert!(foldable_html.contains("ha-left-column is-docked"));
        assert!(foldable_html.contains("ha-adaptive-drawer is-right-overlay"));
        assert!(!foldable_html.contains("btn-tl-spaces"));

        // Desktop (1280px): 2-col with right overlay so center stream is never crushed.
        mobile
            .apply_action(UiV2Action::Resize {
                viewport_width_px: 1280,
            })
            .unwrap();
        let desktop_html = render_app_shell_chip(&mobile).unwrap();
        assert!(desktop_html.contains(r#"data-shell-tier="desktop""#));
        assert!(desktop_html.contains("is-two-col"));
        assert!(desktop_html.contains("ha-adaptive-drawer is-right-overlay"));

        // Wide desktop (1512px): docked 3-column layout when drawer open.
        mobile
            .apply_action(UiV2Action::Resize {
                viewport_width_px: 1512,
            })
            .unwrap();
        let d_html = render_app_shell_chip(&mobile).unwrap();
        assert!(d_html.contains(r#"data-shell-tier="wide""#));
        assert!(d_html.contains("is-three-col"));
        assert!(d_html.contains("ha-left-column is-docked"));
        assert!(d_html.contains("ha-adaptive-drawer is-right-docked"));
        // Tapping outside left sheet or bottom drawer via CloseOverlays exits cleanly.
        mobile
            .apply_action(UiV2Action::Resize {
                viewport_width_px: 390,
            })
            .unwrap();
        mobile
            .apply_action(UiV2Action::Route {
                action_key: "nav.left_spaces".to_string(),
            })
            .unwrap();
        assert!(mobile.drawer.left_sheet_open);
        let sheet_html = render_app_shell_chip(&mobile).unwrap();
        assert!(sheet_html.contains(r#"class="sidebar-backdrop ha-overlay-backdrop" data-ui-act="close-overlays" aria-hidden="true""#));
        mobile.apply_action(UiV2Action::CloseOverlays).unwrap();
        assert!(!mobile.drawer.left_sheet_open);
        assert!(!mobile.drawer.drawer_open);
        assert!(!d_html.to_ascii_lowercase().contains("3b82f6"));
    }

    #[test]
    fn open_panel_session_and_close_transient_popovers_clear_all_popovers() {
        let mut store = UiV2AppStore::demo(390);
        store.scope_menu_open = true;
        store
            .apply_action(UiV2Action::OpenPanel {
                panel_tab: "session".to_string(),
            })
            .unwrap();
        assert!(!store.scope_menu_open);

        store.scope_menu_open = true;
        store.composer_plus_open = true;
        store.composer_effort_open = true;
        store.slash_menu_open = true;
        store.skill_menu_open = true;
        store.freshness_open = true;
        store.provider_ui_open_cell = Some(("role".to_string(), "worker".to_string()));
        store.folds.open("composer_more");
        store.folds.open("proj_menu:humanagent");

        store
            .apply_action(UiV2Action::CloseTransientPopovers)
            .unwrap();
        assert!(!store.scope_menu_open);
        assert!(!store.composer_plus_open);
        assert!(!store.composer_effort_open);
        assert!(!store.slash_menu_open);
        assert!(!store.skill_menu_open);
        assert!(!store.freshness_open);
        assert!(store.provider_ui_open_cell.is_none());
        assert!(!store.folds.is_open("composer_more"));
        assert!(!store.folds.is_open("proj_menu:humanagent"));

        store.scope_menu_open = true;
        store
            .apply_action(UiV2Action::SetSessionSubview {
                subview: "workers".to_string(),
            })
            .unwrap();
        assert!(!store.scope_menu_open);

        store.scope_menu_open = true;
        store
            .apply_action(UiV2Action::FocusWorker {
                task_id: "t-1".to_string(),
            })
            .unwrap();
        assert!(!store.scope_menu_open);

        store.scope_menu_open = true;
        store.apply_action(UiV2Action::ExitDrill).unwrap();
        assert!(!store.scope_menu_open);
    }

    #[test]
    fn scope_menu_hides_mobile_exec_on_harmony_remote_ui_only() {
        let mut store = UiV2AppStore::new(390);
        store.debug_mode = true;
        store.bootstrap.platform = crate::ops::ClientPlatform::Harmony;
        store.bootstrap.mode = "remote-ui-only".to_string();
        store.bootstrap.capabilities.remote_ui_only = true;
        let menu = render_scope_menu(&store, "Demo", 0, None);
        assert!(!menu.contains(r#"data-open-drawer="mobile_exec""#));
        assert!(!menu.contains("手机执行"));
        assert!(menu.contains("用量统计"));

        store.bootstrap.platform = crate::ops::ClientPlatform::Android;
        store.bootstrap.capabilities.remote_ui_only = false;
        let android_menu = render_scope_menu(&store, "Demo", 0, None);
        assert!(android_menu.contains(r#"data-open-drawer="mobile_exec""#));
    }

    #[test]
    fn center_history_panel_shows_back_to_session_controls_and_restores_composer() {
        let mut store = UiV2AppStore::demo(1280);
        let initial_html = render_app_shell_chip(&store).unwrap();
        assert!(!initial_html.contains(r#"id="btn-center-back-session""#));
        assert!(initial_html.contains(r#"id="ha-composer-input""#));

        store
            .apply_action(UiV2Action::OpenPanel {
                panel_tab: "history".to_string(),
            })
            .unwrap();
        let history_html = render_app_shell_chip(&store).unwrap();
        assert!(history_html.contains(r#"id="btn-center-back-session""#), "{history_html}");
        assert!(history_html.contains("← 返回对话"), "{history_html}");
        assert!(history_html.contains("← 收起并返回对话"), "{history_html}");
        assert!(history_html.contains(r#"data-goto-panel="session""#), "{history_html}");
        assert!(!history_html.contains(r#"id="ha-composer-input""#));

        store
            .apply_action(UiV2Action::OpenPanel {
                panel_tab: "session".to_string(),
            })
            .unwrap();
        let back_html = render_app_shell_chip(&store).unwrap();
        assert!(!back_html.contains(r#"id="btn-center-back-session""#));
        assert!(back_html.contains(r#"id="ha-composer-input""#));
    }

    #[test]
    fn thinking_fullscreen_modal_renders_merged_markdown_and_closes_cleanly() {
        let mut store = UiV2AppStore::demo(1280);
        let tid = "task-think-modal-1";
        let mut snap = store
            .sse_store
            .tasks()
            .values()
            .next()
            .cloned()
            .expect("demo task");
        snap.task_id = tid.to_string();
        snap.title = "验证全屏思考模态框".to_string();
        let _ = store.sse_store.upsert_task_snapshot(None, snap);
        store.task_details.insert(
            tid.to_string(),
            crate::store::TaskDetailView {
                live_thinking: "第一段 **历史思考**".to_string(),
                ..Default::default()
            },
        );
        store
            .task_live_reasoning_stream
            .insert(tid.to_string(), "第二段实时推理".to_string());

        let initial_html = render_app_shell_chip(&store).unwrap();
        assert!(!initial_html.contains(r#"id="ha-thinking-modal""#));

        store
            .apply_action(UiV2Action::OpenThinkingModal {
                task_id: tid.to_string(),
            })
            .unwrap();
        let open_html = render_app_shell_chip(&store).unwrap();
        assert!(open_html.contains(r#"id="ha-thinking-modal""#), "{open_html}");
        assert!(open_html.contains("验证全屏思考模态框"), "{open_html}");
        assert!(open_html.contains("<strong>历史思考</strong>"), "{open_html}");
        assert!(open_html.contains("第二段实时推理"), "{open_html}");
        assert!(open_html.contains(r#"data-ui-act="close-thinking-modal""#), "{open_html}");

        store.apply_action(UiV2Action::CloseThinkingModal).unwrap();
        let closed_html = render_app_shell_chip(&store).unwrap();
        assert!(!closed_html.contains(r#"id="ha-thinking-modal""#));

        store
            .apply_action(UiV2Action::OpenThinkingModal {
                task_id: tid.to_string(),
            })
            .unwrap();
        store.apply_action(UiV2Action::CloseOverlays).unwrap();
        let overlay_closed_html = render_app_shell_chip(&store).unwrap();
        assert!(!overlay_closed_html.contains(r#"id="ha-thinking-modal""#));
    }
}
