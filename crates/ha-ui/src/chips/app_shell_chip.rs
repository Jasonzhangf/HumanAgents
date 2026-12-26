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

use crate::chips::{
    render_allowed_paths_drawer_chip, render_borderless_stream_chip, render_ceo_pulse_ckpt_chip,
    render_composer_dock_chip, render_composer_inject_drawer_chip,
    render_dual_layer_settings_chip, render_mcp_picker_drawer_chip,
    render_model_picker_drawer_chip, render_project_global_panels_chip, render_space_index_chip,
};
use crate::icons::{render_icon_svg, DotSemantic, IconId};
use crate::ops::{
    escape_html, is_storage_bridge_client, lookup_remote_auth_issue_meta, ui_l0_dom_projection,
    ui_l0_view_guard, DrawerKind, PrimaryScene, ShellFormFactor, ShellProjection,
    UiL0DomProjection, UiL0ViewGuard, UiV2ChipPolicyTable, UI_V2_CHIP_POLICY_TABLE,
};
use appsdk_chip_compiler::compile_chips;
use pipeline_runtime::operators::mux;
use pipeline_runtime::ontology::{Chip, CompositeChip, Effect, StaticChain};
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
            (kind == DrawerKind::DualLayerSettings, |(_, store)| {
                render_dual_layer_settings_chip(store)
            }),
        ],
        |(_, store)| render_project_global_panels_chip(store),
    )
}

fn render_top_view_tabs_bar(active_tab: &str) -> String {
    let mut bar = String::from(
        r#"<nav class="group toolbar-nav-group" aria-label="主入口"><div class="pc-tabs-row" role="tablist" aria-label="主视图"><div class="pc-primary-tabs">"#,
    );
    for (key, label, icon) in [
        ("session", "Session", IconId::AgentExplicit),
        ("board", "Board", IconId::PanelOverview),
    ] {
        let is_act = active_tab == key
            || (key == "session" && active_tab.is_empty());
        let cls = mux::mux2(
            is_act,
            "tool-tab session-nav-tab active",
            "tool-tab session-nav-tab",
        );
        let ic = render_icon_svg(icon, 15, DotSemantic::None);
        bar.push_str(&format!(
            r#"<button type="button" class="{cls}" data-goto-panel="{key}" role="tab" aria-selected="{is_act}" title="{label}" aria-label="{label}">{ic}<span class="tool-tab-label">{label}</span></button>"#
        ));
    }
    bar.push_str("</div></div></nav>");
    bar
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

    let _left_trigger = mux::mux2_lazy(
        proj.show_top_left_trigger,
        store,
        |store| {
            let space_dot = mux::mux2(
                store.remote_flags.global_paused,
                DotSemantic::Abnormal,
                store.conn.status_dot(),
            );
            format!(
                r#"<button type="button" class="top-corner-pill" id="btn-tl-spaces" data-route="nav.left_spaces" aria-label="切换项目与工作空间">{}</button>"#,
                render_icon_svg(IconId::SpaceMenu, 18, space_dot)
            )
        },
        |store| {
            let active_lbl = store.session_display_label(&store.active_agent_key);
            format!(
                r#"<div class="desktop-crumb" style="display:inline-flex;align-items:center;gap:6px;font-size:12px;color:var(--text-2);min-width:0;"><strong style="color:var(--text);font-weight:600;white-space:nowrap;overflow:hidden;text-overflow:ellipsis;">{}</strong></div>"#,
                escape_html(&active_lbl)
            )
        },
    );

    let total_pending_cnt = store.total_projected_approval_count();
    let header_title = mux::mux2(
        store.active_center_tab == "board",
        "Board",
        "Session",
    );
    let gear_dot = mux::mux2(
        store.auth_issue.is_some() || store.conn.last_probe_ok == Some(false),
        DotSemantic::Abnormal,
        DotSemantic::None,
    );
    let approval_btn = mux::mux2_lazy(
        total_pending_cnt > 0,
        total_pending_cnt,
        |n| {
            let ic = render_icon_svg(IconId::PanelInbox, 15, DotSemantic::Abnormal);
            format!(
                r#"<button type="button" class="subtle-btn ha-l1-approval" id="btn-tr-approvals" data-route="nav.ceo_pulse" title="待审批 · {n}" aria-label="待审批 · {n}">{ic}<span class="approval-count">{n}</span></button>"#
            )
        },
        |_| String::new(),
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
    let view_tabs_html = render_top_view_tabs_bar(&store.active_center_tab);
    let header_approval_html = mux::mux2_owned(
        total_pending_cnt > 0,
        approval_btn.clone(),
        String::new(),
    );
    let mobile_space_btn = mux::mux2_lazy(
        proj.show_top_left_trigger,
        (),
        |_| {
            format!(
                r#"<button type="button" class="subtle-btn sidebar-toggle-btn" id="btn-tl-spaces" data-route="nav.left_spaces" aria-label="切换项目与工作空间">{}</button>"#,
                render_icon_svg(IconId::SpaceMenu, 15, store.conn.status_dot())
            )
        },
        |_| String::new(),
    );
    let probe_state = store.conn.last_probe_ok;
    let freshness_offline = probe_state == Some(false);
    let freshness_waiting = probe_state.is_none();
    let fresh_attr = mux::mux2(
        freshness_offline,
        "offline",
        mux::mux2(freshness_waiting, "degraded", "live"),
    );
    let active_host_badge = store
        .hosts
        .iter()
        .find(|h| h.host_id == store.conn.connected_host_id)
        .or_else(|| store.hosts.iter().find(|h| h.is_self))
        .map(|h| {
            let role_tag = mux::mux2(h.is_self, "本机", "远端");
            let name = h.display_name.trim();
            let unnamed = name.is_empty() || name.eq_ignore_ascii_case("localhost");
            mux::mux2_owned(
                unnamed,
                role_tag.to_string(),
                format!("{name} · {role_tag}"),
            )
        });
    let fresh_label = mux::mux2_lazy(
        freshness_offline,
        (),
        |_| "离线 · 已降级".to_string(),
        |_| {
            mux::mux2_lazy(
                freshness_waiting,
                (),
                |_| "等待同步".to_string(),
                |_| active_host_badge.clone().unwrap_or_else(|| "全局在线".to_string()),
            )
        },
    );
    let fresh_dot = mux::mux2(
        freshness_offline,
        "dot alert",
        mux::mux2(freshness_waiting, "dot wait", "dot live"),
    );
    let latency_text = store
        .conn
        .last_probe_latency_ms
        .map(|ms| format!("{ms} ms"))
        .unwrap_or_else(|| "—".to_string());
    let sync_text = mux::mux2(
        freshness_offline,
        "离线 · 使用最近缓存",
        mux::mux2(store.live_hydrating, "同步中", "已同步"),
    );
    let endpoint_profile = store.conn.profile.label();
    let freshness_panel = mux::mux2_lazy(
        store.freshness_open,
        (),
        |_| {
            format!(
                r#"<div class="ha-freshness-panel" id="ha-freshness-panel" role="dialog" aria-label="数据新鲜度明细"><div class="ha-freshness-row"><span>连接状态</span><b><span class="{fresh_dot}" aria-hidden="true"></span>{fresh_label}</b></div><div class="ha-freshness-row"><span>接入方式</span><b>{profile}</b></div><div class="ha-freshness-row"><span>响应延迟</span><b>{latency}</b></div><div class="ha-freshness-row"><span>实时同步</span><b>{sync}</b></div><div class="ha-freshness-row"><span>待处理</span><b>{pending}</b></div></div>"#,
                profile = escape_html(endpoint_profile),
                latency = escape_html(&latency_text),
                sync = escape_html(sync_text),
                pending = total_pending_cnt,
            )
        },
        |_| String::new(),
    );
    let fresh_html = format!(
        r#"<div class="ha-freshness-wrap"><button type="button" class="ha-global-freshness" id="ha-global-freshness" data-freshness="{fresh_attr}" data-ui-act="toggle-freshness" aria-expanded="{expanded}" aria-controls="ha-freshness-panel" title="全局数据新鲜度 · {fresh_label}"><span class="fresh-dot" aria-hidden="true"></span><span class="fresh-label">{fresh_label}</span><span class="fresh-caret" aria-hidden="true">▾</span></button>{freshness_panel}</div>"#,
        expanded = store.freshness_open,
        fresh_label = escape_html(&fresh_label),
    );
    let workspace_focus_html = mux::mux2_lazy(
        store.scene == PrimaryScene::ProjectExplicitSession,
        (),
        |_| {
            let name = store.project_display_name(Some(&store.active_project_id), None);
            format!(
                r#"<span class="ha-workspace-focus" id="ha-workspace-focus" data-workspace-id="{}">{}</span>"#,
                escape_html(&store.active_project_id),
                escape_html(&name)
            )
        },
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
    let debug_strip_html = mux::mux2_lazy(
        store.debug_mode,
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
    let danger_modal_html = mux::mux2_lazy(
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
    let theme_ic = render_icon_svg(IconId::ActTheme, 15, DotSemantic::None);
    let gear_ic = render_icon_svg(IconId::SysGear, 15, gear_dot);
    let android_quick_btns = mux::mux2(
        is_storage_bridge_client(&store.bootstrap),
        r#"<div class="ha-android-quick-bar"><button type="button" class="subtle-btn ha-android-quick-btn" id="btn-android-perms" data-android-cmd="openPermissionSetup" title="本机权限与 Root 授权" aria-label="权限">权限</button><button type="button" class="subtle-btn ha-android-quick-btn" id="btn-android-browser" data-android-cmd="openBrowser" title="打开本机浏览器" aria-label="浏览器">浏览器</button><button type="button" class="subtle-btn ha-android-quick-btn" id="btn-android-files" data-android-cmd="openFileBrowser" data-android-tab="workspace" title="打开本地文件" aria-label="文件">文件</button></div>"#,
        "",
    );
    let top_chrome_html = format!(
        r#"<header class="toolbar-wrap ha-top-bar-stack" aria-label="主工具栏"><div class="toolbar-row"><div class="group">{mobile_space_btn}{workspace_focus_html}<strong id="header-title"><span id="btn-tr-session-identity">{header_title_esc}</span></strong></div><div class="status-line" id="header-status">{header_approval_html}{fresh_html}</div><div class="group" id="header-right-actions">{ota_btn}<button type="button" class="subtle-btn icon-only-btn" id="btn-theme-toggle" data-ui-act="toggle-theme" title="切换深浅主题" aria-label="切换深浅主题">{theme_ic}</button><button type="button" class="subtle-btn icon-only-btn" id="btn-tr-settings" data-route="nav.settings.client" title="全局系统配置（连接账号 &amp; 远端服务器）" aria-label="全局系统配置">{gear_ic}</button></div></div><div class="toolbar-row" id="toolbar-row-2">{view_tabs_html}{android_quick_btns}<div class="task-pill-bar" id="task-pill-bar" aria-label="任务入口"></div></div>{l2_bar_html}{debug_strip_html}</header>"#,
    );

    let left_visible = proj.left_space_docked || proj.left_sheet_overlay_open;
    let left_space_html = mux::mux2_lazy(
        skip_hidden_left && !left_visible,
        (),
        |_| Ok(String::new()),
        |_| render_space_index_chip(store),
    )?;
    let show_center_panel =
        store.active_center_tab != "session" && store.scene != PrimaryScene::ImplicitReadonlyDrill;
    let (center_stream_html, bottom_composer_html) = mux::mux2_lazy(
        show_center_panel,
        store,
        |store| -> Result<(String, String), String> {
            let panel_html = render_project_global_panels_chip(store)?;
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
    let stage_class = "stage";
    Ok(format!(
        r#"<div class="ha-ui-v2-shell v1-replica {mode_cls}" style="background:var(--bg);color:var(--text);">{backdrop_html}{}<aside class="sidebar{left_compat_cls}{left_open_cls}" id="ha-left-space-slot" aria-label="项目与工作区导航">{}</aside><div class="sidebar-resizer" data-sidebar-resizer="1" role="separator" aria-orientation="vertical" aria-label="调整左侧栏宽度" title="拖拽调整宽度，双击重置"></div><div class="main-col" id="ha-center-stage">{}<main class="{stage_class}"><section class="center-shell"><div class="workspace-split" id="workspace-split"><div class="session-wrap" id="agent-session">{}{}</div>{drawer_section}</div></section></main></div></div>"#,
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

#[compile_chips(typed)]
pub fn ui_v2_app_shell_circuit<'a>(
) -> impl CompositeChip<UiV2ChipPolicyTable, AppShellCircuitReq<'a>, String> {
    StaticChain::bind_chips(
        "UiV2AppShellCircuit",
        "ui_v2_store_ref",
        "app_shell_html",
        [
            Chip::new(
                "ui_l0_view_guard",
                "ui_v2_store_ref",
                "shell_layout_plan",
                Effect::Pure,
                ui_l0_view_guard,
            ),
            Chip::new(
                "AssembleAppShellSlots",
                "shell_layout_plan",
                "assembled_shell_slots",
                Effect::Pure,
                c1_assemble_slots,
            ),
            Chip::new(
                "ui_l0_dom_projection",
                "assembled_shell_slots",
                "app_shell_html",
                Effect::Pure,
                ui_l0_dom_projection,
            ),
        ],
    )
}

/// Executes the root `C1 AppShellChip` 3-stage compiled circuit, composing `C2`..`C7`.
pub fn render_app_shell_chip(store: &UiV2AppStore) -> Result<String, String> {
    ui_v2_app_shell_circuit().run(&UI_V2_CHIP_POLICY_TABLE, AppShellCircuitReq(store))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ops::SettingsLayer;
    use crate::store::UiV2Action;

    #[test]
    fn projects_mobile_medium_overlay_and_widescreen_docked_split_with_v1_switcher_and_zero_blue() {
        let mut mobile = UiV2AppStore::new(392);
        let m_html = render_app_shell_chip(&mobile).unwrap();
        assert!(m_html.contains("is-mobile-four-corner"));
        assert!(
            m_html.contains(r#"class="sidebar-backdrop ha-overlay-backdrop" data-ui-act="close-overlays" hidden"#),
            "closed shell backdrop must still carry data-ui-act=\"close-overlays\" so DOM patch sync never drops tap-outside exit"
        );
        assert!(m_html.contains("id=\"btn-tl-spaces\""));
        assert!(m_html.contains("id=\"btn-tr-settings\""));
        assert!(!m_html.contains("切回 V1") && !m_html.contains("data-switch-ui-v1"));
        assert!(!m_html.contains("CEO · 2"));
        assert!(m_html.contains(">CEO<"));
        assert!(!m_html.to_ascii_lowercase().contains("3b82f6"));
        assert!(!m_html.contains("ha-debug-strip"));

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

        // 16:9 tablet (800px): left project sidebar remains docked instead of collapsing to a sheet.
        mobile
            .apply_action(UiV2Action::Resize {
                viewport_width_px: 800,
            })
            .unwrap();
        let tablet_html = render_app_shell_chip(&mobile).unwrap();
        assert!(tablet_html.contains("is-two-col"));
        assert!(tablet_html.contains("ha-left-column is-docked"));
        assert!(!tablet_html.contains("btn-tl-spaces"));

        // Medium desktop (960px): 2-col with right overlay so center stream is never crushed
        mobile
            .apply_action(UiV2Action::Resize {
                viewport_width_px: 960,
            })
            .unwrap();
        let med_html = render_app_shell_chip(&mobile).unwrap();
        assert!(med_html.contains("is-two-col"));
        assert!(med_html.contains("ha-adaptive-drawer is-right-overlay"));

        // Widescreen desktop (1440px): docked 3-column layout
        mobile
            .apply_action(UiV2Action::Resize {
                viewport_width_px: 1440,
            })
            .unwrap();
        let d_html = render_app_shell_chip(&mobile).unwrap();
        assert!(d_html.contains("is-three-col"));
        assert!(d_html.contains("ha-left-column is-docked"));
        assert!(d_html.contains("ha-adaptive-drawer is-right-docked"));
        // Tapping outside left sheet or bottom drawer via CloseOverlays exits cleanly.
        mobile
            .apply_action(UiV2Action::Resize {
                viewport_width_px: 392,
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
}
